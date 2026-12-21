use std::str::FromStr;

use chrono::{DateTime, TimeZone, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::error::{AppError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InstType {
    Spot,
    Swap,
}

impl InstType {
    pub fn as_okx(self) -> &'static str {
        match self {
            Self::Spot => "SPOT",
            Self::Swap => "SWAP",
        }
    }

    pub fn from_okx(s: &str) -> Option<Self> {
        match s {
            "SPOT" => Some(Self::Spot),
            "SWAP" => Some(Self::Swap),
            _ => None,
        }
    }

    pub fn from_inst_id(inst_id: &str) -> Self {
        if inst_id.ends_with("-SWAP") {
            Self::Swap
        } else {
            Self::Spot
        }
    }
}

/// 产品属性。**全部来自 `/api/v5/public/instruments`，禁止写死。**
#[derive(Debug, Clone)]
pub struct Instrument {
    pub inst_id: String,
    pub inst_type: InstType,
    pub base_ccy: String,
    pub quote_ccy: String,
    pub settle_ccy: Option<String>,
    /// 合约面值（1 张 = 多少个 base）。SPOT 为 None。
    pub ct_val: Option<Decimal>,
    pub lot_sz: Decimal,
    pub min_sz: Decimal,
    pub tick_sz: Decimal,
    pub max_lever: Option<Decimal>,
    pub ct_type: Option<String>,
    pub trade_status: String,
    pub listed_at: Option<DateTime<Utc>>,
    pub raw: serde_json::Value,
}

/// 一根 K 线。`ts` 是**开盘时间**（UTC）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candle {
    pub inst_id: String,
    pub ts: DateTime<Utc>,
    pub open: Decimal,
    pub high: Decimal,
    pub low: Decimal,
    pub close: Decimal,
    /// 成交量。SWAP 单位是「张」，SPOT 是 base 币。
    pub vol: Decimal,
    pub vol_ccy: Option<Decimal>,
    pub vol_quote: Option<Decimal>,
    pub is_closed: bool,
    pub source: CandleSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CandleSource {
    Ws,
    Rest,
    RestRepair,
    /// 按用户指定区间获取，不扩展持续采集的自动修复范围。
    Download,
}

impl CandleSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ws => "ws",
            Self::Rest => "rest",
            Self::RestRepair => "rest_repair",
            Self::Download => "download",
        }
    }
}

/// 买一卖一快照。
#[derive(Debug, Clone)]
pub struct Bbo {
    pub inst_id: String,
    pub ts: DateTime<Utc>,
    pub bid: Decimal,
    pub bid_sz: Decimal,
    pub ask: Decimal,
    pub ask_sz: Decimal,
}

// ---------------------------------------------------------------------------
// 解析辅助：OKX 所有数值都是字符串，空串表示"无此字段"
// ---------------------------------------------------------------------------

/// 一次资金费率结算记录。
///
/// `funding_ts` 是**结算时刻**（UTC）。间隔不一定是 8 小时——OKX 会调整，
/// 所以必须按数据来，不能写死 `00/08/16`。
#[derive(Debug, Clone)]
pub struct FundingRecord {
    pub inst_id: String,
    pub funding_ts: DateTime<Utc>,
    pub funding_rate: Decimal,
    pub realized_rate: Option<Decimal>,
}

/// 保证金阶梯的一档。`min_sz..max_sz` 是**张数**区间。
#[derive(Debug, Clone)]
pub struct PositionTierRow {
    pub tier: i32,
    pub min_sz: Decimal,
    pub max_sz: Option<Decimal>,
    pub mmr: Decimal,
    pub imr: Decimal,
    pub max_lever: Option<Decimal>,
}

/// 持仓量快照。永续才有；`oi` 是张数，`oi_ccy` 是折算成币的数量。
///
/// 两个都存，是因为它们回答不同问题：`oi` 用于和 `ctVal` 相乘算名义价值，
/// `oi_ccy` 用于和成交量（也是币）直接对比，看"持仓/成交"比例。
#[derive(Debug, Clone, PartialEq)]
pub struct OpenInterestRow {
    pub inst_id: String,
    pub ts: DateTime<Utc>,
    pub oi: Decimal,
    pub oi_ccy: Decimal,
}

pub fn opt_dec(field: &'static str, s: Option<&str>) -> Result<Option<Decimal>> {
    match s {
        None => Ok(None),
        Some(v) if v.is_empty() => Ok(None),
        Some(v) => Decimal::from_str(v)
            .map(Some)
            .map_err(|_| AppError::number(field, v)),
    }
}

pub fn dec(field: &'static str, s: &str) -> Result<Decimal> {
    Decimal::from_str(s).map_err(|_| AppError::number(field, s))
}

pub fn opt_i64(field: &'static str, s: Option<&str>) -> Result<Option<i64>> {
    match s {
        None => Ok(None),
        Some(v) if v.is_empty() => Ok(None),
        Some(v) => v
            .parse::<i64>()
            .map(Some)
            .map_err(|_| AppError::number(field, v)),
    }
}

