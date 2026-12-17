//! 内置图层。
//!
//! 顺序即叠放顺序：先画的在下面。`Grid` 永远第一个、
//! `Crosshair` 永远最后一个——这两条不要动。

use iced::widget::canvas::{Path, Stroke, Text};
use iced::{Color, Point, Size};

use super::layer::{approx_width, dashed, hline, tag, vline, Ctx, Layer};
use crate::fmt;
use crate::model::Bar;
use crate::theme as th;

// ---------------------------------------------------------------- 网格与坐标轴

/// 背景 + 网格 + 价格刻度 + 时间刻度。
pub struct Grid {
    pub geometry: bool,
    pub labels: bool,
}

const AXIS_TAG_H: f32 = 18.0;
const AXIS_TAG_GAP: f32 = 3.0;

/// 布局先于绘制计算。Canvas 的文字在几何图形上方合成，后画底色无法遮住旧文字。
fn separate_axis_labels(
    last: Option<f32>,
    cursor: Option<f32>,
    top: f32,
    bottom: f32,
) -> (Option<f32>, Option<f32>) {
    let low = top + AXIS_TAG_H / 2.0;
    let high = (bottom - AXIS_TAG_H / 2.0).max(low);
    let mut last = last.map(|y| y.clamp(low, high));
    let mut cursor = cursor.map(|y| y.clamp(low, high));
    if let (Some(a), Some(b)) = (last, cursor) {
        let gap = AXIS_TAG_H + AXIS_TAG_GAP;
        if (a - b).abs() < gap {
            if high - low < gap {
                last = None;
            } else if b <= a && a - gap >= low {
                cursor = Some(a - gap);
            } else if a + gap <= high {
                cursor = Some(a + gap);
            } else {
                cursor = Some(a - gap);
            }
        }
    }
    (last, cursor)
}

fn axis_labels(ctx: &Ctx) -> (Option<f32>, Option<f32>) {
    let plot = ctx.geom.plot;
    let last = ctx
        .bars
        .last()
        .filter(|_| {
            ctx.appearance.show_last_price
                && ctx.range.1 >= ctx.bars.len()
                && ctx.range.0 < ctx.bars.len()
        })
        .map(|bar| ctx.y_of(bar.close));
    let cursor = ctx
        .cursor
        .filter(|p| plot.contains(*p) && !ctx.bars.is_empty())
        .map(|p| p.y);
    separate_axis_labels(last, cursor, plot.y, plot.y + plot.height)
}

fn time_label_layout(n: usize, slot: f32, label_width: f32) -> (usize, usize) {
    let every = ((n as f32 / 6.0).ceil() as usize)
        .max(((label_width + 16.0) / slot.max(0.001)).ceil() as usize)
        .max(1);
    ((every / 2).min(n.saturating_sub(1)), every)
}

