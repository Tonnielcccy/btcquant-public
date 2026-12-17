//! Bounded exchange UTC against monotonic time; frequency may change between samples.
use chrono::Utc;
use paper_trading::{MAX_CLOCK_SAMPLE_RTT_MS, MAX_CLOCK_UNCERTAINTY_MS};
use server_core::okx::OkxRest;
use std::{
    sync::{
        atomic::{AtomicI64, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tokio::sync::watch;
const MIN_RATE: f64 = 0.8;
const MAX_RATE: f64 = 1.2;
#[derive(Clone)]
struct Sample {
    at: Instant,
    server_ms: i64,
    half_rtt_ms: f64,
}
impl Sample {
    fn new(server_ms: i64, received: Instant, rtt: Duration) -> Option<Self> {
        if server_ms <= 0 || rtt > Duration::from_millis(MAX_CLOCK_SAMPLE_RTT_MS) {
            return None;
        }
        Some(Self {
            at: received,
            server_ms,
            half_rtt_ms: rtt.as_secs_f64() * 500.0,
        })
    }
}
#[derive(Clone)]
struct Estimate {
    at: Instant,
    epoch_ms: i64,
    lo: f64,
    hi: f64,
    rate: f64,
}
impl Estimate {
    fn new(s: &Sample) -> Self {
        // Timestamp occurred inside the HTTP round trip. Cover supported clock
        // rates and exchange millisecond quantization, including asymmetry.
        let pad = s.half_rtt_ms * MAX_RATE + 1.0;
        Self {
            at: s.at,
            epoch_ms: s.server_ms,
            lo: -1.0,
            hi: 2.0 * pad - 1.0,
            rate: 1.0,
        }
    }
    fn bounds_at(&self, now: Instant) -> Option<(f64, f64)> {
        let elapsed = now.checked_duration_since(self.at)?;
        if elapsed > Duration::from_secs(60) {
            return None;
        }
        let dt = elapsed.as_secs_f64() * 1000.0;
        Some((self.lo + MIN_RATE * dt, self.hi + MAX_RATE * dt))
    }
    fn observe(&self, s: &Sample, p: &Sample) -> Option<Self> {
        let (lo, hi) = self.bounds_at(s.at)?;
        let center = (s.server_ms - self.epoch_ms) as f64;
        let pad = s.half_rtt_ms * MAX_RATE + 1.0;
        let (lo, hi) = (lo.max(center - 1.0), hi.min(center + 2.0 * pad - 1.0));
        if lo > hi {
            return None;
        }
        let dt = s.at.checked_duration_since(p.at)?.as_secs_f64() * 1000.0;
        let rate = if dt > 0.0 {
            ((s.server_ms - p.server_ms) as f64 / dt).clamp(MIN_RATE, MAX_RATE)
        } else {
            self.rate
        };
        Some(Self {
            at: s.at,
            epoch_ms: self.epoch_ms,
            lo,
            hi,
            rate,
        })
    }
    fn reading_at(&self, now: Instant) -> Option<Reading> {
        let (lo, hi) = self.bounds_at(now)?;
        let uncertainty_ms = ((hi - lo) / 2.0 + 1.0).ceil() as u64;
        if uncertainty_ms > MAX_CLOCK_UNCERTAINTY_MS {
            return None;
        }
        let now_ms = self.epoch_ms + ((lo + hi) / 2.0).round() as i64;
        Some(Reading {
            now_ms,
            offset_ms: now_ms - Utc::now().timestamp_millis(),
            uncertainty_ms,
            rate: self.rate,
        })
    }
}
#[derive(Default)]
struct Calibration {
    estimate: Option<Estimate>,
    previous: Option<Sample>,
    first: Option<Instant>,
    count: u32,
}
impl Calibration {
    fn observe(&mut self, s: Sample) -> Option<Estimate> {
        if self.previous.as_ref().is_some_and(|p| s.at <= p.at) {
            return self.estimate.clone().filter(|_| {
                self.count >= 4
                    && self
                        .previous
                        .as_ref()
                        .unwrap()
                        .at
                        .duration_since(self.first.unwrap())
                        >= Duration::from_secs(1)
            });
        }
        let next = self
            .estimate
            .as_ref()
            .zip(self.previous.as_ref())
            .and_then(|(e, p)| {
                if s.at.checked_duration_since(p.at)? > Duration::from_secs(10) {
                    return None;
                }
                e.observe(&s, p)
            });
        if next.is_some() {
            self.count = self.count.saturating_add(1);
        } else {
            // Contradictions invalidate immediately. Rebuild from consecutive new
            // observations rather than retaining an impossible 30-second fit.
            self.count = 1;
            self.first = Some(s.at);
        }
        let e = next.unwrap_or_else(|| Estimate::new(&s));
        let ready =
            self.count >= 4 && s.at.duration_since(self.first.unwrap()) >= Duration::from_secs(1);
        self.previous = Some(s);
        self.estimate = Some(e.clone());
        ready.then_some(e)
    }
}
#[derive(Clone)]
pub struct ExchangeClock {
    current: watch::Receiver<Option<Estimate>>,
    failure: watch::Receiver<String>,
    last_now_ms: Arc<AtomicI64>,
    market_lower_bound: Arc<Mutex<Option<(i64, Instant)>>>,
}
pub struct Reading {
    pub now_ms: i64,
    pub offset_ms: i64,
    pub uncertainty_ms: u64,
    pub rate: f64,
}
impl Reading {
    fn intersect_lower_bound(mut self, lower: i64) -> Option<Self> {
        let hi = self.now_ms.saturating_add(self.uncertainty_ms as i64);
        let original_lo = self.now_ms.saturating_sub(self.uncertainty_ms as i64);
        if lower <= original_lo {
            return Some(self);
        }
        let lo = lower;
        if lo > hi {
            return None;
        }
        self.now_ms = lo + (hi - lo) / 2;
        self.uncertainty_ms = ((hi - lo) as u64).div_ceil(2) + 1;
        if self.uncertainty_ms > MAX_CLOCK_UNCERTAINTY_MS {
            return None;
        }
        self.offset_ms = self.now_ms - Utc::now().timestamp_millis();
        Some(self)
    }
    fn keep_monotonic(mut self, last: &AtomicI64) -> Option<Self> {
        let previous = last.fetch_max(self.now_ms, Ordering::SeqCst);
        if previous > self.now_ms {
            self.uncertainty_ms = self
                .uncertainty_ms
                .saturating_add(previous.saturating_sub(self.now_ms) as u64);
            if self.uncertainty_ms > MAX_CLOCK_UNCERTAINTY_MS {
                return None;
            }
            self.now_ms = previous;
            self.offset_ms = self.now_ms - Utc::now().timestamp_millis();
        }
        Some(self)
    }
}
impl ExchangeClock {
    pub fn start(rest: Arc<OkxRest>) -> Self {
        let (tx, current) = watch::channel(None);
        let (failure_tx, failure) = watch::channel("正在采样交易所时间".to_string());
        let market_lower_bound = Arc::new(Mutex::new(None));
        let reset_bound = market_lower_bound.clone();
        tokio::spawn(async move {
            let mut c = Calibration::default();
            let mut last_log = Instant::now() - Duration::from_secs(30);
            let mut pending = tokio::task::JoinSet::new();
            let mut cadence = tokio::time::interval(Duration::from_millis(250));
            cadence.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                let result = tokio::select! {
                    _=cadence.tick(), if pending.len()<4 => {
                        let rest=rest.clone();
                        pending.spawn(async move {rest.system_time_sample().await});
                        continue;
                    }
                    joined=pending.join_next(), if !pending.is_empty() => match joined {
                        Some(Ok(result))=>result,
                        _=>continue,
                    }
                };
                match result {
                    Ok(raw) => {
                        if let Some(s) = Sample::new(
                            raw.server_ms,
                            raw.received,
                            raw.received.duration_since(raw.sent),
                        ) {
                            let e = c.observe(s);
                            if c.count == 1 {
                                *reset_bound.lock().unwrap() = None;
                            }
                            if let Some(r) = e.as_ref().and_then(|e| e.reading_at(Instant::now())) {
                                failure_tx.send_replace(String::new());
                                if last_log.elapsed() > Duration::from_secs(30) {
                                    tracing::info!(
                                        offset_ms = r.offset_ms,
                                        uncertainty_ms = r.uncertainty_ms,
                                        rate = r.rate,
                                        "共享交易所时钟已校准"
                                    );
                                    last_log = Instant::now();
                                }
                            } else {
                                failure_tx.send_replace(
                                    "正在用连续时间样本重新校准，或时间误差超限".into(),
                                );
                            }
                            tx.send_replace(e);
                        } else {
                            failure_tx.send_replace(format!(
                                "时间接口往返超过 {MAX_CLOCK_SAMPLE_RTT_MS}ms 或返回时间无效"
                            ));
                        }
                    }
                    Err(_) => {
                        failure_tx.send_replace("时间接口请求失败，等待有效样本".into());
                    }
                }
            }
        });
        Self {
            current,
            failure,
            last_now_ms: Arc::new(AtomicI64::new(0)),
            market_lower_bound,
        }
    }
    pub fn reading(&self) -> Option<Reading> {
        let now = Instant::now();
        // Market observations can tighten a currently valid REST interval, but
        // can never revive an expired/unconfirmed REST calibration.
        let mut reading = self
            .current
            .borrow()
            .as_ref()
            .and_then(|e| e.reading_at(now))?;
        if let Some((timestamp, received)) = *self.market_lower_bound.lock().unwrap() {
            let elapsed = now.checked_duration_since(received)?.as_secs_f64() * 1000.0;
            reading = reading
                .intersect_lower_bound(timestamp + (elapsed * MIN_RATE).floor() as i64 - 1)?;
        }
        reading.keep_monotonic(&self.last_now_ms)
    }
    /// A validated exchange message was generated BEFORE its local reception.
    /// It supplies only a causal lower bound, never an independent clock or TTL.
    pub fn observe_timestamp(&self, timestamp: i64, received: Instant) -> bool {
        if timestamp <= 0 {
            return false;
        }
        let now = Instant::now();
        let Some(elapsed) = now.checked_duration_since(received) else {
            return false;
        };
        let Some(raw) = self
            .current
            .borrow()
            .as_ref()
            .and_then(|e| e.reading_at(now))
        else {
            return false;
        };
        let lower = timestamp + (elapsed.as_secs_f64() * 1000.0 * MIN_RATE).floor() as i64 - 1;
        // An impossible future message cannot drag the REST clock forwards.
        if lower > raw.now_ms + raw.uncertainty_ms as i64 {
            return false;
        }
        let mut hint = self.market_lower_bound.lock().unwrap();
        let previous = hint.map(|(ts, at)| {
            ts + (now.saturating_duration_since(at).as_secs_f64() * 1000.0 * MIN_RATE).floor()
                as i64
                - 1
        });
        if previous.is_none_or(|old| lower > old) {
            *hint = Some((timestamp, received));
        }
        true
    }
    /// Display time freezes while invalid; trading requires reading().
    pub fn last_time_ms(&self) -> i64 {
        self.last_now_ms.load(Ordering::SeqCst)
    }
    pub fn source(&self) -> server_core::okx::demo::TimeSource {
        let clock = self.clone();
        Arc::new(move || match clock.reading() {
            Some(r) => server_core::okx::demo::TimeReading {
                now_ms: r.now_ms,
                uncertainty_ms: Some(r.uncertainty_ms),
                rate: r.rate,
            },
            None => server_core::okx::demo::TimeReading {
                now_ms: clock.last_time_ms(),
                uncertainty_ms: None,
                rate: 1.0,
            },
        })
    }
    pub fn pause_reason(&self) -> String {
        let r = self.failure.borrow();
        if r.is_empty() {
            "时间估计已过期或误差超限".into()
        } else {
            r.clone()
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn sample(o: Instant, dt: u64, utc: i64, half_rtt_ms: f64) -> Sample {
        Sample {
            at: o + Duration::from_millis(dt),
            server_ms: utc,
            half_rtt_ms,
        }
    }
    #[test]
    fn variable_frequency_and_asymmetric_latency_remain_certified() {
        let origin = Instant::now();
        for half in [25.0, 130.0, 300.0] {
            let mut c = Calibration::default();
            let mut actual = 1_000_000_i64;
            for i in 0..240 {
                let rate = if (i / 20) % 2 == 0 { 0.91 } else { 1.09 };
                if i > 0 {
                    actual += (500.0 * rate) as i64;
                }
                let skew = if i % 2 == 0 { -0.5 } else { 0.5 };
                let e = c.observe(sample(
                    origin,
                    i * 500,
                    actual - (half * rate) as i64 + (half * skew * rate) as i64,
                    half,
                ));
                if i >= 3 {
                    let e = e.expect("Frequency changes must not invalidate consistent samples");
                    for ahead in [0, 100, 250] {
                        let r = e
                            .reading_at(origin + Duration::from_millis(i * 500 + ahead))
                            .unwrap();
                        assert!(
                            (r.now_ms - (actual + (ahead as f64 * rate) as i64)).unsigned_abs()
                                <= r.uncertainty_ms
                        );
                    }
                }
            }
        }
    }
    #[test]
    fn contradiction_invalidates_then_recovers_from_four_new_samples() {
        let o = Instant::now();
        let mut c = Calibration::default();
        for i in 0..10 {
            c.observe(sample(o, i * 500, 1_000_000 + i as i64 * 500, 130.0));
        }
        for j in 0..4 {
            assert_eq!(
                c.observe(sample(o, 5000 + j * 500, 1_007_000 + j as i64 * 500, 130.0))
                    .is_some(),
                j == 3
            );
        }
    }
    #[test]
    fn stale_prediction_and_quote_still_fail_closed() {
        let s = sample(Instant::now(), 0, 1_000_000, 130.0);
        let e = Estimate::new(&s);
        let r = e.reading_at(s.at + Duration::from_millis(500)).unwrap();
        assert!(paper_trading::timestamp_is_fresh(
            r.now_ms - 200,
            r.now_ms,
            1000,
            r.uncertainty_ms
        ));
        assert!(!paper_trading::timestamp_is_fresh(
            r.now_ms - 900,
            r.now_ms,
            1000,
            r.uncertainty_ms
        ));
        assert!(e.reading_at(s.at + Duration::from_secs(2)).is_none());
        assert!(e.reading_at(s.at - Duration::from_millis(1)).is_none());
    }
    #[test]
    fn rejects_slow_or_invalid_samples() {
        assert!(Sample::new(1000, Instant::now(), Duration::from_millis(1001)).is_none());
        assert!(Sample::new(1000, Instant::now(), Duration::from_millis(600)).is_some());
        assert!(Sample::new(0, Instant::now(), Duration::from_millis(10)).is_none());
    }
    #[test]
    fn late_http_completion_does_not_reset_a_newer_causal_interval() {
        let o = Instant::now();
        let mut c = Calibration::default();
        for i in 0..4 {
            c.observe(sample(o, i * 500, 1_000_000 + i as i64 * 500 - 100, 130.0));
        }
        let count = c.count;
        assert!(c.observe(sample(o, 1400, 1_001_200, 450.0)).is_some());
        assert_eq!(c.count, count);
        // An older request can generate its timestamp earlier yet arrive later.
        // Its causal interval still contains the current exchange UTC.
        let e = c.observe(sample(o, 2000, 1_001_600, 450.0)).unwrap();
        let r = e.reading_at(o + Duration::from_millis(2000)).unwrap();
        assert!((r.now_ms - 1_002_000).unsigned_abs() <= r.uncertainty_ms);
    }
    #[test]
    fn reversal_and_long_gap_require_new_warmup() {
        let o = Instant::now();
        let mut c = Calibration::default();
        for i in 0..4 {
            c.observe(sample(o, i * 500, 1_000_000 + i as i64 * 500, 50.0));
        }
        assert!(c.observe(sample(o, 2000, 900_000, 50.0)).is_none());
        assert_eq!(c.count, 1);
        assert!(c.observe(sample(o, 20_000, 918_000, 50.0)).is_none());
        assert_eq!(c.count, 1);
    }
    #[test]
    fn monotonic_clamping_includes_additional_error() {
        let last = AtomicI64::new(1000);
        let r = Reading {
            now_ms: 900,
            offset_ms: 0,
            uncertainty_ms: 150,
            rate: 1.0,
        }
        .keep_monotonic(&last)
        .unwrap();
        assert_eq!(r.now_ms, 1000);
        assert_eq!(r.uncertainty_ms, 250);
        assert!(Reading {
            now_ms: 950,
            offset_ms: 0,
            uncertainty_ms: 500,
            rate: 1.0
        }
        .keep_monotonic(&last)
        .is_none());
        assert_eq!(last.load(Ordering::SeqCst), 1000);
    }
    #[test]
    fn causal_market_bound_tightens_only_a_valid_rest_clock() {
        let now = Instant::now();
        let e = Estimate::new(&sample(now, 0, 1_000_000, 130.0));
        let (tx, current) = watch::channel(Some(e));
        let (_failure, failure) = watch::channel(String::new());
        let clock = ExchangeClock {
            current,
            failure,
            last_now_ms: Arc::new(AtomicI64::new(0)),
            market_lower_bound: Arc::new(Mutex::new(None)),
        };
        let raw = clock.reading().unwrap();
        assert!(!clock.observe_timestamp(raw.now_ms + 10_000, now));
        assert!(clock.observe_timestamp(raw.now_ms + 50, now));
        let tight = clock.reading().unwrap();
        assert!(tight.uncertainty_ms < raw.uncertainty_ms);
        assert!(paper_trading::timestamp_is_fresh(
            raw.now_ms + 50,
            tight.now_ms,
            1000,
            tight.uncertainty_ms
        ));
        assert!(!paper_trading::timestamp_is_fresh(
            tight.now_ms - 1000,
            tight.now_ms,
            1000,
            tight.uncertainty_ms
        ));
        tx.send_replace(None);
        assert!(clock.reading().is_none());
        assert!(!clock.observe_timestamp(raw.now_ms + 60, now));
    }
}
