//! 标的搜索。
//!
//! 交易所的 instId 是 `BASE-QUOTE` / `BASE-QUOTE-SWAP`，而人会写成
//! `BTCUSDT`、`btc/usdt`、`XAU`。这两种写法接起来之前，"换个品种看着"
//! 得改代码；接起来之后，界面上随手输一个名字就能切过去。
//!
//! 排序逻辑放在这里而不是 HTTP handler 里，是因为它是**唯一**决定
//! "用户能不能找到想要的标的"的地方：纯函数可以直接单测，不用起服务、
//! 不用连数据库、不用等行情。
//!
//! 一个具体例子：用户输入 `XAUUSDT`（币安写法）。OKX 没有 XAU-USDT，
//! 只有 `XAUT-USDT`（Tether Gold）。这里靠"报价货币切分 + base 前缀匹配"
//! 把它排到第一，而不是返回空列表让用户自己猜。

use serde::{Deserialize, Serialize};

/// 交易所目录里的一条。只保留搜索与展示需要的字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolEntry {
    pub inst_id: String,
    /// `SPOT` / `SWAP`
    pub inst_type: String,
    pub base_ccy: String,
    pub quote_ccy: String,
    /// `live` / `suspend` / `preopen` …
    pub state: String,
}

impl SymbolEntry {
    pub fn is_swap(&self) -> bool {
        self.inst_type.eq_ignore_ascii_case("SWAP")
    }

    pub fn is_live(&self) -> bool {
        self.state.eq_ignore_ascii_case("live")
    }
}

/// 常见计价货币。长的排前面：`BTCUSDT` 要先切出 `USDT` 再切 `USD` 逻辑。
const QUOTES: &[&str] = &[
    "USDT", "USDC", "TUSD", "BUSD", "DAI", "USD", "EUR", "TRY", "BRL", "AUD", "GBP", "BTC", "ETH",
    "OKB",
];

/// 搜索框为空时给谁。既是"最近常看"，也是新用户的第一课。
pub const POPULAR: &[&str] = &[
    "BTC-USDT",
    "BTC-USDT-SWAP",
    "ETH-USDT",
    "ETH-USDT-SWAP",
    "SOL-USDT",
    "XRP-USDT",
    "DOGE-USDT",
    // 黄金：OKX 同时有原生 XAU 永续和代币化黄金 XAUT / PAXG
    "XAU-USDT-SWAP",
    "XAUT-USDT",
    "PAXG-USDT",
];

/// 俗称 → 交易所真正用的币种代号。
///
/// 交易所只认代号（`XAU`、`BTC`），它不知道"黄金"、"gold" 是什么。
/// 这一张表很小，但决定了"用日常叫法找一个品种"能不能成立：
/// 输 `gold` 而拿到空列表，用户只会以为搜索坏了。
const ALIASES: &[(&str, &str)] = &[
    ("GOLD", "XAU"),
    ("黄金", "XAU"),
    ("SILVER", "XAG"),
    ("白银", "XAG"),
    ("比特币", "BTC"),
    ("大饼", "BTC"),
    ("以太坊", "ETH"),
    ("以太", "ETH"),
];

/// 按相关度排序的搜索结果。
///
/// `entries` 是交易所目录（现货 + 永续），`raw` 是用户输入，`limit` 截断条数。
pub fn search(entries: &[SymbolEntry], raw: &str, limit: usize) -> Vec<SymbolEntry> {
    let limit = limit.clamp(1, 50);
    let query = Query::parse(&expand_aliases(&normalize(raw)));
    if query.compact.is_empty() {
        return popular(entries, limit);
    }

    let mut scored: Vec<(i64, &SymbolEntry)> = entries
        .iter()
        .filter_map(|entry| query.score(entry).map(|score| (score, entry)))
        .collect();

    // 分数相同的按"名字短的优先、字典序"排，保证同样的输入永远同样的顺序
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.inst_id.len().cmp(&b.1.inst_id.len()))
            .then_with(|| a.1.inst_id.cmp(&b.1.inst_id))
    });

    scored
        .into_iter()
        .take(limit)
        .map(|(_, entry)| entry.clone())
        .collect()
}

