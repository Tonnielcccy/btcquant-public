//! 短时交互动画；控件自行申请下一帧，静止时不启动帧循环。

use crate::theme as th;
use iced::advanced::Renderer as _;
use iced::advanced::{
    layout, mouse, overlay, renderer,
    widget::{self, tree, Tree},
    Clipboard, Layout, Shell, Widget,
};
use iced::{
    event, window, Border, Color, Element, Event, Length, Padding, Point, Rectangle, Renderer,
    Size, Theme, Vector,
};
use std::time::{Duration, Instant};
#[path = "motion_surface.rs"]
mod surface;
pub use surface::{identity, overlay_gate, reveal, row as list_row};
#[path = "row_input.rs"]
mod row_input;
pub use row_input::open_row;

static REDUCED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
pub fn set_reduced(value: bool) {
    REDUCED.store(value, std::sync::atomic::Ordering::Relaxed);
}

pub fn enabled() -> bool {
    if REDUCED.load(std::sync::atomic::Ordering::Relaxed) {
        return false;
    }
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| {
        if std::env::var("BTCQ_REDUCED_MOTION").as_deref() == Ok("1") {
            return false;
        }
        #[cfg(windows)]
        unsafe {
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION,
            };
            let mut animate: i32 = 1;
            if SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                (&mut animate as *mut i32).cast(),
                0,
            ) != 0
            {
                return animate != 0;
            }
        }
        true
    })
}

fn duration(ms: u64) -> Duration {
    if enabled() {
        Duration::from_millis(ms)
    } else {
        Duration::ZERO
    }
}

fn ease(progress: f32) -> f32 {
    1.0 - (1.0 - progress.clamp(0.0, 1.0)).powi(3)
}

#[derive(Debug, Clone)]
pub struct Scalar {
    from: f32,
    to: f32,
    pub value: f32,
    started: Instant,
    duration: Duration,
}
impl Scalar {
    pub fn new(value: f32) -> Self {
        Self {
            from: value,
            to: value,
            value,
            started: Instant::now(),
            duration: Duration::ZERO,
        }
    }
    pub fn set(&mut self, target: f32, now: Instant) {
        self.retarget(target, now, duration(180));
    }
    fn retarget(&mut self, target: f32, now: Instant, duration: Duration) {
        self.advance(now);
        if self.to == target {
            return;
        }
        self.from = self.value;
        self.to = target;
        self.started = now;
        self.duration = duration;
        self.advance(now);
    }
    pub fn advance(&mut self, now: Instant) {
        let t = if self.duration.is_zero() {
            1.0
        } else {
            now.saturating_duration_since(self.started).as_secs_f32() / self.duration.as_secs_f32()
        };
        self.value = self.from + (self.to - self.from) * ease(t);
        if t >= 1.0 {
            self.value = self.to;
        }
    }
    pub fn active(&self) -> bool {
        self.value != self.to
    }
}

#[derive(Clone, Copy)]
pub enum Tone {
    Primary,
    Secondary,
    Soft,
    Danger,
    DangerPrimary,
    Ghost,
    Tab(bool),
    Nav(bool),
    Close,
}