/// OKX 的毫秒时间戳字符串 → UTC DateTime。
pub fn ms_to_dt(field: &'static str, ms: i64) -> Result<DateTime<Utc>> {
    Utc.timestamp_millis_opt(ms)
        .single()
        .ok_or_else(|| AppError::number(field, &ms.to_string()))
}

/// OKX K 线行 → `Candle`。
///
/// REST 与 WS 的字段顺序一致：
/// `[ts, o, h, l, c, vol, volCcy, volCcyQuote, confirm]`
/// （老接口可能只有 8 段，此时 confirm 缺失，按未收盘处理）
pub fn parse_candle_row(
    inst_id: &str,
    row: &[String],
    source: CandleSource,
) -> Result<Candle> {
    if row.len() < 8 {
        return Err(AppError::Config(format!(
            "K 线行字段不足：期望 >=8，实际 {}（inst={inst_id}）",
            row.len()
        )));
    }
    let ts_ms = opt_i64("ts", Some(row[0].as_str()))?
        .ok_or_else(|| AppError::number("ts", &row[0]))?;

    Ok(Candle {
        inst_id: inst_id.to_string(),
        ts: ms_to_dt("ts", ts_ms)?,
        open: dec("open", &row[1])?,
        high: dec("high", &row[2])?,
        low: dec("low", &row[3])?,
        close: dec("close", &row[4])?,
        vol: dec("vol", &row[5])?,
        vol_ccy: opt_dec("volCcy", row.get(6).map(String::as_str))?,
        vol_quote: opt_dec("volCcyQuote", row.get(7).map(String::as_str))?,
        // confirm: "1" = 已完结；缺失/其他 = 未完结
        is_closed: row.get(8).map(|s| s == "1").unwrap_or(false),
        source,
    })
}

/// 从 OKX instrument JSON 解析产品。
pub fn parse_instrument(v: &serde_json::Value) -> Result<Option<Instrument>> {
    let inst_id = v["instId"].as_str().unwrap_or_default().to_string();
    if inst_id.is_empty() {
        return Ok(None);
    }
    let inst_type = match InstType::from_okx(v["instType"].as_str().unwrap_or_default()) {
        Some(t) => t,
        None => return Ok(None), // FUTURES/OPTION 第一版不支持
    };

    let s = |k: &str| v[k].as_str();

    // 预热/未上线产品（preopen）的 lotSz/tickSz/minSz 全是空串，直接跳过。
    // 这类产品每次同步都会有一堆，不筛掉会刷屏，也会让 NOT NULL 列插入失败。
    if s("lotSz").unwrap_or("").is_empty() || s("tickSz").unwrap_or("").is_empty() {
        return Ok(None);
    }

    Ok(Some(Instrument {
        inst_id,
        inst_type,
        base_ccy: s("baseCcy").unwrap_or_default().to_string(),
        quote_ccy: s("quoteCcy").unwrap_or_default().to_string(),
        settle_ccy: s("settleCcy").map(str::to_string),
        ct_val: opt_dec("ctVal", s("ctVal"))?,
        lot_sz: dec("lotSz", s("lotSz").unwrap_or("0"))?,
        min_sz: dec("minSz", s("minSz").unwrap_or("0"))?,
        tick_sz: dec("tickSz", s("tickSz").unwrap_or("0"))?,
        max_lever: opt_dec("lever", s("lever"))?,
        ct_type: s("ctType").map(str::to_string),
        trade_status: s("state").unwrap_or("unknown").to_string(),
        listed_at: match opt_i64("listTime", s("listTime"))? {
            Some(ms) => Some(ms_to_dt("listTime", ms)?),
            None => None,
        },
        raw: v.clone(),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_closed_candle() {
        let row: Vec<String> = [
            "1762732800000", "68000.1", "68123.5", "67950.0", "68100.0",
            "12.34", "840000.0", "840000.0", "1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let c = parse_candle_row("BTC-USDT-SWAP", &row, CandleSource::Rest).unwrap();
        assert!(c.is_closed);
        assert_eq!(c.close, dec("close", "68100.0").unwrap());
        assert_eq!(c.ts.timestamp(), 1762732800);
    }

    #[test]
    fn unclosed_when_confirm_missing() {
        let row: Vec<String> = [
            "1762732800000", "1", "2", "0.5", "1.5", "1", "1", "1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        assert!(!parse_candle_row("BTC-USDT", &row, CandleSource::Ws).unwrap().is_closed);
    }

    #[test]
    fn decimal_not_float() {
        // 0.1 + 0.2 在 Decimal 下精确等于 0.3
        let a = dec("a", "0.1").unwrap();
        let b = dec("b", "0.2").unwrap();
        assert_eq!(a + b, dec("c", "0.3").unwrap());
    }
}
