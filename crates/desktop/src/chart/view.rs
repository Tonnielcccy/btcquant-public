//! 可见区间与坐标映射。
//!
//! 把"看到哪一段"和"数值落到哪个像素"从绘图代码里抽出来，
//! 是所有交互（缩放、平移、十字光标、选区）共用的基础。
//! 之前这些都散在 `draw()` 里，加一个缩放就得改整个函数。

use iced::Rectangle;

/// 可见窗口。
///
/// `count` 是可见根数，`anchor` 是右端锚定的**绝对**索引（独占）。
/// 用 `Option` 表示"跟随最新"——实时行情下用户不该被一直往回拽，
/// 只有他自己拖了图，才脱离跟随。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ViewState {
    /// 上一次绘制时的绘图区宽度（用于把"最大缩放"换算成根数）
    pub last_plot_width: f32,
    pub count: usize,
    pub anchor: Option<usize>,
    /// 拖动时不足一根 K 线的余量。
    ///
    /// 鼠标一次移动可能只有 0.3 根 K 线，若每帧都四舍五入，慢拖会完全不动、
    /// 快拖会一格一格跳。把余量留下来累加，平移才是连续的。
    pub pan_acc: f32,
    /// 运行期连续缩放尺度；count 保留可持久化的整数近似。
    pub zoom_span: Option<f64>,

    /// 价格轴缩放倍率。1.0 = 自动（按可见 K 线的极值铺满）。
    ///
    /// 大于 1 是放大（看得更细），小于 1 是压缩（看得更全）。
    pub price_zoom: f32,

    /// 价格轴上下偏移，单位是"整个可视价格区间"。
    /// 0 = 居中；正值把图整体下移（露出更高的价格）。
    pub price_shift: f32,

    /// 右侧留白：绘图区最右边这一条不画 K 线（只留给未来/呼吸）。
    ///
    /// 以绘图区宽度的比例表示，0 = 最后一根贴着价格轴，0.66 = 三分之二空着。
    /// TradingView 也有这个，不然最新一根永远被价格轴标签压住。
    pub right_margin: f32,
}

impl Default for ViewState {
    fn default() -> Self {
        Self {
            count: 240,
            anchor: None,
            pan_acc: 0.0,
            zoom_span: None,
            price_zoom: 1.0,
            price_shift: 0.0,
            right_margin: 0.33,
            last_plot_width: 1090.0,
        }
    }
}

// 可见槽位可包含空位，不能因为实际数据少而把 K 线间距拉大。
pub const MIN_COUNT: usize = 2;
pub const MAX_COUNT: usize = 2000;

impl ViewState {
    /// 浮点视口可包含数据两端的空位，少量年线也能保持可见。
    pub fn span(&self) -> f64 {
        self.zoom_span
            .unwrap_or(self.count as f64)
            .clamp(MIN_COUNT as f64, MAX_COUNT as f64)
    }

    fn right_edge(&self, n: usize) -> f64 {
        self.anchor
            .map(|a| a as f64 - f64::from(self.pan_acc))
            .unwrap_or(n as f64 + (self.span() / 3.0).clamp(1.0, 8.0))
    }

    pub fn left_edge(&self, n: usize) -> f64 {
        self.right_edge(n) - self.span()
    }

    pub fn range(&self, n: usize) -> (usize, usize) {
        if n == 0 {
            return (0, 0);
        }
        let left = self.left_edge(n);
        (
            left.floor().max(0.0) as usize,
            (left + self.span()).ceil().max(0.0) as usize,
        )
    }

    pub fn fit_short_history(&mut self, n: usize) {
        if n > 0
            && (self.count < Self::min_count_for(self.last_plot_width)
                || n.saturating_add(8) < self.count)
        {
            // 少量月线、年线使用常规像素间距，其余区域保留空位。
            let normal = (self.last_plot_width / Self::DEFAULT_SLOT_PX).ceil() as usize;
            self.count = n.saturating_add(8).max(normal).clamp(MIN_COUNT, MAX_COUNT);
            self.zoom_span = None;
        }
    }

