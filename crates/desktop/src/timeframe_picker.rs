use crate::{
    icon::Glyph,
    model::Timeframe,
    motion::{self, Tone},
    theme as th, ui, App, Message,
};
use iced::widget::{canvas, column, container, horizontal_space, mouse_area, opaque, row, text};
use iced::{alignment, mouse, Alignment, Border, Element, Fill, Point, Rectangle, Size};
use std::time::Instant;

const ROW_HEIGHT: f32 = 44.0;
const TEXT_SIZE: f32 = 14.0;

#[cfg(test)]
mod tests {
    use super::*;
    use canvas::Program;

    fn scroll(delta: mouse::ScrollDelta) -> canvas::Event {
        canvas::Event::Mouse(mouse::Event::WheelScrolled { delta })
    }

    #[test]
    fn timeframe_wheel_accumulates_trackpad_motion_and_ignores_horizontal_or_outside_scrolls() {
        let picker = Picker::default();
        let mut state = WheelState::default();
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(220.0, 220.0));
        let cursor = mouse::Cursor::Available(Point::new(110.0, 110.0));
        let (_, message) = picker.update(
            &mut state,
            scroll(mouse::ScrollDelta::Lines { x: 1.0, y: 0.0 }),
            bounds,
            cursor,
        );
        assert!(message.is_none());
        for _ in 0..3 {
            let (_, message) = picker.update(
                &mut state,
                scroll(mouse::ScrollDelta::Pixels { x: 0.0, y: -11.0 }),
                bounds,
                cursor,
            );
            assert!(message.is_none());
        }
        let (_, message) = picker.update(
            &mut state,
            scroll(mouse::ScrollDelta::Pixels { x: 0.0, y: -11.0 }),
            bounds,
            cursor,
        );
        assert!(matches!(message, Some(Message::TimeframeStep(1))));
        let (status, message) = picker.update(
            &mut state,
            scroll(mouse::ScrollDelta::Lines { x: 0.0, y: -1.0 }),
            bounds,
            mouse::Cursor::Unavailable,
        );
        assert_eq!(status, canvas::event::Status::Ignored);
        assert!(message.is_none());
    }

    #[test]
    fn timeframe_wheel_drag_release_does_not_confirm_and_steps_stop_at_both_ends() {
        let mut picker = Picker::default();
        picker.step(i32::MAX);
        assert_eq!(picker.selected(), Timeframe::Year);
        picker.step(1);
        assert_eq!(picker.selected(), Timeframe::Year);
        picker.step(i32::MIN);
        assert_eq!(picker.selected(), Timeframe::M1);

        let mut state = WheelState::default();
        let bounds = Rectangle::new(Point::ORIGIN, Size::new(220.0, 220.0));
        let start = mouse::Cursor::Available(Point::new(110.0, 110.0));
        picker.update(
            &mut state,
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)),
            bounds,
            start,
        );
        let end = Point::new(110.0, 66.0);
        let (_, message) = picker.update(
            &mut state,
            canvas::Event::Mouse(mouse::Event::CursorMoved { position: end }),
            bounds,
            mouse::Cursor::Available(end),
        );
        assert!(matches!(message, Some(Message::TimeframeStep(1))));
        let (_, message) = picker.update(
            &mut state,
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)),
            bounds,
            mouse::Cursor::Available(end),
        );
        assert!(message.is_none());
    }
}

pub(crate) struct Picker {
    index: usize,
    position: motion::Scalar,
}

impl Default for Picker {
    fn default() -> Self {
        Self {
            index: 0,
            position: motion::Scalar::new(0.0),
        }
    }
}

impl Picker {
    pub(crate) fn open(&mut self, tf: Timeframe) {
        self.index = Timeframe::PRESETS
            .iter()
            .position(|&preset| preset == tf)
            .unwrap_or(0);
        self.position = motion::Scalar::new(self.index as f32);
    }

    pub(crate) fn step(&mut self, delta: i32) {
        self.index = (self.index as i32)
            .saturating_add(delta)
            .clamp(0, Timeframe::PRESETS.len() as i32 - 1) as usize;
        self.position.set(self.index as f32, Instant::now());
    }

    pub(crate) fn selected(&self) -> Timeframe {
        Timeframe::PRESETS[self.index]
    }

    pub(crate) fn active(&self) -> bool {
        self.position.active()
    }

    pub(crate) fn advance(&mut self, now: Instant) {
        self.position.advance(now);
    }
}

#[derive(Default)]
pub(crate) struct WheelState {
    wheel_remainder: f32,
    drag: Option<Drag>,
}

struct Drag {
    origin: f32,
    last: f32,
    moved: bool,
}

impl canvas::Program<Message> for Picker {
    type State = WheelState;

