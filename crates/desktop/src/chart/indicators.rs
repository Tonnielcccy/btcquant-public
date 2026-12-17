//! Chart indicators based on https://github.com/mpquant/MyTT/blob/main/MyTT.py.
//! Keep calculations independent of the viewport: panning must not reseed an EMA.

use serde::{Deserialize, Serialize};

use crate::model::Bar;

type Values = Vec<Option<f64>>;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
pub struct Selection {
    pub ma: bool,
    pub ema: bool,
    pub boll: bool,
    pub panes: PaneLayout,
    pub params: Parameters,
}

impl<'de> Deserialize<'de> for Selection {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Saved {
            ma: bool,
            ema: bool,
            boll: bool,
            params: Parameters,
            panes: Option<PaneLayout>,
            pane: Pane,
        }
        let saved = Saved::deserialize(deserializer)?;
        let mut panes = saved.panes.unwrap_or_default();
        if saved.panes.is_none() {
            panes.set_enabled(saved.pane, true);
        }
        Ok(Self {
            ma: saved.ma,
            ema: saved.ema,
            boll: saved.boll,
            params: saved.params,
            panes: panes.sanitized(),
        })
    }
}

pub const MIN_PANE_HEIGHT: f32 = 64.0;
pub const MAX_PANE_HEIGHT: f32 = 400.0;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaneConfig {
    pub enabled: bool,
    pub height: f32,
}

impl Default for PaneConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            height: 120.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PaneLayout {
    pub macd: PaneConfig,
    pub kdj: PaneConfig,
    pub rsi: PaneConfig,
    pub atr: PaneConfig,
    pub cci: PaneConfig,
    pub order: [Pane; 5],
}

impl Default for PaneLayout {
    fn default() -> Self {
        Self {
            macd: PaneConfig::default(),
            kdj: PaneConfig::default(),
            rsi: PaneConfig::default(),
            atr: PaneConfig::default(),
            cci: PaneConfig::default(),
            order: Pane::KINDS,
        }
    }
}

impl PaneLayout {
    pub fn get(self, pane: Pane) -> PaneConfig {
        match pane {
            Pane::Macd => self.macd,
            Pane::Kdj => self.kdj,
            Pane::Rsi => self.rsi,
            Pane::Atr => self.atr,
            Pane::Cci => self.cci,
            Pane::None => PaneConfig::default(),
        }
    }

    fn get_mut(&mut self, pane: Pane) -> Option<&mut PaneConfig> {
        match pane {
            Pane::Macd => Some(&mut self.macd),
            Pane::Kdj => Some(&mut self.kdj),
            Pane::Rsi => Some(&mut self.rsi),
            Pane::Atr => Some(&mut self.atr),
            Pane::Cci => Some(&mut self.cci),
            Pane::None => None,
        }
    }

    pub fn set_enabled(&mut self, pane: Pane, enabled: bool) {
        if let Some(config) = self.get_mut(pane) {
            config.enabled = enabled;
        }
    }

    pub fn set_height(&mut self, pane: Pane, height: f32) {
        if let Some(config) = self.get_mut(pane) {
            config.height = if height.is_finite() {
                height.clamp(MIN_PANE_HEIGHT, MAX_PANE_HEIGHT)
            } else {
                120.0
            };
        }
    }

    pub fn active(self) -> impl Iterator<Item = Pane> {
        self.order
            .into_iter()
            .filter(move |&pane| self.get(pane).enabled)
    }

    pub fn sanitized(mut self) -> Self {
        let mut order = Pane::KINDS;
        let mut len = 0;
        for pane in self.order.into_iter().chain(Pane::KINDS) {
            if pane != Pane::None && !order[..len].contains(&pane) {
                order[len] = pane;
                len += 1;
            }
        }
        self.order = order;
        for pane in Pane::KINDS {
            self.set_height(pane, self.get(pane).height);
        }
        self
    }

    pub fn move_to(&mut self, pane: Pane, target: Pane) {
        if pane == target || !self.get(pane).enabled || !self.get(target).enabled {
            return;
        }
        let Some(from) = self.order.iter().position(|&p| p == pane) else {
            return;
        };
        let Some(to) = self.order.iter().position(|&p| p == target) else {
            return;
        };
        if from < to {
            self.order.copy_within(from + 1..=to, from);
        } else {
            self.order.copy_within(to..from, to + 1);
        }
        self.order[to] = pane;
    }
}

