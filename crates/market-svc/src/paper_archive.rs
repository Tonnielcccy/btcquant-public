//! 本地模拟账本。撮合线程只发增量，写入线程同步日志后才推进确认序号。
use paper_trading::{ArchiveStatus, Engine, Fill, FundingSettlement, Order, Snapshot};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, BufRead, BufReader, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
};
use tokio::sync::{mpsc, watch};

#[derive(Default)]
struct Cursor {
    orders: usize,
    fills: usize,
    fundings: usize,
    pending: Vec<usize>,
}

#[derive(Serialize, Deserialize)]
struct Event {
    sequence: u64,
    state: Snapshot,
    orders: Vec<(usize, Order)>,
    fills: Vec<Fill>,
    fundings: Vec<FundingSettlement>,
}

impl Cursor {
    fn event(&mut self, sequence: u64, engine: &Engine, mut state: Snapshot) -> Event {
        state.book = None;
        state.orders.clear();
        state.fills.clear();
        state.fundings.clear();
        state.archive = None;
        // 终态订单不会再次改变，只需要核对上一次的挂单和新提交的订单。
        let orders: Vec<_> = self
            .pending
            .drain(..)
            .chain(self.orders..engine.orders.len())
            .map(|i| (i, engine.orders[i].clone()))
            .collect();
        self.pending.extend(
            orders
                .iter()
                .filter(|(_, o)| o.status == "pending")
                .map(|(i, _)| *i),
        );
        let fills = engine.fills[self.fills..].to_vec();
        let fundings = engine.funding_history()[self.fundings..].to_vec();
        self.orders = engine.orders.len();
        self.fills = engine.fills.len();
        self.fundings = engine.funding_history().len();
        Event {
            sequence,
            state,
            orders,
            fills,
            fundings,
        }
    }
}

// 内存按发生顺序保存，旧版 API 和 snapshot.json 按从新到旧展示。
#[derive(Default)]
struct Ledger {
    state: Option<Snapshot>,
    sequence: u64,
}
fn reverse(s: &mut Snapshot) {
    s.orders.reverse();
    s.fills.reverse();
    s.fundings.reverse();
}
impl Ledger {
    fn apply(&mut self, mut event: Event) -> io::Result<()> {
        let old = self.state.as_ref();
        let mut count = old.map_or(0, |s| s.orders.len());
        let fills = old.map_or(0, |s| s.fills.len());
        if event.sequence != self.sequence + 1
            || old.is_some_and(|s| s.id != event.state.id)
            || event.state.fill_count != (fills + event.fills.len()) as u64
            || !event.state.orders.is_empty()
            || !event.state.fills.is_empty()
            || !event.state.fundings.is_empty()
        {
            return Err(io::Error::other("模拟归档版本或成交数量不连续"));
        }
        for (index, order) in &event.orders {
            if *index == count {
                count += 1;
            } else if old.and_then(|s| s.orders.get(*index)).map(|o| &o.request)
                != Some(&order.request)
            {
                return Err(io::Error::other("模拟订单序号不连续"));
            }
        }
        if let Some(previous) = self.state.take() {
            event.state.orders = previous.orders;
            event.state.fills = previous.fills;
            event.state.fundings = previous.fundings;
        }
        for (index, order) in event.orders {
            if index == event.state.orders.len() {
                event.state.orders.push(order);
            } else {
                event.state.orders[index] = order;
            }
        }
        event.state.fills.extend(event.fills);
        event.state.fundings.extend(event.fundings);
        self.sequence = event.sequence;
        event.state.archive = Some(ArchiveStatus {
            processed: self.sequence,
            persisted: self.sequence,
            error: None,
        });
        self.state = Some(event.state);
        Ok(())
    }
}

fn write_event(
    folder: &Path,
    journal: &mut File,
    ledger: &mut Ledger,
    event: Event,
) -> io::Result<()> {
    let payload = serde_json::to_string(&event)?;
    ledger.apply(event)?;
    let checksum = format!("{:x}", Sha256::digest(payload.as_bytes()));
    let mut line = serde_json::to_vec(&(checksum, payload))?;
    line.push(b'\n');
    journal.write_all(&line)?;
    journal.sync_all()?;
    let state = ledger.state.as_ref().unwrap();
    if ledger.sequence == 1 || ledger.sequence % 32 == 0 || !state.running {
        let mut snapshot = state.clone();
        reverse(&mut snapshot);
        let mut value = serde_json::to_value(snapshot)?;
        value["journal_offset"] = journal.stream_position()?.into();
        let checksum = Sha256::digest(serde_json::to_vec(&value)?);
        value["checkpoint_sha256"] = format!("{checksum:x}").into();
        let temp = folder.join("snapshot.tmp");
        let mut file = File::create(&temp)?;
        file.write_all(&serde_json::to_vec(&value)?)?;
        file.sync_all()?;
        drop(file);
        fs::rename(temp, folder.join("snapshot.json"))?;
    }
    Ok(())
}

