//! 模拟目录、脚本配置预览及开平仓明细。
use crate::strategy_files::Choice;
use paper_trading::{Side, Snapshot};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::time::Duration;
type D = paper_trading::Decimal;

#[derive(Clone, Debug)]
pub struct Record {
    pub folder: PathBuf,
    pub session: String,
    pub origin: PathBuf,
    pub settings: Value,
    pub state: Value,
}
pub fn load_records() -> Vec<Record> {
    let Ok(items) = std::fs::read_dir(crate::data::simulations()) else {
        return vec![];
    };
    items
        .flatten()
        .filter_map(|item| {
            let folder = item.path();
            let mut settings = read(&folder.join("simulation-config.json"))?;
            if settings["strategy_parameters"].is_null() {
                if let Some(parameters) = read(&folder.join("parameter-settings.json")) {
                    if parameters["script_config"] == settings["script_config"] {
                        settings["strategy_parameters"] = parameters["strategy_parameters"].clone();
                        settings["parameter_labels"] = parameters["parameter_labels"].clone();
                        settings["parameter_schema"] = parameters["parameter_schema"].clone();
                    }
                }
            }
            let session = settings["session"].as_str()?.to_owned();
            let run = read(&folder.join("run.json")).unwrap_or(Value::Null);
            let origin = run["origin"]
                .as_str()
                .map(PathBuf::from)
                .unwrap_or_default();
            let state = read(&folder.join("strategy-state.json")).unwrap_or(Value::Null);
            Some(Record {
                folder,
                session,
                origin,
                settings,
                state,
            })
        })
        .collect()
}
fn read(path: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}
pub fn same_path(a: &Path, b: &Path) -> bool {
    crate::data::user_path(a).to_string_lossy().to_lowercase()
        == crate::data::user_path(b).to_string_lossy().to_lowercase()
}
pub fn source_id(choice: &Choice) -> String {
    crate::data::user_path(&choice.folder)
        .to_string_lossy()
        .into_owned()
}
pub async fn preview(choice: Choice) -> Result<Value, String> {
    let folder = crate::data::root()
        .join("cache/previews")
        .join(choice.folder.file_name().ok_or("策略目录无效")?);
    std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
    let output = folder.join("settings.json");
    let mut cmd = tokio::process::Command::new(crate::python_path().ok_or("未安装内置 Python")?);
    cmd.args(["-m", "btcquant.inspect_script"])
        .arg(choice.path())
        .arg(&output)
        .env(
            "PYTHONPATH",
            crate::workspace_root()
                .ok_or("无法定位程序")?
                .join("python"),
        )
        .env("PYTHONUTF8", "1")
        .env("BTCQ_DATA_DIR", crate::data::root())
        .env("BTCQUANT_API", crate::base())
        .current_dir(&choice.folder)
        .kill_on_drop(true);
    #[cfg(windows)]
    cmd.creation_flags(0x08000000);
    let result = tokio::time::timeout(Duration::from_secs(20), cmd.output())
        .await
        .map_err(|_| "读取脚本运行设置超时")?
        .map_err(|e| e.to_string())?;
    std::fs::write(folder.join("inspect.log"), &result.stderr).map_err(|e| e.to_string())?;
    if !result.status.success() {
        return Err(format!(
            "无法读取脚本设置，请查看 {}",
            folder.join("inspect.log").display()
        ));
    }
    read(&output).ok_or_else(|| "脚本未提供完整回测运行入口".into())
}
#[derive(Clone, Debug)]
pub struct Trade {
    pub submitted: i64,
    pub filled: i64,
    pub direction: &'static str,
    pub price: D,
    pub amount: D,
    pub fee: D,
}
pub fn trades(s: &Snapshot) -> Vec<Trade> {
    let mut fills = s.fills.clone();
    fills.sort_by_key(|f| f.timestamp_ms);
    // 用金额/成交价的比率重建窗口起点，仅用于区分开平仓，不作为账本单位。
    let current_ratio = if s.average_entry > D::ZERO {
        s.position_cost_usdt / s.average_entry
    } else {
        D::ZERO
    };
    let mut ratio = current_ratio
        - fills
            .iter()
            .map(|f| f.size / f.price * if f.side == Side::Buy { D::ONE } else { -D::ONE })
            .sum::<D>();
    let mut rows = vec![];
    for f in fills {
        let sign = if f.side == Side::Buy { D::ONE } else { -D::ONE };
        let mut closing = if ratio * sign < D::ZERO {
            (ratio.abs() * f.price).min(f.size)
        } else {
            D::ZERO
        };
        if closing < D::new(1, 18) && f.size > D::new(1, 18) {
            closing = D::ZERO;
        }
        if f.size - closing < D::new(1, 18) && closing > D::ZERO {
            closing = f.size;
        }
        let submitted = s
            .orders
            .iter()
            .find(|o| o.request.client_order_id == f.order_id)
            .map(|o| o.submitted_ms)
            .unwrap_or(f.timestamp_ms);
        if closing > D::ZERO {
            rows.push(Trade {
                submitted,
                filled: f.timestamp_ms,
                direction: if ratio > D::ZERO { "平多" } else { "平空" },
                price: f.price,
                amount: closing,
                fee: f.fee * closing / f.size,
            });
        }
        let opening = f.size - closing;
        if opening > D::ZERO {
            rows.push(Trade {
                submitted,
                filled: f.timestamp_ms,
                direction: if sign > D::ZERO { "开多" } else { "开空" },
                price: f.price,
                amount: opening,
                fee: f.fee * opening / f.size,
            });
        }
        ratio += sign * f.size / f.price;
    }
    rows.reverse();
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use paper_trading::{Book, Config, Engine, Level, OrderRequest, Product};
    #[test]
    fn ledger_splits_a_reversal_into_close_and_open_usdt_rows() {
        fn d(v: &str) -> D {
            v.parse().unwrap()
        }
        let mut e = Engine::new(
            "test".into(),
            Config {
                latency_ms: 0,
                fee_bps: D::ZERO,
                include_funding: false,
                ..Config::default()
            },
            Product {
                inst: "BTC-USDT".into(),
                swap: true,
                maintenance_rate: d("0.005"),
                max_position_usdt: d("1000000"),
                max_leverage: d("100"),
            },
        )
        .unwrap();
        fn book(n: i64, bid: &str, ask: &str) -> Book {
            Book {
                exchange_ms: 1000 + n,
                received_ms: 1000 + n,
                received_tick: 0,
                sequence: n,
                bids: vec![Level {
                    price: bid.parse().unwrap(),
                    size: D::from(1000),
                }],
                asks: vec![Level {
                    price: ask.parse().unwrap(),
                    size: D::from(1000),
                }],
            }
        }
        fn order(id: &str, side: Side, amount: &str) -> OrderRequest {
            OrderRequest {
                client_order_id: id.into(),
                side,
                size: amount.parse().unwrap(),
                limit: None,
                reduce_only: false,
                signal_ms: None,
                close_all: false,
            }
        }
        e.on_book(book(1, "99", "100"));
        e.on_mark(1001, d("100"));
        e.submit(order("a", Side::Buy, "100"), 1010, 0).unwrap();
        e.due(1010, 0);
        e.on_book(book(2, "110", "111"));
        e.on_mark(1020, d("110"));
        e.submit(order("b", Side::Sell, "160"), 1030, 0).unwrap();
        e.due(1030, 0);
        let rows = trades(&e.snapshot(1040, 0));
        assert!(rows
            .iter()
            .any(|r| r.direction == "平多" && (r.amount - d("110")).abs() < d("0.0000000001")));
        assert!(rows
            .iter()
            .any(|r| r.direction == "开空" && (r.amount - d("50")).abs() < d("0.0000000001")));
    }
}