impl Layer for Grid {
    fn name(&self) -> &'static str {
        "grid"
    }

    fn draw(&self, ctx: &mut Ctx) {
        let geom = ctx.geom;
        let labels = axis_labels(ctx);

        // K 线实际占用到哪：右侧留白区必须是干净背景，
        // 网格线和分隔线都只画到这里为止。
        let grid_right = ctx.content_right();
        let mut price_area = geom.plot;
        price_area.width = (grid_right - geom.plot.x).max(0.0);

        // 背景
        if self.geometry {
            ctx.frame.fill_rectangle(
                Point::new(geom.plot.x, geom.plot.y),
                Size::new(geom.plot.width, geom.content().height),
                th::bg(),
            );
            ctx.frame.fill_rectangle(
                Point::new(geom.price_axis.x, geom.price_axis.y),
                Size::new(geom.price_axis.width, geom.price_axis.height),
                th::bg(),
            );
            ctx.frame.fill_rectangle(
                Point::new(geom.time_axis.x, geom.time_axis.y),
                Size::new(geom.time_axis.width, geom.time_axis.height),
                th::bg(),
            );

            // 成交量区顶部分隔线（可拖动的位置）
            if geom.volume.height > 0.0 {
                let mut split = geom.content();
                split.width = (grid_right - geom.plot.x).max(0.0);
                hline(ctx.frame, split, geom.volume.y - 0.5, th::border());
            }
            // 轴分隔线
            vline(
                ctx.frame,
                geom.price_axis.x,
                geom.plot.y,
                geom.time_axis.y,
                th::border(),
            );
            hline(
                ctx.frame,
                geom.time_axis,
                geom.time_axis.y - 0.5,
                th::border(),
            );
        }
        // ---- 横向价格网格（整数步长）
        let step = nice_step(ctx.scale.hi - ctx.scale.lo, 6);
        let mut p = (ctx.scale.lo / step).ceil() * step;
        // 上限 64 条：即使 step 计算异常，也绝不能把 UI 线程卡死在这里
        for _ in 0..64 {
            if p > ctx.scale.hi || !p.is_finite() {
                break;
            }
            let y = ctx.scale.y(p);
            if y >= geom.plot.y && y <= geom.plot.y + geom.plot.height {
                if self.geometry && ctx.appearance.show_grid {
                    hline(ctx.frame, price_area, y, th::grid());
                }
                if self.labels
                    && ![labels.0, labels.1]
                        .into_iter()
                        .flatten()
                        .any(|center| (y - center).abs() < 21.0)
                    && y >= geom.plot.y + 8.0
                    && y <= geom.plot.y + geom.plot.height - 8.0
                {
                    ctx.frame.fill_text(Text {
                        content: fmt::price(p, ctx.tick),
                        position: Point::new(geom.price_axis.x + 6.0, y - 7.0),
                        color: th::text(),
                        size: 11.0.into(),
                        ..Default::default()
                    });
                }
            }
            p += step;
        }

        // ---- 纵向时间网格
        let (start, end) = ctx.range;
        let n = end.min(ctx.bars.len()).saturating_sub(start);
        if n == 0 {
            return;
        }
        let style = time_style(ctx.tf);
        let sample = fmt::time(ctx.bars[start].ts, ctx.tz, style);
        let (mut i, label_every) = time_label_layout(n, ctx.slot, approx_width(&sample, 10.0));
        let mut previous_right = f32::NEG_INFINITY;
        while i < n {
            let idx = start + i;
            if idx >= ctx.bars.len() {
                break;
            }
            let x = ctx.x_of(idx as f32);
            if x < geom.plot.x || x > geom.plot.x + geom.plot.width {
                i += label_every;
                continue;
            }
            if self.geometry && ctx.appearance.show_grid {
                vline(ctx.frame, x, geom.plot.y, geom.time_axis.y, th::grid());
            }
            if !self.labels {
                i += label_every;
                continue;
            }
            let label = fmt::time(ctx.bars[idx].ts, ctx.tz, style);
            let label_width = approx_width(&label, 10.0);
            let label_left = (x - label_width / 2.0).clamp(
                geom.plot.x,
                (geom.plot.x + geom.plot.width - label_width).max(geom.plot.x),
            );
            if label_left < previous_right + 8.0 {
                i += label_every;
                continue;
            }
            if let Some(pos) = ctx.cursor {
                let step =
                    crate::model::Timeframe::parse(ctx.tf).unwrap_or(crate::model::Timeframe::M1);
                if let Some((cx, ts)) =
                    crosshair_target(pos, geom.content(), ctx.origin, ctx.slot, ctx.bars, step)
                {
                    let width = (approx_width(&fmt::time(ts, ctx.tz, fmt::TimeStyle::Full), 10.0)
                        + 10.0)
                        .min(geom.time_axis.width);
                    let left = (cx - width / 2.0).clamp(
                        geom.time_axis.x,
                        (geom.time_axis.x + geom.time_axis.width - width).max(geom.time_axis.x),
                    );
                    if label_left + label_width + 4.0 >= left && label_left - 4.0 <= left + width {
                        i += label_every;
                        continue;
                    }
                }
            }
            ctx.frame.fill_text(Text {
                content: label.clone(),
                position: Point::new(label_left, geom.time_axis.y + 5.0),
                color: th::dim(),
                size: 10.0.into(),
                ..Default::default()
            });
            previous_right = label_left + label_width;
            i += label_every;
        }
    }
}