pub(super) struct Archive {
    tx: mpsc::Sender<Event>,
    progress: watch::Receiver<(u64, Option<String>)>,
    cursor: Cursor,
    sequence: u64,
}

impl Archive {
    pub(super) fn open(folder: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&folder)?;
        let mut log = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(folder.join("runtime.txt"))?;
        let mut journal = OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(folder.join("journal.jsonl"))?;
        let (tx, mut rx) = mpsc::channel::<Event>(64);
        let (ack, progress) = watch::channel((0u64, None));
        tokio::task::spawn_blocking(move || {
            let mut ledger = Ledger::default();
            while let Some(event) = rx.blocking_recv() {
                let seq = event.sequence;
                let persisted = ledger.sequence;
                if ledger.state.as_ref().map_or(true, |s| {
                    s.reason != event.state.reason || s.running != event.state.running
                }) {
                    let _ = writeln!(
                        log,
                        "{} [INFO] 会话 {} · {} · 交易所时间 {}",
                        chrono::Utc::now().to_rfc3339(),
                        event.state.id,
                        event.state.reason,
                        event.state.now_ms
                    );
                }
                if let Err(error) = write_event(&folder, &mut journal, &mut ledger, event) {
                    let message = format!("模拟归档写入失败，暂停成交：{error}");
                    let _ = writeln!(log, "{} [ERROR] {message}", chrono::Utc::now().to_rfc3339());
                    ack.send_replace((persisted, Some(message)));
                    return;
                }
                ack.send_replace((seq, None));
            }
        });
        Ok(Self {
            tx,
            progress,
            cursor: Cursor::default(),
            sequence: 0,
        })
    }
    pub(super) fn status(&self) -> ArchiveStatus {
        let (persisted, error) = self.progress.borrow().clone();
        ArchiveStatus {
            processed: self.sequence,
            persisted,
            error: error.or_else(|| self.tx.is_closed().then(|| "模拟归档任务已退出".into())),
        }
    }
    pub(super) async fn record(
        &mut self,
        engine: &Engine,
        state: Snapshot,
        wait: bool,
    ) -> Result<(), String> {
        // 队列繁忙时保留游标，下一次将从上个成功入队的位置继续。
        let slot = if wait {
            self.tx.reserve().await.map_err(|_| "模拟归档任务已退出")?
        } else {
            self.tx
                .try_reserve()
                .map_err(|_| "模拟归档积压，暂停成交")?
        };
        self.sequence += 1;
        slot.send(self.cursor.event(self.sequence, engine, state));
        if wait {
            loop {
                let status = self.status();
                if let Some(error) = status.error {
                    return Err(error);
                }
                if status.persisted >= self.sequence {
                    break;
                }
                self.progress
                    .changed()
                    .await
                    .map_err(|_| "未收到模拟归档确认")?;
            }
        }
        Ok(())
    }
}

fn decode(line: &[u8]) -> io::Result<Event> {
    if !line.ends_with(b"\n") {
        return Err(io::Error::other("模拟事件未写完"));
    }
    let (checksum, payload): (String, String) = serde_json::from_slice(line)?;
    if checksum != format!("{:x}", Sha256::digest(payload.as_bytes())) {
        return Err(io::Error::other("模拟事件校验失败"));
    }
    Ok(serde_json::from_str(&payload)?)
}

fn checkpoint(bytes: &[u8]) -> Option<(Snapshot, u64)> {
    let mut value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let offset = value["journal_offset"].as_u64().unwrap_or(0);
    if value.get("archive").is_some() {
        let expected = value.as_object_mut()?.remove("checkpoint_sha256")?;
        let actual = Sha256::digest(serde_json::to_vec(&value).ok()?);
        if expected.as_str()? != format!("{actual:x}") {
            return None;
        }
    }
    Some((paper_trading::parse_snapshot(value).ok()?, offset))
}

