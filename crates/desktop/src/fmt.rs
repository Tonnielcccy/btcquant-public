//! 数字与时间的显示格式化。
//!
//! 界面上的每一个数字都必须过这里——否则会出现"最高价显示了大量无意义的小数位"
//! 就是因为把 `f64` 直接 `format!("{}")` 了。量化界面里数字精度不是审美问题：
//! 精度和交易所的 `tickSz` 不一致时，人会误判价格。

/// 价格：按 tick 决定小数位。
///
/// `tick = 0.1` → 1 位；`0.01` → 2 位；`1` → 0 位。
pub fn price(v: f64, tick: f64) -> String {
    if !v.is_finite() || v == 0.0 {
        return "--".to_string();
    }
    let dp = decimals_for(tick);
    with_thousands(v, dp)
}

/// 按数值量级猜精度（不知道 tick 时兜底用）。
pub fn price_auto(v: f64) -> String {
    let tick = if v >= 10_000.0 {
        0.1
    } else if v >= 100.0 {
        0.01
    } else if v >= 1.0 {
        0.001
    } else {
        0.00001
    };
    price(v, tick)
}

fn decimals_for(tick: f64) -> usize {
    if !tick.is_finite() || tick <= 0.0 {
        return 2;
    }
    // tick 不一定是 10 的幂：0.25 / 0.0005 也必须完整保留。
    for dp in 0..=12 {
        let scaled = tick * 10_f64.powi(dp as i32);
        if scaled >= 0.5 && (scaled - scaled.round()).abs() <= scaled.abs().max(1.0) * 1e-10 {
            return dp;
        }
    }
    12
}

/// 千分位 + 固定小数位。
pub fn with_thousands(v: f64, dp: usize) -> String {
    if !v.is_finite() {
        return "--".to_string();
    }
    let neg = v < 0.0;
    let s = format!("{:.*}", dp, v.abs());
    let (int_part, frac) = match s.split_once('.') {
        Some((a, b)) => (a.to_string(), Some(b.to_string())),
        None => (s, None),
    };

    let mut out = String::new();
    let chars: Vec<char> = int_part.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        if i > 0 && (chars.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(*c);
    }
    if let Some(f) = frac {
        out.push('.');
        out.push_str(&f);
    }
    if neg {
        format!("-{out}")
    } else {
        out
    }
}

/// 大数缩写：12.3K / 4.56M / 1.23B。用于成交额这种位数很多又不需要精确的数字。
pub fn compact(v: f64) -> String {
    if !v.is_finite() {
        return "--".to_string();
    }
    let a = v.abs();
    let (scaled, unit) = if a >= 1e12 {
        (v / 1e12, "T")
    } else if a >= 1e9 {
        (v / 1e9, "B")
    } else if a >= 1e6 {
        (v / 1e6, "M")
    } else if a >= 1e3 {
        (v / 1e3, "K")
    } else {
        return with_thousands(v, 2);
    };
    format!("{scaled:.2}{unit}")
}

/// 涨跌幅：明确带符号，单位 %。
pub fn pct(v: f64) -> String {
    if !v.is_finite() {
        return "--".to_string();
    }
    format!("{v:+.2}%")
}

/// 资金费率这类极小的百分比：用 4 位，否则永远显示 0.00%。
pub fn pct_fine(v: f64) -> String {
    if !v.is_finite() {
        return "--".to_string();
    }
    format!("{:+.4}%", v)
}

pub const BEIJING_OFFSET: i32 = 8 * 3600;

/// 配置仍使用旧版数值；美国选项以标准时偏移标识区域，实际偏移按每个时间戳计算。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayZone {
    Beijing,
    Eastern,
    Central,
    Mountain,
    Pacific,
    Utc,
}
impl DisplayZone {
    pub const CHOICES: [Self; 2] = [Self::Beijing, Self::Pacific];
    pub const ALL: [Self; 6] = [
        Self::Beijing,
        Self::Eastern,
        Self::Central,
        Self::Mountain,
        Self::Pacific,
        Self::Utc,
    ];
    pub fn code(self) -> i32 {
        match self {
            Self::Beijing => BEIJING_OFFSET,
            Self::Eastern => -5 * 3600,
            Self::Central => -6 * 3600,
            Self::Mountain => -7 * 3600,
            Self::Pacific => -8 * 3600,
            Self::Utc => 0,
        }
    }
    pub fn from_code(code: i32) -> Option<Self> {
        Self::ALL.into_iter().find(|zone| zone.code() == code)
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::Beijing => "北京时间 UTC+8",
            Self::Eastern => "美国东部 ET · 纽约",
            Self::Central => "美国中部 CT · 芝加哥",
            Self::Mountain => "美国山地 MT · 丹佛",
            Self::Pacific => "太平洋时间 PT",
            Self::Utc => "UTC+0",
        }
    }
}
impl std::fmt::Display for DisplayZone {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.label())
    }
}