#[derive(Clone, Copy, PartialEq)]
struct Visual {
    background: Color,
    border: Color,
    text: Color,
    marker: f32,
    offset: f32,
}
impl Visual {
    fn mix(self, to: Self, t: f32) -> Self {
        let blend = |a: Color, b: Color| Color {
            r: a.r + (b.r - a.r) * t,
            g: a.g + (b.g - a.g) * t,
            b: a.b + (b.b - a.b) * t,
            a: a.a + (b.a - a.a) * t,
        };
        Self {
            background: blend(self.background, to.background),
            border: blend(self.border, to.border),
            text: blend(self.text, to.text),
            marker: self.marker + (to.marker - self.marker) * t,
            offset: self.offset + (to.offset - self.offset) * t,
        }
    }
}
impl Tone {
    fn visual(self, hover: bool, press: bool, enabled: bool) -> Visual {
        let mut v = Visual {
            background: Color::TRANSPARENT,
            border: Color::TRANSPARENT,
            text: th::text(),
            marker: 0.0,
            offset: 0.0,
        };
        match self {
            Self::Primary => {
                v.background = th::primary();
                v.text = Color::WHITE;
            }
            Self::DangerPrimary => {
                v.background = th::down();
                v.text = Color::WHITE;
            }
            Self::Secondary => {
                v.background = th::surface();
                v.border = th::border();
            }
            Self::Soft => {
                v.background = th::alpha(th::primary(), 0.13);
                v.text = th::accent();
            }
            Self::Danger => v.text = th::dim(),
            Self::Tab(true) => {
                v.background = th::selected();
                v.text = th::accent();
            }
            Self::Nav(true) => {
                v.background = th::selected();
                v.text = th::accent();
                v.marker = 1.0;
            }
            Self::Tab(false) | Self::Nav(false) | Self::Ghost | Self::Close => {
                v.text = th::dim();
            }
        }
        if hover && enabled {
            v.background = match self {
                Self::Primary => th::mix(th::primary(), Color::WHITE, 0.1),
                Self::DangerPrimary => th::mix(th::down(), Color::WHITE, 0.1),
                Self::Close => th::down(),
                Self::Danger => th::alpha(th::down(), 0.13),
                Self::Soft => th::alpha(th::primary(), 0.23),
                Self::Tab(true) | Self::Nav(true) => th::mix(th::selected(), th::hover(), 0.4),
                _ => th::hover(),
            };
            v.text = if matches!(self, Self::Danger) {
                th::down()
            } else if matches!(self, Self::Soft) {
                th::accent()
            } else if matches!(self, Self::Close | Self::Primary | Self::DangerPrimary) {
                Color::WHITE
            } else {
                th::text()
            };
            if matches!(self, Self::Secondary) {
                v.border = th::alpha(th::accent(), 0.5);
            }
        }
        if press && enabled {
            v.background = th::mix(v.background, Color::BLACK, 0.12);
            v.offset = 0.7;
        }
        if !enabled {
            v.text = th::alpha(th::dim(), 0.5);
            v.background = th::alpha(v.background, 0.4);
            v.border = th::alpha(v.border, 0.5);
        }
        v
    }
}

struct State {
    from: Visual,
    target: Visual,
    started: Instant,
    hover: bool,
    press: bool,
    duration: Duration,
}
impl State {
    fn sample(&self, now: Instant) -> Visual {
        let time = self.duration;
        let t = if time.is_zero() {
            1.0
        } else {
            now.saturating_duration_since(self.started).as_secs_f32() / time.as_secs_f32()
        };
        if t >= 1.0 {
            self.target
        } else {
            self.from.mix(self.target, ease(t))
        }
    }
    fn active(&self, now: Instant) -> bool {
        self.from != self.target && now.saturating_duration_since(self.started) < self.duration
    }
    fn target(&mut self, target: Visual, now: Instant) {
        self.retarget(target, now, duration(if self.press { 60 } else { 120 }));
    }
    fn retarget(&mut self, target: Visual, now: Instant, duration: Duration) {
        if duration.is_zero() {
            self.from = target;
            self.target = target;
            self.duration = Duration::ZERO;
            return;
        }
        if self.target != target {
            self.from = self.sample(now);
            self.target = target;
            self.started = now;
            self.duration = duration;
        }
    }
}

