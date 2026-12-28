//! OKX REST 客户端（公共接口）
//!
//! 限频按 endpoint 分开（见 `ratelimit`）：K 线、元数据各用一个窗口。

use std::time::{Duration, Instant};

use chrono::Utc;
use reqwest::Client;
use rust_decimal::Decimal;
use serde_json::Value;
use tracing::{debug, warn};

use crate::error::{AppError, Result};
use crate::ratelimit::RateLimiter;
use crate::types::{
    dec, ms_to_dt, opt_dec, opt_i64, parse_candle_row, parse_instrument, Candle, CandleSource,
    FundingRecord, InstType, Instrument, OpenInterestRow, PositionTierRow,
};

pub struct OkxRest {
    http: Client,
    clock_http: Client,
    clock: RateLimiter,
    base: String,
    clock_base: String,
    /// `/market/candles`（近 1440 根）：40 次/2s
    candles: RateLimiter,
    /// `/market/history-candles`：20 次/2s
    history: RateLimiter,
    /// `/public/instruments` 等元数据：10 次/2s
    meta: RateLimiter,
}

/// Timing bounds cover the HTTP exchange, excluding local quota queueing.
pub struct SystemTimeSample {
    pub server_ms: i64,
    pub sent: Instant,
    pub received: Instant,
}

