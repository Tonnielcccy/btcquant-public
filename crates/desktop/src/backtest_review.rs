//! Isolated historical chart. Python interprets Decimal ledgers; Rust renders and navigates.
use super::result_view::button;
use super::*;
use crate::chart::{
    layer::{approx_width, dashed, tag, Ctx, Layer},
    layers::{nice_step, Candles, Legend, Volume},
    view::{Geometry, PriceScale},
};
use crate::motion::Tone;
use iced::widget::{column, container, row};
use iced::{mouse, Fill, Point, Rectangle};

#[derive(Debug, Deserialize)]
pub struct Marker {
    pub index: usize,
    pub ts: i64,
    pub bar_index: Option<usize>,
    pub price: f64,
    pub buy: bool,
    pub action: String,
    pub detail: String,
}
impl Marker {
    fn label(&self) -> &'static str {
        if self.buy {
            "B"
        } else {
            "S"
        }
    }
}
#[derive(Debug, Deserialize)]
pub struct Interval {
    pub start: i64,
    pub end: i64,
    pub long: bool,
    pub closed: bool,
}
#[derive(Debug, Deserialize)]
pub struct ReviewData {
    pub source: String,
    pub inst: String,
    pub timeframe: String,
    pub bars: Vec<crate::client::BarDto>,
    pub slots: Vec<usize>,
    pub markers: Vec<Marker>,
    pub intervals: Vec<Interval>,
    pub warnings: Vec<String>,
    pub precision: String,
    #[serde(skip)]
    candles: Vec<crate::model::Bar>,
    #[serde(skip)]
    sorted_markers: Vec<usize>,
    #[serde(skip)]
    marker_lanes: Vec<usize>,
}
impl ReviewData {
    pub fn slot_count(&self) -> usize {
        self.slots.last().map(|v| v + 1).unwrap_or(0)
    }
    fn prepare(&mut self) -> Result<(), String> {
        if self.bars.len() != self.slots.len() || self.slots.windows(2).any(|w| w[1] <= w[0]) {
            return Err("复盘 K 线索引无效".into());
        }
        self.candles = self.bars.iter().map(crate::model::Bar::from_dto).collect();
        if self.candles.iter().any(|b| {
            ![b.open, b.high, b.low, b.close, b.vol]
                .iter()
                .all(|n| n.is_finite())
                || b.low <= 0.0
                || b.open < b.low
                || b.open > b.high
                || b.close < b.low
                || b.close > b.high
                || b.vol < 0.0
                || b.high < b.low
        }) {
            return Err("复盘行情包含无效价格".into());
        }
        self.sorted_markers = (0..self.markers.len())
            .filter(|i| {
                self.markers[*i]
                    .bar_index
                    .is_some_and(|b| b < self.slots.len())
            })
            .collect();
        self.sorted_markers
            .sort_by_key(|i| self.slots[self.markers[*i].bar_index.unwrap()]);
        let mut counts = std::collections::BTreeMap::new();
        self.marker_lanes = self
            .markers
            .iter()
            .map(|m| {
                let lane = counts.entry((m.bar_index, m.buy)).or_insert(0usize);
                let value = *lane;
                *lane += 1;
                value
            })
            .collect();
        Ok(())
    }
}
async fn load(folder: PathBuf) -> Result<Arc<ReviewData>, String> {
    let workspace = crate::workspace_root().ok_or("无法定位程序目录")?;
    let python = crate::python_path().ok_or("内置 Python 未安装")?;
    let cache = crate::data::root().join("cache").join("reviews");
    std::fs::create_dir_all(&cache).map_err(|e| e.to_string())?;
    let output = cache.join(format!(
        "review-{}.json",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    let mut command = tokio::process::Command::new(python);
    command
        .args(["-X", "utf8", "-m", "btcquant.review"])
        .arg(&folder)
        .arg(&output)
        .env("PYTHONPATH", workspace.join("python"))
        .env("PYTHONNOUSERSITE", "1")
        .kill_on_drop(true);
    #[cfg(windows)]
    command.creation_flags(0x08000000);
    let status = tokio::time::timeout(Duration::from_secs(120), command.output())
        .await
        .map_err(|_| "复盘读取超时".to_string())?
        .map_err(|e| e.to_string())?;
    if !status.status.success() {
        return Err(String::from_utf8_lossy(&status.stderr)
            .chars()
            .take(1000)
            .collect());
    }
    tokio::task::spawn_blocking(move || {
        let file = std::fs::File::open(&output).map_err(|e| e.to_string())?;
        let mut data: ReviewData =
            serde_json::from_reader(std::io::BufReader::new(file)).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(&output);
        data.prepare()?;
        Ok(Arc::new(data))
    })
    .await
    .map_err(|e| e.to_string())?
}
impl State {
    pub(super) fn load_review(&mut self) -> Task<Message> {
        if self.review.is_some() || self.review_loading {
            return Task::none();
        }
        let Some(done) = &self.result else {
            return Task::none();
        };
        if done.report.is_none() {
            return Task::none();
        }
        self.review_loading = true;
        self.error = None;
        let id = self.generation;
        Task::perform(load(done.folder.clone()), move |r| {
            Message::Backtest(Msg::ReviewLoaded(id, r))
        })
    }
    pub(super) fn center_review(&mut self) {
        let Some(data) = &self.review else {
            return;
        };
        if self.review_selected.is_none() && !data.markers.is_empty() {
            self.review_selected = Some(0);
        }
        if let Some(index) = self
            .review_selected
            .and_then(|i| data.markers.get(i))
            .and_then(|m| m.bar_index)
        {
            if let Some(slot) = data.slots.get(index) {
                self.review_view.center_on(*slot, data.slot_count());
            }
        }
    }
    pub(super) fn review_view(&self, tz: i32) -> Element<'_, Message> {
        let Some(data) = &self.review else {
            let mut body = column![text(if self.review_loading {
                "读取行情和成交…"
            } else {
                "复盘尚未加载"
            })
            .size(12)]
            .spacing(10);
            if let Some(e) = &self.error {
                body = body.push(text(e).size(12).color(th::down()));
            }
            if !self.review_loading {
                body = body.push(button(
                    "重试",
                    Msg::ResultPage(ResultPage::Review),
                    Tone::Secondary,
                ));
            }
            return container(body).padding(20).into();
        };
        let mut body = column![row![
            button("上一笔", Msg::ReviewMove(-1), Tone::Ghost),
            button("下一笔", Msg::ReviewMove(1), Tone::Ghost),
            button("居中", Msg::ReviewCenter, Tone::Ghost),
            button("成交明细", Msg::ResultPage(ResultPage::Trades), Tone::Ghost),
            text("B 买入").size(11).color(th::up()),
            text("S 卖出").size(11).color(th::down()),
            text(format!(
                "{} / {} · {}",
                self.review_selected.map(|i| i + 1).unwrap_or(0),
                data.markers.len(),
                data.source
            ))
            .size(11)
        ]
        .spacing(10)]
        .spacing(10);
        if !data.candles.is_empty() {
            body = body.push(
                canvas(ReviewChart {
                    data,
                    view: self.review_view,
                    selected: self.review_selected,
                    tz,
                })
                .width(Fill)
                .height(420),
            );
        } else {
            body = body.push(text("暂无可显示的历史 K 线，成交明细仍可查看。").size(12));
        }
        if let Some(marker) = self.review_selected.and_then(|i| data.markers.get(i)) {
            body = body.push(
                text(format!(
                    "{} · {}",
                    report_time(marker.ts, tz),
                    marker.detail
                ))
                .size(12),
            );
        }
        body = body.push(text(&data.precision).size(10).color(th::dim()));
        for warning in &data.warnings {
            body = body.push(text(warning).size(11).color(th::warn()));
        }
        scrollable(container(body).padding(18)).height(Fill).into()
    }
}
struct ReviewChart<'a> {
    data: &'a ReviewData,
    view: crate::chart::view::ViewState,
    selected: Option<usize>,
    tz: i32,
}
#[derive(Default)]
struct Interaction {
    pressed: Option<Point>,
    last: Option<Point>,
    moved: bool,
}
impl ReviewChart<'_> {
    fn geometry(&self, bounds: Rectangle) -> (Geometry, PriceScale, usize, usize, f64, f32) {
        let g = Geometry::new(
            Rectangle::with_size(bounds.size()),
            th::AXIS_W,
            th::AXIS_H,
            0.20,
        );
        let left = self.view.left_edge(self.data.slot_count());
        let right = left + self.view.span();
        let start = self
            .data
            .slots
            .partition_point(|s| (*s as f64) < left.floor());
        let end = self
            .data
            .slots
            .partition_point(|s| (*s as f64) <= right.ceil());
        let mut lo = f64::MAX;
        let mut hi = f64::MIN;
        let mut buy_lanes = 0;
        let mut sell_lanes = 0;
        for b in &self.data.candles[start..end] {
            lo = lo.min(b.low);
            hi = hi.max(b.high);
        }
        for i in self.visible_markers(left - 1.0, right + 1.0) {
            let marker = &self.data.markers[*i];
            let price = marker.price;
            if price.is_finite() {
                lo = lo.min(price);
                hi = hi.max(price);
            }
            let lanes = if marker.buy {
                &mut buy_lanes
            } else {
                &mut sell_lanes
            };
            *lanes = (*lanes).max(self.data.marker_lanes[*i]);
        }
        if hi == lo && hi.is_finite() {
            let padding = (hi.abs() * 0.001).max(1e-8);
            hi += padding;
            lo -= padding;
        }
        let above = 28.0 + (sell_lanes as f32 * 20.0).min(g.plot.height * 0.25);
        let below = 22.0 + (buy_lanes as f32 * 20.0).min(g.plot.height * 0.25);
        let scale = PriceScale::new(
            hi,
            lo,
            Rectangle {
                y: g.plot.y + above,
                height: (g.plot.height - above - below).max(1.0),
                ..g.plot
            },
        );
        (
            g,
            scale,
            start,
            end,
            left,
            g.plot.width / self.view.span() as f32,
        )
    }
    fn visible_markers(&self, left: f64, right: f64) -> &[usize] {
        let sorted = &self.data.sorted_markers;
        let start = sorted.partition_point(|i| {
            (self.data.slots[self.data.markers[*i].bar_index.unwrap()] as f64) < left
        });
        let end = sorted.partition_point(|i| {
            (self.data.slots[self.data.markers[*i].bar_index.unwrap()] as f64) <= right
        });
        &sorted[start..end]
    }
    fn hit(&self, bounds: Rectangle, p: Point) -> Option<usize> {
        let (g, scale, _, _, left, slot) = self.geometry(bounds);
        if !g.plot.contains(p) {
            return None;
        }
        self.visible_markers(left - 1.0, left + self.view.span() + 1.0)
            .iter()
            .filter_map(|i| {
                let glyph = self.marker_layout(*i, g, scale, left, slot)?;
                let center = glyph.badge.center();
                let d = (center.x - p.x).powi(2) + (center.y - p.y).powi(2);
                let trade_distance = (glyph.trade.x - p.x).powi(2) + (glyph.trade.y - p.y).powi(2);
                if glyph.badge.contains(p) {
                    Some((*i, d))
                } else {
                    (trade_distance < 90.0).then_some((*i, 1000.0 + trade_distance))
                }
            })
            .min_by(|a, b| {
                a.1.total_cmp(&b.1)
                    .then_with(|| (self.selected != Some(a.0)).cmp(&(self.selected != Some(b.0))))
            })
            .map(|v| v.0)
    }
    fn marker_layout(
        &self,
        index: usize,
        g: Geometry,
        scale: PriceScale,
        left: f64,
        slot: f32,
    ) -> Option<MarkerGlyph> {
        let marker = self.data.markers.get(index)?;
        let bar_index = marker.bar_index?;
        let bar = self.data.candles.get(bar_index)?;
        let x = g.plot.x + (self.data.slots[bar_index] as f64 - left) as f32 * slot + slot * 0.5;
        let lane = self.data.marker_lanes.get(index).copied().unwrap_or(0) as f32;
        let y = if marker.buy {
            scale.y(bar.low.min(marker.price)) + 7.0 + lane * 20.0
        } else {
            scale.y(bar.high.max(marker.price)) - 25.0 - lane * 20.0
        };
        let badge = Rectangle {
            x: x - 9.0,
            y: y.clamp(
                g.plot.y + 22.0,
                (g.plot.y + g.plot.height - 21.0).max(g.plot.y + 22.0),
            ),
            width: 18.0,
            height: 18.0,
        };
        Some(MarkerGlyph {
            trade: Point::new(x, scale.y(marker.price)),
            badge,
        })
    }
    fn slot_time(&self, slot: i64) -> Option<i64> {
        let period = crate::model::Timeframe::parse(&self.data.timeframe).ok()?;
        period.shift_open(self.data.candles.first()?.ts, i32::try_from(slot).ok()?)
    }
    fn hover(
        &self,
        g: Geometry,
        left: f64,
        slot: f32,
        p: Point,
    ) -> Option<(i64, Option<usize>, i64, f32)> {
        if !g.content().contains(p) {
            return None;
        }
        let index = (left + f64::from((p.x - g.plot.x) / slot)).floor() as i64;
        let actual = usize::try_from(index)
            .ok()
            .and_then(|i| self.data.slots.binary_search(&i).ok());
        let x = g.plot.x + (index as f64 - left) as f32 * slot + slot * 0.5;
        Some((index, actual, self.slot_time(index)?, x))
    }
}
struct MarkerGlyph {
    trade: Point,
    badge: Rectangle,
}
impl canvas::Program<Message> for ReviewChart<'_> {
    type State = Interaction;
    fn update(
        &self,
        state: &mut Interaction,
        event: canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<Message>) {
        use canvas::event::Status;
        let p = cursor.position_in(bounds);
        let message = match event {
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
                if p.is_some() =>
            {
                state.pressed = p;
                state.last = p;
                state.moved = false;
                None
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let hit = if state.pressed.is_some() && !state.moved {
                    p.and_then(|p| self.hit(bounds, p))
                } else {
                    None
                };
                state.pressed = None;
                state.last = None;
                hit.map(Msg::ReviewSelect)
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. }) => {
                if let (Some(previous), Some(next)) = (state.last, p) {
                    let dx = next.x - previous.x;
                    state.last = p;
                    if (next.x - state.pressed.unwrap_or(next).x).abs() > 3.0 {
                        state.moved = true;
                    }
                    Some(Msg::ReviewPan(
                        dx / (bounds.width - th::AXIS_W).max(1.0) * self.view.span() as f32,
                    ))
                } else {
                    Some(Msg::ChartHover)
                }
            }
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta }) if p.is_some() => {
                let d = match delta {
                    mouse::ScrollDelta::Lines { y, .. } => y,
                    mouse::ScrollDelta::Pixels { y, .. } => y / 40.0,
                };
                Some(Msg::ReviewZoom(
                    d,
                    (p.unwrap().x / (bounds.width - th::AXIS_W).max(1.0)).clamp(0.0, 1.0),
                    (bounds.width - th::AXIS_W).max(1.0),
                ))
            }
            canvas::Event::Mouse(mouse::Event::CursorLeft) => {
                state.pressed = None;
                state.last = None;
                Some(Msg::ChartHover)
            }
            _ => None,
        };
        (
            if message.is_some() {
                Status::Captured
            } else {
                Status::Ignored
            },
            message.map(Message::Backtest),
        )
    }
    fn mouse_interaction(
        &self,
        _: &Interaction,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> mouse::Interaction {
        if cursor.is_over(bounds) {
            mouse::Interaction::Crosshair
        } else {
            mouse::Interaction::default()
        }
    }
    fn draw(
        &self,
        _: &Interaction,
        renderer: &iced::Renderer,
        _: &iced::Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        use canvas::{Path, Stroke};
        let (g, scale, start, end, left, slot) = self.geometry(bounds);
        let x = |s: f64| g.plot.x + (s - left) as f32 * slot + slot * 0.5;
        let hover = cursor
            .position_in(bounds)
            .and_then(|p| self.hover(g, left, slot, p));
        let max_vol = self.data.candles[start..end]
            .iter()
            .map(|b| b.vol)
            .fold(0.0_f64, f64::max);
        let typical = self.data.candles.get(start).map(|b| b.close).unwrap_or(1.0);
        let tick = if typical >= 10000.0 {
            0.1
        } else if typical >= 100.0 {
            0.01
        } else if typical >= 1.0 {
            0.001
        } else {
            0.00001
        };
        let label = |frame: &mut canvas::Frame, s: String, x: f32, y: f32, color| {
            frame.fill_text(canvas::Text {
                content: s,
                position: Point::new(x, y),
                color,
                size: 10.0.into(),
                font: iced::Font::with_name("Noto Sans SC"),
                ..Default::default()
            })
        };
        // Opaque backgrounds must be a separate geometry: Iced composites clipped
        // children before their parent's buffers.
        let mut background = canvas::Frame::new(renderer, bounds.size());
        background.fill_rectangle(Point::ORIGIN, bounds.size(), th::bg());
        let step = nice_step(scale.hi - scale.lo, 6);
        let mut value = (scale.lo / step).ceil() * step;
        for _ in 0..64 {
            if value > scale.hi || !value.is_finite() {
                break;
            }
            let y = scale.y(value);
            background.stroke(
                &Path::line(Point::new(g.plot.x, y), Point::new(g.price_axis.x, y)),
                Stroke::default().with_color(th::grid()),
            );
            let cursor_y = cursor
                .position_in(bounds)
                .filter(|p| g.plot.contains(*p))
                .map(|p| p.y);
            if !cursor_y.is_some_and(|cy| (cy - y).abs() < 14.0) {
                label(
                    &mut background,
                    crate::fmt::price(value, tick),
                    g.price_axis.x + 6.0,
                    y - 6.0,
                    th::text(),
                );
            }
            value += step;
        }
        background.stroke(
            &Path::line(
                Point::new(g.price_axis.x, g.plot.y),
                Point::new(g.price_axis.x, g.time_axis.y),
            ),
            Stroke::default().with_color(th::border()),
        );
        for y in [g.volume.y, g.time_axis.y] {
            background.stroke(
                &Path::line(Point::new(g.plot.x, y), Point::new(bounds.width, y)),
                Stroke::default().with_color(th::border()),
            );
        }
        let period = crate::model::Timeframe::parse(&self.data.timeframe).ok();
        let time_style = if period.is_some_and(|p| p.seconds() >= 86400) {
            crate::fmt::TimeStyle::Date
        } else {
            crate::fmt::TimeStyle::Hm
        };
        let stride = (self.view.span() / 5.0).ceil().max(1.0) as i64;
        let first = (left.ceil() as i64).div_euclid(stride) * stride;
        let mut previous_right = f32::NEG_INFINITY;
        for n in 0..8 {
            let index = first + n * stride;
            let xx = x(index as f64);
            if xx < g.plot.x || xx > g.price_axis.x {
                continue;
            }
            let Some(ts) = self.slot_time(index) else {
                continue;
            };
            background.stroke(
                &Path::line(Point::new(xx, g.plot.y), Point::new(xx, g.time_axis.y)),
                Stroke::default().with_color(th::grid()),
            );
            let content = crate::fmt::time(ts, self.tz, time_style);
            let width = approx_width(&content, 10.0);
            let tx = (xx - width / 2.0).clamp(g.plot.x, (g.price_axis.x - width).max(g.plot.x));
            let covered = hover.is_some_and(|h| (h.3 - xx).abs() < 90.0);
            if tx >= previous_right + 8.0 && !covered {
                label(&mut background, content, tx, g.time_axis.y + 5.0, th::dim());
                previous_right = tx + width;
            }
        }
        label(
            &mut background,
            "成交量".into(),
            g.plot.x + 8.0,
            g.volume.y + 4.0,
            th::dim(),
        );
        label(
            &mut background,
            crate::fmt::compact(max_vol),
            g.price_axis.x + 6.0,
            g.volume.y + 4.0,
            th::dim(),
        );

        let mut frame = canvas::Frame::new(renderer, bounds.size());
        for price_area in [false, true] {
            let clip = if price_area { g.plot } else { g.volume };
            frame.with_clip(clip, |f| {
                f.translate(iced::Vector::new(-clip.x, -clip.y));
                if price_area && start < end {
                    // Keep attention on candles and trades; shade only the selected holding.
                    if let Some(selected) = self.selected.and_then(|i| self.data.markers.get(i)) {
                        if let Some(interval) = self
                            .data
                            .intervals
                            .iter()
                            .find(|i| i.start <= selected.ts && selected.ts <= i.end)
                        {
                            let a = self
                                .data
                                .candles
                                .partition_point(|b| b.ts < interval.start)
                                .min(self.data.slots.len() - 1);
                            let b = self
                                .data
                                .candles
                                .partition_point(|b| b.ts < interval.end)
                                .min(self.data.slots.len() - 1);
                            let xa = x(self.data.slots[a] as f64).max(g.plot.x);
                            let xb = x(self.data.slots[b] as f64).min(g.price_axis.x);
                            if xb > xa {
                                let tint = if interval.long { th::up() } else { th::down() };
                                f.fill_rectangle(
                                    Point::new(xa, g.plot.y),
                                    iced::Size::new(xb - xa, g.plot.height),
                                    th::alpha(tint, 0.04),
                                );
                                if !interval.closed {
                                    label(
                                        f,
                                        "持仓中".into(),
                                        xa + 4.0,
                                        g.plot.y + g.plot.height - 13.0,
                                        th::dim(),
                                    );
                                }
                            }
                        }
                    }
                }
                // Shared market layers, with separate origins for contiguous runs:
                // missing periods occupy empty slots rather than fabricated candles.
                let mut begin = start;
                for i in start + 1..=end {
                    if i == end || self.data.slots[i] != self.data.slots[i - 1] + 1 {
                        let mut ctx = Ctx {
                            appearance: crate::chart::Appearance::default(),
                            frame: f,
                            geom: g,
                            scale,
                            range: (begin, i),
                            bars: &self.data.candles,
                            slot,
                            origin: left + begin as f64 - self.data.slots[begin] as f64,
                            tf: &self.data.timeframe,
                            inst: &self.data.inst,
                            tz: self.tz,
                            tick,
                            cursor: None,
                            max_vol,
                        };
                        if price_area {
                            Candles.draw(&mut ctx);
                        } else {
                            Volume.draw(&mut ctx);
                        }
                        begin = i;
                    }
                }
                if price_area {
                    let visible = self.visible_markers(left - 1.0, left + self.view.span() + 1.0);
                    // Paint the selected fill last so dense trades cannot hide it.
                    for i in visible
                        .iter()
                        .filter(|i| self.selected != Some(**i))
                        .chain(visible.iter().filter(|i| self.selected == Some(**i)))
                    {
                        let marker = &self.data.markers[*i];
                        let Some(glyph) = self.marker_layout(*i, g, scale, left, slot) else {
                            continue;
                        };
                        let color = if marker.buy { th::up() } else { th::down() };
                        let anchor = Point::new(
                            glyph.badge.center().x,
                            if marker.buy {
                                glyph.badge.y
                            } else {
                                glyph.badge.y + glyph.badge.height
                            },
                        );
                        f.stroke(
                            &Path::line(glyph.trade, anchor),
                            Stroke::default().with_color(th::alpha(color, 0.75)),
                        );
                        f.fill(&Path::circle(glyph.trade, 2.0), color);
                        f.fill_rectangle(
                            glyph.badge.position(),
                            glyph.badge.size(),
                            if self.selected == Some(marker.index) {
                                th::selected()
                            } else {
                                th::panel()
                            },
                        );
                        f.stroke(
                            &Path::rectangle(glyph.badge.position(), glyph.badge.size()),
                            Stroke::default()
                                .with_color(if self.selected == Some(marker.index) {
                                    th::accent()
                                } else {
                                    color
                                })
                                .with_width(if self.selected == Some(marker.index) {
                                    2.0
                                } else {
                                    1.0
                                }),
                        );
                        f.fill_text(canvas::Text {
                            content: marker.label().into(),
                            position: Point::new(glyph.badge.x + 5.0, glyph.badge.y + 1.0),
                            color,
                            size: 12.0.into(),
                            font: iced::Font::MONOSPACE,
                            ..Default::default()
                        });
                    }
                }
            });
        }
        if let Some((_, _, ts, xx)) = hover {
            if let Some(p) = cursor.position_in(bounds) {
                dashed(
                    &mut frame,
                    Point::new(xx, g.plot.y),
                    Point::new(xx, g.time_axis.y),
                    th::dim(),
                );
                let (area, content) = if g.plot.contains(p) {
                    (g.plot, crate::fmt::price(scale.price(p.y), tick))
                } else {
                    let volume = max_vol
                        * (1.0 - f64::from((p.y - g.volume.y) / g.volume.height.max(1.0)))
                            .clamp(0.0, 1.0);
                    (g.volume, crate::fmt::compact(volume))
                };
                dashed(
                    &mut frame,
                    Point::new(area.x, p.y),
                    Point::new(g.price_axis.x, p.y),
                    th::dim(),
                );
                let y = p.y.clamp(area.y, (area.y + area.height - 18.0).max(area.y));
                tag(
                    &mut frame,
                    Point::new(g.price_axis.x, y),
                    iced::Size::new(th::AXIS_W, 18.0),
                    th::surface(),
                    th::text(),
                    &content,
                    10.0,
                );
                let time = crate::fmt::time(ts, self.tz, crate::fmt::TimeStyle::Full);
                let width = (approx_width(&time, 10.0) + 12.0).min(g.time_axis.width);
                let tx = (xx - width / 2.0).clamp(
                    g.time_axis.x,
                    (g.time_axis.x + g.time_axis.width - width).max(g.time_axis.x),
                );
                tag(
                    &mut frame,
                    Point::new(tx, g.time_axis.y + 1.0),
                    iced::Size::new(width, 20.0),
                    th::surface(),
                    th::text(),
                    &time,
                    10.0,
                );
            }
        }
        let legend_index = if let Some(h) = hover {
            h.1
        } else {
            self.selected
                .and_then(|i| self.data.markers.get(i))
                .and_then(|m| m.bar_index)
                .filter(|i| *i >= start && *i < end)
                .or_else(|| end.checked_sub(1).filter(|i| *i >= start))
        };
        if let Some(index) = legend_index {
            let mut ctx = Ctx {
                appearance: crate::chart::Appearance::default(),
                frame: &mut frame,
                geom: g,
                scale,
                range: (index, index + 1),
                bars: &self.data.candles,
                slot,
                origin: left + index as f64 - self.data.slots[index] as f64,
                tf: &self.data.timeframe,
                inst: &self.data.inst,
                tz: self.tz,
                tick,
                cursor: hover.map(|h| Point::new(h.3, g.plot.y + 2.0)),
                max_vol,
            };
            Legend { tz: self.tz }.draw(&mut ctx);
        } else {
            label(
                &mut frame,
                format!(
                    "{} · {} · 该时间无 K 线",
                    self.data.inst, self.data.timeframe
                ),
                8.0,
                4.0,
                th::dim(),
            );
        }
        let mut overlay = canvas::Frame::new(renderer, bounds.size());
        if let Some(p) = cursor.position_in(bounds) {
            if let Some(i) = self.hit(bounds, p) {
                let marker = &self.data.markers[i];
                let detail = format!(
                    "{} {} · {}",
                    marker.label(),
                    marker.action,
                    marker
                        .detail
                        .strip_prefix(&marker.action)
                        .unwrap_or(&marker.detail)
                        .trim_start_matches(" · ")
                );
                let width = g.plot.width.min(440.0);
                let per_line = (width / 9.0).floor().max(16.0) as usize;
                let chars: Vec<_> = detail.chars().collect();
                let lines: Vec<String> =
                    chars.chunks(per_line).map(|s| s.iter().collect()).collect();
                let height = lines.len() as f32 * 14.0 + 12.0;
                let px = (p.x + 14.0).clamp(g.plot.x, (g.price_axis.x - width).max(g.plot.x));
                let py = (p.y + 14.0).clamp(
                    g.plot.y + 22.0,
                    (g.time_axis.y - height).max(g.plot.y + 22.0),
                );
                overlay.fill_rectangle(
                    Point::new(px, py),
                    iced::Size::new(width, height),
                    th::surface(),
                );
                for (n, line) in lines.into_iter().enumerate() {
                    label(
                        &mut overlay,
                        line,
                        px + 6.0,
                        py + 6.0 + n as f32 * 14.0,
                        th::text(),
                    );
                }
            }
        }
        vec![
            background.into_geometry(),
            frame.into_geometry(),
            overlay.into_geometry(),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn review_slots_keep_missing_candles_empty() {
        let mut d:ReviewData=serde_json::from_value(serde_json::json!({"source":"fixture","inst":"BTC-USDT","timeframe":"1m","bars":[{"ts":0,"o":"10","h":"11","l":"9","c":"10","v":"1","closed":true},{"ts":120,"o":"10","h":"11","l":"9","c":"10","v":"1","closed":true}],"slots":[0,2],"markers":[],"intervals":[],"warnings":[],"precision":"minute"})).unwrap();
        d.prepare().unwrap();
        assert_eq!(d.slot_count(), 3);
        assert_eq!(d.candles.len(), 2);
        let chart = ReviewChart {
            data: &d,
            view: Default::default(),
            selected: None,
            tz: 28800,
        };
        assert!(chart
            .hit(
                Rectangle::with_size(iced::Size::new(1000.0, 400.0)),
                Point::ORIGIN
            )
            .is_none());
        let (g, _, _, _, left, slot) =
            chart.geometry(Rectangle::with_size(iced::Size::new(1000.0, 400.0)));
        let point = |index: f64| Point::new((index - left + 0.5) as f32 * slot, 100.0);
        let gap = chart.hover(g, left, slot, point(1.0)).unwrap();
        assert_eq!((gap.0, gap.1, gap.2), (1, None, 60));
        assert_eq!(chart.hover(g, left, slot, point(2.0)).unwrap().1, Some(1));
    }
    fn fixture() -> ReviewData {
        let mut d:ReviewData=serde_json::from_value(serde_json::json!({"source":"fixture","inst":"BTC-USDT","timeframe":"1m","bars":[{"ts":0,"o":"10","h":"10","l":"10","c":"10","v":"1","closed":true},{"ts":59940,"o":"10","h":"10","l":"10","c":"10","v":"1","closed":true}],"slots":[0,999],"markers":[],"intervals":[],"warnings":[],"precision":"minute"})).unwrap();
        d.prepare().unwrap();
        d
    }
    #[test]
    fn flat_market_stays_inside_price_scale() {
        let data = fixture();
        let chart = ReviewChart {
            data: &data,
            view: crate::chart::view::ViewState {
                anchor: Some(120),
                ..Default::default()
            },
            selected: None,
            tz: 28800,
        };
        let (_, scale, _, _, _, _) =
            chart.geometry(Rectangle::with_size(iced::Size::new(1000.0, 400.0)));
        assert!(scale.lo < 10.0 && scale.hi > 10.0);
    }
    #[test]
    fn buy_sell_badges_keep_fill_direction_and_select_each_fill() {
        let mut data = fixture();
        // Buy badges must remain separate even at the bottom of the price range.
        data.bars[0].h = "100".into();
        data.markers = [(false, "开空"), (true, "减空"), (true, "平空")]
            .into_iter()
            .enumerate()
            .map(|(index, (buy, action))| Marker {
                index,
                ts: 0,
                bar_index: Some(0),
                price: 10.0,
                buy,
                action: action.into(),
                detail: action.into(),
            })
            .collect();
        data.prepare().unwrap();
        assert_eq!(data.markers[0].label(), "S");
        assert_eq!(data.markers[1].label(), "B");
        assert_eq!(data.markers[2].label(), "B");
        let chart = ReviewChart {
            data: &data,
            view: crate::chart::view::ViewState {
                count: 120,
                anchor: Some(60),
                ..Default::default()
            },
            selected: None,
            tz: 28800,
        };
        let bounds = Rectangle::with_size(iced::Size::new(1000.0, 420.0));
        let (g, scale, _, _, left, slot) = chart.geometry(bounds);
        let mut badges = Vec::new();
        for index in 0..data.markers.len() {
            let glyph = chart.marker_layout(index, g, scale, left, slot).unwrap();
            assert!(g.plot.contains(glyph.badge.center()));
            assert!(glyph.badge.center().distance(glyph.trade) > 10.0);
            assert_eq!(chart.hit(bounds, glyph.badge.center()), Some(index));
            let mut input = Interaction::default();
            let cursor = mouse::Cursor::Available(glyph.badge.center());
            canvas::Program::update(
                &chart,
                &mut input,
                canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
                bounds,
                cursor,
            );
            let (_, message) = canvas::Program::update(
                &chart,
                &mut input,
                canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
                bounds,
                cursor,
            );
            assert!(matches!(message, Some(Message::Backtest(Msg::ReviewSelect(i))) if i == index));
            badges.push(glyph.badge);
        }
        for (i, badge) in badges.iter().enumerate() {
            for other in &badges[i + 1..] {
                assert!(badge.intersection(other).is_none());
            }
        }
    }
    #[test]
    fn dragging_right_moves_candles_right_and_never_selects_a_trade() {
        let data = fixture();
        let view = crate::chart::view::ViewState {
            anchor: Some(500),
            ..Default::default()
        };
        let chart = ReviewChart {
            data: &data,
            view,
            selected: None,
            tz: 28800,
        };
        let mut input = Interaction::default();
        let bounds = Rectangle::with_size(iced::Size::new(1000.0, 400.0));
        let _ = canvas::Program::update(
            &chart,
            &mut input,
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            bounds,
            mouse::Cursor::Available(Point::new(200.0, 100.0)),
        );
        let (_, message) = canvas::Program::update(
            &chart,
            &mut input,
            canvas::Event::Mouse(mouse::Event::CursorMoved {
                position: Point::new(300.0, 100.0),
            }),
            bounds,
            mouse::Cursor::Available(Point::new(300.0, 100.0)),
        );
        let Some(Message::Backtest(Msg::ReviewPan(amount))) = message else {
            panic!("drag must pan")
        };
        let mut moved = view;
        moved.pan(amount, data.slot_count());
        assert!(moved.left_edge(data.slot_count()) < view.left_edge(data.slot_count()));
        let (_, message) = canvas::Program::update(
            &chart,
            &mut input,
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            bounds,
            mouse::Cursor::Available(Point::new(300.0, 100.0)),
        );
        assert!(message.is_none());
    }
}