pub struct Button<'a, Message> {
    content: Element<'a, Message>,
    on_press: Option<Message>,
    tone: Tone,
    width: Length,
    height: Length,
    padding: Padding,
    radius: f32,
}
pub fn button<'a, Message>(
    content: impl Into<Element<'a, Message>>,
    tone: Tone,
) -> Button<'a, Message> {
    Button {
        content: content.into(),
        on_press: None,
        tone,
        width: Length::Shrink,
        height: Length::Shrink,
        padding: Padding::from([5, 10]),
        radius: 7.0,
    }
}
impl<'a, Message> Button<'a, Message> {
    pub fn on_press(mut self, message: Message) -> Self {
        self.on_press = Some(message);
        self
    }
    pub fn on_press_maybe(mut self, message: Option<Message>) -> Self {
        self.on_press = message;
        self
    }
    pub fn padding(mut self, padding: impl Into<Padding>) -> Self {
        self.padding = padding.into();
        self
    }
    pub fn width(mut self, width: impl Into<Length>) -> Self {
        self.width = width.into();
        self
    }
    pub fn height(mut self, height: impl Into<Length>) -> Self {
        self.height = height.into();
        self
    }
    pub fn radius(mut self, radius: f32) -> Self {
        self.radius = radius;
        self
    }
}
impl<Message: Clone> Widget<Message, Theme, Renderer> for Button<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }
    fn state(&self) -> tree::State {
        let target = self.tone.visual(false, false, self.on_press.is_some());
        tree::State::new(State {
            from: target,
            target,
            started: Instant::now(),
            hover: false,
            press: false,
            duration: duration(140),
        })
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
        let state = tree.state.downcast_mut::<State>();
        if self.on_press.is_none() {
            state.press = false;
        }
        state.target(
            self.tone
                .visual(state.hover, state.press, self.on_press.is_some()),
            Instant::now(),
        );
    }
    fn size(&self) -> Size<Length> {
        Size::new(self.width, self.height)
    }
    fn layout(
        &self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::padded(limits, self.width, self.height, self.padding, |limits| {
            self.content
                .as_widget()
                .layout(&mut tree.children[0], renderer, limits)
        })
    }
    fn operate(
        &self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.content.as_widget().operate(
            &mut tree.children[0],
            layout.children().next().unwrap(),
            renderer,
            operation,
        );
    }
    fn on_event(
        &mut self,
        tree: &mut Tree,
        event: Event,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) -> event::Status {
        let now = match &event {
            Event::Window(window::Event::RedrawRequested(now)) => *now,
            _ => Instant::now(),
        };
        let state = tree.state.downcast_mut::<State>();
        state.hover = cursor.is_over(layout.bounds())
            && cursor.position().is_some_and(|p| viewport.contains(p));
        let mut status = event::Status::Ignored;
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left))
            | Event::Touch(iced::touch::Event::FingerPressed { .. })
                if state.hover && self.on_press.is_some() =>
            {
                state.press = true;
                status = event::Status::Captured;
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left))
            | Event::Touch(iced::touch::Event::FingerLifted { .. })
                if state.press =>
            {
                if state.hover {
                    if let Some(message) = &self.on_press {
                        shell.publish(message.clone());
                    }
                }
                state.press = false;
                status = event::Status::Captured;
            }
            Event::Window(window::Event::Unfocused)
            | Event::Touch(iced::touch::Event::FingerLost { .. }) => {
                state.press = false;
                state.hover = false;
            }
            _ => {}
        }
        let target = self
            .tone
            .visual(state.hover, state.press, self.on_press.is_some());
        let changed = state.target != target;
        state.target(target, now);
        if changed || state.active(now) {
            shell.request_redraw(window::RedrawRequest::NextFrame);
        }
        let child = self.content.as_widget_mut().on_event(
            &mut tree.children[0],
            event,
            layout.children().next().unwrap(),
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        status.merge(child)
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let state = tree.state.downcast_ref::<State>();
        let v = state.sample(Instant::now());
        let bounds = layout.bounds();
        renderer.fill_quad(
            renderer::Quad {
                bounds,
                border: Border {
                    color: v.border,
                    width: 1.0,
                    radius: self.radius.into(),
                },
                ..Default::default()
            },
            v.background,
        );
        if v.marker > 0.0 {
            renderer.fill_quad(
                renderer::Quad {
                    bounds: Rectangle::new(
                        Point::new(bounds.x + 2.0, bounds.center_y() - 7.0),
                        Size::new(2.0, 14.0),
                    ),
                    border: Border::default().rounded(1),
                    ..Default::default()
                },
                th::alpha(th::accent(), v.marker),
            );
        }
        if let Some(clip) = bounds.intersection(viewport) {
            renderer.with_layer(clip, |renderer| {
                renderer.with_translation(Vector::new(0.0, v.offset), |renderer| {
                    self.content.as_widget().draw(
                        &tree.children[0],
                        renderer,
                        theme,
                        &renderer::Style { text_color: v.text },
                        layout.children().next().unwrap(),
                        cursor,
                        &clip,
                    )
                })
            });
        }
    }
    fn mouse_interaction(
        &self,
        _tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        _renderer: &Renderer,
    ) -> mouse::Interaction {
        if self.on_press.is_some()
            && cursor.is_over(layout.bounds())
            && cursor.position().is_some_and(|p| viewport.contains(p))
        {
            mouse::Interaction::Pointer
        } else {
            mouse::Interaction::None
        }
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            &mut tree.children[0],
            layout.children().next().unwrap(),
            renderer,
            translation,
        )
    }
}
impl<'a, Message: Clone + 'a> From<Button<'a, Message>> for Element<'a, Message> {
    fn from(button: Button<'a, Message>) -> Self {
        Self::new(button)
    }
}

