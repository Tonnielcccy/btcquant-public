//! UI 侧的数据模型。

use crate::client::BarDto;

/// 一个可交易标的（OKX instId）。
///
/// 以前这里是个 `Kind { Spot, Swap }` 枚举，`inst_id()` 里写死 `BTC-USDT`——
/// 于是"换个品种看看"这件事只能改代码。现在把 instId 本身当数据：
/// 现货是 `BTC-USDT`，永续是 `BTC-USDT-SWAP`，界面上切换只是换一个字符串，
/// 图表参数、研究选区、回测输入都从它派生。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Inst(String);

impl Default for Inst {
    fn default() -> Self {
        Self(Self::DEFAULT_ID.to_string())
    }
}

impl Inst {
    pub const DEFAULT_ID: &'static str = "BTC-USDT-SWAP";

    /// 解析各种写法：`btc/usdt`、`ETH-USDT-SWAP`、` xaut-usdt `。
    ///
    /// 只接受 `BASE-QUOTE` 与 `BASE-QUOTE-SWAP` 两种形状。不合法的输入返回
    /// `None`，让调用方决定"退回默认值"还是"报错"——配置里手改坏了不该
    /// 让程序打不开，但用户在搜索框里输错了应该被告知。
    pub fn parse(raw: &str) -> Option<Self> {
        let id = normalize(raw);
        let segments: Vec<&str> = id.split('-').collect();
        if !(2..=3).contains(&segments.len()) {
            return None;
        }
        if segments.iter().any(|s| s.is_empty()) {
            return None;
        }
        if segments.len() == 3 && segments[2] != "SWAP" {
            return None;
        }
        Some(Self(id))
    }

    pub fn new(raw: impl AsRef<str>) -> Self {
        Self::parse(raw.as_ref()).unwrap_or_default()
    }

    pub fn id(&self) -> &str {
        &self.0
    }

    /// 永续？界面据此决定显示资金费率、持仓量这类衍生数据。
    pub fn is_perp(&self) -> bool {
        self.0.ends_with("-SWAP")
    }

    pub fn kind_label(&self) -> &'static str {
        if self.is_perp() {
            "永续"
        } else {
            "现货"
        }
    }

    /// 去掉 `-SWAP` 的交易对本身，例如 `BTC-USDT`。
    pub fn family(&self) -> &str {
        self.0.strip_suffix("-SWAP").unwrap_or(&self.0)
    }

    pub fn base(&self) -> &str {
        self.family().split('-').next().unwrap_or(&self.0)
    }

    pub fn quote(&self) -> &str {
        self.family()
            .rsplit_once('-')
            .map(|(_, quote)| quote)
            .unwrap_or("")
    }

    /// `BTC/USDT`：不带现货/永续后缀，那是另一个维度。
    pub fn pair(&self) -> String {
        if self.quote().is_empty() {
            self.base().to_string()
        } else {
            format!("{}/{}", self.base(), self.quote())
        }
    }

    pub fn display(&self) -> String {
        format!("{} {}", self.pair(), self.kind_label())
    }

    /// 同一交易对的另一种形态（现货 ↔ 永续）。
    pub fn with_kind(&self, perp: bool) -> Self {
        let family = self.family();
        Self(if perp {
            format!("{family}-SWAP")
        } else {
            family.to_string()
        })
    }
}