// ---------------------------------------------------------------- K 线

pub struct Candles;

impl Layer for Candles {
    fn name(&self) -> &'static str {
        "candles"
    }

    fn draw(&self, ctx: &mut Ctx) {
        let body_w = (ctx.slot * 0.7).clamp(1.0, 12.0);
        let (start, end) = ctx.range;

        for idx in start..end.min(ctx.bars.len()) {
            let b = &ctx.bars[idx];
            let cx = ctx.x_of(idx as f32);
            let color = body_color(b, ctx.appearance.candle_colors);

            // 影线
            ctx.frame.stroke(
                &Path::line(
                    Point::new(cx, ctx.y_of(b.high)),
                    Point::new(cx, ctx.y_of(b.low)),
                ),
                Stroke::default().with_width(1.0).with_color(color),
            );

            // 实体（开收相等时至少 1px，否则十字星会整根消失）
            let (yo, yc) = (ctx.y_of(b.open), ctx.y_of(b.close));
            let top = yo.min(yc);
            let h = (yo - yc).abs().max(1.0);
            ctx.frame.fill_rectangle(
                Point::new(cx - body_w / 2.0, top),
                Size::new(body_w, h),
                color,
            );
        }
    }
}

// ---------------------------------------------------------------- 成交量

pub struct Volume;

impl Layer for Volume {
    fn name(&self) -> &'static str {
        "volume"
    }

    fn draw(&self, ctx: &mut Ctx) {
        if ctx.geom.volume.height <= 0.0 || ctx.max_vol <= 0.0 {
            return;
        }
        let body_w = (ctx.slot * 0.7).clamp(1.0, 12.0);
        let (start, end) = ctx.range;
        let base = ctx.geom.volume.y + ctx.geom.volume.height;

        for idx in start..end.min(ctx.bars.len()) {
            let b = &ctx.bars[idx];
            let cx = ctx.x_of(idx as f32);
            let h = (b.vol / ctx.max_vol * (ctx.geom.volume.height as f64 - 2.0)) as f32;
            let c = body_color(b, ctx.appearance.candle_colors);
            ctx.frame.fill_rectangle(
                Point::new(cx - body_w / 2.0, base - h.max(1.0)),
                Size::new(body_w, h.max(1.0)),
                Color { a: 0.45, ..c },
            );
        }
    }
}

// ---------------------------------------------------------------- 均线

/// 均线图层。周期可配，为将来"用户自选指标"留的样板。
pub struct Ma {
    pub periods: [usize; 2],
}

impl Layer for Ma {
    fn name(&self) -> &'static str {
        "ma"
    }

    fn draw(&self, ctx: &mut Ctx) {
        let colors = [
            Color::from_rgb(0.95, 0.75, 0.30),
            Color::from_rgb(0.45, 0.65, 0.95),
        ];
        let (start, end) = ctx.range;

        for (pi, &period) in self.periods.iter().enumerate() {
            if period == 0 || ctx.bars.len() < period {
                continue;
            }
            // 从可视区左端往回多看 period-1 根，保证左边缘的均线也是对的
            let from = start.saturating_sub(period - 1);
            let mut sum = 0.0f64;
            let mut pts: Vec<Point> = Vec::new();

            for idx in from..end.min(ctx.bars.len()) {
                sum += ctx.bars[idx].close;
                if idx >= from + period {
                    sum -= ctx.bars[idx - period].close;
                }
                if idx + 1 < period || idx < start {
                    continue;
                }
                let ma = sum / period as f64;
                pts.push(Point::new(ctx.x_of(idx as f32), ctx.y_of(ma)));
            }
            if pts.len() >= 2 {
                let path = Path::new(|b| {
                    b.move_to(pts[0]);
                    for p in &pts[1..] {
                        b.line_to(*p);
                    }
                });
                ctx.frame.stroke(
                    &path,
                    Stroke::default().with_width(1.4).with_color(colors[pi]),
                );
            }
        }
    }
}

// ---------------------------------------------------------------- 最新价

pub struct LastPrice;

