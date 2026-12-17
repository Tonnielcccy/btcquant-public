//! 有界采样曲线；静态路径缓存，十字线只绘制当前点的提示。
use super::*;
use iced::{mouse, Color, Point, Rectangle};
use std::cell::Cell;

pub struct ReturnChart<'a> {
    pub points: &'a [Equity],
    pub initial: f64,
    pub benchmark: Option<f64>,
    pub mode: ChartMode,
    pub excess: bool,
    pub tz: i32,
}
#[derive(Default)]
pub struct ChartState {
    cache: canvas::Cache,
    key: Cell<Option<(usize, usize, u64, u64, u8, bool, i32, bool)>>,
    hovered: bool,
}
fn label(frame: &mut canvas::Frame, content: String, x: f32, y: f32, color: Color, size: f32) {
    frame.fill_text(canvas::Text {
        content,
        position: Point::new(x, y),
        color,
        size: size.into(),
        font: iced::Font::with_name("Noto Sans SC"),
        ..Default::default()
    });
}
impl ReturnChart<'_> {
    fn value(&self, p: &Equity, series: usize) -> Option<f64> {
        let strategy = p.equity / self.initial - 1.0;
        let benchmark = p.price.zip(self.benchmark).map(|(p, b)| p / b - 1.0);
        let v = match series {
            0 => Some(strategy),
            1 => benchmark,
            _ => benchmark.map(|b| strategy - b),
        };
        v.map(|v| {
            if self.mode == ChartMode::Equity {
                (v + 1.0) * self.initial
            } else {
                v * 100.0
            }
        })
    }
}
impl canvas::Program<Message> for ReturnChart<'_> {
    type State = ChartState;
    fn update(
        &self,
        state: &mut ChartState,
        event: canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<Message>) {
        let inside = cursor.position_in(bounds).is_some();
        if matches!(
            event,
            canvas::Event::Mouse(mouse::Event::CursorMoved { .. })
                | canvas::Event::Mouse(mouse::Event::CursorLeft)
        ) && (inside || state.hovered)
        {
            state.hovered = inside;
            return (
                canvas::event::Status::Ignored,
                Some(Message::Backtest(Msg::ChartHover)),
            );
        }
        (canvas::event::Status::Ignored, None)
    }
    fn mouse_interaction(
        &self,
        _state: &ChartState,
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
        state: &ChartState,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        use canvas::{Path, Stroke};
        let (Some(first), Some(last)) = (self.points.first(), self.points.last()) else {
            return vec![];
        };
        let w = (bounds.width - 88.0).max(1.0);
        let h = (bounds.height - 114.0).max(40.0);
        let x = |ts| 12.0 + (ts - first.ts) as f32 / (last.ts - first.ts).max(1) as f32 * w;
        let mut lo = if self.mode == ChartMode::Returns {
            0.0
        } else {
            self.initial
        };
        let mut hi = lo;
        for p in self.points {
            for series in 0..if self.excess { 3 } else { 2 } {
                if let Some(v) = self.value(p, series) {
                    lo = lo.min(v);
                    hi = hi.max(v);
                }
            }
        }
        let span = (hi - lo).max(if self.mode == ChartMode::Returns {
            0.1
        } else {
            self.initial.abs() * 0.001
        });
        let y = |v: f64| 20.0 + ((hi - v) / span) as f32 * h;
        let dd_max = self
            .points
            .iter()
            .map(|p| p.drawdown)
            .fold(0.001_f64, f64::max);
        let dd_top = h + 49.0;
        let dd_y = |v: f64| dd_top + (v / dd_max) as f32 * 42.0;
        let key = (
            self.points.as_ptr() as usize,
            self.points.len(),
            self.initial.to_bits(),
            self.benchmark.unwrap_or(0.0).to_bits(),
            self.mode as u8,
            self.excess,
            self.tz,
            th::is_light(),
        );
        if state.key.get() != Some(key) {
            state.cache.clear();
            state.key.set(Some(key));
        }
        let base = state.cache.draw(renderer, bounds.size(), |frame| {
            frame.fill_rectangle(Point::ORIGIN, bounds.size(), th::panel());
            for fraction in [0.0, 0.25, 0.5, 0.75, 1.0] {
                let level = hi - span * fraction;
                frame.stroke(
                    &Path::line(Point::new(12.0, y(level)), Point::new(w + 12.0, y(level))),
                    Stroke::default().with_color(th::grid()),
                );
                label(
                    frame,
                    if self.mode == ChartMode::Returns {
                        format!("{level:.2}%")
                    } else {
                        format!("{level:.2}")
                    },
                    w + 20.0,
                    y(level) - 6.0,
                    th::dim(),
                    9.0,
                );
            }
            let zero = if self.mode == ChartMode::Returns {
                0.0
            } else {
                self.initial
            };
            frame.stroke(
                &Path::line(Point::new(12.0, y(zero)), Point::new(w + 12.0, y(zero))),
                Stroke::default().with_color(th::border()),
            );
            for (series, color) in [(0, th::up()), (1, th::accent()), (2, th::warn())] {
                if series == 2 && !self.excess {
                    continue;
                }
                if self.value(first, series).is_none() {
                    continue;
                }
                let path = Path::new(|path| {
                    path.move_to(Point::new(
                        x(first.ts),
                        y(self.value(first, series).unwrap()),
                    ));
                    for p in &self.points[1..] {
                        if let Some(v) = self.value(p, series) {
                            path.line_to(Point::new(x(p.ts), y(v)));
                        }
                    }
                });
                frame.stroke(
                    &path,
                    Stroke::default()
                        .with_color(color)
                        .with_width(if series == 0 { 1.7 } else { 1.2 }),
                );
            }
            label(frame, "回撤".into(), 12.0, dd_top - 17.0, th::dim(), 9.0);
            frame.stroke(
                &Path::line(Point::new(12.0, dd_top), Point::new(w + 12.0, dd_top)),
                Stroke::default().with_color(th::grid()),
            );
            let path = Path::new(|path| {
                path.move_to(Point::new(x(first.ts), dd_y(first.drawdown)));
                for p in &self.points[1..] {
                    path.line_to(Point::new(x(p.ts), dd_y(p.drawdown)));
                }
            });
            frame.stroke(
                &path,
                Stroke::default().with_color(th::down()).with_width(1.3),
            );
            label(
                frame,
                format!("{:.2}%", dd_max * 100.0),
                w + 20.0,
                dd_top + 32.0,
                th::dim(),
                9.0,
            );
            label(
                frame,
                report_time(first.ts, self.tz),
                12.0,
                bounds.height - 17.0,
                th::dim(),
                9.0,
            );
            label(
                frame,
                report_time(last.ts, self.tz),
                (w - 96.0).max(12.0),
                bounds.height - 17.0,
                th::dim(),
                9.0,
            );
        });
        let mut output = vec![base];
        if let Some(cursor) = cursor
            .position_in(bounds)
            .filter(|p| p.x >= 12.0 && p.x <= w + 12.0)
        {
            let ts = first.ts + ((cursor.x - 12.0) / w * (last.ts - first.ts) as f32) as i64;
            let after = self
                .points
                .partition_point(|p| p.ts < ts)
                .min(self.points.len() - 1);
            let index = if after > 0
                && (self.points[after].ts - ts).abs() > (self.points[after - 1].ts - ts).abs()
            {
                after - 1
            } else {
                after
            };
            let p = &self.points[index];
            let mut frame = canvas::Frame::new(renderer, bounds.size());
            frame.stroke(
                &Path::line(
                    Point::new(x(p.ts), 16.0),
                    Point::new(x(p.ts), dd_top + 42.0),
                ),
                Stroke::default().with_color(th::dim()),
            );
            frame.fill(
                &Path::circle(Point::new(x(p.ts), y(self.value(p, 0).unwrap_or(0.0))), 3.0),
                th::up(),
            );
            let bx = (cursor.x + 16.0).min(bounds.width - 246.0).max(4.0);
            let by = 24.0;
            frame.fill_rectangle(
                Point::new(bx, by),
                iced::Size::new(236.0, 150.0),
                th::surface(),
            );
            let benchmark = p.price.zip(self.benchmark).map(|(p, b)| p / b - 1.0);
            let fmt = |v: Option<f64>| {
                v.map(|v| format!("{:+.2}%", v * 100.0))
                    .unwrap_or_else(|| "—".into())
            };
            for (i, line) in [
                crate::fmt::time(p.ts, self.tz, crate::fmt::TimeStyle::Full),
                format!(
                    "策略 {}   基准 {}",
                    fmt(Some(p.equity / self.initial - 1.0)),
                    fmt(benchmark)
                ),
                format!(
                    "超额 {}   回撤 {:.2}%",
                    fmt(benchmark.map(|b| p.equity / self.initial - 1.0 - b)),
                    p.drawdown * 100.0
                ),
                format!("权益 {:.2} USDT", p.equity),
                format!(
                    "现金 {}",
                    p.cash
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "—".into())
                ),
                format!(
                    "持仓 {}",
                    p.position
                        .map(|v| format!("{v:.6}"))
                        .unwrap_or_else(|| "—".into())
                ),
                format!(
                    "价格 {}",
                    p.price
                        .map(|v| format!("{v:.2}"))
                        .unwrap_or_else(|| "—".into())
                ),
            ]
            .into_iter()
            .enumerate()
            {
                label(
                    &mut frame,
                    line,
                    bx + 10.0,
                    by + 9.0 + i as f32 * 19.0,
                    th::text(),
                    10.0,
                );
            }
            output.push(frame.into_geometry());
        }
        output
    }
}

