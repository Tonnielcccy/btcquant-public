//! 行情图表组件。
//!
//! 分成三块：
//!   * `view`   —— 可见区间、坐标映射（纯数学，有单测）
//!   * `layer`  —— 图层接口，决定"能挂什么"
//!   * `layers` —— 具体图层实现
//!
//! 交互（滚轮缩放、拖动平移、拖动分隔条）也在这里处理，
//! 统一从画布发出消息，由 App 修改状态——画布自身不持有业务状态。

mod appearance;
pub use appearance::{Appearance, CandleColors};
mod indicator_layer;
#[cfg(test)]
mod indicator_tests;
pub mod indicators;
pub mod layer;
pub mod layers;
pub mod view;

use iced::widget::canvas::{self, Frame, Geometry};
use iced::{mouse, Point, Rectangle, Renderer, Size, Theme};
use std::{
    cell::RefCell,
    time::{Duration, Instant},
};

use crate::model::{Bar, LoadState};
use crate::theme as th;
use layer::{Ctx, Layer};
use layers::*;
use view::{Geometry as Geom, PriceScale, ViewState};

/// 一次拖动的目标。分隔条和图表平移要分开，
/// 否则拖分隔条会顺手把图也平移了。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Drag {
    #[default]
    None,
    Pan,
    Split,
    IndicatorSplit(indicators::Pane),
    Reorder(indicators::Pane),
    TimeAxis,
    /// 在价格轴上拖动 = 缩放价格轴（上=放大）
    PriceAxis,
    /// 按住 Shift 拖动 = 框选时间区间
    Select,
}

#[derive(Default)]
pub struct ChartState {
    drag: Drag,
    last: Point,
    hovered: bool,
    base: canvas::Cache<Renderer>,
    base_key: RefCell<Option<PaintKey>>,
    last_hover: Option<Instant>,
    indicators: RefCell<indicators::Cache>,
    pan_price: bool,
    pressed: Point,
    last_header_click: Option<(Instant, Point, indicators::Pane)>,
    reorder_moved: bool,
    reorder_target: Option<indicators::Pane>,
    zoom_at: f32,
}

#[derive(Debug, Clone, PartialEq)]
struct PaintKey {
    appearance: Appearance,
    revision: u64,
    size: Size,
    origin: f64,
    span: f64,
    price_zoom: f32,
    price_shift: f32,
    vol_ratio: f32,
    show_volume: bool,
    tick: f64,
    tz: i32,
    light: bool,
    indicators: indicators::Selection,
}

pub struct Chart<'a> {
    pub appearance: Appearance,
    pub inst: &'a str,
    pub tf: String,
    pub bars: &'a [Bar],
    pub revision: u64,
    pub view: ViewState,
    pub vol_ratio: f32,
    pub tz: i32,
    pub tick: f64,
    pub show_volume: bool,
    pub indicators: indicators::Selection,
    pub load: &'a LoadState,
    /// 从哪一根开始（用于左端提示"还在往左翻历史"）
    pub loading_more: bool,
    /// 当前框选的时间区间（未选为 None）
    pub selection: Option<(i64, i64)>,
    /// Shift 是否按住（按住 = 拖动即框选）
    pub shift: bool,
    /// 导航栏当前宽度（展开 160 / 折叠 56），用于布局自检
    pub nav_w: f32,
    /// 窗口逻辑尺寸，用于布局自检
    pub win: iced::Size,
    /// (顶栏高, 状态栏高)：图表最大化时都传 0
    pub chrome: (f32, f32),
}

