use crate::{theme as th, Message};
use iced::widget::canvas;
pub(super) struct EquityLine {
    pub points: Vec<(i64, f64)>,
}
impl canvas::Program<Message> for EquityLine {
    type State = ();
    fn draw(
        &self,
        _: &(),
        renderer: &iced::Renderer,
        _: &iced::Theme,
        bounds: iced::Rectangle,
        _: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        for n in 1..4 {
            let y = bounds.height * n as f32 / 4.0;
            frame.stroke(
                &canvas::Path::line(iced::Point::new(0.0, y), iced::Point::new(bounds.width, y)),
                canvas::Stroke::default().with_color(th::grid()),
            );
        }
        if self.points.len() >= 2 {
            let min = self
                .points
                .iter()
                .map(|(_, v)| *v)
                .fold(f64::INFINITY, f64::min);
            let max = self
                .points
                .iter()
                .map(|(_, v)| *v)
                .fold(f64::NEG_INFINITY, f64::max);
            let span = (max - min).max(max.abs() * 0.0001).max(0.000001);
            let path = canvas::Path::new(|p| {
                for (i, (_, v)) in self.points.iter().enumerate() {
                    let point = iced::Point::new(
                        i as f32 / (self.points.len() - 1) as f32 * bounds.width,
                        (bounds.height as f64 * (0.1 + 0.8 * (max - v) / span)) as f32,
                    );
                    if i == 0 {
                        p.move_to(point)
                    } else {
                        p.line_to(point)
                    }
                }
            });
            frame.stroke(
                &path,
                canvas::Stroke::default()
                    .with_width(1.7)
                    .with_color(th::accent()),
            );
        }
        vec![frame.into_geometry()]
    }
}