impl Layer for LastPrice {
    fn name(&self) -> &'static str {
        "last_price"
    }

    fn draw(&self, ctx: &mut Ctx) {
        if !ctx.appearance.show_last_price {
            return;
        }
        let Some(last) = ctx.bars.last() else { return };
        let (start, end) = ctx.range;
        if end == 0 || end < ctx.bars.len() {
            // 视口在历史区间时，最新价线会画在可见区之外，没有意义
            return;
        }
        if start >= ctx.bars.len() {
            return;
        }

        let y = ctx.y_of(last.close).clamp(
            ctx.geom.plot.y + 1.0,
            ctx.geom.plot.y + ctx.geom.plot.height - 1.0,
        );
        let color = body_color(last, ctx.appearance.candle_colors);
        let Some(label_y) = axis_labels(ctx).0 else {
            return;
        };

        dashed(
            ctx.frame,
            Point::new(ctx.geom.plot.x, y),
            Point::new(ctx.geom.plot.x + ctx.geom.plot.width, y),
            color,
        );

        let label = fmt::price(last.close, ctx.tick);
        tag(
            ctx.frame,
            Point::new(ctx.geom.price_axis.x + 1.0, label_y - 9.0),
            Size::new(ctx.geom.price_axis.width - 2.0, 18.0),
            color,
            th::bg(),
            &label,
            11.0,
        );
    }
}

// ---------------------------------------------------------------- 十字光标

pub struct Crosshair;

/// 留白槽位也有时间坐标；已有 K 线始终使用其真实时间，保留数据缺口。
fn crosshair_target(
    pos: Point,
    content: iced::Rectangle,
    origin: f64,
    slot: f32,
    bars: &[Bar],
    period: crate::model::Timeframe,
) -> Option<(f32, i64)> {
    if !content.contains(pos) || !slot.is_finite() || slot <= 0.0 || bars.is_empty() {
        return None;
    }
    let index = (origin + f64::from((pos.x - content.x) / slot)).floor();
    let ts = if index < 0.0 {
        period.shift_open(bars.first()?.ts, index as i32)?
    } else if let Some(bar) = bars.get(index as usize) {
        bar.ts
    } else {
        period.shift_open(
            bars.last()?.ts,
            i32::try_from(index as usize - (bars.len() - 1)).ok()?,
        )?
    };
    let x = content.x + ((index - origin) as f32 + 0.5) * slot;

    Some((x, ts))
}

