//! 双击只作用于条目内容；复选框、操作栏和拖动不会触发打开。
use super::*;

#[derive(Default)]
struct Clicks {
    pressed: Option<Point>,
    last: Option<(Instant, Point)>,
}
impl Clicks {
    fn reset(&mut self) {
        *self = Self::default();
    }
    fn release(&mut self, now: Instant, point: Point, interval: Duration) -> bool {
        let Some(pressed) = self.pressed.take() else {
            return false;
        };
        if pressed.distance(point) > 6.0 {
            self.last = None;
            return false;
        }
        let double = self.last.is_some_and(|(last, p)| {
            now.saturating_duration_since(last) <= interval && p.distance(point) <= 6.0
        });
        self.last = if double { None } else { Some((now, point)) };
        double
    }
}
fn interval() -> Duration {
    #[cfg(windows)]
    {
        Duration::from_millis(unsafe {
            windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime()
        } as u64)
    }
    #[cfg(not(windows))]
    {
        Duration::from_millis(500)
    }
}
pub fn open_row<'a, Message: Clone + 'a>(
    open: Option<Message>,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    Element::new(OpenRow {
        open,
        content: content.into(),
    })
}
struct OpenRow<'a, Message> {
    open: Option<Message>,
    content: Element<'a, Message>,
}
impl<Message: Clone> Widget<Message, Theme, Renderer> for OpenRow<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<Clicks>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(Clicks::default())
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        tree.diff_children(std::slice::from_ref(&self.content));
        if self.open.is_none() {
            tree.state.downcast_mut::<Clicks>().reset();
        }
    }
    fn size(&self) -> Size<Length> {
        self.content.as_widget().size()
    }
    fn layout(
        &self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        self.content
            .as_widget()
            .layout(&mut tree.children[0], renderer, limits)
    }
    fn operate(
        &self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn widget::Operation,
    ) {
        self.content
            .as_widget()
            .operate(&mut tree.children[0], layout, renderer, operation);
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
        let captured = self.content.as_widget_mut().on_event(
            &mut tree.children[0],
            event.clone(),
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
        let clicks = tree.state.downcast_mut::<Clicks>();
        if captured == event::Status::Captured {
            clicks.reset();
            return captured;
        }
        let bounds = layout.bounds();
        let region = Rectangle::new(
            Point::new(bounds.x + 58.0, bounds.y),
            Size::new(
                (bounds.width - 58.0 - crate::catalog::ACTIONS - 16.0).max(0.0),
                bounds.height,
            ),
        );
        let point = cursor
            .position()
            .filter(|p| region.contains(*p) && viewport.contains(*p));
        match event {
            Event::Mouse(mouse::Event::ButtonPressed(mouse::Button::Left)) => {
                if self.open.is_some() && point.is_some() {
                    clicks.pressed = point;
                    return event::Status::Captured;
                }
                clicks.reset();
            }
            Event::Mouse(mouse::Event::ButtonReleased(mouse::Button::Left)) => {
                if let Some(point) = point {
                    let pressed = clicks.pressed.is_some();
                    if clicks.release(Instant::now(), point, interval()) {
                        if let Some(open) = &self.open {
                            shell.publish(open.clone());
                        }
                    }
                    if pressed {
                        return event::Status::Captured;
                    }
                } else {
                    clicks.reset();
                }
            }
            Event::Mouse(mouse::Event::WheelScrolled { .. })
            | Event::Mouse(mouse::Event::ButtonPressed(_))
            | Event::Window(window::Event::Unfocused) => clicks.reset(),
            _ => {}
        }
        captured
    }
    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        )
    }
    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            &tree.children[0],
            layout,
            cursor,
            viewport,
            renderer,
        )
    }
    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content
            .as_widget_mut()
            .overlay(&mut tree.children[0], layout, renderer, translation)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn single_click_drag_interrupted_clicks_and_slow_clicks_do_not_open() {
        let now = Instant::now();
        let p = Point::new(100.0, 20.0);
        let delay = Duration::from_millis(500);
        let mut clicks = Clicks::default();
        clicks.pressed = Some(p);
        assert!(!clicks.release(now, p, delay));
        clicks.reset();
        clicks.pressed = Some(p);
        assert!(!clicks.release(now + Duration::from_millis(100), p, delay));
        clicks.pressed = Some(p);
        assert!(!clicks.release(now + Duration::from_secs(1), p, delay));
        clicks.pressed = Some(p);
        assert!(!clicks.release(
            now + Duration::from_millis(1100),
            Point::new(130.0, 20.0),
            delay
        ));
        clicks.pressed = Some(p);
        assert!(!clicks.release(now + Duration::from_millis(1200), p, delay));
        clicks.pressed = Some(p);
        assert!(clicks.release(now + Duration::from_millis(1300), p, delay));
        clicks.pressed = Some(p);
        assert!(!clicks.release(now + Duration::from_millis(1400), p, delay));
    }
}