impl Chart<'_> {
    /// 统一把"窗口坐标的 bounds"折算成"画布局部坐标"再算几何。
    ///
    /// 所有命中测试（滚轮、按下、悬停）用的都是 `position_in(bounds)`，
    /// 那已经是局部坐标，所以几何也必须用局部坐标，否则鼠标位置和
    /// 绘制内容会错开一个导航宽。
    /// 框选的像素范围 → 时间戳区间。返回 None 表示区间里没有 K 线。
    fn selection_range(&self, x0: f32, x1: f32, bounds: Rectangle) -> Option<(i64, i64)> {
        let geom = self.geom(bounds);
        let slot = geom.plot.width / self.view.span() as f32;
        let origin = self.view.left_edge(self.bars.len());
        let index = |x: f32| {
            (origin + f64::from((x - geom.plot.x) / slot))
                .floor()
                .max(0.0) as usize
        };
        let a = index(x0.min(x1)).min(self.bars.len().saturating_sub(1));
        let b = index(x0.max(x1)).min(self.bars.len().saturating_sub(1));
        let from = self.bars.get(a)?.ts;
        let to = self.bars.get(b)?.ts;
        (to > from).then_some((from, to))
    }

    fn geom(&self, bounds: Rectangle) -> Geom {
        let local = Rectangle {
            x: 0.0,
            y: 0.0,
            width: bounds.width,
            height: bounds.height,
        };
        let volume = if self.show_volume {
            self.vol_ratio
        } else {
            0.0
        };
        Geom::with_panes(local, th::AXIS_W, th::AXIS_H, volume, self.indicators.panes)
    }
}

