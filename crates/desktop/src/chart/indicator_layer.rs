use iced::widget::canvas::{Frame, Path, Stroke, Text};
use iced::{Color, Point, Rectangle, Size};

use super::indicators::{Line, Pane, PaneSeries, Selection, Series};
use super::layer::{approx_width, dashed, hline, Ctx};
use super::view::PriceScale;
use crate::{fmt, theme as th};

fn color(index: usize) -> Color {
    let colors = if th::is_light() {
        [
            (0.68, 0.42, 0.04),
            (0.14, 0.40, 0.78),
            (0.58, 0.22, 0.72),
            (0.04, 0.52, 0.50),
            (0.80, 0.32, 0.17),
            (0.31, 0.43, 0.70),
            (0.54, 0.37, 0.62),
        ]
    } else {
        [
            (0.95, 0.75, 0.30),
            (0.45, 0.65, 0.95),
            (0.82, 0.50, 0.95),
            (0.28, 0.82, 0.75),
            (1.00, 0.57, 0.35),
            (0.58, 0.70, 0.92),
            (0.78, 0.61, 0.86),
        ]
    };
    let (r, g, b) = colors[index % colors.len()];
    Color::from_rgb(r, g, b)
}

fn line_path(ctx: &Ctx, line: &Line, scale: PriceScale) -> Path {
    let start = ctx.range.0.saturating_sub(1);
    let end = (ctx.range.1 + 1).min(line.values.len());
    Path::new(|path| {
        let mut connected = false;
        for i in start..end {
            if let Some(value) = line.values[i].filter(|v| v.is_finite()) {
                let p = Point::new(ctx.x_of(i as f32), scale.y(value));
                if connected {
                    path.line_to(p);
                } else {
                    path.move_to(p);
                }
                connected = true;
            } else {
                connected = false;
            }
        }
    })
}

pub fn overlays(ctx: &mut Ctx, series: &Series) {
    for item in &series.overlays {
        let path = line_path(ctx, item, ctx.scale);
        ctx.frame.stroke(
            &path,
            Stroke::default()
                .with_width(1.25)
                .with_color(color(item.color)),
        );
    }
}

fn pane_scale(ctx: &Ctx, series: &PaneSeries, kind: Pane, plot: Rectangle) -> PriceScale {
    let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
    for values in series
        .lines
        .iter()
        .map(|l| &l.values)
        .chain(std::iter::once(&series.histogram))
    {
        for &v in values
            .get(ctx.range.0.min(values.len())..ctx.range.1.min(values.len()))
            .unwrap_or(&[])
            .iter()
            .flatten()
        {
            if v.is_finite() {
                lo = lo.min(v);
                hi = hi.max(v);
            }
        }
    }
    for &v in kind.levels() {
        lo = lo.min(v);
        hi = hi.max(v);
    }
    if matches!(kind, Pane::Kdj | Pane::Rsi) {
        lo = lo.min(0.0);
        hi = hi.max(100.0);
    }
    if kind == Pane::Atr {
        lo = 0.0;
    }
    if !lo.is_finite() || !hi.is_finite() {
        lo = 0.0;
        hi = 1.0;
    }
    if hi <= lo {
        let pad = lo.abs().max(1.0) * 0.05;
        lo -= pad;
        hi += pad;
    }
    PriceScale::new(hi, lo, plot)
}