#[cfg(test)]
mod crosshair_tests {
    use super::*;
    #[test]
    fn compact_calendar_labels_have_space_and_keep_a_tick_for_sparse_data() {
        for n in [1, 4, 15, 21, 320] {
            for slot in [5.0, 10.0, 16.0] {
                let (first, stride) = time_label_layout(n, slot, 60.0);
                assert!(first < n, "sparse calendars must retain a date label");
                assert!(stride as f32 * slot >= 76.0, "date labels must not overlap");
            }
        }
    }
    #[test]
    fn axis_tags_stay_apart_and_inside_the_plot_at_every_edge() {
        for last in [-100.0, 0.0, 5.0, 50.0, 95.0, 100.0, 200.0] {
            for cursor in [-100.0, 0.0, 5.0, 50.0, 95.0, 100.0, 200.0] {
                let (a, b) = separate_axis_labels(Some(last), Some(cursor), 0.0, 100.0);
                let (a, b) = (a.unwrap(), b.unwrap());
                assert!((a - b).abs() >= AXIS_TAG_H + AXIS_TAG_GAP);
                assert!((9.0..=91.0).contains(&a) && (9.0..=91.0).contains(&b));
            }
        }
        assert_eq!(
            separate_axis_labels(None, Some(-5.0), 0.0, 100.0),
            (None, Some(9.0))
        );
        assert_eq!(
            separate_axis_labels(Some(10.0), Some(10.0), 0.0, 18.0),
            (None, Some(9.0))
        );
    }
    fn bars() -> Vec<Bar> {
        [0, 420]
            .into_iter()
            .map(|ts| Bar {
                ts,
                open: 100.0,
                high: 101.0,
                low: 99.0,
                close: 100.0,
                vol: 1.0,
                closed: true,
            })
            .collect()
    }
    #[test]
    fn crosshair_keeps_working_over_the_right_hand_blank_area() {
        let bars = bars();
        let content = iced::Rectangle::new(Point::ORIGIN, Size::new(100.0, 80.0));
        assert_eq!(
            crosshair_target(
                Point::new(85.0, 30.0),
                content,
                0.0,
                10.0,
                &bars,
                crate::model::Timeframe::Minutes(7)
            ),
            Some((85.0, 8 * 420))
        );
        assert_eq!(
            crosshair_target(
                Point::new(15.0, 75.0),
                content,
                0.0,
                10.0,
                &bars,
                crate::model::Timeframe::Minutes(7)
            ),
            Some((15.0, 420))
        );
        assert!(crosshair_target(
            Point::new(110.0, 20.0),
            content,
            0.0,
            10.0,
            &bars,
            crate::model::Timeframe::Minutes(7)
        )
        .is_none());
        assert!(crosshair_target(
            Point::new(15.0, 90.0),
            content,
            0.0,
            10.0,
            &bars,
            crate::model::Timeframe::Minutes(7)
        )
        .is_none());
    }
    #[test]
    fn historical_timestamps_preserve_data_gaps_and_empty_data_is_safe() {
        let mut bars = bars();
        bars[1].ts = 1260;
        let content = iced::Rectangle::new(Point::ORIGIN, Size::new(100.0, 80.0));
        assert_eq!(
            crosshair_target(
                Point::new(15.0, 20.0),
                content,
                0.0,
                10.0,
                &bars,
                crate::model::Timeframe::Minutes(7)
            ),
            Some((15.0, 1260))
        );
        assert!(crosshair_target(
            Point::new(15.0, 20.0),
            content,
            0.0,
            10.0,
            &[],
            crate::model::Timeframe::Minutes(7)
        )
        .is_none());
        assert!(crosshair_target(
            Point::new(15.0, 20.0),
            content,
            0.0,
            0.0,
            &bars,
            crate::model::Timeframe::Minutes(7)
        )
        .is_none());
    }
}

impl Layer for Crosshair {
    fn name(&self) -> &'static str {
        "crosshair"
    }

    fn draw(&self, ctx: &mut Ctx) {
        let Some(pos) = ctx.cursor else { return };
        let geom = ctx.geom;
        let content = geom.content();
        let step = crate::model::Timeframe::parse(ctx.tf).unwrap_or(crate::model::Timeframe::M1);
        let Some((x, ts)) = crosshair_target(pos, content, ctx.origin, ctx.slot, ctx.bars, step)
        else {
            return;
        };

        // 两条辅助线采用同等清晰度，竖线贯穿价格和成交量区域。
        dashed(
            ctx.frame,
            Point::new(x, content.y),
            Point::new(x, content.y + content.height),
            th::dim(),
        );
        dashed(
            ctx.frame,
            Point::new(content.x, pos.y),
            Point::new(content.x + content.width, pos.y),
            th::dim(),
        );
        if pos.y <= geom.plot.y + geom.plot.height {
            // 价格标签贴在价格轴上
            let price = ctx.scale.price(pos.y);
            let label = fmt::price(price, ctx.tick);
            let label_y = axis_labels(ctx).1.unwrap_or(pos.y);
            if (label_y - pos.y).abs() > 1.0 {
                ctx.frame.stroke(
                    &Path::line(
                        Point::new(geom.price_axis.x, pos.y),
                        Point::new(geom.price_axis.x + 4.0, label_y),
                    ),
                    Stroke::default().with_color(th::dim()),
                );
            }
            tag(
                ctx.frame,
                Point::new(geom.price_axis.x + 1.0, label_y - 9.0),
                Size::new(geom.price_axis.width - 2.0, 18.0),
                // 光标价签用中性灰底 + 深色字：和右侧实时价签（涨跌色）区分开，
                // 避免把"光标所在价格"误读成"最新成交价"。
                th::border(),
                th::text(),
                &label,
                11.0,
            );
        }

        // 时间标签贴在时间轴上
        let label = fmt::time(ts, ctx.tz, fmt::TimeStyle::Full);
        let w = (approx_width(&label, 10.0) + 10.0).min(geom.time_axis.width);
        let tx = (x - w / 2.0).clamp(
            geom.time_axis.x,
            geom.time_axis.x + geom.time_axis.width - w,
        );
        tag(
            ctx.frame,
            Point::new(tx, geom.time_axis.y + 1.0),
            Size::new(w, 18.0),
            th::surface(),
            th::text(),
            &label,
            10.0,
        );
    }
}

