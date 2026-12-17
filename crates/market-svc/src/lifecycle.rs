//! 先停止所有生产者并释放 sender，再排空写入器；最终落库失败以错误退出。
use std::path::PathBuf;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, JoinSet};

pub fn stop_file() -> PathBuf {
    if let Some(path) = std::env::var_os("BTCQ_STOP_FILE") {
        return path.into();
    }
    let current = std::env::current_dir().unwrap_or_default();
    std::env::var_os("BTCQ_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| current.parent().unwrap_or(&current).join("BTCqdata"))
        .join("logs/system/server.stop.request")
}

pub async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?
            .recv()
            .await;
        Ok::<_, std::io::Error>(())
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<std::io::Result<()>>();
    let file = async {
        let path = stop_file();
        loop {
            if path.is_file() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    };
    tokio::select! {
        result = tokio::signal::ctrl_c() => result,
        result = terminate => result,
        result = file => result,
    }
}

pub async fn drain<T>(
    producers: &mut JoinSet<()>,
    sender: mpsc::Sender<T>,
    writer: &mut JoinHandle<server_core::error::Result<()>>,
) -> anyhow::Result<()> {
    producers.abort_all();
    while producers.join_next().await.is_some() {}
    drop(sender);
    tokio::time::timeout(Duration::from_secs(45), writer)
        .await
        .map_err(|_| anyhow::anyhow!("等待最终落库超时，未确认的数据必须通过回补核对"))???;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn shutdown_drops_cloned_senders_and_drains_every_queued_event() {
        let (tx, mut rx) = mpsc::channel(8);
        for n in 0..8 {
            tx.send(n).await.unwrap();
        }
        let mut producers = JoinSet::new();
        let clone = tx.clone();
        producers.spawn(async move {
            std::future::pending::<()>().await;
            drop(clone);
        });
        let (result_tx, result_rx) = tokio::sync::oneshot::channel();
        let mut writer = tokio::spawn(async move {
            let mut values = Vec::new();
            while let Some(value) = rx.recv().await {
                values.push(value);
            }
            result_tx.send(values).unwrap();
            Ok(())
        });
        tokio::time::timeout(
            Duration::from_secs(2),
            drain(&mut producers, tx, &mut writer),
        )
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result_rx.await.unwrap(), (0..8).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn shutdown_propagates_final_database_failure() {
        let (tx, _rx) = mpsc::channel::<()>(1);
        let mut writer = tokio::spawn(async {
            Err(server_core::error::AppError::Config(
                "final write failed".into(),
            ))
        });
        assert!(drain(&mut JoinSet::new(), tx, &mut writer)
            .await
            .unwrap_err()
            .to_string()
            .contains("final write failed"));
    }
}