impl canvas::Program<crate::Message> for Chart<'_> {
    type State = ChartState;

    fn update(
        &self,
        state: &mut Self::State,
        event: canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<crate::Message>) {
        use canvas::event::Status;

        match &event {
            // 滚轮缩放
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) => {
                let Some(pos) = cursor.position_in(bounds) else {
                    return (Status::Ignored, None);
                };
                let geom = self.geom(bounds);
                if !geom.content().contains(pos)
                    && !geom.time_axis.contains(pos)
                    && !(pos.x >= geom.price_axis.x && pos.y <= geom.time_axis.y)
                {
                    return (Status::Ignored, None);
                }
                let lines = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => *y,
                    mouse::ScrollDelta::Pixels { y, .. } => *y / 24.0,
                };

                // 光标落在右侧价格轴上 = 缩 Y 轴（和 TradingView 一致）；
                // 落在绘图区里 = 缩时间轴。
                if pos.x >= geom.price_axis.x && pos.y <= geom.plot.y + geom.plot.height {
                    return (
                        Status::Captured,
                        Some(crate::Message::PriceZoom { delta: lines }),
                    );
                }

                let at = ((pos.x - geom.plot.x) / geom.plot.width).clamp(0.0, 1.0);
                (
                    Status::Captured,
                    Some(crate::Message::ChartZoom {
                        delta: lines,
                        at,
                        width: geom.plot.width,
                    }),
                )
            }

            // 按下：判断是拖分隔条还是拖图表
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(pos) = cursor.position_in(bounds) else {
                    return (Status::Ignored, None);
                };
                let geom = self.geom(bounds);
                if geom.time_axis.contains(pos) {
                    state.drag = Drag::TimeAxis;
                    state.last = pos;
                    state.zoom_at = ((pos.x - geom.plot.x) / geom.plot.width).clamp(0.0, 1.0);
                    state.last_header_click = None;
                    return (Status::Captured, None);
                }
                if let Some(pane) = self
                    .indicators
                    .panes
                    .active()
                    .find(|&pane| geom.pane_close(pane).contains(pos))
                {
                    state.drag = Drag::None;
                    return (
                        Status::Captured,
                        Some(crate::Message::IndicatorPane(pane, false)),
                    );
                }
                let split_y = geom.volume.y;
                let near_split =
                    self.show_volume && geom.volume.height > 0.0 && (pos.y - split_y).abs() <= 4.0;

                state.pan_price = geom.plot.contains(pos);
                state.pressed = pos;
                state.reorder_moved = false;
                state.reorder_target = None;
                state.drag = if self.shift {
                    Drag::Select
                } else if let Some(pane) = geom.pane_split_at(pos) {
                    Drag::IndicatorSplit(pane)
                } else if pos.x >= geom.price_axis.x && pos.y <= geom.plot.y + geom.plot.height {
                    Drag::PriceAxis
                } else if near_split {
                    Drag::Split
                } else if let Some(pane) = self
                    .indicators
                    .panes
                    .active()
                    .find(|&pane| geom.pane_header(pane).contains(pos))
                {
                    let now = Instant::now();
                    if state.last_header_click.is_some_and(|(at, last, kind)| {
                        kind == pane
                            && now.duration_since(at) <= Duration::from_millis(400)
                            && (pos.x - last.x).hypot(pos.y - last.y) <= 5.0
                    }) {
                        state.last_header_click = None;
                        state.drag = Drag::None;
                        return (
                            Status::Captured,
                            Some(crate::Message::OpenIndicatorParameters(pane)),
                        );
                    }
                    state.last_header_click = Some((now, pos, pane));
                    Drag::Reorder(pane)
                } else if pos.y <= geom.content().y + geom.content().height {
                    Drag::Pan
                } else {
                    Drag::None
                };
                if std::env::var_os("BTCQ_DEBUG_INPUT").is_some() {
                    crate::log_line(&format!(
                        "press x={:.0} y={:.0} bounds=({:.0},{:.0} {:.0}x{:.0}) raw={:?} bottom={:.0} drag={:?}",
                        pos.x, pos.y, bounds.x, bounds.y, bounds.width, bounds.height,
                        cursor.position(), geom.content().y + geom.content().height, state.drag
                    ));
                }
                state.last = pos;
                (Status::Captured, None)
            }

            // 中键点价格轴 = 恢复自动缩放（截图验证和日常使用都比去顶栏找按钮快）
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Middle)) => {
                let Some(pos) = cursor.position_in(bounds) else {
                    return (Status::Ignored, None);
                };
                let geom = self.geom(bounds);
                if pos.x >= geom.price_axis.x && pos.y <= geom.plot.y + geom.plot.height {
                    return (Status::Captured, Some(crate::Message::ResetPrice));
                }
                (Status::Ignored, None)
            }

            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let was_reorder = if let Drag::Reorder(pane) = state.drag {
                    Some(pane)
                } else {
                    None
                };
                let was_select = state.drag == Drag::Select;
                let was_resize = matches!(state.drag, Drag::Split | Drag::IndicatorSplit(_));
                state.drag = Drag::None;
                if let Some(pane) = was_reorder {
                    if state.reorder_moved && cursor.position_in(bounds).is_some() {
                        if let Some(target) = state.reorder_target.take() {
                            return (
                                Status::Captured,
                                Some(crate::Message::MoveIndicatorPane(pane, target)),
                            );
                        }
                    }
                    state.reorder_target = None;
                    return (Status::Captured, Some(crate::Message::ChartHover));
                }
                if was_resize {
                    return (Status::Captured, Some(crate::Message::SaveIndicatorLayout));
                }
                if was_select {
                    if let Some(pos) = cursor.position_in(bounds) {
                        if let Some(range) = self.selection_range(state.last.x, pos.x, bounds) {
                            return (
                                Status::Captured,
                                Some(crate::Message::RangeSelected(Some(range))),
                            );
                        }
                    }
                }
                (Status::Ignored, None)
            }

            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                let Some(pos) = cursor.position_in(bounds) else {
                    return (
                        Status::Ignored,
                        state.hovered.then(|| {
                            state.hovered = false;
                            crate::Message::ChartHover
                        }),
                    );
                };
                let was_hovered = state.hovered;
                state.hovered = self.geom(bounds).content().contains(pos);
                let dx = pos.x - state.last.x;
                let dy = pos.y - state.last.y;

                match state.drag {
                    // 框选：拖动过程中只记录位置，松手时才把区间发出去
                    Drag::Select => (Status::Captured, None),
                    Drag::Pan => {
                        state.last = pos;
                        let geom = self.geom(bounds);
                        let slot = geom.plot.width / self.view.span() as f32;

                        // 纵向：整根 K 线图跟着上下走。
                        // 换算成"占绘图区高度的比例"，再交给 ViewState 换成价格偏移。
                        //
                        // 只有手势确实带纵向分量时才动：横向拖动时手抖 1~2px
                        // 会让整张图缓慢上飘，那种"慢慢滑走"最烦人。
                        let vertical = state.pan_price && dy.abs() > dx.abs() * 0.5;
                        let vfrac = if vertical && geom.plot.height > 1.0 {
                            dy / geom.plot.height
                        } else {
                            0.0
                        };

                        // K 线跟随拖动：向右拖看更早的数据，向左拖看更新的数据。
                        (
                            Status::Captured,
                            Some(crate::Message::ChartPanXY {
                                bars: dx / slot.max(1.0),
                                vfrac,
                            }),
                        )
                    }
                    Drag::PriceAxis => {
                        state.last = pos;
                        // 往上拖 = 放大（和滚轮方向一致）
                        let steps = -dy / 28.0;
                        (
                            Status::Captured,
                            Some(crate::Message::PriceZoom { delta: steps }),
                        )
                    }
                    Drag::Split => {
                        state.last = pos;
                        let h = bounds.height.max(1.0);
                        (Status::Captured, Some(crate::Message::VolumeResize(dy / h)))
                    }
                    Drag::IndicatorSplit(pane) => {
                        state.last = pos;
                        (
                            Status::Captured,
                            Some(crate::Message::ResizeIndicatorPane(pane, -dy)),
                        )
                    }
                    Drag::TimeAxis => {
                        state.last = pos;
                        (
                            Status::Captured,
                            Some(crate::Message::ChartZoom {
                                delta: dx / 80.0,
                                at: state.zoom_at,
                                width: self.geom(bounds).plot.width,
                            }),
                        )
                    }
                    Drag::Reorder(pane) => {
                        if (pos.x - state.pressed.x).hypot(pos.y - state.pressed.y) > 6.0 {
                            state.reorder_moved = true;
                            state.last_header_click = None;
                        }
                        if state.reorder_moved {
                            let geom = self.geom(bounds);
                            let active: Vec<_> = self.indicators.panes.active().collect();
                            let target = active
                                .iter()
                                .copied()
                                .find(|&p| pos.y < geom.pane(p).y + geom.pane(p).height)
                                .or_else(|| active.last().copied());
                            state.reorder_target = target.filter(|&target| target != pane);
                        }
                        (Status::Captured, Some(crate::Message::ChartHover))
                    }
                    // Canvas 0.13 不会因 CursorMoved 自动重绘；只在鼠标活动时刷新。
                    Drag::None => (
                        Status::Ignored,
                        if (state.hovered || was_hovered)
                            && state
                                .last_hover
                                .map_or(true, |at| at.elapsed() >= Duration::from_millis(8))
                        {
                            state.last_hover = Some(Instant::now());
                            Some(crate::Message::ChartHover)
                        } else {
                            None
                        },
                    ),
                }
            }

            canvas::Event::Mouse(mouse::Event::CursorLeft) if state.hovered => {
                state.hovered = false;
                (Status::Ignored, Some(crate::Message::ChartHover))
            }

            _ => (Status::Ignored, None),
        }
    }

    fn draw(
        &self,
        state: &Self::State,
        renderer: &Renderer,
        _theme: &Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<Geometry> {
        let started = Instant::now();
        let mut frame = Frame::new(renderer, bounds.size());

        // 尺寸自检：踩过"canvas 高度为 0，整张图不显示"。尺寸变化时才写日志。
        {
            use std::sync::atomic::{AtomicU32, Ordering};
            static LAST_W: AtomicU32 = AtomicU32::new(0);
            static LAST_H: AtomicU32 = AtomicU32::new(0);
            let (w, h) = (bounds.width as u32, bounds.height as u32);
            if LAST_W.swap(w, Ordering::Relaxed) != w || LAST_H.swap(h, Ordering::Relaxed) != h {
                crate::log_line(&format!(
                    "chart bounds={w}x{h} bars={} tf={} view={}",
                    self.bars.len(),
                    self.tf,
                    self.view.count
                ));

                // 布局自检：四个边都要贴住，任何一条缝都算"死区"。
                // 截图肉眼看不出 1~2px 的缝，这里用实际 bounds 断言。
                let left = bounds.x - self.nav_w;
                let top = bounds.y - self.chrome.0;
                let right = (self.win.width - (bounds.x + bounds.width)).abs();
                let bottom = (self.win.height - self.chrome.1 - (bounds.y + bounds.height)).abs();
                // 纵向只做参考：iced 在最大化过程中会上报两个不同的窗口高度
                // （含/不含非客户区），拿它当失败条件会误报。
                let ok = left.abs() < 0.5 && top.abs() < 0.5 && right < 0.5;
                crate::log_line(&format!(
                    "布局自检 {} 左={left:.0} 上={top:.0} 右={right:.0} 下={bottom:.0} \
                     (导航={} 顶栏={} 状态栏={} 画布={:.0}x{:.0}@{:.0},{:.0})",
                    if ok { "通过" } else { "失败" },
                    self.nav_w,
                    self.chrome.0,
                    self.chrome.1,
                    bounds.width,
                    bounds.height,
                    bounds.x,
                    bounds.y
                ));
            }
        }

        // 关键：Frame 的坐标原点是**画布自己的左上角**，而 `bounds` 带的是
        // 窗口坐标（x=导航宽、y=顶栏高）。直接把 bounds 传给图层，所有内容
        // 会被再偏移一次——表现就是画布左侧空出一条和导航等宽的"死带"。
        let local = Rectangle {
            x: 0.0,
            y: 0.0,
            width: bounds.width,
            height: bounds.height,
        };
        let geom = self.geom(local);
        let (start, end) = self.view.range(self.bars.len());
        // 扣掉右侧留白再摊给每个 slot：这样最后一根不会贴着价格轴
        let slot = geom.plot.width / self.view.span() as f32;
        let origin = self.view.left_edge(self.bars.len());

        let mut indicator_cache = state.indicators.borrow_mut();
        indicator_cache.update(self.revision, self.bars, self.indicators);
        let indicators = &indicator_cache.series;

        // 价格区间只按可见数据算——否则放大到局部时，整根线会被远处的极值压扁
        let (mut hi, mut lo) = visible_extremes(self.bars, start, end);
        for line in &indicators.overlays {
            for &value in line
                .values
                .get(start.min(line.values.len())..end.min(line.values.len()))
                .unwrap_or(&[])
                .iter()
                .flatten()
            {
                hi = hi.max(value);
                lo = lo.min(value);
            }
        }
        // 手动缩放/平移叠加在自动极值之上；自动状态下是恒等变换。
        let (hi, lo) = self.view.price_range(hi, lo);
        let scale = PriceScale::new(hi, lo, geom.plot);

        let stop = end.min(self.bars.len());
        let max_vol = self
            .bars
            .get(start.min(stop)..stop)
            .unwrap_or(&[])
            .iter()
            .map(|b| b.vol)
            .fold(0.0f64, f64::max);

        let mut ctx = Ctx {
            appearance: self.appearance,
            frame: &mut frame,
            geom,
            scale,
            range: (start, end),
            bars: self.bars,
            slot,
            origin,
            tf: &self.tf,
            inst: self.inst,
            tz: self.tz,
            tick: self.tick,
            cursor: cursor.position_in(bounds),
            max_vol,
        };

        let key = PaintKey {
            appearance: self.appearance,
            revision: self.revision,
            size: bounds.size(),
            origin,
            span: self.view.span(),
            price_zoom: self.view.price_zoom,
            price_shift: self.view.price_shift,
            vol_ratio: self.vol_ratio,
            show_volume: self.show_volume,
            tick: self.tick,
            tz: self.tz,
            light: th::is_light(),
            indicators: self.indicators,
        };
        let hit = state.base_key.borrow().as_ref() == Some(&key);
        if !hit {
            state.base.clear();
            *state.base_key.borrow_mut() = Some(key);
        }
        let base = state.base.draw(renderer, bounds.size(), |frame| {
            // iced 先合成子 Frame，再合成父 Frame 的缓冲区。
            // 背景和 K 线分别提交，保证背景不会覆盖裁剪后的 K 线。
            frame.with_clip(Rectangle::with_size(bounds.size()), |frame| {
                let mut background = Ctx {
                    frame,
                    cursor: None,
                    ..ctx
                };
                Grid {
                    geometry: true,
                    labels: false,
                }
                .draw(&mut background);
            });
            if self.show_volume && geom.volume.height > 0.0 {
                frame.with_clip(geom.volume, |frame| {
                    // with_clip starts at the panel origin; Ctx coordinates use the canvas origin.
                    frame.translate(iced::Vector::new(-geom.volume.x, -geom.volume.y));
                    let mut clipped = Ctx {
                        frame,
                        cursor: None,
                        ..ctx
                    };
                    Volume.draw(&mut clipped);
                });
            }
            frame.with_clip(geom.plot, |frame| {
                frame.translate(iced::Vector::new(-geom.plot.x, -geom.plot.y));
                let mut clipped = Ctx {
                    frame,
                    cursor: None,
                    ..ctx
                };
                Candles.draw(&mut clipped);
                indicator_layer::overlays(&mut clipped, indicators);
            });
            for pane in &indicators.panes {
                indicator_layer::pane(frame, &ctx, pane);
            }
        });
        Grid {
            geometry: false,
            labels: true,
        }
        .draw(&mut ctx);
        if self.show_volume && max_vol > 0.0 {
            ctx.frame.fill_text(iced::widget::canvas::Text {
                content: crate::fmt::compact(max_vol),
                position: Point::new(geom.price_axis.x + 6.0, geom.volume.y + 2.0),
                color: th::dim(),
                size: 9.0.into(),
                ..Default::default()
            });
        }
        LastPrice.draw(&mut ctx);
        if let Some((from, to)) = self.selection {
            layers::SelectionBand { from, to }.draw(&mut ctx);
        }
        Legend { tz: self.tz }.draw(&mut ctx);
        indicator_layer::labels(&mut ctx, indicators, self.indicators);
        if let Drag::Reorder(source) = state.drag {
            if state.reorder_moved {
                if let Some(target) = state.reorder_target {
                    let area = geom.pane(target);
                    let y = if geom.pane(source).y < area.y {
                        area.y + area.height
                    } else {
                        area.y
                    };
                    ctx.frame.stroke(
                        &canvas::Path::line(
                            Point::new(geom.plot.x, y),
                            Point::new(geom.price_axis.x, y),
                        ),
                        canvas::Stroke::default()
                            .with_width(2.0)
                            .with_color(th::accent()),
                    );
                }
            }
        }
        Crosshair.draw(&mut ctx);

        // ---- 状态提示（加载中 / 失败 / 空）
        match self.load {
            // 加载动画与可重试的错误提示由原生控件层处理。
            LoadState::Loading | LoadState::Failed(_) => {}
            LoadState::Idle if self.bars.is_empty() => StatusOverlay {
                text: "没有数据",
                color: th::dim(),
            }
            .draw(&mut ctx),
            _ => {}
        }

        if self.loading_more {
            ctx.frame.fill_text(iced::widget::canvas::Text {
                content: "← 正在加载更早的数据".to_string(),
                position: Point::new(geom.plot.x + 8.0, geom.plot.y + geom.plot.height - 18.0),
                color: th::warn(),
                size: 10.0.into(),
                ..Default::default()
            });
        }

        if std::env::var("BTCQ_DEBUG_MARK").is_ok() {
            use iced::widget::canvas::Path;
            let red = iced::Color::from_rgb(1.0, 0.0, 1.0);
            // 1) 画布原点处的 100x100 方块（局部坐标 0,0）——用来看截图缩放比
            frame.fill_rectangle(Point::new(0.0, 0.0), Size::new(100.0, 100.0), red);
            // 2) bounds 原点的 100x100 方块——看是否被二次偏移
            frame.fill_rectangle(
                Point::new(bounds.x, bounds.y),
                Size::new(100.0, 100.0),
                iced::Color::from_rgb(0.0, 1.0, 1.0),
            );
            // 3) 画布四边（细线，最后画，压在最上层）
            let lw = 1.0;
            for (pp, ss) in [
                (Point::new(0.0, 0.0), Size::new(bounds.width, lw)),
                (
                    Point::new(0.0, bounds.height - lw),
                    Size::new(bounds.width, lw),
                ),
                (Point::new(0.0, 0.0), Size::new(lw, bounds.height)),
                (
                    Point::new(bounds.width - lw, 0.0),
                    Size::new(lw, bounds.height),
                ),
            ] {
                frame.fill_rectangle(pp, ss, iced::Color::from_rgb(1.0, 1.0, 0.0));
            }
            let _ = Path::line(Point::new(0.0, 0.0), Point::new(0.0, 0.0));
            crate::log_line(&format!(
                "chart origin=({:.0},{:.0}) size={:.0}x{:.0}",
                bounds.x, bounds.y, bounds.width, bounds.height
            ));
        }

        crate::chart_profile::record(
            &self.tf,
            if state.drag == Drag::Pan {
                "pan"
            } else {
                "draw"
            },
            started.elapsed(),
            hit,
            self.bars.len(),
            self.view.left_edge(self.bars.len()),
            self.view.span(),
        );
        vec![base, frame.into_geometry()]
    }

    fn mouse_interaction(
        &self,
        state: &Self::State,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        let Some(pos) = cursor.position_in(bounds) else {
            return mouse::Interaction::default();
        };
        let geom = self.geom(bounds);

        // 拖动中优先反馈"你正在干什么"
        match state.drag {
            Drag::Split | Drag::IndicatorSplit(_) | Drag::PriceAxis => {
                return mouse::Interaction::ResizingVertically
            }
            Drag::Pan | Drag::Reorder(_) => return mouse::Interaction::Grabbing,
            Drag::TimeAxis => return mouse::Interaction::ResizingHorizontally,
            Drag::Select => return mouse::Interaction::Crosshair,
            Drag::None => {}
        }

        if geom.time_axis.contains(pos) {
            return mouse::Interaction::ResizingHorizontally;
        }
        if pos.y > geom.content().y + geom.content().height {
            return mouse::Interaction::default();
        }
        if self
            .indicators
            .panes
            .active()
            .any(|pane| geom.pane_close(pane).contains(pos))
        {
            return mouse::Interaction::Pointer;
        }
        if geom.pane_split_at(pos).is_some() {
            return mouse::Interaction::ResizingVertically;
        }
        if self
            .indicators
            .panes
            .active()
            .any(|pane| geom.pane_header(pane).contains(pos))
        {
            return mouse::Interaction::Grab;
        }
        // 价格轴：上下拖动 = 缩放价格轴
        if pos.x >= geom.price_axis.x && pos.y <= geom.plot.y + geom.plot.height {
            return mouse::Interaction::ResizingVertically;
        }
        // 成交量分隔条：上下拖动 = 改比例
        if self.show_volume && geom.volume.height > 0.0 && (pos.y - geom.volume.y).abs() <= 4.0 {
            return mouse::Interaction::ResizingVertically;
        }

        mouse::Interaction::Crosshair
    }
}