// ---------------------------------------------------------------- 图例

/// 左上角：品种 · 周期 · 当前光标处的 OHLC 读数。
pub struct Legend {
    pub tz: i32,
}

impl Layer for Legend {
    fn name(&self) -> &'static str {
        "legend"
    }

    fn draw(&self, ctx: &mut Ctx) {
        let geom = ctx.geom;
        let mut x = geom.plot.x + 8.0;
        let y = geom.plot.y + 4.0;

        // K 线是连续的整块区域，不另开顶部条带。
        // 图例压在蜡烛上，所以垫一块半透明底衬保证读得清。
        ctx.frame.fill_rectangle(
            Point::new(geom.plot.x + 1.0, geom.plot.y + 1.0),
            Size::new((geom.plot.width * 0.52).min(360.0), 16.0),
            Color {
                a: 0.82,
                ..th::bg()
            },
        );

        let head = format!("{} · {}", ctx.inst, ctx.tf);
        ctx.frame.fill_text(Text {
            content: head.clone(),
            position: Point::new(x, y),
            color: th::text(),
            size: 11.0.into(),
            ..Default::default()
        });
        x += approx_width(&head, 11.0) + 12.0;

        // 有光标显示光标处那根，没有就显示最后一根
        let hovered = ctx
            .cursor
            .filter(|p| geom.content().contains(*p))
            .and_then(|p| ctx.idx_at(p.x));
        let idx = hovered
            .or_else(|| ctx.range.1.min(ctx.bars.len()).checked_sub(1))
            .filter(|i| *i < ctx.bars.len());
        let Some(idx) = idx else { return };
        let b = &ctx.bars[idx];

        let parts = [
            ("开", b.open),
            ("高", b.high),
            ("低", b.low),
            ("收", b.close),
        ];
        for (k, v) in parts {
            let s = format!("{k} {}", fmt::price(v, ctx.tick));
            ctx.frame.fill_text(Text {
                content: s.clone(),
                font: iced::Font::with_name("Noto Sans SC"),
                shaping: iced::widget::text::Shaping::Advanced,
                position: Point::new(x, y),
                color: body_color(b, ctx.appearance.candle_colors),
                size: 11.0.into(),
                ..Default::default()
            });
            x += approx_width(&s, 11.0) + 10.0;
        }
        let s = format!("量 {}", fmt::compact(b.vol));
        ctx.frame.fill_text(Text {
            content: s.clone(),
            font: iced::Font::with_name("Noto Sans SC"),
            shaping: iced::widget::text::Shaping::Advanced,
            position: Point::new(x, y),
            color: th::dim(),
            size: 11.0.into(),
            ..Default::default()
        });

        // 仅在用户查看具体 K 线时补充时间；闲置或平移视图时不重复显示副行。
        if hovered.is_none() {
            return;
        }
        let ts = format!(
            "光标 K线开盘 · {} · {}",
            fmt::time(b.ts, self.tz, fmt::TimeStyle::Full),
            fmt::tz_label_at(b.ts, self.tz)
        );
        ctx.frame.fill_text(Text {
            content: ts,
            font: iced::Font::with_name("Noto Sans SC"),
            shaping: iced::widget::text::Shaping::Advanced,
            position: Point::new(geom.plot.x + 8.0, y + 15.0),
            color: th::dim(),
            size: 10.0.into(),
            ..Default::default()
        });
    }
}

// ---------------------------------------------------------------- 加载状态

/// 覆盖在图表上的状态提示：加载中 / 失败 / 空数据。
pub struct StatusOverlay<'a> {
    pub text: &'a str,
    pub color: Color,
}