impl OkxRest {
    pub async fn system_time(&self) -> Result<i64> {
        Ok(self.system_time_sample().await?.server_ms)
    }
    pub async fn system_time_sample(&self) -> Result<SystemTimeSample> {
        self.clock.acquire().await;
        let sent = Instant::now();
        // A unique query avoids an intermediary serving a cached clock response.
        let rows = self
            .get_with_client(
                &self.clock_http,
                &self.clock_base,
                "/api/v5/public/time",
                &[("_", Utc::now().timestamp_millis().to_string())],
            )
            .await?;
        let received = Instant::now();
        let server_ms = rows
            .first()
            .and_then(|r| r["ts"].as_str())
            .and_then(|s| s.parse().ok())
            .ok_or_else(|| AppError::Config("OKX system time response has no timestamp".into()))?;
        Ok(SystemTimeSample {
            server_ms,
            sent,
            received,
        })
    }
    /// Historical mark OHLC has six fields, never trade volume. Keep it separate.
    pub async fn history_mark_candles(&self, inst: &str, after: i64) -> Result<Vec<Candle>> {
        let rows = self
            .get(
                "/api/v5/market/history-mark-price-candles",
                &[
                    ("instId", inst.into()),
                    ("bar", "1m".into()),
                    ("after", after.to_string()),
                    ("limit", "100".into()),
                ],
                &self.history,
            )
            .await?;
        let mut out = Vec::new();
        for row in rows {
            let a = row
                .as_array()
                .ok_or_else(|| AppError::Config("invalid mark candle".into()))?;
            if a.len() != 6 {
                return Err(AppError::Config("mark candle needs six fields".into()));
            }
            let field = |i: usize| a[i].as_str().unwrap_or("");
            let ms = field(0)
                .parse::<i64>()
                .map_err(|_| AppError::number("mark.ts", field(0)))?;
            let c = Candle {
                inst_id: inst.into(),
                ts: ms_to_dt("mark.ts", ms)?,
                open: dec("mark.o", field(1))?,
                high: dec("mark.h", field(2))?,
                low: dec("mark.l", field(3))?,
                close: dec("mark.c", field(4))?,
                vol: Decimal::ZERO,
                vol_ccy: None,
                vol_quote: None,
                is_closed: field(5) == "1",
                source: CandleSource::RestRepair,
            };
            if ms % 60000 != 0
                || c.low <= Decimal::ZERO
                || c.high < c.open.max(c.close)
                || c.low > c.open.min(c.close)
                || !["0", "1"].contains(&field(5))
            {
                return Err(AppError::Config(
                    "invalid mark OHLC/confirm/timestamp".into(),
                ));
            }
            out.push(c);
        }
        out.sort_by_key(|c| c.ts);
        Ok(out)
    }
    pub fn new(base: impl Into<String>) -> Result<Self> {
        let base = base.into().trim_end_matches('/').to_string();
        let http = Client::builder()
            .user_agent(concat!("btcquant/", env!("CARGO_PKG_VERSION")))
            .timeout(Duration::from_secs(15))
            .build()?;
        let clock_http = Client::builder()
            .user_agent(concat!("btcquant/", env!("CARGO_PKG_VERSION")))
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(3))
            .build()?;
        Ok(Self {
            http,
            clock_http,
            clock: RateLimiter::new(8, Duration::from_secs(2)),
            clock_base: base.clone(),
            base,
            candles: RateLimiter::new(30, Duration::from_secs(2)),
            history: RateLimiter::new(15, Duration::from_secs(2)),
            meta: RateLimiter::new(8, Duration::from_secs(2)),
        })
    }

    /// Route public UTC sampling independently from market data and product rules.
    pub fn with_clock_base(mut self, base: impl Into<String>) -> Result<Self> {
        let base = base.into().trim_end_matches('/').to_string();
        let parsed = url::Url::parse(&base)?;
        if !matches!(parsed.scheme(), "http" | "https")
            || parsed.host_str().is_none()
            || !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
            || parsed.path() != "/"
        {
            return Err(AppError::Config(
                "公共校时地址须为 HTTP(S) 服务器根地址".into(),
            ));
        }
        self.clock_base = base;
        Ok(self)
    }

    async fn get(
        &self,
        path: &str,
        query: &[(&str, String)],
        limiter: &RateLimiter,
    ) -> Result<Vec<Value>> {
        limiter.acquire().await;
        self.get_with_client(&self.http, &self.base, path, query)
            .await
    }

    async fn get_with_client(
        &self,
        client: &Client,
        base: &str,
        path: &str,
        query: &[(&str, String)],
    ) -> Result<Vec<Value>> {
        let url = format!("{base}{path}");
        let resp = client.get(&url).query(query).send().await?;
        let status = resp.status();
        let text = resp.text().await?;

        debug!(
            path,
            status = status.as_u16(),
            body_len = text.len(),
            "okx rest"
        );

        let v: Value = serde_json::from_str(&text).map_err(|e| {
            AppError::Config(format!(
                "OKX 返回非 JSON（{path}, HTTP {status}）: {e}; 前 200 字节: {}",
                text.chars().take(200).collect::<String>()
            ))
        })?;

        if !status.is_success() {
            return Err(AppError::Okx {
                code: format!("HTTP {}", status.as_u16()),
                msg: v["msg"]
                    .as_str()
                    .unwrap_or(&text)
                    .chars()
                    .take(200)
                    .collect(),
            });
        }

        let code = v["code"].as_str().unwrap_or("?");
        if code != "0" {
            return Err(AppError::Okx {
                code: code.to_string(),
                msg: v["msg"].as_str().unwrap_or("").to_string(),
            });
        }

        Ok(v["data"].as_array().cloned().unwrap_or_default())
    }

    /// 同步产品属性。**必须动态取**：`ctVal`/`lotSz`/`tickSz` 都会被交易所调整。
    pub async fn instruments(&self, inst_type: InstType) -> Result<Vec<Instrument>> {
        let data = self
            .get(
                "/api/v5/public/instruments",
                &[("instType", inst_type.as_okx().to_string())],
                &self.meta,
            )
            .await?;

        let mut out = Vec::with_capacity(data.len());
        for v in &data {
            match parse_instrument(v) {
                Ok(Some(i)) => out.push(i),
                Ok(None) => {}
                Err(e) => warn!(
                    inst = v["instId"].as_str().unwrap_or("?"),
                    err = %e,
                    "跳过无法解析的产品"
                ),
            }
        }
        Ok(out)
    }

    /// 24 小时行情快照。
    ///
    /// 为什么要有它：数据库里的 24h 统计只能覆盖"本服务采过的部分"。
    /// 用户临时切到一个没采集过的标的时，表格里全是空——而交易所本来就有
    /// 现成的 24h 开高低收和成交量，一次请求就能填满。
    pub async fn ticker(&self, inst_id: &str) -> Result<Option<TickerRow>> {
        let data = self
            .get(
                "/api/v5/market/ticker",
                &[("instId", inst_id.to_string())],
                &self.meta,
            )
            .await?;
        let Some(v) = data.first() else {
            return Ok(None);
        };
        let Some(ts_ms) = opt_i64("ts", v["ts"].as_str())? else {
            return Ok(None);
        };

        Ok(Some(TickerRow {
            inst_id: v["instId"].as_str().unwrap_or(inst_id).to_string(),
            last: dec("last", v["last"].as_str().unwrap_or("0"))?,
            open_24h: dec("open24h", v["open24h"].as_str().unwrap_or("0"))?,
            high_24h: dec("high24h", v["high24h"].as_str().unwrap_or("0"))?,
            low_24h: dec("low24h", v["low24h"].as_str().unwrap_or("0"))?,
            vol_24h: dec("vol24h", v["vol24h"].as_str().unwrap_or("0"))?,
            vol_ccy_24h: dec("volCcy24h", v["volCcy24h"].as_str().unwrap_or("0"))?,
            ts: ms_to_dt("ts", ts_ms)?,
        }))
    }

    /// 最近 K 线（最多 300 根），返回**按时间升序**。
    pub async fn candles(&self, inst_id: &str, bar: &str, limit: u32) -> Result<Vec<Candle>> {
        let data = self
            .get(
                "/api/v5/market/candles",
                &[
                    ("instId", inst_id.to_string()),
                    ("bar", bar.to_string()),
                    ("limit", limit.to_string()),
                ],
                &self.candles,
            )
            .await?;
        self.collect_candles(inst_id, &data, CandleSource::Rest)
    }

    /// 历史 K 线（最多 100 根/次）。
    ///
    /// `after` 表示"只要比这个时间戳**更早**的数据"，用于向前翻页。
    pub async fn history_candles(
        &self,
        inst_id: &str,
        bar: &str,
        after_ms: Option<i64>,
        limit: u32,
    ) -> Result<Vec<Candle>> {
        let mut query: Vec<(&str, String)> = vec![
            ("instId", inst_id.to_string()),
            ("bar", bar.to_string()),
            ("limit", limit.to_string()),
        ];
        if let Some(a) = after_ms {
            query.push(("after", a.to_string()));
        }
        let data = self
            .get("/api/v5/market/history-candles", &query, &self.history)
            .await?;
        self.collect_candles(inst_id, &data, CandleSource::RestRepair)
    }

    /// 资金费率历史（最多 100 条/次）。`after` 同上，向前翻页。
    ///
    /// 注意：**间隔不一定是 8 小时**，OKX 调整过，所以只能按返回的
    /// `fundingTime` 来，绝不能按 `00/08/16` 推算。
    pub async fn funding_rate_history(
        &self,
        inst_id: &str,
        after_ms: Option<i64>,
        limit: u32,
    ) -> Result<Vec<FundingRecord>> {
        let mut query: Vec<(&str, String)> = vec![
            ("instId", inst_id.to_string()),
            ("limit", limit.min(100).to_string()),
        ];
        if let Some(a) = after_ms {
            query.push(("after", a.to_string()));
        }
        let data = self
            .get("/api/v5/public/funding-rate-history", &query, &self.history)
            .await?;

        let mut out = Vec::with_capacity(data.len());
        for v in &data {
            let ft = opt_i64("fundingTime", v["fundingTime"].as_str())?
                .ok_or_else(|| AppError::Config("资金费率记录缺少结算时间".into()))?;
            if v["instId"].as_str().is_some_and(|id| id != inst_id) {
                return Err(AppError::Config("资金费率记录与请求品种不符".into()));
            }
            out.push(FundingRecord {
                inst_id: inst_id.to_string(),
                funding_ts: ms_to_dt("fundingTime", ft)?,
                funding_rate: dec(
                    "fundingRate",
                    v["fundingRate"]
                        .as_str()
                        .ok_or_else(|| AppError::Config("资金费率记录缺少费率".into()))?,
                )?,
                realized_rate: opt_dec("realizedRate", v["realizedRate"].as_str())?,
            });
        }
        out.sort_by_key(|f| f.funding_ts);
        Ok(out)
    }

    /// 保证金阶梯。按 `instFamily`（如 `BTC-USDT`）查，不是 instId；
    /// 返回里 `instId` 是空串，这是 OKX 的设计，不是解析失败。
    pub async fn position_tiers(
        &self,
        inst_type: InstType,
        td_mode: &str,
        inst_family: &str,
    ) -> Result<Vec<PositionTierRow>> {
        let data = self
            .get(
                "/api/v5/public/position-tiers",
                &[
                    ("instType", inst_type.as_okx().to_string()),
                    ("tdMode", td_mode.to_string()),
                    ("instFamily", inst_family.to_string()),
                ],
                &self.meta,
            )
            .await?;

        let mut out = Vec::with_capacity(data.len());
        for v in &data {
            let tier = match opt_i64("tier", v["tier"].as_str())? {
                Some(t) => t as i32,
                None => continue,
            };
            out.push(PositionTierRow {
                tier,
                min_sz: dec("minSz", v["minSz"].as_str().unwrap_or("0"))?,
                max_sz: opt_dec("maxSz", v["maxSz"].as_str())?,
                mmr: dec("mmr", v["mmr"].as_str().unwrap_or("0"))?,
                imr: dec("imr", v["imr"].as_str().unwrap_or("0"))?,
                max_lever: opt_dec("maxLever", v["maxLever"].as_str())?,
            });
        }
        out.sort_by_key(|t| t.tier);
        Ok(out)
    }

    /// 当前持仓量。**公开接口，不需要 API Key**。
    ///
    /// 只有永续合约有数据；现货调用会返回空数组（不是错误）。
    pub async fn open_interest(&self, inst_id: &str) -> Result<Vec<OpenInterestRow>> {
        let data = self
            .get(
                "/api/v5/public/open-interest",
                &[
                    ("instType", "SWAP".to_string()),
                    ("instId", inst_id.to_string()),
                ],
                &self.meta,
            )
            .await?;

        let mut out = Vec::with_capacity(data.len());
        for v in &data {
            let Some(ts_ms) = opt_i64("ts", v["ts"].as_str())? else {
                continue;
            };
            out.push(OpenInterestRow {
                inst_id: v["instId"].as_str().unwrap_or(inst_id).to_string(),
                ts: ms_to_dt("ts", ts_ms)?,
                oi: dec("oi", v["oi"].as_str().unwrap_or("0"))?,
                oi_ccy: dec("oiCcy", v["oiCcy"].as_str().unwrap_or("0"))?,
            });
        }
        out.sort_by_key(|r| r.ts);
        Ok(out)
    }

    fn collect_candles(
        &self,
        inst_id: &str,
        data: &[Value],
        source: CandleSource,
    ) -> Result<Vec<Candle>> {
        let mut out = Vec::with_capacity(data.len());
        for row in data {
            let Some(arr) = row.as_array() else { continue };
            let fields: Vec<String> = arr
                .iter()
                .map(|x| x.as_str().map(str::to_string).unwrap_or_default())
                .collect();
            match parse_candle_row(inst_id, &fields, source) {
                Ok(c) => out.push(c),
                Err(e) => warn!(%inst_id, err = %e, "跳过无法解析的 K 线行"),
            }
        }
        // OKX 返回是倒序（新→旧），这里统一成升序，下游不用再猜
        out.sort_by_key(|c| c.ts);
        Ok(out)
    }
}