pub fn spinner<'a, Message: 'a>() -> Element<'a, Message> {
    Element::new(Spinner)
}
struct Spinner;
impl<Message> Widget<Message, Theme, Renderer> for Spinner {
    fn size(&self) -> Size<Length> {
        Size::new(Length::Fixed(16.0), Length::Fixed(16.0))
    }
    fn layout(
        &self,
        _tree: &mut Tree,
        _renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        layout::Node::new(limits.resolve(16, 16, Size::new(16.0, 16.0)))
    }
    fn on_event(
        &mut self,
        _tree: &mut Tree,
        event: Event,
        _layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _renderer: &Renderer,
        _clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        _viewport: &Rectangle,
    ) -> event::Status {
        if let Event::Window(window::Event::RedrawRequested(now)) = event {
            if enabled() {
                shell.request_redraw(window::RedrawRequest::At(now + Duration::from_millis(32)));
            }
        }
        event::Status::Ignored
    }
    fn draw(
        &self,
        _tree: &Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        _style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        _viewport: &Rectangle,
    ) {
        static ORIGIN: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        let time = ORIGIN.get_or_init(Instant::now).elapsed().as_secs_f32();
        let phase = if enabled() {
            (time * 10.0) as usize % 10
        } else {
            0
        };
        let center = layout.bounds().center();
        for i in 0..10 {
            let angle = i as f32 * std::f32::consts::TAU / 10.0;
            let bounds = Rectangle::new(
                Point::new(
                    center.x + angle.sin() * 5.5 - 1.0,
                    center.y - angle.cos() * 5.5 - 1.0,
                ),
                Size::new(2.0, 2.0),
            );
            renderer.fill_quad(
                renderer::Quad {
                    bounds,
                    border: Border::default().rounded(1),
                    ..Default::default()
                },
                th::alpha(
                    th::accent(),
                    0.15 + 0.85 * ((i + 10 - phase) % 10) as f32 / 9.0,
                ),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_duration_finishes_without_an_animation_loop() {
        let now = Instant::now();
        let mut x = Scalar::new(160.0);
        x.retarget(56.0, now, Duration::ZERO);
        assert_eq!(x.value, 56.0);
        assert!(!x.active());
        let rest = Tone::Ghost.visual(false, false, true);
        let hover = Tone::Ghost.visual(true, false, true);
        let mut state = State {
            from: rest,
            target: hover,
            started: now,
            hover: true,
            press: false,
            duration: Duration::ZERO,
        };
        assert_eq!(state.sample(now).background, hover.background);
        assert!(!state.active(now));
        state.retarget(rest, now, Duration::ZERO);
        assert_eq!(state.sample(now).background, rest.background);
        assert!(!state.active(now));
    }
    #[test]
    fn retargeting_keeps_the_current_position_and_settles() {
        let now = Instant::now();
        let mut x = Scalar::new(160.0);
        x.from = 160.0;
        x.to = 56.0;
        x.started = now;
        x.duration = Duration::from_millis(180);
        x.advance(now + Duration::from_millis(60));
        let middle = x.value;
        assert!(middle > 56.0 && middle < 160.0);
        x.retarget(
            160.0,
            now + Duration::from_millis(60),
            Duration::from_millis(180),
        );
        assert_eq!(x.value, middle);
        x.advance(now + Duration::from_secs(1));
        assert_eq!(x.value, 160.0);
        assert!(!x.active());
    }
    #[test]
    fn unchanged_target_does_not_restart_a_transition() {
        let now = Instant::now();
        let mut x = Scalar::new(56.0);
        x.retarget(160.0, now, Duration::from_millis(180));
        let started = x.started;
        x.retarget(
            160.0,
            now + Duration::from_millis(50),
            Duration::from_millis(180),
        );
        assert_eq!(x.started, started);
        x.advance(now + Duration::from_millis(500));
        assert!(!x.active());
    }
    #[test]
    fn visual_retargeting_has_no_jump_and_no_idle_redraw() {
        let now = Instant::now();
        let rest = Tone::Ghost.visual(false, false, true);
        let hover = Tone::Ghost.visual(true, false, true);
        let mut state = State {
            from: rest,
            target: hover,
            started: now,
            hover: true,
            press: false,
            duration: Duration::from_millis(140),
        };
        let now = now + Duration::from_millis(40);
        let before = state.sample(now);
        // Exercise interpolation independently of the host's animation preferences.
        state.retarget(rest, now, Duration::from_millis(120));
        assert_eq!(state.sample(now).background, before.background);
        assert!(!state.active(now + Duration::from_millis(200)));
    }
}