impl Layer for StatusOverlay<'_> {
    fn name(&self) -> &'static str {
        "status_overlay"
    }

    fn draw(&self, ctx: &mut Ctx) {
        let geom = ctx.geom;
        let w = approx_width(self.text, 12.0);
        ctx.frame.fill_text(Text {
            content: self.text.to_string(),
            font: iced::Font::with_name("Noto Sans SC"),
            shaping: iced::widget::text::Shaping::Advanced,
            position: Point::new(
                geom.plot.x + (geom.plot.width - w) / 2.0,
                geom.plot.y + geom.plot.height / 2.0,
            ),
            color: self.color,
            size: 12.0.into(),
            ..Default::default()
        });
    }
}

// ---------------------------------------------------------------- 公用

pub fn body_color(b: &Bar, colors: super::CandleColors) -> Color {
    colors.color(b.close >= b.open)
}

/// 取"好看"的刻度步长：1 / 2 / 2.5 / 5 × 10ⁿ。
pub fn nice_step(range: f64, target: usize) -> f64 {
    if !range.is_finite() || range <= 0.0 {
        return 1.0;
    }
    let raw = range / target.max(1) as f64;
    let mag = 10f64.powf(raw.log10().floor());
    let norm = raw / mag;
    let step = if norm <= 1.0 {
        1.0
    } else if norm <= 2.0 {
        2.0
    } else if norm <= 2.5 {
        2.5
    } else if norm <= 5.0 {
        5.0
    } else {
        10.0
    } * mag;

    // 步长一旦是 0 或 NaN，调用方的 `while p <= hi { p += step }` 就再也走不出去。
    if !step.is_finite() || step <= 0.0 {
        1.0
    } else {
        step
    }
}

pub fn time_style(tf: &str) -> fmt::TimeStyle {
    let seconds = crate::model::Timeframe::parse(tf)
        .map(|tf| tf.seconds())
        .unwrap_or(60);
    if seconds >= 7 * 86400 {
        fmt::TimeStyle::Date
    } else if seconds >= 86400 {
        fmt::TimeStyle::Md
    } else if seconds >= 3600 {
        fmt::TimeStyle::MdHm
    } else {
        fmt::TimeStyle::Hm
    }
}

// ---------------------------------------------------------------- 研究信号

/// 研究产出的信号点：时间 + 价格 + 方向。
///
/// 和 K 线分离的意义：信号是"计算结果"，K 线是"市场数据"，
/// 两者的生命周期完全不同（换周期 K 线重载，信号可以保留/重算）。
pub struct Signals<'a> {
    pub points: &'a [crate::model::Signal],
}

impl Layer for Signals<'_> {
    fn name(&self) -> &'static str {
        "signals"
    }

    fn draw(&self, ctx: &mut Ctx) {
        let (start, end) = ctx.range;
        if start >= end {
            return;
        }
        let lo_ts = ctx.bars[start.min(ctx.bars.len().saturating_sub(1))].ts;
        let hi_idx = end.min(ctx.bars.len()).saturating_sub(1);
        let hi_ts = ctx.bars.get(hi_idx).map(|b| b.ts).unwrap_or(lo_ts);

        for s in self.points {
            if s.ts < lo_ts || s.ts > hi_ts {
                continue;
            }
            // 找到信号时间对应的可见下标
            let Some(idx) = ctx.bars[start..end.min(ctx.bars.len())]
                .iter()
                .position(|b| b.ts >= s.ts)
                .map(|i| start + i)
            else {
                continue;
            };
            let x = ctx.x_of(idx as f32);
            let y = ctx.y_of(s.price).clamp(
                ctx.geom.plot.y + 8.0,
                ctx.geom.plot.y + ctx.geom.plot.height - 8.0,
            );
            let (color, dir) = if s.up {
                (ctx.appearance.candle_colors.color(true), -1.0)
            } else {
                (ctx.appearance.candle_colors.color(false), 1.0)
            };
            // 三角箭头：顶点朝上/朝下，标在价格的另一侧，避免压住 K 线实体
            let tip = Point::new(x, y + dir * 10.0);
            let base = Point::new(x, y + dir * 2.0);
            let tri = Path::new(|b| {
                b.move_to(tip);
                b.line_to(Point::new(base.x - 4.0, base.y));
                b.line_to(Point::new(base.x + 4.0, base.y));
                b.close();
            });
            ctx.frame.fill(&tri, color);
        }
    }
}