/// 统一大小写与分隔符：`btc/usdt` → `BTC-USDT`。
fn normalize(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.trim().chars() {
        let c = ch.to_ascii_uppercase();
        if c.is_ascii_alphanumeric() {
            out.push(c);
        } else if matches!(c, '/' | '_' | ' ' | '.' | '-') && !out.is_empty() && !out.ends_with('-')
        {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod inst_tests {
    use super::*;

    #[test]
    fn parses_the_shapes_a_user_actually_types() {
        assert_eq!(Inst::parse("btc-usdt").unwrap().id(), "BTC-USDT");
        assert_eq!(Inst::parse(" btc/usdt ").unwrap().id(), "BTC-USDT");
        assert_eq!(Inst::parse("ETH_USDT_SWAP").unwrap().id(), "ETH-USDT-SWAP");
        // 没有分隔符的写法（XAUUSDT）猜不出 base/quote 从哪断，
        // 只能走搜索接口由交易所目录来解析
        for bad in [
            "",
            "  ",
            "BTC",
            "XAUUSDT",
            "BTC-",
            "-BTC",
            "BTC-USDT-FUTURES",
        ] {
            assert!(Inst::parse(bad).is_none(), "{bad}");
        }
        // 多余的分隔符是宽容的：手输时很容易多敲一个斜杠
        assert_eq!(Inst::parse("btc--usdt").unwrap().id(), "BTC-USDT");
        assert_eq!(Inst::parse("BTC / USDT").unwrap().id(), "BTC-USDT");
    }

    #[test]
    fn kind_and_pair_are_derived_from_the_id() {
        let spot = Inst::new("BTC-USDT");
        assert!(!spot.is_perp());
        assert_eq!(spot.kind_label(), "现货");
        assert_eq!(spot.pair(), "BTC/USDT");
        assert_eq!(spot.base(), "BTC");
        assert_eq!(spot.quote(), "USDT");
        assert_eq!(spot.display(), "BTC/USDT 现货");

        let perp = spot.with_kind(true);
        assert_eq!(perp.id(), "BTC-USDT-SWAP");
        assert!(perp.is_perp());
        assert_eq!(perp.pair(), "BTC/USDT");
        assert_eq!(perp.family(), "BTC-USDT");
        assert_eq!(perp.with_kind(false), spot);
    }

    #[test]
    fn default_is_the_btc_perp_that_settings_assume() {
        assert_eq!(Inst::default().id(), Inst::DEFAULT_ID);
        assert!(Inst::default().is_perp());
        assert_eq!(Inst::new("垃圾输入"), Inst::default());
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Market,
    Research,
    Backtest,
    Paper,
    Settings,
}

impl Page {
    pub const ALL: [Page; 5] = [
        Page::Market,
        Page::Research,
        Page::Backtest,
        Page::Paper,
        Page::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Page::Market => "行情",
            Page::Research => "研究",
            Page::Backtest => "回测",
            Page::Paper => "模拟",
            Page::Settings => "设置",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Page::Market => "▤",
            Page::Research => "✎",
            Page::Backtest => "↺",
            Page::Paper => "◈",
            Page::Settings => "⚙",
        }
    }
}

pub use market_timeframe::Timeframe;

#[cfg(test)]
mod timeframe_tests {
    use super::*;
    #[test]
    fn every_integer_minute_round_trips_between_one_minute_and_one_day() {
        for n in 1..=1440 {
            let tf = Timeframe::parse(&format!("{n}m")).unwrap();
            assert_eq!(tf.seconds(), n * 60);
            assert_eq!(Timeframe::parse(&tf.code()).unwrap(), tf);
        }
        assert_eq!(Timeframe::parse("90m").unwrap().seconds(), 5400);
        assert_eq!(Timeframe::parse("2H").unwrap().seconds(), 7200);
        assert_eq!(Timeframe::parse(" 1d ").unwrap(), Timeframe::D1);
        assert_eq!(Timeframe::parse("37").unwrap().code(), "37m");
    }
    #[test]
    fn invalid_periods_do_not_overflow_or_change_to_a_default() {
        for bad in [
            "",
            "0m",
            "1441m",
            "-1m",
            "1.5h",
            "2d",
            "25h",
            "9223372036854775807d",
            "七分钟",
            "+5m",
        ] {
            assert!(Timeframe::parse(bad).is_err(), "{bad}");
        }
    }
}

/// 研究信号点（策略/因子算出来的买卖点）。
#[derive(Debug, Clone, PartialEq)]
pub struct Signal {
    pub ts: i64,
    pub price: f64,
    /// true = 看多/买，false = 看空/卖
    pub up: bool,
    pub label: String,
}

/// 成交标记（回测或实盘）。
#[derive(Debug, Clone, PartialEq)]
pub struct TradeMark {
    pub ts: i64,
    pub price: f64,
    pub long: bool,
    pub entry: bool,
    /// 这笔的盈亏（仅出场有意义；进场传 0）
    pub pnl: f64,
}

/// 图表上的一段时间区间：研究/回测的输入参数就是这三个字段。
///
/// 品种和周期都来自当前图表，时间区间来自图上框选——这样"看到的"
/// 和"跑批用的"是同一份参数，不会出现界面上是 1m、脚本里还是 1h 的错配。
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub inst: String,
    pub tf: String,
    pub from: i64,
    pub to: i64,
}

impl Selection {
    pub fn bars(&self, tf_secs: i64) -> i64 {
        if tf_secs <= 0 {
            return 0;
        }
        ((self.to - self.from) / tf_secs).max(0)
    }

    /// 研究生效的 Python 参数块（直接贴进编辑器就能跑）。
    pub fn python_snippet(&self) -> String {
        format!(
            "# ---- 图表选区（品种 / 周期 / 区间）\n\
             INST = \"{}\"\n\
             TF   = \"{}\"\n\
             START = \"{}\"\n\
             END   = \"{}\"\n",
            self.inst,
            self.tf,
            crate::fmt::iso8601(self.from),
            crate::fmt::iso8601(self.to),
        )
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bar {
    pub ts: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub vol: f64,
    pub closed: bool,
}

impl Bar {
    pub fn from_dto(d: &BarDto) -> Self {
        Self {
            ts: d.ts,
            open: d.o.parse().unwrap_or_default(),
            high: d.h.parse().unwrap_or_default(),
            low: d.l.parse().unwrap_or_default(),
            close: d.c.parse().unwrap_or_default(),
            vol: d.v.parse().unwrap_or_default(),
            closed: d.closed,
        }
    }
}

/// 内置 Python 运行时的输出。
#[derive(Debug, Clone)]
pub struct PyOutput {
    pub ok: bool,
    pub stdout: String,
}

/// 数据加载状态。
///
/// 之前界面上只有一个 `status: String`，加载中、成功、失败混在一起，
/// 用户看不出"图是空的"还是"还没加载完"。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadState {
    Idle,
    Loading,
    Ready,
    Failed(String),
}

impl Default for LoadState {
    fn default() -> Self {
        LoadState::Idle
    }
}

impl LoadState {
    pub fn is_loading(&self) -> bool {
        matches!(self, LoadState::Loading)
    }
}