/// 把用户输入拆成（base, quote）候选。
#[derive(Debug)]
struct Query {
    /// 归一化后的原文，例如 `BTC-USDT-SWAP`
    raw: String,
    /// 去掉分隔符的形态，例如 `BTCUSDTSWAP`
    compact: String,
    base: Option<String>,
    quote: Option<String>,
}

impl Query {
    fn parse(raw: &str) -> Self {
        let raw = normalize(raw);
        let compact = raw.replace('-', "");

        let (base, quote) = {
            let mut parts = raw.split('-').filter(|p| !p.is_empty());
            match (parts.next(), parts.next()) {
                (Some(base), Some(quote)) => (Some(base.to_string()), Some(quote.to_string())),
                (Some(token), None) => match split_quote(token) {
                    Some((base, quote)) => (Some(base), Some(quote)),
                    None => (Some(token.to_string()), None),
                },
                _ => (None, None),
            }
        };

        Self {
            raw,
            compact,
            base,
            quote,
        }
    }

    /// 给一条目录记录打分。`None` = 完全不相关（不返回）。
    fn score(&self, entry: &SymbolEntry) -> Option<i64> {
        let id = normalize(&entry.inst_id);
        let compact_id = id.replace('-', "");
        let base = normalize(&entry.base_ccy);
        let quote = normalize(&entry.quote_ccy);
        let query_base = self.base.as_deref().unwrap_or_default();
        let quote_matches = self.quote.as_deref().is_none_or(|q| q == quote);

        let mut score = if id == self.raw || compact_id == self.compact {
            // 用户直接写了 instId：原样命中
            1000
        } else if quote_matches && !query_base.is_empty() && query_base == base {
            // 交易对完全命中（BTC → BTC-USDT / BTC-USDT-SWAP）
            900
        } else if self.quote.is_none() && !query_base.is_empty() && base.starts_with(query_base) {
            // 只给了 base 的一半：XAU → XAUT
            700 - (base.len() as i64 - query_base.len() as i64)
        } else if quote_matches && !query_base.is_empty() && base.starts_with(query_base) {
            // 给了 base+quote，但 base 只是前缀：XAUUSDT → XAUT-USDT
            600 - (base.len() as i64 - query_base.len() as i64)
        } else if quote_matches && !query_base.is_empty() && base.contains(query_base) {
            400
        } else if self.quote.is_none() && !query_base.is_empty() && quote == query_base {
            // 以这个币计价的交易对（搜 BTC 顺带给出 ETH-BTC），但排在所有
            // BTC 本位的交易对后面——用户搜 BTC 大概率不是想买 ETH
            350
        } else if query_base.len() >= 3
            && (id.contains(&self.raw) || compact_id.contains(&self.compact))
        {
            300
        } else {
            return None;
        };

        // 同分时的口味：USDT 本位最常用，在架优先，现货优先（只差一点点，
        // 用户输 BTC-USDT 时现货必须排在永续前面）
        if quote == "USDT" {
            score += 40;
        } else if quote == "USDC" {
            score += 25;
        }
        if entry.is_live() {
            score += 20;
        }
        score += if entry.is_swap() { -5 } else { 3 };

        Some(score)
    }
}

fn popular(entries: &[SymbolEntry], limit: usize) -> Vec<SymbolEntry> {
    let mut out: Vec<SymbolEntry> = POPULAR
        .iter()
        .filter_map(|want| entries.iter().find(|e| e.inst_id == *want).cloned())
        .take(limit)
        .collect();

    // 目录里一个热门都没有（首次启动、或者全被下架）时，别给一个空面板
    if out.is_empty() {
        out = entries
            .iter()
            .filter(|e| e.is_live() && e.quote_ccy.eq_ignore_ascii_case("USDT"))
            .take(limit)
            .cloned()
            .collect();
    }
    out
}

/// 逐段把俗称换成代号：`黄金/USDT` → `XAU-USDT`。
///
/// 只按 `-` 分段替换，不做子串替换——否则 `GOLDEN-USDT` 之类会被误伤。
fn expand_aliases(normalized: &str) -> String {
    normalized
        .split('-')
        .map(|segment| {
            ALIASES
                .iter()
                .find(|(from, _)| *from == segment)
                .map(|(_, to)| *to)
                .unwrap_or(segment)
        })
        .collect::<Vec<_>>()
        .join("-")
}