pub(super) fn recover(folder: &Path) -> Option<Snapshot> {
    let mut ledger = Ledger::default();
    let file = File::open(folder.join("journal.jsonl"));
    let mut reader = file.map(BufReader::new);
    if let Some((mut state, offset)) = fs::read(folder.join("snapshot.json"))
        .ok()
        .and_then(|bytes| checkpoint(&bytes))
    {
        ledger.sequence = state.archive.as_ref().map_or(0, |a| a.persisted);
        if ledger.sequence == 0 {
            return Some(state);
        }
        reverse(&mut state);
        ledger.state = Some(state);
        if let Ok(r) = &mut reader {
            if r.get_ref()
                .metadata()
                .is_ok_and(|m| offset > 0 && offset <= m.len())
            {
                if r.seek(SeekFrom::Start(offset)).is_err() {
                    reader = Err(io::Error::other("日志偏移错误"));
                }
            } else {
                reader = Err(io::Error::other("日志长度异常"));
            }
        }
    }
    let mut line = Vec::new();
    let error = match reader {
        Err(e) => Some(e),
        Ok(mut reader) => loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) => break None,
                Ok(_) => {
                    if let Err(e) = decode(&line).and_then(|event| ledger.apply(event)) {
                        break Some(e);
                    }
                }
                Err(e) => break Some(e),
            }
        },
    };
    let mut state = ledger.state?;
    reverse(&mut state);
    if let Some(error) = error {
        state.recovery_warning = Some(format!(
            "模拟日志不完整，仅恢复到序号 {}，请核对：{error}",
            ledger.sequence
        ));
    }
    Some(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use paper_trading::{Book, Config, Decimal as D, Level, OrderRequest, Product, Side};

    fn setup() -> (PathBuf, Engine) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "btcq-journal-{}-{}-{}",
            std::process::id(),
            chrono::Utc::now().timestamp_nanos_opt().unwrap(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let mut engine = Engine::new(
            "local-test".into(),
            Config::default(),
            Product {
                inst: "BTC-USDT".into(),
                swap: false,
                maintenance_rate: D::ZERO,
                max_position_usdt: 1000000.into(),
                max_leverage: D::ONE,
            },
        )
        .unwrap();
        engine.on_book(Book {
            exchange_ms: 1000,
            received_ms: 1000,
            received_tick: 0,
            sequence: 1,
            bids: vec![Level {
                price: 99.into(),
                size: 1000.into(),
            }],
            asks: vec![Level {
                price: 100.into(),
                size: 1000.into(),
            }],
        });
        (root, engine)
    }
    #[tokio::test]
    async fn journal_replays_fills_and_order_updates_and_stops_at_a_torn_tail() {
        let (path, mut e) = setup();
        let mut a = Archive::open(path.clone()).unwrap();
        a.record(&e, e.snapshot(1000, 0), true).await.unwrap();
        let req = OrderRequest {
            client_order_id: "entry".into(),
            side: Side::Buy,
            size: 100.into(),
            limit: None,
            reduce_only: false,
            signal_ms: None,
            close_all: false,
        };
        e.submit(req, 1000, 0).unwrap();
        a.record(&e, e.snapshot(1000, 0), false).await.unwrap();
        assert!(e.due(1100, 100));
        assert_eq!(e.fills.len(), 1);
        a.record(&e, e.snapshot(1100, 100), true).await.unwrap();
        assert_eq!(a.status().persisted, 3);
        let recovered = recover(&path).unwrap();
        assert_eq!(recovered.fills[0].sequence, 1);
        assert_eq!(recovered.orders.len(), 1);
        assert_eq!(recovered.orders[0].status, e.orders[0].status);
        assert_eq!(recovered.cash, e.cash);
        assert_eq!(recovered.archive.unwrap().persisted, 3);
        let mut corrupted: serde_json::Value =
            serde_json::from_slice(&fs::read(path.join("snapshot.json")).unwrap()).unwrap();
        corrupted["cash"] = "42".into();
        assert!(checkpoint(&serde_json::to_vec(&corrupted).unwrap()).is_none());
        fs::write(path.join("snapshot.json"), b"broken").unwrap();
        let mut log = OpenOptions::new()
            .append(true)
            .open(path.join("journal.jsonl"))
            .unwrap();
        log.write_all(b"[\"partial").unwrap();
        drop(log);
        let complete = recover(&path).unwrap();
        assert_eq!(complete.fills.len(), 1);
        assert_eq!(complete.cash, e.cash);
        assert!(complete.recovery_warning.unwrap().contains("序号 3"));
        drop(a);
        fs::remove_dir_all(path).unwrap();
    }
    #[tokio::test]
    async fn failed_checkpoint_is_not_acknowledged() {
        let (path, mut e) = setup();
        let mut a = Archive::open(path.clone()).unwrap();
        a.record(&e, e.snapshot(1000, 0), true).await.unwrap();
        fs::create_dir(path.join("snapshot.tmp")).unwrap();
        e.stop();
        assert!(a.record(&e, e.snapshot(1050, 50), true).await.is_err());
        assert_eq!(a.status().persisted, 1);
        assert!(a.status().error.is_some());
        assert!(!recover(&path).unwrap().running);
        drop(a);
        fs::remove_dir_all(path).unwrap();
    }
}