// ---------------------------------------------------------------- 交易标记

/// 回测/实盘的成交标记：进场、出场、方向、这笔的盈亏。
pub struct Trades<'a> {
    pub marks: &'a [crate::model::TradeMark],
}

impl Layer for Trades<'_> {
    fn name(&self) -> &'static str {
        "trades"
    }

    fn draw(&self, ctx: &mut Ctx) {
        let (start, end) = ctx.range;
        if start >= end || ctx.bars.is_empty() {
            return;
        }
        let slice_end = end.min(ctx.bars.len());

        for m in self.marks {
            let Some(rel) = ctx.bars[start..slice_end].iter().position(|b| b.ts >= m.ts) else {
                continue;
            };
            let idx = start + rel;
            let x = ctx.x_of(idx as f32);

            // 进出场用不同的形状：进场三角实心、出场方框空心，
            // 这样一眼能看出"这笔从哪进、在哪出"。
            let color = ctx.appearance.candle_colors.color(m.pnl >= 0.0);
            if m.entry {
                let y = ctx.y_of(m.price);
                let dir = if m.long { 1.0 } else { -1.0 };
                let tri = Path::new(|b| {
                    b.move_to(Point::new(x, y + dir * 9.0));
                    b.line_to(Point::new(x - 4.0, y + dir * 2.0));
                    b.line_to(Point::new(x + 4.0, y + dir * 2.0));
                    b.close();
                });
                ctx.frame.fill(&tri, color);
            } else {
                let y = ctx.y_of(m.price);
                let box_path = Path::rectangle(Point::new(x - 3.5, y - 3.5), Size::new(7.0, 7.0));
                ctx.frame.stroke(
                    &box_path,
                    Stroke::default().with_width(1.2).with_color(color),
                );
            }
        }
    }
}

// ---------------------------------------------------------------- 选区

/// 框选的时间区间：在图上画一条半透明带，告诉用户"要送去研究的是这一段"。
pub struct SelectionBand {
    pub from: i64,
    pub to: i64,
}

impl Layer for SelectionBand {
    fn name(&self) -> &'static str {
        "selection"
    }

    fn draw(&self, ctx: &mut Ctx) {
        let (start, end) = ctx.range;
        let slice_end = end.min(ctx.bars.len());
        if start >= slice_end {
            return;
        }

        let idx_of = |ts: i64| {
            ctx.bars[start..slice_end]
                .iter()
                .position(|b| b.ts >= ts)
                .map(|i| start + i)
        };
        let (Some(a), Some(b)) = (idx_of(self.from), idx_of(self.to)) else {
            return;
        };
        let x0 = ctx.x_of(a as f32) - ctx.slot * 0.5;
        let x1 = ctx.x_of(b as f32) + ctx.slot * 0.5;
        let (x0, x1) = (x0.min(x1), x0.max(x1));

        let band = Path::rectangle(
            Point::new(x0, ctx.geom.plot.y),
            Size::new(
                (x1 - x0).max(1.0),
                ctx.geom.plot.height + ctx.geom.volume.height,
            ),
        );
        ctx.frame.fill(
            &band,
            Color {
                a: 0.12,
                ..th::accent()
            },
        );
        let bottom = ctx.geom.plot.y + ctx.geom.plot.height + ctx.geom.volume.height;
        let edges = Path::new(|b| {
            b.move_to(Point::new(x0, ctx.geom.plot.y));
            b.line_to(Point::new(x0, bottom));
            b.move_to(Point::new(x1, ctx.geom.plot.y));
            b.line_to(Point::new(x1, bottom));
        });
        ctx.frame.stroke(
            &edges,
            Stroke::default().with_width(1.0).with_color(th::accent()),
        );
    }
}