    /// 调整窗口或恢复缓存时只约束过大的间距，保留右侧锚点。
    pub fn constrain_spacing(&mut self, plot_width: f32, n: usize) {
        let right = self.right_edge(n);
        self.last_plot_width = plot_width.max(1.0);
        let floor = Self::min_count_for(self.last_plot_width);
        if self.span() < floor as f64 {
            self.count = floor;
            self.zoom_span = None;
            if self.anchor.is_some() {
                self.set_right_edge(right, n);
            }
        }
    }

    fn set_right_edge(&mut self, right: f64, n: usize) {
        let span = self.span();
        let min_left = (n as f64 - span).min(0.0);
        let max_right = n as f64 + (span * 2.0 / 3.0).floor().max(1.0);
        let mut edge = right.clamp(min_left + span, max_right.max(min_left + span));
        if (edge - edge.round()).abs() < 1e-6 {
            edge = edge.round();
        }
        let anchor = edge.ceil() as usize;
        self.anchor = Some(anchor);
        self.pan_acc = (anchor as f64 - edge) as f32;
    }

    /// 单根 K 线占的像素宽度。右侧空白是靠"多画几格空槽"实现的，
    /// 所以这里不需要再扣任何比例。
    pub fn slot(&self, plot_width: f32, n: usize) -> f32 {
        plot_width / n.max(1) as f32
    }

    /// 价格轴是否处于自动状态。
    pub fn price_is_auto(&self) -> bool {
        (self.price_zoom - 1.0).abs() < 1e-4 && self.price_shift.abs() < 1e-6
    }

    /// 把「自动算出来的极值」变成「实际画的价格区间」。
    ///
    /// 先围绕中点按 `price_zoom` 缩放，再整体平移 `price_shift` 个半区间。
    /// 用"倍率 + 偏移"两个数而不是直接存 hi/lo，是为了切品种/切周期时
    /// 手动设置依然有意义（自动极值变了，但缩放倍数不变）。
    pub fn price_range(&self, auto_hi: f64, auto_lo: f64) -> (f64, f64) {
        if self.price_is_auto() || !(auto_hi > auto_lo) {
            return (auto_hi, auto_lo);
        }
        let mid = (auto_hi + auto_lo) / 2.0;
        let half = (auto_hi - auto_lo) / 2.0 * self.price_zoom as f64;
        let d = self.price_shift as f64 * half * 2.0;
        (mid + half + d, mid - half + d)
    }

    /// 价格轴缩放。`delta > 0` 放大。
    pub fn zoom_price(&mut self, delta: f32) {
        if delta == 0.0 {
            return;
        }
        // 0.95 而不是 0.85：一档滚轮只动 5%，
        // 之前一档 15% 的手感是"滚一下就飞出去了"。
        if !delta.is_finite() {
            return;
        }
        let f = 0.95_f32.powf(delta.clamp(-20.0, 20.0));
        self.price_zoom = (self.price_zoom * f).clamp(0.05, 20.0);
    }

    /// 价格轴上下移动。`frac` 是"拖过了绘图区高度的几分之几"。
    pub fn pan_price(&mut self, frac: f32) {
        if !frac.is_finite() {
            return;
        }
        // 不再 1:1 跟手：0.45 的阻尼，拖起来稳一点，
        // 1:1 时手抖一下整张图就挪走半屏。
        self.price_shift += frac * 0.45;
        // 不让用户把图拖到看不见——超过两个整区间就等于拖飞了
        self.price_shift = self.price_shift.clamp(-2.0, 2.0);
    }

    pub fn reset_price(&mut self) {
        self.price_zoom = 1.0;
        self.price_shift = 0.0;
    }

    /// 是否跟随最新一根。工具栏上"回到最新"用它的反义来置灰。
    #[allow(dead_code)]
    pub fn follows(&self, n: usize) -> bool {
        // 只要最新一根还在视口里（含右侧空白），就算"跟随最新"
        match self.anchor {
            None => true,
            Some(a) => a >= n,
        }
    }

    pub fn back_to_latest(&mut self) {
        self.anchor = None;
        self.pan_acc = 0.0;
    }

    /// 缩放：`delta > 0` 放大（可见根数变少）。
    ///
    /// `at` 是光标在绘图区内的横向比例 0..1，缩放围绕它进行——
    /// 光标下的那根 K 线保持不动，这是图表缩放该有的手感。
    /// 放大到极限时每根 K 线应该占多少像素。低于这个宽度就继续"加根数"，
    /// 免得宽屏上放到最大只剩稀疏几根、中间大片空隙。
    pub const DEFAULT_SLOT_PX: f32 = 10.0;
    pub const MAX_SLOT_PX: f32 = 16.0;