/// `/api/v5/market/ticker` 的 24 小时快照。
///
/// 注意量纲：`vol_24h` 现货是 base 币、永续是**张数**；
/// `vol_ccy_24h` 现货是计价货币、永续是 base 币。两者不能混着显示。
#[derive(Debug, Clone, PartialEq)]
pub struct TickerRow {
    pub inst_id: String,
    pub last: Decimal,
    /// 24 小时前的开盘价，用来算涨跌幅
    pub open_24h: Decimal,
    pub high_24h: Decimal,
    pub low_24h: Decimal,
    pub vol_24h: Decimal,
    pub vol_ccy_24h: Decimal,
    pub ts: chrono::DateTime<Utc>,
}

#[cfg(test)]
mod clock_tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn time_sampling_is_independent_of_metadata_quota_and_excludes_local_wait() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = [0; 2048];
            let read = socket.read(&mut request).await.unwrap();
            assert!(String::from_utf8_lossy(&request[..read]).contains("/api/v5/public/time?_="));
            let body = r#"{"code":"0","msg":"","data":[{"ts":"1796217000123"}]}"#;
            let response = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let unrelated = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut rest = OkxRest::new(format!("http://{}", unrelated.local_addr().unwrap()))
            .unwrap()
            .with_clock_base(format!("http://{address}"))
            .unwrap();
        rest.clock_http = Client::builder().no_proxy().build().unwrap();
        rest.meta = RateLimiter::new(1, Duration::from_secs(5));
        rest.meta.acquire().await;
        rest.clock = RateLimiter::new(1, Duration::from_millis(250));
        rest.clock.acquire().await;
        let started = Instant::now();
        let sample = tokio::time::timeout(Duration::from_secs(2), rest.system_time_sample())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(sample.server_ms, 1796217000123);
        assert!(sample.sent.duration_since(started) >= Duration::from_millis(200));
        assert!(sample.received.duration_since(sample.sent) < started.elapsed() / 2);
        server.await.unwrap();
    }
}
