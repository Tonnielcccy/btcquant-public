//! 报告的预计算视图与惰性成交明细；所有 O(n) 工作在后台执行。
use super::*;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TradeFilter {
    #[default]
    All,
    Buy,
    Sell,
    Rejected,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Analysis {
    pub metrics: BTreeMap<String, serde_json::Value>,
    pub daily_utc: Vec<Daily>,
    pub daily_beijing: Vec<Daily>,
    pub benchmark_start_price: Option<f64>,
    pub benchmark_label: Option<String>,
}
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct Daily {
    pub ts: i64,
    pub equity: f64,
    pub cash: Option<f64>,
    pub position: Option<f64>,
    pub price: Option<f64>,
    pub pnl: f64,
    #[serde(rename = "return")]
    pub daily_return: Option<f64>,
    pub benchmark_return: Option<f64>,
    pub fills: usize,
    pub fees: f64,
    pub realized_pnl: f64,
}
#[derive(Debug)]
pub struct Details {
    pub fills: Vec<FillDto>,
    pub rejections: Vec<Rejection>,
    pub parse_ms: f64,
    buys: Vec<usize>,
    sells: Vec<usize>,
}
impl Details {
    pub fn new(fills: Vec<FillDto>, rejections: Vec<Rejection>, parse_ms: f64) -> Self {
        let buys = fills
            .iter()
            .enumerate()
            .filter_map(|(i, f)| (f.side == "buy").then_some(i))
            .collect();
        let sells = fills
            .iter()
            .enumerate()
            .filter_map(|(i, f)| (f.side == "sell").then_some(i))
            .collect();
        Self {
            fills,
            rejections,
            parse_ms,
            buys,
            sells,
        }
    }
    pub fn len(&self, filter: TradeFilter) -> usize {
        match filter {
            TradeFilter::All => self.fills.len(),
            TradeFilter::Buy => self.buys.len(),
            TradeFilter::Sell => self.sells.len(),
            TradeFilter::Rejected => self.rejections.len(),
        }
    }
    pub fn fill(&self, filter: TradeFilter, index: usize) -> Option<&FillDto> {
        let i = match filter {
            TradeFilter::All => index,
            TradeFilter::Buy => *self.buys.get(index)?,
            TradeFilter::Sell => *self.sells.get(index)?,
            TradeFilter::Rejected => return None,
        };
        self.fills.get(i)
    }
    pub fn fill_index(&self, filter: TradeFilter, index: usize) -> Option<usize> {
        match filter {
            TradeFilter::All => (index < self.fills.len()).then_some(index),
            TradeFilter::Buy => self.buys.get(index).copied(),
            TradeFilter::Sell => self.sells.get(index).copied(),
            TradeFilter::Rejected => None,
        }
    }
}
pub async fn load_details(folder: PathBuf) -> Result<Arc<Details>, String> {
    tokio::task::spawn_blocking(move || {
        #[derive(Deserialize)]
        struct FullDetails {
            fills: Vec<FillDto>,
            rejections: Vec<Rejection>,
        }
        let started = Instant::now();
        let file = std::fs::File::open(folder.join("report.json")).map_err(|e| e.to_string())?;
        let d: FullDetails =
            serde_json::from_reader(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
        Ok(Arc::new(Details::new(
            d.fills,
            d.rejections,
            started.elapsed().as_secs_f64() * 1000.0,
        )))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// 美国本地日结只在首次查看该时区时读取完整记录；不使用概览中的抽样曲线做日结。
pub async fn load_daily(done: Arc<Completed>, tz: i32) -> Result<Arc<Vec<Daily>>, String> {
    tokio::task::spawn_blocking(move || {
        let report = done.report.as_ref().ok_or("没有回测报告")?;
        if !report.preview {
            return Ok(Arc::new(daily_rows(
                report,
                done.details
                    .as_ref()
                    .map(|d| d.fills.as_slice())
                    .unwrap_or(&report.fills),
                tz,
            )));
        }
        let file =
            std::fs::File::open(done.folder.join("report.json")).map_err(|e| e.to_string())?;
        let full: Report =
            serde_json::from_reader(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
        Ok(Arc::new(daily_rows(&full, &full.fills, tz)))
    })
    .await
    .map_err(|e| e.to_string())?
}
impl Report {
    pub fn metric(&self, key: &str) -> Option<f64> {
        if let Some(value) = self.analysis.metrics.get(key) {
            return value.as_f64().filter(|v| v.is_finite());
        }
        let n = match key {
            "initial_cash" => self.metrics.initial_cash,
            "final_equity" => self.metrics.final_equity,
            "total_return" => self.metrics.total_return,
            "max_drawdown" => self.metrics.max_drawdown,
            "sharpe" => self.metrics.sharpe,
            "fees" => self.metrics.fees,
            "funding" => self.metrics.funding,
            "win_rate" => self.metrics.win_rate,
            _ => {
                return self
                    .metrics
                    .extra
                    .get(key)
                    .and_then(|v| v.as_f64())
                    .filter(|v| v.is_finite())
            }
        };
        n.is_finite().then_some(n)
    }
    pub fn text_metric(&self, key: &str) -> Option<&str> {
        self.metrics.extra.get(key).and_then(|v| v.as_str())
    }
    pub fn daily(&self, tz: i32) -> &[Daily] {
        if tz == 28800 {
            &self.analysis.daily_beijing
        } else if tz == 0 {
            &self.analysis.daily_utc
        } else {
            &[]
        }
    }
    pub fn prepare(&mut self) {
        self.analysis
            .metrics
            .entry("fills".into())
            .or_insert(self.fills.len().into());
        self.analysis
            .metrics
            .entry("rejections".into())
            .or_insert(self.rejections.len().into());
        if self.analysis.daily_utc.is_empty() && !self.preview {
            self.analysis.daily_utc = daily_rows(self, &self.fills, 0);
            self.analysis.daily_beijing = daily_rows(self, &self.fills, 28800);
            let seconds = crate::model::Timeframe::parse(&self.config.timeframe)
                .map(|t| t.seconds())
                .unwrap_or(60) as f64;
            if let (Some(first), Some(last)) = (self.equity.first(), self.equity.last()) {
                let years = ((last.ts - first.ts) as f64 + seconds) / (365.0 * 86400.0);
                let annual = if years > 0.0 && self.metrics.total_return > -1.0 {
                    Some((self.metrics.total_return.ln_1p() / years).exp_m1())
                        .filter(|n| n.is_finite())
                } else {
                    None
                };
                self.analysis
                    .metrics
                    .insert("annual_return".into(), annual.into());
            }
            let mut count = 0usize;
            let mut sum = 0.0;
            let mut downside = 0.0;
            for pair in self.equity.windows(2) {
                if pair[0].equity > 0.0 {
                    let value = pair[1].equity / pair[0].equity - 1.0;
                    count += 1;
                    sum += value;
                    downside += value.min(0.0).powi(2);
                }
            }
            let sortino = if count >= 2 && downside > 0.0 {
                Some(
                    sum / count as f64 / (downside / count as f64).sqrt()
                        * (365.0 * 86400.0 / seconds).sqrt(),
                )
            } else {
                None
            };
            self.analysis
                .metrics
                .insert("sortino".into(), sortino.filter(|v| v.is_finite()).into());
            let wins = self
                .fills
                .iter()
                .filter(|f| f.realized_pnl.parse::<f64>().unwrap_or(0.0) > 0.0)
                .count();
            let losses = self
                .fills
                .iter()
                .filter(|f| f.realized_pnl.parse::<f64>().unwrap_or(0.0) < 0.0)
                .count();
            self.analysis
                .metrics
                .insert("winning_fills".into(), wins.into());
            self.analysis
                .metrics
                .insert("losing_fills".into(), losses.into());
            let payoff = self
                .metric("avg_win")
                .zip(self.metric("avg_loss"))
                .filter(|(_, l)| *l != 0.0)
                .map(|(w, l)| w / l.abs());
            self.analysis
                .metrics
                .insert("payoff_ratio".into(), payoff.into());
            if losses == 0 {
                self.analysis
                    .metrics
                    .insert("profit_factor".into(), serde_json::Value::Null);
            }
            let days = &self.analysis.daily_utc;
            let daily_win_rate = if days.is_empty() {
                None
            } else {
                Some(days.iter().filter(|d| d.pnl > 0.0).count() as f64 / days.len() as f64)
            };
            self.analysis
                .metrics
                .insert("daily_win_rate".into(), daily_win_rate.into());
        }
    }
}
fn daily_rows(r: &Report, fills: &[FillDto], tz: i32) -> Vec<Daily> {
    let mut days = BTreeMap::<i64, Daily>::new();
    for point in &r.equity {
        let day = crate::fmt::day_start(point.ts, tz);
        let row = days.entry(day).or_insert_with(|| Daily {
            ts: day,
            ..Daily::default()
        });
        row.equity = point.equity;
        row.cash = point.cash;
        row.position = point.position;
        row.price = point.price;
    }
    for fill in fills {
        let day = crate::fmt::day_start(fill.ts, tz);
        if let Some(row) = days.get_mut(&day) {
            row.fills += 1;
            row.fees += fill.fee.parse::<f64>().unwrap_or(0.0);
            row.realized_pnl += fill.realized_pnl.parse::<f64>().unwrap_or(0.0);
        }
    }
    let mut prev = r.metrics.initial_cash;
    let mut prev_price = r.analysis.benchmark_start_price;
    days.into_values()
        .map(|mut row| {
            row.pnl = row.equity - prev;
            row.daily_return = (prev > 0.0).then(|| row.equity / prev - 1.0);
            row.benchmark_return = row
                .price
                .zip(prev_price)
                .filter(|(_, p)| *p > 0.0)
                .map(|(p, previous)| p / previous - 1.0);
            prev = row.equity;
            prev_price = row.price;
            row
        })
        .collect()
}

pub fn optional_decimal<'de, D: serde::Deserializer<'de>>(de: D) -> Result<Option<f64>, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Number {
        Text(String),
        Number(f64),
    }
    let n = Option::<Number>::deserialize(de)?;
    let value = match n {
        None => return Ok(None),
        Some(Number::Text(s)) => s.parse::<f64>().map_err(serde::de::Error::custom)?,
        Some(Number::Number(n)) => n,
    };
    if value.is_finite() {
        Ok(Some(value))
    } else {
        Err(serde::de::Error::custom("报告包含非有限数字"))
    }
}

pub fn read_report(folder: &Path) -> Result<(Report, u64, u64), String> {
    let full = folder.join("report.json");
    let bytes = std::fs::metadata(&full).map_err(|e| e.to_string())?.len();
    let preview = folder.join("overview.json");
    if let Ok(raw) = std::fs::read(&preview) {
        if let Ok(r) = serde_json::from_slice::<Report>(&raw) {
            let newer = std::fs::metadata(&preview).and_then(|m| m.modified()).ok()
                >= std::fs::metadata(&full).and_then(|m| m.modified()).ok();
            if r.preview
                && r.source_bytes == Some(bytes)
                && newer
                && r.schema_version == 1
                && !r.equity.is_empty()
            {
                return Ok((r, bytes, raw.len() as u64));
            }
        }
    }
    let raw = std::fs::read(full).map_err(|e| e.to_string())?;
    let r = serde_json::from_slice::<Report>(&raw).map_err(|e| e.to_string())?;
    Ok((r, bytes, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fixture() -> serde_json::Value {
        serde_json::json!({"schema_version":1,"config":{"inst":"BTC-USDT","timeframe":"1m","start":"2026-01-01","end":"2026-01-02"},"metrics":{"initial_cash":100.0,"final_equity":102.0,"total_return":0.02,"max_drawdown":0.0,"sharpe":1.0,"fees":0.2,"funding":0.0,"win_rate":1.0},"data":{"bars":2,"first_ts":1767283140i64,"last_ts":1767283200i64,"skipped":0,"funding_records":0,"tier_records":0},"warnings":[],"equity":[{"ts":1767283140i64,"equity":"100","cash":"90","position":"0.1","drawdown":0.0},{"ts":1767283200i64,"equity":"102","cash":"91","position":"0.1","drawdown":0.0}],"fills":[{"ts":1767283140i64,"side":"buy","price":"100","size":"0.1","fee":"0.1","realized_pnl":"0","tag":"open"},{"ts":1767283200i64,"side":"sell","price":"102","size":"0.1","fee":"0.1","realized_pnl":"2","tag":"close"}],"rejections":[{"coid":"rejected-1","reason":"余额不足"}]})
    }

    #[tokio::test]
    async fn us_daily_uses_full_points_and_groups_fills_across_dst_midnight() {
        let ts = |value| {
            chrono::DateTime::parse_from_rfc3339(value)
                .unwrap()
                .timestamp()
        };
        let mut full = fixture();
        full["equity"] = serde_json::json!([
            {"ts":ts("2026-03-08T04:59:00Z"),"equity":"100","drawdown":0.0},
            {"ts":ts("2026-03-08T05:00:00Z"),"equity":"101","drawdown":0.0},
            {"ts":ts("2026-03-08T07:00:00Z"),"equity":"102","drawdown":0.0},
            {"ts":ts("2026-03-09T04:00:00Z"),"equity":"104","drawdown":0.0}
        ]);
        full["fills"][0]["ts"] = ts("2026-03-08T05:00:00Z").into();
        full["fills"][1]["ts"] = ts("2026-03-08T07:00:00Z").into();
        let root =
            std::env::temp_dir().join(format!("btcq-us-daily-{:016x}", rand::random::<u64>()));
        std::fs::create_dir(&root).unwrap();
        let bytes = serde_json::to_vec(&full).unwrap();
        std::fs::write(root.join("report.json"), &bytes).unwrap();
        let mut preview = full.clone();
        preview["preview"] = true.into();
        preview["source_bytes"] = bytes.len().into();
        preview["equity"] = serde_json::json!([full["equity"][0], full["equity"][3]]);
        preview["fills"] = serde_json::json!([]);
        std::fs::write(
            root.join("overview.json"),
            serde_json::to_vec(&preview).unwrap(),
        )
        .unwrap();
        let done = super::super::load_report(root.clone()).await.unwrap();
        assert!(done.report.as_ref().unwrap().preview);
        let zone = crate::fmt::DisplayZone::Eastern.code();
        let rows = load_daily(done, zone).await.unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1].equity, 102.0);
        assert_eq!(rows[1].fills, 2);
        assert!((rows[1].fees - 0.2).abs() < 1e-10);
        assert_eq!(rows[2].ts - rows[1].ts, 23 * 3600);
        assert_eq!(
            crate::fmt::time(rows[1].ts, zone, crate::fmt::TimeStyle::Date),
            "2026-03-08"
        );
        assert_eq!(rows.iter().map(|d| d.pnl).sum::<f64>(), 4.0);
        std::fs::remove_file(root.join("report.json")).unwrap();
        std::fs::remove_file(root.join("overview.json")).unwrap();
        std::fs::remove_dir(root).unwrap();
    }
    #[test]
    fn old_report_daily_values_and_missing_benchmark_remain_honest() {
        let mut report: Report = serde_json::from_value(fixture()).unwrap();
        report.prepare();
        assert_eq!(report.daily(0).len(), 1);
        assert_eq!(report.daily(28800).len(), 2);
        assert_eq!(report.daily(28800)[1].cash, Some(91.0));
        assert_eq!(report.daily(28800).iter().map(|d| d.pnl).sum::<f64>(), 2.0);
        assert!(report.metric("benchmark_return").is_none());
        assert!(report.analysis.benchmark_start_price.is_none());
        assert_eq!(report.metric("fills"), Some(2.0));
    }
    #[tokio::test]
    async fn preview_loads_without_details_and_invalid_cache_falls_back_to_full_report() {
        let folder =
            std::env::temp_dir().join(format!("btcq-preview-{:016x}", rand::random::<u64>()));
        std::fs::create_dir_all(&folder).unwrap();
        let full = serde_json::to_vec(&fixture()).unwrap();
        std::fs::write(folder.join("report.json"), &full).unwrap();
        let mut preview = fixture();
        preview["preview"] = true.into();
        preview["source_bytes"] = full.len().into();
        preview["fills"] = serde_json::json!([]);
        preview["rejections"] = serde_json::json!([]);
        std::fs::write(
            folder.join("overview.json"),
            serde_json::to_vec(&preview).unwrap(),
        )
        .unwrap();
        let (r, _, _) = read_report(&folder).unwrap();
        assert!(r.preview && r.fills.is_empty());
        let d = load_details(folder.clone()).await.unwrap();
        assert_eq!(d.len(TradeFilter::All), 2);
        assert_eq!(d.len(TradeFilter::Buy), 1);
        assert_eq!(d.len(TradeFilter::Sell), 1);
        assert_eq!(d.len(TradeFilter::Rejected), 1);
        assert_eq!(d.fill(TradeFilter::Sell, 0).unwrap().tag, "close");
        preview["source_bytes"] = 0.into();
        std::fs::write(
            folder.join("overview.json"),
            serde_json::to_vec(&preview).unwrap(),
        )
        .unwrap();
        assert_eq!(read_report(&folder).unwrap().0.fills.len(), 2);
        assert_eq!(std::fs::read(folder.join("report.json")).unwrap(), full);
    }
    #[tokio::test]
    #[ignore = "manual comparison using generated 100k-bar reports"]
    async fn result_loading_benchmark() {
        let root = crate::workspace_root()
            .unwrap()
            .join("runtime/analytics-qa/benchmark");
        for name in ["baseline-100000-2", "current-100000-2"] {
            let mut elapsed = Vec::new();
            for _ in 0..5 {
                let start = Instant::now();
                let result = super::super::load_report(root.join(name)).await.unwrap();
                elapsed.push(start.elapsed().as_secs_f64() * 1000.0);
                assert!(result.report.is_some());
            }
            elapsed.sort_by(f64::total_cmp);
            println!("{} median_load_ms={:.2}", name, elapsed[2]);
        }
    }
}