pub const MAX_PERIOD: usize = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Parameters {
    pub ma: [usize; 3],
    pub ema: [usize; 2],
    pub boll_period: usize,
    pub boll_multiplier: f64,
    pub macd: [usize; 3],
    pub kdj: [usize; 3],
    pub rsi: usize,
    pub atr: usize,
    pub cci: usize,
}

impl Default for Parameters {
    fn default() -> Self {
        Self {
            ma: [5, 10, 20],
            ema: [12, 50],
            boll_period: 20,
            boll_multiplier: 2.0,
            macd: [12, 26, 9],
            kdj: [9, 3, 3],
            rsi: 24,
            atr: 20,
            cci: 14,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Parameter {
    Ma1,
    Ma2,
    Ma3,
    Ema1,
    Ema2,
    BollPeriod,
    BollMultiplier,
    MacdFast,
    MacdSlow,
    MacdSignal,
    KdjPeriod,
    KdjK,
    KdjD,
    Rsi,
    Atr,
    Cci,
}

impl Parameter {
    pub const ALL: [Self; 16] = [
        Self::Ma1,
        Self::Ma2,
        Self::Ma3,
        Self::Ema1,
        Self::Ema2,
        Self::BollPeriod,
        Self::BollMultiplier,
        Self::MacdFast,
        Self::MacdSlow,
        Self::MacdSignal,
        Self::KdjPeriod,
        Self::KdjK,
        Self::KdjD,
        Self::Rsi,
        Self::Atr,
        Self::Cci,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Ma1 | Self::Ema1 => "周期 1",
            Self::Ma2 | Self::Ema2 => "周期 2",
            Self::Ma3 => "周期 3",
            Self::BollPeriod | Self::Rsi | Self::Atr | Self::Cci => "周期",
            Self::BollMultiplier => "标准差倍数",
            Self::MacdFast => "快线周期",
            Self::MacdSlow => "慢线周期",
            Self::MacdSignal => "信号周期",
            Self::KdjPeriod => "RSV 周期",
            Self::KdjK => "K 平滑周期",
            Self::KdjD => "D 平滑周期",
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Ma1 | Self::Ma2 | Self::Ma3 => "MA",
            Self::Ema1 | Self::Ema2 => "EMA",
            Self::BollPeriod | Self::BollMultiplier => "BOLL",
            Self::MacdFast | Self::MacdSlow | Self::MacdSignal => "MACD",
            Self::KdjPeriod | Self::KdjK | Self::KdjD => "KDJ",
            Self::Rsi => "RSI",
            Self::Atr => "ATR",
            Self::Cci => "CCI",
        }
    }
}

impl Parameters {
    fn period_mut(&mut self, field: Parameter) -> &mut usize {
        match field {
            Parameter::Ma1 => &mut self.ma[0],
            Parameter::Ma2 => &mut self.ma[1],
            Parameter::Ma3 => &mut self.ma[2],
            Parameter::Ema1 => &mut self.ema[0],
            Parameter::Ema2 => &mut self.ema[1],
            Parameter::BollPeriod => &mut self.boll_period,
            Parameter::MacdFast => &mut self.macd[0],
            Parameter::MacdSlow => &mut self.macd[1],
            Parameter::MacdSignal => &mut self.macd[2],
            Parameter::KdjPeriod => &mut self.kdj[0],
            Parameter::KdjK => &mut self.kdj[1],
            Parameter::KdjD => &mut self.kdj[2],
            Parameter::Rsi => &mut self.rsi,
            Parameter::Atr => &mut self.atr,
            Parameter::Cci => &mut self.cci,
            Parameter::BollMultiplier => unreachable!("multiplier is not a period"),
        }
    }

    pub fn text(mut self, field: Parameter) -> String {
        if matches!(field, Parameter::BollMultiplier) {
            self.boll_multiplier.to_string()
        } else {
            self.period_mut(field).to_string()
        }
    }

    pub fn set_text(&mut self, field: Parameter, text: &str) -> Result<(), String> {
        if matches!(field, Parameter::BollMultiplier) {
            let value = text
                .trim()
                .parse::<f64>()
                .ok()
                .filter(|v| v.is_finite() && (0.1..=20.0).contains(v))
                .ok_or_else(|| "BOLL 标准差倍数须在 0.1–20 之间".to_string())?;
            self.boll_multiplier = value;
        } else {
            let value = text
                .trim()
                .parse::<usize>()
                .ok()
                .filter(|v| (1..=MAX_PERIOD).contains(v))
                .ok_or_else(|| {
                    format!(
                        "{} {}须为 1–{MAX_PERIOD} 的整数",
                        field.name(),
                        field.label()
                    )
                })?;
            *self.period_mut(field) = value;
        }
        Ok(())
    }

    pub fn validate(self) -> Result<(), String> {
        let mut checked = Self::default();
        for field in Parameter::ALL {
            checked.set_text(field, &self.text(field))?;
        }
        if self.macd[0] >= self.macd[1] {
            return Err("MACD 快线周期必须小于慢线周期".into());
        }
        Ok(())
    }

    /// Old JSON files gain defaults; invalid hand-edited values cannot reach chart loops.
    pub fn sanitized(mut self) -> Self {
        for field in Parameter::ALL {
            if !matches!(field, Parameter::BollMultiplier) {
                let value = self.period_mut(field);
                *value = (*value).clamp(1, MAX_PERIOD);
            }
        }
        self.boll_multiplier = if self.boll_multiplier.is_finite() {
            self.boll_multiplier.clamp(0.1, 20.0)
        } else {
            2.0
        };
        if self.macd[0] >= self.macd[1] {
            self.macd[0] = 12;
            self.macd[1] = 26;
        }
        self
    }

    pub fn pane_label(self, pane: Pane) -> String {
        match pane {
            Pane::None => "无".into(),
            Pane::Macd => format!("MACD ({},{},{})", self.macd[0], self.macd[1], self.macd[2]),
            Pane::Kdj => format!("KDJ ({},{},{})", self.kdj[0], self.kdj[1], self.kdj[2]),
            Pane::Rsi => format!("RSI ({})", self.rsi),
            Pane::Atr => format!("ATR ({})", self.atr),
            Pane::Cci => format!("CCI ({})", self.cci),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub enum Overlay {
    Ma,
    Ema,
    Boll,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pane {
    Macd,
    Kdj,
    Rsi,
    Atr,
    Cci,
    #[default]
    #[serde(other)]
    None,
}

impl Pane {
    pub const KINDS: [Self; 5] = [Self::Macd, Self::Kdj, Self::Rsi, Self::Atr, Self::Cci];

    pub fn index(self) -> Option<usize> {
        Self::KINDS.iter().position(|&pane| pane == self)
    }

    pub fn parameters(self) -> &'static [Parameter] {
        use Parameter::*;
        match self {
            Self::None => &[],
            Self::Macd => &[MacdFast, MacdSlow, MacdSignal],
            Self::Kdj => &[KdjPeriod, KdjK, KdjD],
            Self::Rsi => &[Rsi],
            Self::Atr => &[Atr],
            Self::Cci => &[Cci],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "无",
            Self::Macd => "MACD",
            Self::Kdj => "KDJ",
            Self::Rsi => "RSI",
            Self::Atr => "ATR",
            Self::Cci => "CCI",
        }
    }

    pub fn levels(self) -> &'static [f64] {
        match self {
            Self::Macd => &[0.0],
            Self::Kdj => &[20.0, 80.0],
            Self::Rsi => &[30.0, 70.0],
            Self::Cci => &[-100.0, 0.0, 100.0],
            _ => &[],
        }
    }
}

impl Selection {
    pub fn clear(&mut self) {
        self.ma = false;
        self.ema = false;
        self.boll = false;
        for pane in Pane::KINDS {
            self.panes.set_enabled(pane, false);
        }
    }

    pub fn count(self) -> usize {
        usize::from(self.ma)
            + usize::from(self.ema)
            + usize::from(self.boll)
            + self.panes.active().count()
    }

    pub fn toggle(&mut self, overlay: Overlay, enabled: bool) {
        match overlay {
            Overlay::Ma => self.ma = enabled,
            Overlay::Ema => self.ema = enabled,
            Overlay::Boll => self.boll = enabled,
        }
    }
}

#[derive(Default)]
pub struct Series {
    pub overlays: Vec<Line>,
    pub panes: Vec<PaneSeries>,
}

pub struct PaneSeries {
    pub kind: Pane,
    pub lines: Vec<Line>,
    pub histogram: Values,
}

pub struct Line {
    pub label: String,
    pub values: Values,
    pub color: usize,
}

impl Line {
    fn new(label: impl Into<String>, values: Values, color: usize) -> Self {
        Self {
            label: label.into(),
            values,
            color,
        }
    }
}

/// Pandas ewm(adjust=False, ignore_na=False), including gaps and first-value seeding.
fn smooth(values: &[Option<f64>], alpha: f64) -> Values {
    let mut previous = None;
    let mut weight = 1.0;
    values
        .iter()
        .map(|&value| {
            if let Some(old) = previous {
                weight *= 1.0 - alpha;
                if let Some(value) = value {
                    previous = Some((weight * old + alpha * value) / (weight + alpha));
                    weight = 1.0;
                }
            } else if value.is_some() {
                previous = value;
            }
            previous
        })
        .collect()
}

fn mean(values: &[Option<f64>], period: usize) -> Values {
    if period == 1 {
        return values.to_vec();
    }
    let mut out = vec![None; values.len()];
    let (mut sum, mut count) = (0.0, 0usize);
    let (mut compensation, mut repeated, mut previous) = (0.0, 0usize, None);
    fn add(sum: &mut f64, compensation: &mut f64, value: f64) {
        let corrected = value - *compensation;
        let next = *sum + corrected;
        *compensation = (next - *sum) - corrected;
        *sum = next;
    }
    for (i, &value) in values.iter().enumerate() {
        repeated = if value.is_none() {
            0
        } else if value == previous {
            repeated + 1
        } else {
            1
        };
        previous = value;
        if let Some(value) = value {
            add(&mut sum, &mut compensation, value);
            count += 1;
        }
        if i >= period {
            if let Some(value) = values[i - period] {
                add(&mut sum, &mut compensation, -value);
                count -= 1;
            }
        }
        if count == period {
            // Exact constant windows keep undefined CCI/RSV ratios undefined.
            out[i] = if repeated >= period {
                value
            } else {
                Some(sum / period as f64)
            };
        }
    }
    out
}

fn rounded(values: Values) -> Values {
    values
        .into_iter()
        .map(|v| v.map(|v| (v * 1000.0).round_ties_even() / 1000.0))
        .collect()
}

fn ratio(a: f64, b: f64) -> Option<f64> {
    (b != 0.0).then(|| a / b).filter(|v| v.is_finite())
}

pub fn calculate(bars: &[Bar], selection: Selection) -> Series {
    let mut out = Series::default();
    if selection.count() == 0 {
        return out;
    }
    let close: Values = bars.iter().map(|b| Some(b.close)).collect();
    let p = selection.params.sanitized();
    if selection.ma {
        for (color, period) in p.ma.into_iter().enumerate() {
            out.overlays.push(Line::new(
                format!("MA{period}"),
                mean(&close, period),
                color,
            ));
        }
    }
    if selection.ema {
        for (color, period) in p.ema.into_iter().enumerate() {
            out.overlays.push(Line::new(
                format!("EMA{period}"),
                smooth(&close, 2.0 / (period + 1) as f64),
                color + 3,
            ));
        }
    }
    if selection.boll {
        let period = p.boll_period;
        let middle = mean(&close, period);
        let mut upper = vec![None; bars.len()];
        let mut lower = upper.clone();
        for i in period - 1..bars.len() {
            let mid = middle[i].unwrap();
            let variance = bars[i + 1 - period..=i]
                .iter()
                .map(|b| (b.close - mid).powi(2))
                .sum::<f64>()
                / period as f64;
            upper[i] = Some(mid + p.boll_multiplier * variance.sqrt());
            lower[i] = Some(mid - p.boll_multiplier * variance.sqrt());
        }
        out.overlays.extend([
            Line::new("BOLL上", rounded(upper), 5),
            Line::new("BOLL中", rounded(middle), 6),
            Line::new("BOLL下", rounded(lower), 5),
        ]);
    }
    for kind in selection.panes.active() {
        out.panes.push(calculate_pane(bars, &close, p, kind));
    }
    out
}

fn calculate_pane(bars: &[Bar], close: &[Option<f64>], p: Parameters, kind: Pane) -> PaneSeries {
    let mut out = PaneSeries {
        kind,
        lines: Vec::new(),
        histogram: Vec::new(),
    };
    match kind {
        Pane::None => {}
        Pane::Macd => {
            let fast = smooth(&close, 2.0 / (p.macd[0] + 1) as f64);
            let slow = smooth(&close, 2.0 / (p.macd[1] + 1) as f64);
            let dif: Values = fast
                .iter()
                .zip(slow)
                .map(|(f, s)| Some(f.unwrap() - s.unwrap()))
                .collect();
            let dea = smooth(&dif, 2.0 / (p.macd[2] + 1) as f64);
            out.histogram = rounded(
                dif.iter()
                    .zip(&dea)
                    .map(|(d, e)| Some((d.unwrap() - e.unwrap()) * 2.0))
                    .collect(),
            );
            out.lines = vec![
                Line::new("DIF", rounded(dif), 0),
                Line::new("DEA", rounded(dea), 1),
            ];
        }
        Pane::Kdj => {
            let mut rsv = vec![None; bars.len()];
            for i in p.kdj[0] - 1..bars.len() {
                let window = &bars[i + 1 - p.kdj[0]..=i];
                let high = window
                    .iter()
                    .map(|b| b.high)
                    .fold(f64::NEG_INFINITY, f64::max);
                let low = window.iter().map(|b| b.low).fold(f64::INFINITY, f64::min);
                rsv[i] = ratio((bars[i].close - low) * 100.0, high - low);
            }
            let k = smooth(&rsv, 1.0 / p.kdj[1] as f64);
            let d = smooth(&k, 1.0 / p.kdj[2] as f64);
            let j = k
                .iter()
                .zip(&d)
                .map(|(k, d)| k.zip(*d).map(|(k, d)| 3.0 * k - 2.0 * d))
                .collect();
            out.lines = vec![
                Line::new("K", k, 0),
                Line::new("D", d, 1),
                Line::new("J", j, 2),
            ];
        }
        Pane::Rsi => {
            let mut gains = vec![None; bars.len()];
            let mut changes = gains.clone();
            for i in 1..bars.len() {
                let change = bars[i].close - bars[i - 1].close;
                gains[i] = Some(change.max(0.0));
                changes[i] = Some(change.abs());
            }
            let gain = smooth(&gains, 1.0 / p.rsi as f64);
            let change = smooth(&changes, 1.0 / p.rsi as f64);
            let rsi = gain
                .iter()
                .zip(change)
                .map(|(g, c)| g.zip(c).and_then(|(g, c)| ratio(g * 100.0, c)))
                .collect();
            out.lines
                .push(Line::new(format!("RSI{}", p.rsi), rounded(rsi), 0));
        }
        Pane::Atr => {
            // MyTT uses MA(TR,20), with the first TR undefined; it is not Wilder ATR.
            let mut tr = vec![None; bars.len()];
            for i in 1..bars.len() {
                let b = &bars[i];
                tr[i] = Some(
                    (b.high - b.low)
                        .max((b.high - bars[i - 1].close).abs())
                        .max((b.low - bars[i - 1].close).abs()),
                );
            }
            out.lines
                .push(Line::new(format!("ATR{}", p.atr), mean(&tr, p.atr), 0));
        }
        Pane::Cci => {
            let tp: Values = bars
                .iter()
                .map(|b| Some((b.high + b.low + b.close) / 3.0))
                .collect();
            let avg = mean(&tp, p.cci);
            let mut cci = vec![None; bars.len()];
            for i in p.cci - 1..bars.len() {
                let mid = avg[i].unwrap();
                let deviation = tp[i + 1 - p.cci..=i]
                    .iter()
                    .map(|v| (v.unwrap() - mid).abs())
                    .sum::<f64>()
                    / p.cci as f64;
                cci[i] = ratio(tp[i].unwrap() - mid, 0.015 * deviation);
            }
            out.lines.push(Line::new(format!("CCI{}", p.cci), cci, 0));
        }
    }
    out
}

/// One calculation per data revision / selection, shared by paint and hover labels.
#[derive(Default)]
pub struct Cache {
    key: Option<(u64, ComputeKey)>,
    pub series: Series,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ComputeKey {
    ma: bool,
    ema: bool,
    boll: bool,
    enabled: [bool; 5],
    params: Parameters,
}

impl Cache {
    pub fn update(&mut self, revision: u64, bars: &[Bar], selection: Selection) {
        // Layout changes redraw geometry but do not recalculate indicator values.
        let key = ComputeKey {
            ma: selection.ma,
            ema: selection.ema,
            boll: selection.boll,
            enabled: std::array::from_fn(|i| selection.panes.get(Pane::KINDS[i]).enabled),
            params: selection.params,
        };
        if self.key != Some((revision, key)) {
            self.series = calculate(bars, selection);
            self.key = Some((revision, key));
        }
    }
}