pub fn us_timezone(code: i32) -> Option<chrono_tz::Tz> {
    use chrono_tz::America;
    match DisplayZone::from_code(code)? {
        DisplayZone::Eastern => Some(America::New_York),
        DisplayZone::Central => Some(America::Chicago),
        DisplayZone::Mountain => Some(America::Denver),
        DisplayZone::Pacific => Some(America::Los_Angeles),
        _ => None,
    }
}

pub fn tz_label(code: i32) -> &'static str {
    DisplayZone::from_code(code)
        .unwrap_or(DisplayZone::Beijing)
        .label()
}

pub fn offset_at(ts: i64, code: i32) -> i32 {
    use chrono::Offset;
    us_timezone(code)
        .and_then(|zone| {
            chrono::DateTime::from_timestamp(ts, 0)
                .map(|dt| dt.with_timezone(&zone).offset().fix().local_minus_utc())
        })
        .unwrap_or(code)
}

pub fn tz_label_at(ts: i64, code: i32) -> String {
    if let Some((zone, dt)) = us_timezone(code).zip(chrono::DateTime::from_timestamp(ts, 0)) {
        format!(
            "{} · {}",
            tz_label(code),
            dt.with_timezone(&zone).format("%Z UTC%:z")
        )
    } else {
        tz_label(code).into()
    }
}

/// 对应本地日历日的起点；夏令时切换日可以是 23 或 25 小时。
pub fn day_start(ts: i64, code: i32) -> i64 {
    use chrono::TimeZone;
    if let Some((zone, dt)) = us_timezone(code).zip(chrono::DateTime::from_timestamp(ts, 0)) {
        let midnight = dt
            .with_timezone(&zone)
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap();
        if let Some(start) = zone.from_local_datetime(&midnight).earliest() {
            return start.timestamp();
        }
    }
    (ts + code as i64).div_euclid(86400) * 86400 - code as i64
}

/// 时间戳 → `HH:MM` / `MM-DD` / `MM-DD HH:MM` / `YYYY-MM-DD`。
/// 秒级时间戳 → ISO-8601（UTC，带毫秒位）。给脚本参数用，
/// 必须是机器可解析的格式，不能用界面上那种 21:33。
/// 只到分钟的时间：状态栏这种窄位置用，2026-11-11 20:00
pub fn date_short(ts: i64) -> String {
    let (y, m, d) = civil_from_days(ts.div_euclid(86_400));
    let secs = ts.rem_euclid(86_400);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60
    )
}