    fn update(
        &self,
        state: &mut Self::State,
        event: canvas::Event,
        bounds: Rectangle,
        cursor: mouse::Cursor,
    ) -> (canvas::event::Status, Option<Message>) {
        use canvas::event::Status;
        match event {
            canvas::Event::Mouse(mouse::Event::WheelScrolled { delta })
                if cursor.is_over(bounds) =>
            {
                state.wheel_remainder += match delta {
                    mouse::ScrollDelta::Lines { y, .. } => {
                        if y == 0.0 {
                            0.0
                        } else {
                            -y.signum()
                        }
                    }
                    mouse::ScrollDelta::Pixels { y, .. } => -y / ROW_HEIGHT,
                };
                let steps = state.wheel_remainder.trunc() as i32;
                state.wheel_remainder -= steps as f32;
                (
                    Status::Captured,
                    (steps != 0).then_some(Message::TimeframeStep(steps)),
                )
            }
            canvas::Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                let Some(point) = cursor.position_in(bounds) else {
                    return (Status::Ignored, None);
                };
                state.drag = Some(Drag {
                    origin: point.y,
                    last: point.y,
                    moved: false,
                });
                (Status::Captured, None)
            }
            canvas::Event::Mouse(mouse::Event::CursorMoved { position }) => {
                let Some(drag) = state.drag.as_mut() else {
                    return (Status::Ignored, None);
                };
                let y = position.y - bounds.y;
                drag.moved |= (y - drag.origin).abs() > 4.0;
                let steps = ((drag.last - y) / ROW_HEIGHT).trunc() as i32;
                drag.last -= steps as f32 * ROW_HEIGHT;
                (
                    Status::Captured,
                    (steps != 0).then_some(Message::TimeframeStep(steps)),
                )
            }
            canvas::Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                let Some(drag) = state.drag.take() else {
                    return (Status::Ignored, None);
                };
                if drag.moved || !cursor.is_over(bounds) {
                    return (Status::Captured, None);
                }
                let steps = ((drag.origin - bounds.height / 2.0) / ROW_HEIGHT).round() as i32;
                let index = self.index as i32 + steps;
                let message = if !(0..Timeframe::PRESETS.len() as i32).contains(&index) {
                    None
                } else if steps == 0 {
                    Some(Message::Tf(self.selected()))
                } else {
                    Some(Message::TimeframeStep(steps))
                };
                (Status::Captured, message)
            }
            _ => (Status::Ignored, None),
        }
    }

    fn draw(
        &self,
        _state: &Self::State,
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let center = bounds.height / 2.0;
        let band = canvas::Path::rounded_rectangle(
            Point::new(8.0, center - 21.0),
            Size::new((bounds.width - 16.0).max(0.0), 42.0),
            8.0.into(),
        );
        frame.fill(&band, th::selected());
        frame.stroke(
            &band,
            canvas::Stroke::default()
                .with_width(1.0)
                .with_color(th::alpha(th::accent(), 0.18)),
        );
        for (index, tf) in Timeframe::PRESETS.into_iter().enumerate() {
            let distance = index as f32 - self.position.value;
            let y = center + distance * ROW_HEIGHT;
            if y < 12.0 || y > bounds.height - 12.0 {
                continue;
            }
            let opacity = (1.0 - distance.abs() / 2.7).clamp(0.0, 1.0).powf(1.3);
            frame.fill_text(canvas::Text {
                content: tf.label(),
                position: Point::new(bounds.width / 2.0, y),
                color: th::alpha(
                    if index == self.index {
                        th::accent()
                    } else {
                        th::text()
                    },
                    opacity,
                ),
                size: TEXT_SIZE.into(),
                font: iced::Font::with_name("Noto Sans SC"),
                horizontal_alignment: alignment::Horizontal::Center,
                vertical_alignment: alignment::Vertical::Center,
                ..Default::default()
            });
        }
        vec![frame.into_geometry()]
    }
}

impl App {
    pub(crate) fn timeframe_view(&self) -> Element<'_, Message> {
        let panel = container(
            column![
                row![
                    text("选择周期").size(TEXT_SIZE).color(th::text()),
                    horizontal_space(),
                    motion::button(ui::glyph(Glyph::Close, 14.0, th::dim()), Tone::Ghost)
                        .width(28)
                        .height(28)
                        .padding(7)
                        .radius(6.0)
                        .on_press(Message::CloseTimeframe),
                ]
                .align_y(Alignment::Center),
                canvas(&self.timeframe_picker).width(Fill).height(220),
                motion::button(
                    container(text("确定").size(TEXT_SIZE))
                        .center_x(Fill)
                        .center_y(Fill),
                    Tone::Primary,
                )
                .width(Fill)
                .height(34)
                .padding(0)
                .radius(7.0)
                .on_press(Message::Tf(self.timeframe_picker.selected())),
            ]
            .spacing(12),
        )
        .padding(16)
        .width((self.window_size.width - 48.0).clamp(220.0, 260.0))
        .style(|_| container::Style {
            background: Some(th::panel().into()),
            text_color: Some(th::text()),
            border: Border {
                color: th::border(),
                width: 1.0,
                radius: 12.0.into(),
            },
            shadow: iced::Shadow {
                color: th::alpha(iced::Color::BLACK, 0.2),
                offset: iced::Vector::new(0.0, 12.0),
                blur_radius: 32.0,
            },
            ..Default::default()
        });
        let backdrop = opaque(
            mouse_area(
                container(horizontal_space())
                    .width(Fill)
                    .height(Fill)
                    .style(|_| container::Style {
                        background: Some(th::alpha(th::bg(), 0.62).into()),
                        ..Default::default()
                    }),
            )
            .on_press(Message::CloseTimeframe),
        );
        iced::widget::stack![
            backdrop,
            container(opaque(panel))
                .center_x(Fill)
                .center_y(Fill)
                .width(Fill)
                .height(Fill),
        ]
        .into()
    }
}