    /// 给定绘图区宽度，放大到极限时最少要显示多少根
    pub fn min_count_for(plot_width: f32) -> usize {
        ((plot_width.max(1.0) / Self::MAX_SLOT_PX).ceil() as usize).clamp(MIN_COUNT, MAX_COUNT)
    }

    pub fn zoom(&mut self, delta: f32, at: f32, n: usize) {
        if n == 0 || !delta.is_finite() || !at.is_finite() || delta == 0.0 {
            return;
        }
        let old = self.span();
        let floor = Self::min_count_for(self.last_plot_width);
        let new = (old * 0.82_f64.powf(f64::from(delta.clamp(-8.0, 8.0))))
            .clamp(floor as f64, MAX_COUNT as f64);
        let pivot = self.left_edge(n) + old * f64::from(at.clamp(0.0, 1.0));
        self.count = new.round() as usize;
        self.zoom_span = Some(new);
        self.set_right_edge(pivot + new * (1.0 - f64::from(at.clamp(0.0, 1.0))), n);
    }

    /// 每个像素都立即反映到浮点视口，不等待凑够整根 K 线。
    pub fn pan(&mut self, bars: f32, n: usize) {
        if n == 0 || !bars.is_finite() || bars == 0.0 {
            return;
        }
        self.set_right_edge(self.right_edge(n) - f64::from(bars), n);
    }
    pub fn center_on(&mut self, index: usize, n: usize) {
        if n > 0 {
            self.set_right_edge(index.min(n - 1) as f64 + self.span() / 2.0, n);
        }
    }
}

/// 绘图区几何：主图 / 成交量 / 价格轴 / 时间轴。
#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    /// 顶部图例带（不参与绘制 K 线）
    pub legend: Rectangle,
    pub plot: Rectangle,
    pub volume: Rectangle,
    pub indicators: [Rectangle; 5],
    pub price_axis: Rectangle,
    pub time_axis: Rectangle,
}

impl Geometry {
    pub fn new(bounds: Rectangle, axis_w: f32, axis_h: f32, vol_ratio: f32) -> Self {
        Self::with_panes(
            bounds,
            axis_w,
            axis_h,
            vol_ratio,
            super::indicators::PaneLayout::default(),
        )
    }

    pub fn with_panes(
        bounds: Rectangle,
        axis_w: f32,
        axis_h: f32,
        vol_ratio: f32,
        panes: super::indicators::PaneLayout,
    ) -> Self {
        let width = (bounds.width - axis_w).max(1.0);
        let legend_h = 0.0_f32;
        let height = (bounds.height - axis_h).max(1.0);

        let panes = panes.sanitized();
        let requested = panes.active().map(|p| panes.get(p).height).sum::<f32>();
        let ratio = vol_ratio.clamp(0.0, 0.6);
        let gap = if ratio > 0.0 { 1.0 } else { 0.0 };
        // Keep the price chart usable. Smaller windows temporarily fit the saved
        // panel heights to the available space without changing the preferences.
        let min_price = (height * 0.3).clamp(1.0, 160.0);
        let budget = (height - (min_price + gap) / (1.0 - ratio)).max(0.0);
        let factor = if requested > 0.0 {
            (budget / requested).min(1.0)
        } else {
            1.0
        };
        let indicator_h = requested * factor;
        let vol_h = ((height - indicator_h) * ratio).max(0.0);
        let gap = if vol_h > 0.0 { 1.0 } else { 0.0 };
        let price_h = (height - indicator_h - vol_h - gap).max(1.0);
        let mut indicators = [Rectangle::default(); 5];
        let mut y = bounds.y + height - indicator_h;
        for pane in panes.active() {
            let pane_h = panes.get(pane).height * factor;
            indicators[pane.index().unwrap()] = Rectangle {
                x: bounds.x,
                y,
                width,
                height: pane_h,
            };
            y += pane_h;
        }

        Geometry {
            legend: Rectangle {
                x: bounds.x,
                y: bounds.y,
                width,
                height: legend_h,
            },
            plot: Rectangle {
                x: bounds.x,
                y: bounds.y + legend_h,
                width,
                height: price_h,
            },
            volume: Rectangle {
                x: bounds.x,
                y: bounds.y + legend_h + price_h + gap,
                width,
                height: vol_h,
            },
            price_axis: Rectangle {
                x: bounds.x + width,
                y: bounds.y + legend_h,
                width: axis_w,
                height,
            },
            indicators,
            time_axis: Rectangle {
                x: bounds.x,
                y: bounds.y + legend_h + height,
                width: bounds.width,
                height: axis_h,
            },
        }
    }