pub fn pane(frame: &mut Frame, ctx: &Ctx, series: &PaneSeries) {
    let kind = series.kind;
    let area = ctx.geom.pane(kind);
    if area.height <= 0.0 {
        return;
    }
    let header = 23.0_f32.min(area.height * 0.4);
    let plot = Rectangle {
        y: area.y + header,
        height: (area.height - header).max(1.0),
        ..area
    };
    let scale = pane_scale(ctx, series, kind, plot);
    // Submit the background before the plot. Iced pastes child frames before
    // the parent's geometry, so a background in the parent would hide the lines.
    frame.with_clip(area, |frame| {
        frame.translate(iced::Vector::new(-area.x, -area.y));
        frame.fill_rectangle(Point::new(area.x, area.y), area.size(), th::bg());
        hline(frame, area, area.y, th::border());
    });
    frame.with_clip(plot, |frame| {
        // Drawing coordinates remain relative to the complete chart canvas.
        frame.translate(iced::Vector::new(-plot.x, -plot.y));
        for &level in kind.levels() {
            dashed(
                frame,
                Point::new(plot.x, scale.y(level)),
                Point::new(ctx.content_right(), scale.y(level)),
                th::grid(),
            );
        }
        let baseline = scale.y(0.0);
        for i in ctx.range.0..ctx.range.1.min(series.histogram.len()) {
            if let Some(value) = series.histogram[i] {
                let y = scale.y(value);
                let width = (ctx.slot * 0.65).clamp(1.0, 10.0);
                frame.fill_rectangle(
                    Point::new(ctx.x_of(i as f32) - width / 2.0, y.min(baseline)),
                    Size::new(width, (y - baseline).abs().max(1.0)),
                    th::alpha(ctx.appearance.candle_colors.color(value >= 0.0), 0.65),
                );
            }
        }
        for item in &series.lines {
            frame.stroke(
                &line_path(ctx, item, scale),
                Stroke::default()
                    .with_width(1.25)
                    .with_color(color(item.color)),
            );
        }
    });
    // Axis labels belong to the pane, never to the price scale.
    for value in [scale.hi, (scale.hi + scale.lo) / 2.0, scale.lo] {
        label(
            frame,
            Point::new(ctx.geom.price_axis.x + 6.0, scale.y(value) - 6.0),
            &number(value),
            th::dim(),
        );
    }
    let close = ctx.geom.pane_close(kind);
    let center = Point::new(close.x + close.width / 2.0, close.y + close.height / 2.0);
    for (a, b) in [
        (Point::new(-3.0, -3.0), Point::new(3.0, 3.0)),
        (Point::new(-3.0, 3.0), Point::new(3.0, -3.0)),
    ] {
        frame.stroke(
            &Path::line(
                Point::new(center.x + a.x, center.y + a.y),
                Point::new(center.x + b.x, center.y + b.y),
            ),
            Stroke::default().with_width(1.2).with_color(th::dim()),
        );
    }
}

fn label(frame: &mut Frame, at: Point, content: &str, color: Color) {
    frame.fill_text(Text {
        content: content.into(),
        position: at,
        color,
        size: 10.0.into(),
        font: iced::Font::with_name("Noto Sans SC"),
        shaping: iced::widget::text::Shaping::Advanced,
        ..Default::default()
    });
}

fn number(value: f64) -> String {
    if value.abs() >= 100_000.0 {
        fmt::compact(value)
    } else {
        format!("{value:.3}")
    }
}

pub fn labels(ctx: &mut Ctx, series: &Series, selection: Selection) {
    let idx = ctx
        .cursor
        .filter(|p| ctx.geom.content().contains(*p))
        .and_then(|p| ctx.idx_at(p.x))
        .or_else(|| ctx.range.1.min(ctx.bars.len()).checked_sub(1));
    let mut overlay_y = ctx.geom.plot.y + 36.0;
    if !series.overlays.is_empty() {
        let mut x = ctx.geom.plot.x + 8.0;
        // Wrap selected overlays instead of drawing labels over the price axis.
        for item in &series.overlays {
            let value = idx.and_then(|i| item.values.get(i)).copied().flatten();
            let text = format!(
                "{} {}",
                item.label,
                value.map(number).unwrap_or_else(|| "—".into())
            );
            let width = approx_width(&text, 10.0) + 16.0;
            if x + width > ctx.geom.price_axis.x && x > ctx.geom.plot.x + 8.0 {
                x = ctx.geom.plot.x + 8.0;
                overlay_y += 15.0;
            }
            ctx.frame.fill_rectangle(
                Point::new(x - 2.0, overlay_y - 1.0),
                Size::new(width, 14.0),
                th::alpha(th::bg(), 0.85),
            );
            label(
                ctx.frame,
                Point::new(x, overlay_y),
                &text,
                color(item.color),
            );
            x += width;
        }
    }
    for pane in &series.panes {
        let area = ctx.geom.pane(pane.kind);
        if area.height <= 0.0 {
            continue;
        }
        let y = area.y + 5.0;
        let mut x = area.x + 8.0;
        let title = selection.params.pane_label(pane.kind);
        label(ctx.frame, Point::new(x, y), &title, th::text());
        x += approx_width(&title, 10.0) + 16.0;
        for item in &pane.lines {
            let value = idx.and_then(|i| item.values.get(i)).copied().flatten();
            let text = format!(
                "{} {}",
                item.label,
                value.map(number).unwrap_or_else(|| "—".into())
            );
            label(ctx.frame, Point::new(x, y), &text, color(item.color));
            x += approx_width(&text, 10.0) + 16.0;
        }
        if let Some(value) = idx.and_then(|i| pane.histogram.get(i)).copied().flatten() {
            label(
                ctx.frame,
                Point::new(x, y),
                &format!("柱 {}", number(value)),
                th::dim(),
            );
        }
    }
}
