//! 桌面与行情服务共享的周期和 UTC 边界。M 表示自然月，m 表示分钟。
use chrono::{Datelike, Duration, Months, TimeZone, Utc};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Timeframe {
    Minutes(u32),
    Week,
    Month,
    Year,
}

impl Timeframe {
    pub const M1: Self = Self::Minutes(1);
    pub const M15: Self = Self::Minutes(15);
    pub const M30: Self = Self::Minutes(30);
    pub const D1: Self = Self::Minutes(1440);
    pub const PRESETS: [Self; 11] = [
        Self::M1,
        Self::Minutes(5),
        Self::Minutes(10),
        Self::M30,
        Self::Minutes(60),
        Self::Minutes(300),
        Self::D1,
        Self::Minutes(7200),
        Self::Week,
        Self::Month,
        Self::Year,
    ];

    pub fn parse(raw: &str) -> Result<Self, String> {
        let raw = raw.trim();
        match raw {
            "1M" => return Ok(Self::Month),
            "1W" | "1w" => return Ok(Self::Week),
            "1Y" | "1y" => return Ok(Self::Year),
            "5D" | "5d" => return Ok(Self::Minutes(7200)),
            _ => {}
        }
        let lower = raw.to_ascii_lowercase();
        let (digits, factor) = match lower.as_bytes().last() {
            Some(b'm') => (&lower[..lower.len() - 1], 1),
            Some(b'h') => (&lower[..lower.len() - 1], 60),
            Some(b'd') => (&lower[..lower.len() - 1], 1440),
            _ => (lower.as_str(), 1),
        };
        digits
            .parse::<u32>()
            .ok()
            .filter(|_| !digits.is_empty() && digits.bytes().all(|c| c.is_ascii_digit()))
            .and_then(|n| n.checked_mul(factor))
            .filter(|n| (1..=1440).contains(n))
            .map(Self::Minutes)
            .ok_or_else(|| "不支持的周期，请选择分钟、小时、日、周、月或年周期".into())
    }

    pub fn code(self) -> String {
        match self {
            Self::Minutes(n) if n % 1440 == 0 => format!("{}D", n / 1440),
            Self::Minutes(n) if n % 60 == 0 => format!("{}H", n / 60),
            Self::Minutes(n) => format!("{n}m"),
            Self::Week => "1W".into(),
            Self::Month => "1M".into(),
            Self::Year => "1Y".into(),
        }
    }

    pub fn label(self) -> String {
        match self {
            Self::Minutes(n) if n < 60 => format!("{n}分钟"),
            _ => self.code(),
        }
    }

    /// 仅供图形尺度或刷新频率判断；自然月/年的实际边界必须用 shift_open。
    pub fn seconds(self) -> i64 {
        match self {
            Self::Minutes(n) => i64::from(n) * 60,
            Self::Week => 7 * 86400,
            Self::Month => 30 * 86400,
            Self::Year => 365 * 86400,
        }
    }

    pub fn bucket_start(self, ts: i64) -> Option<i64> {
        if let Self::Minutes(n) = self {
            let step = i64::from(n).checked_mul(60)?;
            return (step > 0).then(|| ts.div_euclid(step) * step);
        }
        let dt = Utc.timestamp_opt(ts, 0).single()?;
        let date = match self {
            Self::Week => dt
                .date_naive()
                .checked_sub_signed(Duration::days(i64::from(
                    dt.weekday().num_days_from_monday(),
                )))?,
            Self::Month => dt.date_naive().with_day(1)?,
            Self::Year => dt.date_naive().with_month(1)?.with_day(1)?,
            _ => unreachable!(),
        };
        Some(date.and_hms_opt(0, 0, 0)?.and_utc().timestamp())
    }

    pub fn shift_open(self, ts: i64, count: i32) -> Option<i64> {
        match self {
            Self::Minutes(_) | Self::Week => {
                ts.checked_add(self.seconds().checked_mul(i64::from(count))?)
            }
            Self::Month | Self::Year => {
                let dt = Utc.timestamp_opt(ts, 0).single()?;
                let months =
                    Months::new(count.unsigned_abs().checked_mul(if self == Self::Year {
                        12
                    } else {
                        1
                    })?);
                Some(
                    if count >= 0 {
                        dt.checked_add_months(months)?
                    } else {
                        dt.checked_sub_months(months)?
                    }
                    .timestamp(),
                )
            }
        }
    }