pub fn iso8601(ts: i64) -> String {
    let dt = chrono::DateTime::from_timestamp(ts, 0)
        .unwrap_or_else(|| chrono::DateTime::from_timestamp(0, 0).unwrap());
    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn time(ts: i64, tz_code: i32, style: TimeStyle) -> String {
    let t = ts + offset_at(ts, tz_code) as i64;
    let secs = t.rem_euclid(86_400);
    let (h, m) = (secs / 3600, (secs % 3600) / 60);
    let (y, mo, d) = civil_from_days(t.div_euclid(86_400));
    match style {
        TimeStyle::Hm => format!("{h:02}:{m:02}"),
        TimeStyle::Md => format!("{mo:02}-{d:02}"),
        TimeStyle::MdHm => format!("{mo:02}-{d:02} {h:02}:{m:02}"),
        TimeStyle::Full => format!("{y}-{mo:02}-{d:02} {h:02}:{m:02}:{:02}", secs % 60),
        TimeStyle::Date => format!("{y}-{mo:02}-{d:02}"),
        TimeStyle::YmdHm => format!("{y}-{mo:02}-{d:02} {h:02}:{m:02}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeStyle {
    Hm,
    Md,
    MdHm,
    Full,
    Date,
    YmdHm,
}

/// 1970 起的天数 → (年, 月, 日)。Howard Hinnant 的算法。
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timestamp(value: &str) -> i64 {
        chrono::DateTime::parse_from_rfc3339(value)
            .unwrap()
            .timestamp()
    }

    #[test]
    fn us_zones_follow_each_timestamps_summer_and_winter_offset() {
        let winter = timestamp("2026-01-15T12:00:00Z");
        let summer = timestamp("2026-07-15T12:00:00Z");
        for (zone, standard, daylight) in [
            (DisplayZone::Eastern, "07:00", "08:00"),
            (DisplayZone::Central, "06:00", "07:00"),
            (DisplayZone::Mountain, "05:00", "06:00"),
            (DisplayZone::Pacific, "04:00", "05:00"),
        ] {
            assert_eq!(time(winter, zone.code(), TimeStyle::Hm), standard);
            assert_eq!(time(summer, zone.code(), TimeStyle::Hm), daylight);
        }
        assert_eq!(time(summer, BEIJING_OFFSET, TimeStyle::Hm), "20:00");
    }

    #[test]
    fn dst_transition_skips_and_repeats_hours_with_the_correct_abbreviation() {
        let zone = DisplayZone::Eastern.code();
        assert_eq!(
            time(timestamp("2026-03-08T06:59:59Z"), zone, TimeStyle::Full),
            "2026-03-08 01:59:59"
        );
        assert_eq!(
            time(timestamp("2026-03-08T07:00:00Z"), zone, TimeStyle::Full),
            "2026-03-08 03:00:00"
        );
        let first = timestamp("2026-11-01T05:30:00Z");
        let second = timestamp("2026-11-01T06:30:00Z");
        assert_eq!(time(first, zone, TimeStyle::Hm), "01:30");
        assert_eq!(time(second, zone, TimeStyle::Hm), "01:30");
        assert!(tz_label_at(first, zone).contains("EDT UTC-04:00"));
        assert!(tz_label_at(second, zone).contains("EST UTC-05:00"));
        assert_eq!(day_start(first, zone), day_start(second, zone));
    }

    #[test]
    fn local_day_boundaries_follow_23_and_25_hour_days() {
        let zone = DisplayZone::Eastern.code();
        let spring = day_start(timestamp("2026-03-08T12:00:00Z"), zone);
        let after_spring = day_start(timestamp("2026-03-09T12:00:00Z"), zone);
        assert_eq!(after_spring - spring, 23 * 3600);
        let autumn = day_start(timestamp("2026-11-01T12:00:00Z"), zone);
        let after_autumn = day_start(timestamp("2026-11-02T12:00:00Z"), zone);
        assert_eq!(after_autumn - autumn, 25 * 3600);
    }

    #[test]
    fn price_uses_tick_decimals() {
        assert_eq!(price(74823.9, 0.1), "74,823.9");
        assert_eq!(price(0.5, 0.001), "0.500");
        assert_eq!(price(100.0, 1.0), "100");
        assert_eq!(price(1.25, 0.25), "1.25");
        assert_eq!(price(0.0125, 0.0005), "0.0125");
        assert_eq!(price(0.00000123, 0.00000001), "0.00000123");
        assert_eq!(price(0.0000000012, 0.0000000001), "0.0000000012");
    }

    #[test]
    fn compact_scales() {
        assert_eq!(compact(9_448_368.39), "9.45M");
        assert_eq!(compact(1234.5), "1.23K");
        assert_eq!(compact(12.345), "12.35");
    }

    #[test]
    fn pct_always_signed() {
        assert_eq!(pct(-0.52), "-0.52%");
        assert_eq!(pct(0.0), "+0.00%");
        // 注意：pct_fine 收的已经是"百分数"，资金费率 0.0000937 要乘 100 再传
        assert_eq!(pct_fine(0.0094), "+0.0094%");
    }

    #[test]
    fn thousands_grouping() {
        assert_eq!(with_thousands(1234567.0, 0), "1,234,567");
        assert_eq!(with_thousands(-1234.5, 1), "-1,234.5");
    }

    #[test]
    fn time_styles() {
        // 1_794_412_800 = 2026-11-11T16:00:00Z
        let ts = 1_794_412_800;
        assert_eq!(time(ts, 0, TimeStyle::Hm), "16:00");
        assert_eq!(time(ts, 0, TimeStyle::Md), "11-11");
        assert_eq!(time(ts, 0, TimeStyle::Date), "2026-11-11");
        // +8h 跨到第二天
        assert_eq!(time(ts, 8 * 3600, TimeStyle::Hm), "00:00");
        assert_eq!(time(ts, 8 * 3600, TimeStyle::Md), "11-12");
    }
    #[test]
    fn beijing_time_is_explicit_and_separate_from_a_historical_candle() {
        let current = chrono::DateTime::parse_from_rfc3339("2026-11-13T19:37:00+08:00")
            .unwrap()
            .timestamp();
        assert_eq!(time(current, BEIJING_OFFSET, TimeStyle::Hm), "19:37");
        assert_eq!(time(current - 7200, BEIJING_OFFSET, TimeStyle::Hm), "17:37");
        assert_eq!(time(current, 0, TimeStyle::Hm), "11:37");
        assert_eq!(tz_label(BEIJING_OFFSET), "北京时间 UTC+8");
        assert_eq!(tz_label(0), "UTC+0");
    }
}