/// 统一大小写与分隔符：`btc/usdt` → `BTC-USDT`。
///
/// 非 ASCII 的字母（中文、日文）要保留：`黄金` 得能被俗称表认出来。
fn normalize(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.trim().chars() {
        let c = ch.to_ascii_uppercase();
        if c.is_alphanumeric() {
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

/// `BTCUSDT` → (`BTC`, `USDT`)：按已知报价货币最长后缀切分。
fn split_quote(token: &str) -> Option<(String, String)> {
    for quote in QUOTES {
        if let Some(base) = token.strip_suffix(quote) {
            if !base.is_empty() {
                return Some((base.to_string(), (*quote).to_string()));
            }
        }
    }
    None
}

/// 分钟周期 → OKX 原生 K 线周期。
///
/// 能直接取就别自己聚合：小时线/日线的对齐由交易所保证，自己按 UTC 聚合
/// 在非整点周期（7m、90m）上也可以用，但根数会少一个量级。
pub fn okx_bar(minutes: i64) -> Option<&'static str> {
    Some(match minutes {
        1 => "1m",
        3 => "3m",
        5 => "5m",
        15 => "15m",
        30 => "30m",
        60 => "1H",
        120 => "2H",
        240 => "4H",
        360 => "6Hutc",
        720 => "12Hutc",
        1440 => "1Dutc",
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, ty: &str, base: &str, quote: &str) -> SymbolEntry {
        SymbolEntry {
            inst_id: id.into(),
            inst_type: ty.into(),
            base_ccy: base.into(),
            quote_ccy: quote.into(),
            state: "live".into(),
        }
    }

    fn catalog() -> Vec<SymbolEntry> {
        vec![
            entry("BTC-USDT", "SPOT", "BTC", "USDT"),
            entry("BTC-USDT-SWAP", "SWAP", "BTC", "USDT"),
            entry("BTC-USDC", "SPOT", "BTC", "USDC"),
            entry("ETH-USDT", "SPOT", "ETH", "USDT"),
            entry("ETH-USDT-SWAP", "SWAP", "ETH", "USDT"),
            entry("ETH-BTC", "SPOT", "ETH", "BTC"),
            entry("XAUT-USDT", "SPOT", "XAUT", "USDT"),
            entry("XAUT-USDT-SWAP", "SWAP", "XAUT", "USDT"),
            entry("XAU-USDT-SWAP", "SWAP", "XAU", "USDT"),
            entry("PAXG-USDT", "SPOT", "PAXG", "USDT"),
            entry("SOL-USDT", "SPOT", "SOL", "USDT"),
        ]
    }

    #[test]
    fn binance_style_gold_ticker_finds_okx_tokenized_gold() {
        // `XAUUSDT` 是币安写法。OKX 上确实有 `XAU-USDT-SWAP`（黄金永续），
        // 所以完全匹配排在第一位；`XAUT-USDT`（Tether Gold）退到第二。
        let hits = search(&catalog(), "XAUUSDT", 5);
        assert_eq!(hits[0].inst_id, "XAU-USDT-SWAP", "{hits:?}");
        assert_eq!(hits[1].inst_id, "XAUT-USDT", "{hits:?}");
        assert!(hits.iter().all(|h| h.base_ccy.starts_with("XAU")));
    }

    #[test]
    fn bare_base_prefers_spot_then_swap() {
        let hits = search(&catalog(), "btc", 5);
        assert_eq!(hits[0].inst_id, "BTC-USDT");
        assert_eq!(hits[1].inst_id, "BTC-USDT-SWAP");
        assert_eq!(hits[2].inst_id, "BTC-USDC");

        // BTC 本位的交易对必须全部排在前面；以 BTC 计价的交易对
        // （ETH-BTC）可以出现在后面，但不能挤到前面去
        let base_count = hits.iter().take_while(|h| h.base_ccy == "BTC").count();
        assert!(base_count >= 3, "{hits:?}");
        if let Some(pos) = hits.iter().position(|h| h.inst_id == "ETH-BTC") {
            assert!(pos >= base_count, "{hits:?}");
        }
    }

    #[test]
    fn everyday_names_find_the_real_ticker() {
        // 输 "gold" 拿到空列表，用户只会以为搜索坏了
        let hits = search(&catalog(), "gold", 5);
        assert!(!hits.is_empty(), "别名没生效");
        assert_eq!(hits[0].base_ccy, "XAU", "{hits:?}");

        let hits = search(&catalog(), "黄金", 5);
        assert_eq!(hits[0].base_ccy, "XAU", "{hits:?}");

        // 别名只按段替换：`黄金/USDT` 应该同时定住报价货币
        let hits = search(&catalog(), "黄金/USDT", 5);
        assert_eq!(hits[0].inst_id, "XAU-USDT-SWAP", "{hits:?}");
        assert!(hits.iter().all(|h| h.quote_ccy == "USDT"), "{hits:?}");

        // 不许把别的币误伤成 XAU
        assert!(search(&catalog(), "GOLDEN-USDT", 5).is_empty());
    }

    #[test]
    fn exact_inst_id_wins_regardless_of_punctuation() {
        for raw in [
            "ETH-USDT-SWAP",
            "eth/usdt/swap",
            "ETH USDT SWAP",
            "ethusdtswap",
        ] {
            let hits = search(&catalog(), raw, 3);
            assert_eq!(hits[0].inst_id, "ETH-USDT-SWAP", "{raw}");
        }
        assert_eq!(search(&catalog(), "ETH-BTC", 1)[0].inst_id, "ETH-BTC");
    }

    #[test]
    fn empty_query_returns_a_usable_popular_list() {
        let hits = search(&catalog(), "   ", 10);
        assert_eq!(hits[0].inst_id, "BTC-USDT");
        assert!(hits.iter().any(|h| h.inst_id == "XAUT-USDT"));
        assert!(hits.len() <= 10);

        // 目录里没有热门品种时，退回 USDT 现货，而不是空列表
        let small = vec![entry("FOO-USDT", "SPOT", "FOO", "USDT")];
        assert_eq!(search(&small, "", 5)[0].inst_id, "FOO-USDT");
    }

    #[test]
    fn unknown_and_hostile_input_never_panics_or_matches_everything() {
        for raw in ["", " ", "!!!", "😀", "--", "ZZZ", "XAU/USDT  "] {
            let hits = search(&catalog(), raw, 5);
            assert!(hits.len() <= 5);
            if raw.trim().is_empty() || raw == "--" || raw == "!!!" || raw == "😀" {
                assert!(!hits.is_empty(), "{raw} 应回退到热门列表");
            } else {
                assert!(
                    hits.iter().all(|h| h.inst_id.contains("XAU")),
                    "{raw}: {hits:?}"
                );
            }
        }
    }

    #[test]
    fn limit_is_respected_and_results_are_stable() {
        let a = search(&catalog(), "btc", 2);
        let b = search(&catalog(), "btc", 2);
        assert_eq!(a.len(), 2);
        assert_eq!(a, b, "同样的输入必须给同样的顺序");
    }

    #[test]
    fn normalize_handles_common_input_shapes() {
        assert_eq!(normalize(" btc/usdt "), "BTC-USDT");
        assert_eq!(normalize("btc_usdt"), "BTC-USDT");
        assert_eq!(normalize("BTC--USDT"), "BTC-USDT");
        assert_eq!(normalize("BTC-USDT-"), "BTC-USDT");
        assert_eq!(split_quote("BTCUSDT"), Some(("BTC".into(), "USDT".into())));
        assert_eq!(split_quote("XAU"), None);
    }

    #[test]
    fn timeframe_mapping_covers_okx_native_bars() {
        assert_eq!(okx_bar(1), Some("1m"));
        assert_eq!(okx_bar(60), Some("1H"));
        assert_eq!(okx_bar(240), Some("4H"));
        assert_eq!(okx_bar(360), Some("6Hutc"));
        assert_eq!(okx_bar(720), Some("12Hutc"));
        assert_eq!(okx_bar(1440), Some("1Dutc"));
        // 7m / 90m 这类 OKX 没有，必须由 1m 聚合
        assert_eq!(okx_bar(7), None);
        assert_eq!(okx_bar(90), None);
    }
}