fn visible_extremes(bars: &[Bar], start: usize, end: usize) -> (f64, f64) {
    let end = end.min(bars.len());
    let start = start.min(end);
    let mut hi = f64::MIN;
    let mut lo = f64::MAX;
    for b in &bars[start..end] {
        hi = hi.max(b.high);
        lo = lo.min(b.low);
    }
    // 空切片时 hi/lo 还是 MIN/MAX（不是 0！）。这里必须显式给默认值：
    // 早期版本用 `lo.max(0.0)` 兜底，可 0 根本没生效——价格轴退化成
    // [1.8e308, 1.8e308]，网格循环里 `p += 1.0` 被浮点吸收，
    // 整个 UI 线程死循环（启动后窗口全黑、Responding=False）。
    if end <= start || !hi.is_finite() || !lo.is_finite() || hi <= lo {
        return (1.0, 0.0);
    }
    (hi, lo)
}

/// 空数据时价格轴的退化用例：必须给出有限区间，且网格步长不能是 0。
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizontal_drag_moves_candles_with_the_pointer() {
        use iced::widget::canvas::Program;
        let bars: Vec<_> = (0..1000)
            .map(|i| Bar {
                ts: i * 60,
                open: 100.0,
                high: 102.0,
                low: 99.0,
                close: 101.0,
                vol: 1.0,
                closed: true,
            })
            .collect();
        for dx in [-120.0, -0.25, 0.25, 120.0] {
            let mut chart = Chart {
                appearance: Appearance::default(),
                inst: "BTC-USDT",
                tf: "1m".into(),
                bars: &bars,
                revision: 0,
                view: ViewState {
                    count: 100,
                    anchor: Some(500),
                    ..Default::default()
                },
                vol_ratio: 0.22,
                tz: crate::fmt::BEIJING_OFFSET,
                tick: 0.1,
                show_volume: true,
                indicators: indicators::Selection::default(),
                load: &LoadState::Ready,
                loading_more: false,
                selection: None,
                shift: false,
                nav_w: 56.0,
                win: Size::new(1200.0, 800.0),
                chrome: (72.0, 26.0),
            };
            let bounds = Rectangle {
                x: 56.0,
                y: 72.0,
                width: 1144.0,
                height: 702.0,
            };
            let mut state = ChartState::default();
            let start = Point::new(650.0, 400.0);
            chart.update(
                &mut state,
                canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                bounds,
                mouse::Cursor::Available(start),
            );
            let end = Point::new(start.x + dx, start.y);
            let (_, message) = chart.update(
                &mut state,
                canvas::Event::Mouse(mouse::Event::CursorMoved { position: end }),
                bounds,
                mouse::Cursor::Available(end),
            );
            let Some(crate::Message::ChartPanXY { bars, vfrac }) = message else {
                panic!("horizontal drag must pan the chart");
            };
            let before = chart.view.left_edge(chart.bars.len());
            chart.view.pan(bars, chart.bars.len());
            let after = chart.view.left_edge(chart.bars.len());
            // 即使不足一根 K 线，同一根 K 线也应逐像素跟随指针。
            let slot = chart.geom(bounds).plot.width / chart.view.span() as f32;
            assert!(
                ((before - after) as f32 * slot - dx).abs() < 0.001,
                "dx={dx}"
            );
            assert!((chart.view.span() - 100.0).abs() < 1e-6);
            assert_eq!(vfrac, 0.0, "horizontal drag must not shift the price axis");
        }
    }

    #[test]
    fn hover_requests_an_immediate_refresh_and_clears_when_leaving() {
        use iced::widget::canvas::Program;
        let chart = Chart {
            appearance: Appearance::default(),
            inst: "BTC-USDT",
            tf: "1m".into(),
            bars: &[],
            revision: 0,
            view: ViewState::default(),
            vol_ratio: 0.22,
            tz: crate::fmt::BEIJING_OFFSET,
            tick: 0.1,
            show_volume: true,
            indicators: indicators::Selection::default(),
            load: &LoadState::Ready,
            loading_more: false,
            selection: None,
            shift: false,
            nav_w: 160.0,
            win: Size::new(1200.0, 800.0),
            chrome: (116.0, 26.0),
        };
        let bounds = Rectangle {
            x: 160.0,
            y: 116.0,
            width: 1040.0,
            height: 658.0,
        };
        let mut state = ChartState::default();
        for point in [Point::new(250.0, 400.0), Point::new(500.0, 450.0)] {
            state.last_hover = None;
            let (_, message) = chart.update(
                &mut state,
                canvas::Event::Mouse(mouse::Event::CursorMoved { position: point }),
                bounds,
                mouse::Cursor::Available(point),
            );
            assert!(
                matches!(message, Some(crate::Message::ChartHover)),
                "hover must redraw without waiting for market data"
            );
        }
        let (_, message) = chart.update(
            &mut state,
            canvas::Event::Mouse(mouse::Event::CursorLeft),
            bounds,
            mouse::Cursor::Unavailable,
        );
        assert!(matches!(message, Some(crate::Message::ChartHover)));
        let outside = Point::new(20.0, 20.0);
        let (_, message) = chart.update(
            &mut state,
            canvas::Event::Mouse(mouse::Event::CursorMoved { position: outside }),
            bounds,
            mouse::Cursor::Available(outside),
        );
        assert!(
            message.is_none(),
            "off-chart movement must not keep redrawing the chart"
        );
    }

    #[test]
    fn empty_bars_do_not_produce_infinite_axis() {
        let (hi, lo) = visible_extremes(&[], 0, 0);
        assert_eq!((hi, lo), (1.0, 0.0));
        assert!(crate::chart::layers::nice_step(hi - lo, 6) > 0.0);
    }

    #[test]
    fn degenerate_range_still_has_positive_step() {
        for r in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e-320] {
            assert!(crate::chart::layers::nice_step(r, 6) > 0.0, "range={r}");
        }
    }
}