    pub fn pane(&self, pane: super::indicators::Pane) -> Rectangle {
        pane.index().map(|i| self.indicators[i]).unwrap_or_default()
    }

    pub fn pane_close(&self, pane: super::indicators::Pane) -> Rectangle {
        let area = self.pane(pane);
        Rectangle {
            x: self.price_axis.x + self.price_axis.width - 24.0,
            y: area.y + 4.0,
            width: 24.0,
            height: 19.0_f32.min((area.height - 4.0).max(0.0)),
        }
    }

    pub fn pane_header(&self, pane: super::indicators::Pane) -> Rectangle {
        let area = self.pane(pane);
        Rectangle {
            x: area.x,
            y: area.y + 5.0,
            width: (self.price_axis.x + self.price_axis.width - 24.0 - area.x).max(0.0),
            height: 18.0_f32.min((area.height - 5.0).max(0.0)),
        }
    }

    pub fn pane_split_at(&self, pos: iced::Point) -> Option<super::indicators::Pane> {
        super::indicators::Pane::KINDS.into_iter().find(|&pane| {
            let area = self.pane(pane);
            area.height > 0.0
                && pos.x >= area.x
                && pos.x <= self.price_axis.x + self.price_axis.width
                && (pos.y - area.y).abs() <= 4.0
        })
    }

    /// 主图 + 成交量合并区域（十字光标的竖直虚线要贯穿两者）
    pub fn content(&self) -> Rectangle {
        Rectangle {
            x: self.plot.x,
            y: self.plot.y,
            width: self.plot.width,
            height: self.time_axis.y - self.plot.y,
        }
    }
}

/// 价格轴映射：价格 ↔ 像素。
#[derive(Debug, Clone, Copy)]
pub struct PriceScale {
    pub hi: f64,
    pub lo: f64,
    pub top: f32,
    pub height: f32,
}

impl PriceScale {
    pub fn new(hi: f64, lo: f64, rect: Rectangle) -> Self {
        // 必须是有限且 hi > lo 的区间，否则 y() 会算出 NaN、网格步长会变成 0，
        // 两者都会让绘制循环失控。这里不信任调用方。
        let (mut hi, mut lo) = (hi, lo);
        if !hi.is_finite() || !lo.is_finite() || hi <= lo || (hi - lo) <= 0.0 {
            hi = 1.0;
            lo = 0.0;
        }
        let pad = (hi - lo) * 0.06;
        Self {
            hi: hi + pad,
            lo: lo - pad,
            top: rect.y + 4.0,
            height: (rect.height - 8.0).max(1.0),
        }
    }

    pub fn y(&self, price: f64) -> f32 {
        let t = (self.hi - price) / (self.hi - self.lo);
        self.top + (t as f32) * self.height
    }