pub struct DailyChart<'a> {
    pub points: &'a [Daily],
    pub tz: i32,
}
impl canvas::Program<Message> for DailyChart<'_> {
    type State = ();
    fn draw(
        &self,
        _: &(),
        renderer: &iced::Renderer,
        _: &iced::Theme,
        bounds: Rectangle,
        _: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        frame.fill_rectangle(Point::ORIGIN, bounds.size(), th::panel());
        if self.points.is_empty() {
            return vec![frame.into_geometry()];
        }
        let range = self.points.iter().map(|p| p.pnl.abs()).fold(0.01, f64::max);
        let w = (bounds.width - 80.0).max(1.0);
        let mid = (bounds.height - 23.0) / 2.0;
        let stride = w / self.points.len() as f32;
        frame.stroke(
            &canvas::Path::line(Point::new(12.0, mid), Point::new(w + 12.0, mid)),
            canvas::Stroke::default().with_color(th::border()),
        );
        for (i, p) in self.points.iter().enumerate() {
            let h = (p.pnl / range) as f32 * (mid - 8.0);
            frame.fill_rectangle(
                Point::new(
                    12.0 + i as f32 * stride,
                    if h > 0.0 { mid - h } else { mid },
                ),
                iced::Size::new((stride * 0.72).max(1.0), h.abs()),
                if h >= 0.0 { th::up() } else { th::down() },
            );
        }
        label(
            &mut frame,
            format!("{range:.2}"),
            w + 20.0,
            0.0,
            th::dim(),
            9.0,
        );
        label(
            &mut frame,
            format!("-{range:.2}"),
            w + 20.0,
            mid * 2.0 - 13.0,
            th::dim(),
            9.0,
        );
        label(
            &mut frame,
            report_time(self.points[0].ts, self.tz)[..10].into(),
            12.0,
            bounds.height - 16.0,
            th::dim(),
            9.0,
        );
        label(
            &mut frame,
            report_time(self.points.last().unwrap().ts, self.tz)[..10].into(),
            (w - 60.0).max(12.0),
            bounds.height - 16.0,
            th::dim(),
            9.0,
        );
        vec![frame.into_geometry()]
    }
}