    pub fn next_open(self, ts: i64) -> Option<i64> {
        self.shift_open(ts, 1)
    }

    pub fn steps_between(self, start: i64, end: i64) -> Option<i64> {
        let a = Utc.timestamp_opt(start, 0).single()?;
        let b = Utc.timestamp_opt(end, 0).single()?;
        Some(match self {
            Self::Month => {
                i64::from(b.year() - a.year()) * 12 + i64::from(b.month()) - i64::from(a.month())
            }
            Self::Year => i64::from(b.year() - a.year()),
            _ => (end - start).div_euclid(self.seconds()),
        })
    }

    pub fn okx_bar(self) -> Option<&'static str> {
        Some(match self {
            Self::Minutes(1) => "1m",
            Self::Minutes(3) => "3m",
            Self::Minutes(5) => "5m",
            Self::Minutes(15) => "15m",
            Self::Minutes(30) => "30m",
            Self::Minutes(60) => "1H",
            Self::Minutes(120) => "2H",
            Self::Minutes(240) => "4H",
            Self::Minutes(360) => "6Hutc",
            Self::Minutes(720) => "12Hutc",
            Self::Minutes(1440) => "1Dutc",
            Self::Week => "1Wutc",
            Self::Month => "1Mutc",
            _ => return None,
        })
    }

    pub fn aggregation_base(self) -> (Self, i64) {
        match self {
            Self::Year => (Self::Month, 12),
            Self::Minutes(n) => {
                let base = [1440, 720, 360, 240, 120, 60, 30, 15, 5, 3, 1]
                    .into_iter()
                    .find(|b| n % b == 0)
                    .unwrap_or(1);
                (Self::Minutes(base), i64::from(n / base))
            }
            _ => (self, 1),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn ts(s: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(s).unwrap().timestamp()
    }

    #[test]
    fn exact_requested_presets_and_minute_month_distinction() {
        let codes: Vec<_> = Timeframe::PRESETS.iter().map(|t| t.code()).collect();
        assert_eq!(
            codes,
            ["1m", "5m", "10m", "30m", "1H", "5H", "1D", "5D", "1W", "1M", "1Y"]
        );
        for t in Timeframe::PRESETS {
            assert_eq!(Timeframe::parse(&t.code()), Ok(t));
        }
        assert_ne!(Timeframe::parse("1m"), Timeframe::parse("1M"));
        assert_eq!(Timeframe::parse("5h"), Timeframe::parse("5H"));
    }

    #[test]
    fn calendar_boundaries_cover_leap_years_and_monday_weeks() {
        let feb = ts("2024-02-01T00:00:00Z");
        assert_eq!(
            Timeframe::Month.next_open(feb),
            Some(ts("2024-03-01T00:00:00Z"))
        );
        assert_eq!(
            Timeframe::Month.bucket_start(ts("2024-02-29T23:59:59Z")),
            Some(feb)
        );
        assert_eq!(
            Timeframe::Week.bucket_start(ts("2026-11-22T23:59:59Z")),
            Some(ts("2026-11-16T00:00:00Z"))
        );
        assert_eq!(
            Timeframe::Year.next_open(ts("2024-01-01T00:00:00Z")),
            Some(ts("2025-01-01T00:00:00Z"))
        );
        assert_eq!(
            Timeframe::Month.shift_open(feb, -2),
            Some(ts("2023-12-01T00:00:00Z"))
        );
    }

    #[test]
    fn non_native_periods_use_bounded_native_sources() {
        for (code, source, ratio) in [
            ("10m", "5m", 2),
            ("5H", "1H", 5),
            ("5D", "1D", 5),
            ("1Y", "1M", 12),
        ] {
            let (base, n) = Timeframe::parse(code).unwrap().aggregation_base();
            assert_eq!(base.code(), source);
            assert_eq!(n, ratio);
        }
    }
}