    pub fn price(&self, y: f32) -> f64 {
        let t = ((y - self.top) / self.height).clamp(0.0, 1.0) as f64;
        self.hi - t * (self.hi - self.lo)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn centering_first_bar_keeps_the_next_drag_continuous() {
        let mut view = ViewState::default();
        view.center_on(0, 1000);
        let before = view.left_edge(1000);
        view.pan(0.1, 1000);
        assert!((view.left_edge(1000) - before).abs() < 0.2);
    }

    #[test]
    fn sparse_periods_keep_normal_spacing_instead_of_stretching_to_fill_the_chart() {
        for width in [600.0, 1152.0, 2432.0] {
            for n in [1, 4, 15, 21, 60] {
                let mut v = ViewState {
                    last_plot_width: width,
                    ..Default::default()
                };
                v.fit_short_history(n);
                let slot = f64::from(width) / v.span();
                assert!(
                    slot > 0.0 && slot <= 10.0,
                    "width={width} n={n} slot={slot}"
                );
                let (start, end) = v.range(n);
                assert_eq!((start, end.min(n)), (0, n));
                for _ in 0..40 {
                    v.zoom(1.0, 0.8, n);
                }
                assert!(f64::from(width) / v.span() <= f64::from(ViewState::MAX_SLOT_PX));
            }
        }
        let mut legacy = ViewState {
            count: 43,
            last_plot_width: 1152.0,
            ..Default::default()
        };
        legacy.fit_short_history(21);
        assert_eq!(
            legacy.count, 116,
            "old sparse zoom must not restore excessive spacing"
        );
    }

    #[test]
    fn resizing_constrains_spacing_without_losing_the_current_anchor() {
        let mut v = ViewState {
            count: 100,
            anchor: Some(500),
            pan_acc: 0.3,
            ..Default::default()
        };
        let right = v.left_edge(1000) + v.span();
        v.constrain_spacing(2560.0, 1000);
        assert!(2560.0 / v.span() <= 16.0);
        assert!((v.left_edge(1000) + v.span() - right).abs() < 1e-6);
    }

    #[test]
    fn sparse_calendar_views_stay_visible_and_move_with_sub_bar_input() {
        for n in [1, 4, 15, 21] {
            let mut v = ViewState::default();
            v.fit_short_history(n);
            let (start, end) = v.range(n);
            assert!(start < n && end.min(n) > start, "missing sparse bars: {n}");
            let before = v.left_edge(n);
            v.pan(0.05, n);
            assert!((before - v.left_edge(n) - 0.05).abs() < 1e-5);
            let span = v.span();
            let pivot = v.left_edge(n) + span * 0.5;
            v.zoom(0.01, 0.5, n);
            assert!(v.span() < span, "small touchpad zoom should not be lost");
            assert!((v.left_edge(n) + v.span() * 0.5 - pivot).abs() < 1e-5);
            for delta in [-1000.0, 1000.0] {
                v.pan(delta, n);
                let (start, end) = v.range(n);
                assert!(start < n && end.min(n) > start, "pan hid all data: {n}");
            }
        }
    }

    #[test]
    fn fractional_price_axis_gestures_do_not_apply_a_full_wheel_step() {
        let mut tiny = ViewState::default();
        tiny.zoom_price(0.01);
        assert!(tiny.price_zoom > 0.999 && tiny.price_zoom < 1.0);
    }

    #[test]
    fn range_follows_latest_by_default() {
        let v = ViewState {
            count: 100,
            anchor: None,
            pan_acc: 0.0,
            ..Default::default()
        };
        // 默认右侧露 8 格空白，等于"最新一根右边留一点余地"
        assert_eq!(v.range(1000), (908, 1008));
    }

    #[test]
    fn range_is_empty_without_data() {
        let v = ViewState::default();
        assert_eq!(v.range(0), (0, 0));
    }

    #[test]
    fn range_clamps_when_fewer_bars() {
        let v = ViewState {
            count: 100,
            anchor: None,
            pan_acc: 0.0,
            ..Default::default()
        };
        // 数据比可见窗口还少时，同样允许右侧 8 格空白
        assert_eq!(v.range(30), (0, 38));
    }

    #[test]
    fn zoom_keeps_pivot_under_cursor() {
        let mut v = ViewState {
            count: 100,
            anchor: Some(500),
            pan_acc: 0.0,
            ..Default::default()
        };
        // 光标在 50% 处，放大后该位置对应的 bar 不应移动太多
        let (s0, e0) = v.range(1000);
        let pivot0 = s0 + (e0 - s0) / 2;
        v.last_plot_width = 1090.0;
        v.zoom(1.0, 0.5, 1000);
        let (s1, e1) = v.range(1000);
        let pivot1 = s1 + (e1 - s1) / 2;
        assert!(
            (pivot0 as i64 - pivot1 as i64).abs() <= 2,
            "pivot moved too much"
        );
        assert!(e1 - s1 < e0 - s0, "zoom in should show fewer bars");
    }

    #[test]
    fn auto_price_range_is_identity() {
        let v = ViewState::default();
        assert_eq!(
            v.price_range(120.0, 80.0),
            (120.0, 80.0),
            "自动状态不该改极值"
        );
    }

    #[test]
    fn price_zoom_keeps_midpoint() {
        let mut v = ViewState::default();
        v.zoom_price(1.0); // 放大一档 = 0.85
        let (hi, lo) = v.price_range(120.0, 80.0);
        assert!(((hi + lo) / 2.0 - 100.0).abs() < 1e-9, "缩放应绕中点");
        assert!(hi - lo < 40.0, "放大后区间应变窄");
    }

    #[test]
    fn price_pan_shifts_both_ends_equally() {
        let mut v = ViewState::default();
        v.pan_price(0.25); // 向下拖 1/4 屏
        let (hi, lo) = v.price_range(120.0, 80.0);
        // 下拖 1/4 屏，阻尼 0.45 → 区间上移 0.1125 个区间 → 中点 100 → 104.5
        assert!(((hi + lo) / 2.0 - 104.5).abs() < 1e-6, "阻尼后的平移量不对");
        assert!(((hi - lo) - 40.0).abs() < 1e-6, "平移不该改变区间宽度");
    }

    #[test]
    fn reset_price_returns_to_auto() {
        let mut v = ViewState::default();
        v.zoom_price(-1.0);
        v.pan_price(0.4);
        assert!(!v.price_is_auto());
        v.reset_price();
        assert!(v.price_is_auto());
    }

    #[test]
    fn slow_pan_accumulates_instead_of_dropping() {
        let mut v = ViewState {
            count: 100,
            anchor: Some(500),
            pan_acc: 0.0,
            ..Default::default()
        };
        // 每次只拖 0.3 根：连拖 10 次应该真的走了 3 根，而不是原地不动
        for _ in 0..10 {
            v.pan(0.3, 1000);
        }
        // pan(+x) = 往前看，anchor 减小
        assert_eq!(v.range(1000).1, 497, "小数位移被丢掉了");
    }

    #[test]
    fn max_zoom_keeps_bars_close_on_wide_screens() {
        // 所有周期都限制最大间距，包括只有一根 K 线的年线。
        assert_eq!(ViewState::min_count_for(1090.0), 69);
        // 2560px 宽时不能还停在 60 根，否则每根 40px 全是空隙
        let wide = ViewState::min_count_for(2560.0);
        assert_eq!(wide, 160, "宽屏下限应随宽度增长");
        assert!(2560.0 / wide as f32 <= 16.0, "每根不超过 16px");

        let mut v = ViewState {
            count: 240,
            last_plot_width: 2560.0,
            ..Default::default()
        };
        for _ in 0..40 {
            v.zoom(1.0, 0.5, 10_000);
        }
        assert!(v.count >= wide, "放到最大也不能低于宽度下限: {}", v.count);
        assert!(2560.0 / v.count as f32 <= 16.0, "间距不会拉宽");
    }

    #[test]
    fn overscroll_is_capped_at_two_thirds() {
        let mut v = ViewState {
            count: 300,
            anchor: None,
            pan_acc: 0.0,
            ..Default::default()
        };
        // 一路往右拖：最多越过 2/3 画幅（200 格）
        for _ in 0..50 {
            v.pan(-100.0, 1000);
        }
        let (start, end) = v.range(1000);
        assert_eq!(end - start, 300, "可见根数不该被留白改变");
        assert!(end <= 1000 + 200, "越界不能超过三分之二: end={end}");
        assert_eq!(end, 1200, "应该正好停在三分之二处");

        // 一路往左拖：回到最前面就停住
        for _ in 0..50 {
            v.pan(100.0, 1000);
        }
        let (start, _) = v.range(1000);
        assert_eq!(start, 0, "不能拖到负数");
    }

    #[test]
    fn pan_stops_at_zero() {
        let mut v = ViewState {
            count: 100,
            anchor: Some(200),
            pan_acc: 0.0,
            ..Default::default()
        };
        v.pan(10_000.0, 1000);
        assert_eq!(v.range(1000), (0, 100));
    }

    #[test]
    fn price_scale_roundtrip() {
        let rect = Rectangle {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 400.0,
        };
        let s = PriceScale::new(80_000.0, 70_000.0, rect);
        let y = s.y(75_000.0);
        let p = s.price(y);
        assert!((p - 75_000.0).abs() < 1.0, "roundtrip drift: {p}");
    }
}
