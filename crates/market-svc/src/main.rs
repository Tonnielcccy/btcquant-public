//! market-svc：OKX 行情采集服务
//!
//! 数据库就绪后先开放本地 API，后台按品种同步历史数据并维护实时行情。
//! 退出：Ctrl-C，先把缓冲区写完再退出。

mod api;
mod backfill;
mod candle_cache;
mod download;
mod exchange_clock;
mod hub;
mod lifecycle;
mod live;
mod mark_history;
mod paper;
mod startup;
mod static_data;

use std::sync::Arc;

use tokio::sync::mpsc;
use tracing::{error, info};
use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt, EnvFilter};

use server_core::config::Config;
use server_core::db;
use server_core::okx::{OkxRest, Sub};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();

    // 版本查询不连数据库、不读配置：发行清单与排障都要在裸容器里问得出来。
    if std::env::args().any(|arg| arg == "--version" || arg == "-V") {
        println!(
            "btcq-server {} (api {}, migrations {})",
            env!("CARGO_PKG_VERSION"),
            api::API_VERSION,
            server_core::db::latest_migration_version()
        );
        return Ok(());
    }

    if std::env::args().any(|arg| arg == "--check-okx-demo") {
        let value = paper::check_okx_demo().await.map_err(anyhow::Error::msg)?;
        println!("{}", serde_json::to_string(&value)?);
        return Ok(());
    }

    // Read-only clock diagnosis needs neither a database nor a virtual account.
    if std::env::args().any(|arg| arg == "--probe-clock") {
        let base = std::env::var("OKX_REST_BASE")
            .unwrap_or_else(|_| server_core::config::DEFAULT_OKX_REST_BASE.into());
        let mut rest = OkxRest::new(base)?;
        if let Ok(base) = std::env::var("OKX_CLOCK_REST_BASE") {
            rest = rest.with_clock_base(base)?;
        }
        let clock = exchange_clock::ExchangeClock::start(Arc::new(rest));
        let start = std::time::Instant::now();
        let (mut total, mut valid) = (0_u64, 0_u64);
        let mut last = None;
        while start.elapsed() < std::time::Duration::from_secs(20) {
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            let reading = clock.reading();
            if start.elapsed() >= std::time::Duration::from_secs(10) {
                total += 1;
                if let Some(r) = reading {
                    valid += 1;
                    last = Some(
                        serde_json::json!({"rate":r.rate,"uncertainty_ms":r.uncertainty_ms,"offset_ms":r.offset_ms}),
                    );
                }
            }
        }
        println!(
            "{}",
            serde_json::json!({"clock_probe":{"samples_after_warmup":total,"valid_after_warmup":valid,"reason":if valid == 0 { Some(clock.pause_reason()) } else { None },"last":last}})
        );
        return Ok(());
    }

    let cfg = Config::from_env()?;
    let stop_file = lifecycle::stop_file();
    let maintenance =
        std::env::args().any(|arg| matches!(arg.as_str(), "--repair-marks" | "--repair-gaps"));
    if !maintenance && stop_file.exists() {
        std::fs::remove_file(&stop_file)?;
    }
    info!(
        instruments = ?cfg.instruments,
        backfill_days = cfg.backfill_days,
        bbo = cfg.subscribe_bbo,
        "market-svc 启动"
    );

    // 1. 数据库
    let pool = db::connect(&cfg.database_url).await?;
    db::ensure_ready(&pool).await?;
    let created = db::ensure_partitions(&pool, 3).await?;
    info!(created, "分区检查完成");
    if std::env::args().any(|arg| arg == "--repair-marks") {
        let rest = Arc::new(OkxRest::new(&cfg.okx_rest_base)?);
        for inst in &cfg.instruments {
            mark_history::repair(Arc::clone(&rest), &pool, inst, false).await?;
        }
        return Ok(());
    }

    // 可在采集服务运行期间独立执行；只修复闭合分钟，不监听 HTTP/WS。
    if std::env::args().any(|arg| arg == "--repair-gaps") {
        let rest = OkxRest::new(&cfg.okx_rest_base)?;
        let mut errors = Vec::new();
        for inst in &cfg.instruments {
            match backfill::repair_gaps(&rest, &pool, inst, false).await {
                Ok(stats) => println!("{}", serde_json::to_string(&stats)?),
                Err(error) => {
                    error!(%inst, %error, "缺口修复失败");
                    errors.push(error.to_string());
                }
            }
        }
        anyhow::ensure!(errors.is_empty(), "{}", errors.join("; "));
        return Ok(());
    }

    // 2. 产品属性（现货 + 永续都要，回测需要两者）
    let mut rest = OkxRest::new(&cfg.okx_rest_base)?;
    if let Ok(base) = std::env::var("OKX_CLOCK_REST_BASE") {
        rest = rest.with_clock_base(base)?;
    }
    let rest = Arc::new(rest);
    // 3.5 临时标的（任意搜索到的产品）会往这条通道里加订阅
    let (sub_tx, sub_rx) = mpsc::unbounded_channel();
    let hub = Arc::new(hub::Hub::new(
        pool.clone(),
        Arc::clone(&rest),
        sub_tx.clone(),
        cfg.instruments.clone(),
    ));

    hub.restore_downloads().await?;
    let mut background = tokio::task::JoinSet::new();
    let mut producers = tokio::task::JoinSet::new();

    {
        let hub_cleanup = Arc::clone(&hub);
        background.spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(60));
            loop {
                interval.tick().await;
                hub_cleanup.prune_watches().await;
            }
        });
    }

    // 3.6 持仓量轮询（永续专用；30 秒一次，独立任务，失败不影响行情）
    {
        let rest_oi = Arc::clone(&rest);
        let pool_oi = pool.clone();
        let insts = cfg.instruments.clone();
        let hub_oi = Arc::clone(&hub);
        background.spawn(async move {
            static_data::poll_open_interest(rest_oi, pool_oi, insts, hub_oi, 30).await;
        });
    }

    // 4. 实时
    let (tx, rx) = mpsc::channel(10_000);

    // 实时广播：桌面端 UI 与内置 Python 都订阅这一条通道
    let (live_tx, _) = tokio::sync::broadcast::channel::<server_core::types::Candle>(1024);

    // 链路状态：由写入器更新、由 /api/status 读取。
    // 界面上"OKX 行情"和"本地服务"必须是两个独立状态，否则断哪一段都看不出来。
    let link = Arc::new(api::LinkStatus {
        history: startup::History::new(&cfg.instruments),
        started_at: chrono::Utc::now().timestamp(),
        ..Default::default()
    });

    // 4.0 本地 HTTP/WS 接口（UI 和 Python 的唯一数据入口）
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel();
    let paper = paper::PaperService::new(
        cfg.okx_ws_public.clone(),
        cfg.ws_proxy.clone(),
        rest.clone(),
    );
    let mut api_task = {
        let state = api::AppState {
            pool: pool.clone(),
            live: live_tx.clone(),
            link: link.clone(),
            hub: Arc::clone(&hub),
            paper: paper.clone(),
        };
        let listener = tokio::net::TcpListener::bind(&cfg.api_bind).await?;
        tokio::spawn(api::serve(listener, state, async {
            let _ = shutdown_rx.await;
        }))
    };

    // HTTP 已可读取本地数据。新库先写产品表，避免实时 K 线违反外键约束。
    background.spawn(startup::synchronize(
        cfg.clone(),
        pool.clone(),
        rest.clone(),
        hub.clone(),
        link.clone(),
        sub_tx,
    ));
    for inst in &cfg.instruments {
        background.spawn(startup::maintain(
            inst.clone(),
            rest.clone(),
            pool.clone(),
            hub.clone(),
            link.clone(),
        ));
    }

    let business_url = cfg.okx_ws_business.clone();
    let ws_proxy = cfg.ws_proxy.clone();
    info!(enabled = ws_proxy.is_some(), "WS 代理配置");
    let tx_business = tx.clone();
    let proxy_business = ws_proxy.clone();
    producers.spawn(async move {
        server_core::okx::ws::run_dynamic(
            business_url,
            proxy_business,
            Vec::new(),
            Some(sub_rx),
            tx_business,
        )
        .await;
    });

    // BBO 属于公共频道，要单独一条连接
    if cfg.subscribe_bbo {
        let bbo_subs: Vec<Sub> = cfg
            .instruments
            .iter()
            .map(|i| Sub::bbo(i.clone()))
            .collect();
        info!(count = bbo_subs.len(), url = %cfg.okx_ws_public, "订阅 BBO");
        let public_url = cfg.okx_ws_public.clone();
        // 公共盘口连接的状态不能覆盖 K 线通道的连接状态。
        let (tx_public, mut rx_public) = mpsc::channel(256);
        producers.spawn(async move { while rx_public.recv().await.is_some() {} });
        producers.spawn(async move {
            server_core::okx::ws::run(public_url, ws_proxy, bbo_subs, tx_public).await;
        });
    }

    let writer = live::Writer::new(pool.clone(), &cfg, live_tx, link.clone());
    let mut writer_task = tokio::spawn(async move { writer.run(rx).await });

    info!("采集运行中，Ctrl-C 退出");

    let mut writer_finished = None;
    let mut api_finished = false;
    let cause = tokio::select! {
        signal = lifecycle::shutdown_signal() => {
            signal.map_err(anyhow::Error::from)
        }
        result = &mut writer_task => {
            writer_finished = Some(result);
            Err(anyhow::anyhow!("写入器意外退出"))
        }
        result = &mut api_task => {
            api_finished = true;
            Err(anyhow::anyhow!("HTTP 接口退出：{result:?}"))
        }
    };
    info!("停止接收请求，排空行情并等待最终落库");
    let _ = shutdown_tx.send(());
    let paper_task = tokio::spawn(async move { paper.shutdown_local().await });
    background.abort_all();
    while background.join_next().await.is_some() {}
    let drained = if let Some(result) = writer_finished {
        producers.abort_all();
        while producers.join_next().await.is_some() {}
        drop(tx);
        result
            .map_err(anyhow::Error::from)
            .and_then(|r| r.map_err(anyhow::Error::from))
    } else {
        lifecycle::drain(&mut producers, tx, &mut writer_task).await
    };
    if !api_finished {
        if tokio::time::timeout(std::time::Duration::from_secs(2), &mut api_task)
            .await
            .is_err()
        {
            api_task.abort();
            let _ = api_task.await;
        }
    }
    let _ = std::fs::remove_file(stop_file);
    let paper_result = tokio::time::timeout(std::time::Duration::from_secs(10), paper_task).await;
    drained?;
    paper_result.map_err(|_| anyhow::anyhow!("等待模拟账本落库超时"))???;
    cause?;
    info!("最终落库已确认，market-svc 已退出");
    Ok(())
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("btcq_server=info,server_core=info,sqlx=warn"));
    tracing_subscriber::registry()
        .with(filter)
        .with(tracing_subscriber::fmt::layer().with_target(false))
        .init();
}
