//! 列表的短时反馈。仅绘制颜色变化，不移动布局、命中区域或滚动位置。
use super::*;

#[derive(Clone, PartialEq)]
enum Kind {
    Row,
    Page(String),
    Identity(u64),
    OverlayGate(bool),
}
struct SurfaceState {
    kind: Kind,
    hover: Scalar,
    entered: Instant,
}
impl SurfaceState {
    fn reconcile(&mut self, kind: &Kind, now: Instant) {
        if &self.kind != kind {
            self.kind = kind.clone();
            self.entered = now;
            self.hover = Scalar::new(0.0);
        }
    }
    fn progress(&self, now: Instant, time: Duration) -> f32 {
        if time.is_zero() {
            return 1.0;
        }
        ease(now.saturating_duration_since(self.entered).as_secs_f32() / time.as_secs_f32())
    }
}
pub struct Surface<'a, Message> {
    content: Element<'a, Message>,
    kind: Kind,
}
pub fn row<'a, Message: 'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    Element::new(Surface {
        content: content.into(),
        kind: Kind::Row,
    })
}
pub fn reveal<'a, Message: 'a>(
    key: impl Into<String>,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    Element::new(Surface {
        content: content.into(),
        kind: Kind::Page(key.into()),
    })
}
pub fn identity<'a, Message: 'a>(
    id: u64,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    Element::new(Surface {
        content: content.into(),
        kind: Kind::Identity(id),
    })
}
pub fn overlay_gate<'a, Message: 'a>(
    blocked: bool,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    Element::new(Surface {
        content: content.into(),
        kind: Kind::OverlayGate(blocked),
    })
}
impl<Message> Widget<Message, Theme, Renderer> for Surface<'_, Message> {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<SurfaceState>()
    }
    fn state(&self) -> tree::State {
        tree::State::new(SurfaceState {
            kind: self.kind.clone(),
            hover: Scalar::new(0.0),
            entered: Instant::now(),
        })
    }
    fn children(&self) -> Vec<Tree> {
        vec![Tree::new(&self.content)]
    }
    fn diff(&self, tree: &mut Tree) {
        let state = tree.state.downcast_ref::<SurfaceState>();
        if matches!(self.kind, Kind::Identity(_)) && state.kind != self.kind {
            // 排序可能让同一位置换成另一条目，取消旧条目的按下状态。
            tree.children = vec![Tree::new(&self.content)];
        } else {
            tree.diff_children(std::slice::from_ref(&self.content));
        }
        tree.state
            .downcast_mut::<SurfaceState>()
            .reconcile(&self.kind, Instant::now());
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
        let now = match event {
            Event::Window(window::Event::RedrawRequested(now)) => now,
            _ => Instant::now(),
        };
        let state = tree.state.downcast_mut::<SurfaceState>();
        let visible = layout.bounds().intersection(viewport).is_some();
        if self.kind == Kind::Row {
            let hovered = visible
                && cursor.is_over(layout.bounds())
                && cursor.position().is_some_and(|p| viewport.contains(p));
            let before = state.hover.value;
            state
                .hover
                .retarget(if hovered { 1.0 } else { 0.0 }, now, duration(110));
            if !enabled() {
                state.hover = Scalar::new(if hovered { 1.0 } else { 0.0 });
            }
            state.hover.advance(now);
            if visible && (before != state.hover.value || state.hover.active()) {
                shell.request_redraw(window::RedrawRequest::NextFrame);
            }
        } else if matches!(self.kind, Kind::Page(_))
            && visible
            && state.progress(now, duration(160)) < 1.0
        {
            shell.request_redraw(window::RedrawRequest::NextFrame);
        }
        self.content.as_widget_mut().on_event(
            &mut tree.children[0],
            event,
            layout,
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        )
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
        let bounds = layout.bounds();
        let Some(clip) = bounds.intersection(viewport) else {
            return;
        };
        let state = tree.state.downcast_ref::<SurfaceState>();
        if self.kind == Kind::Row {
            renderer.with_layer(clip, |renderer| {
                renderer.fill_quad(
                    renderer::Quad {
                        bounds,
                        ..Default::default()
                    },
                    th::mix(th::panel(), th::hover(), state.hover.value * 0.50),
                );
                renderer.fill_quad(
                    renderer::Quad {
                        bounds: Rectangle::new(
                            Point::new(bounds.x + 16.0, bounds.y + bounds.height - 1.0),
                            Size::new((bounds.width - 32.0).max(0.0), 1.0),
                        ),
                        ..Default::default()
                    },
                    th::alpha(th::border(), 0.40),
                );
                // 内容和背景放在同一裁剪层，避免背景层盖住普通文本。
                self.content.as_widget().draw(
                    &tree.children[0],
                    renderer,
                    theme,
                    style,
                    layout,
                    cursor,
                    &clip,
                );
            });
            return;
        }
        self.content.as_widget().draw(
            &tree.children[0],
            renderer,
            theme,
            style,
            layout,
            cursor,
            viewport,
        );
        if matches!(self.kind, Kind::Page(_)) {
            let opacity = 0.85 * (1.0 - state.progress(Instant::now(), duration(160)));
            if opacity > 0.0 {
                renderer.with_layer(clip, |renderer| {
                    renderer.fill_quad(
                        renderer::Quad {
                            bounds,
                            ..Default::default()
                        },
                        th::alpha(th::bg(), opacity),
                    )
                });
            }
        }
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
        if self.kind == Kind::OverlayGate(true) {
            return None;
        }
        self.content
            .as_widget_mut()
            .overlay(&mut tree.children[0], layout, renderer, translation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn confirmation_layer_preserves_the_underlying_widget_tree_when_opened_and_closed() {
        let body = || -> Element<'static, crate::Message> {
            button(iced::widget::text("条目"), Tone::Ghost)
                .on_press(crate::Message::CancelDelete)
                .into()
        };
        let prompt = crate::catalog::DeletePrompt {
            count: 1,
            notice: false,
            name: "测试条目".into(),
            description: "确认测试",
            action: Box::new(crate::Message::CancelDelete),
        };
        let list = crate::catalog::delete_layer(body(), None);
        let modal = crate::catalog::delete_layer(body(), Some(&prompt));
        let mut tree = Tree::new(&list);
        tree.children[0].children[0]
            .state
            .downcast_mut::<crate::motion::State>()
            .press = true;
        tree.diff(&modal);
        assert!(
            tree.children[0].children[0]
                .state
                .downcast_ref::<crate::motion::State>()
                .press
        );
        tree.diff(&list);
        assert!(
            tree.children[0].children[0]
                .state
                .downcast_ref::<crate::motion::State>()
                .press
        );
    }
    #[test]
    fn reordering_a_row_cannot_transfer_a_pressed_delete_button_to_another_target() {
        let make = |id| -> Element<'static, ()> {
            identity(
                id,
                button(iced::widget::text("删除"), Tone::Danger).on_press(()),
            )
        };
        let first = make(10);
        let mut tree = Tree::new(&first);
        tree.children[0]
            .state
            .downcast_mut::<crate::motion::State>()
            .press = true;
        tree.diff(&make(10));
        assert!(
            tree.children[0]
                .state
                .downcast_ref::<crate::motion::State>()
                .press
        );
        tree.diff(&make(20));
        assert!(
            !tree.children[0]
                .state
                .downcast_ref::<crate::motion::State>()
                .press
        );
    }
    #[test]
    fn polling_data_does_not_restart_page_reveal_but_navigation_does() {
        let now = Instant::now();
        let page = Kind::Page("paper-list".into());
        let mut state = SurfaceState {
            kind: page.clone(),
            hover: Scalar::new(0.0),
            entered: now,
        };
        let later = now + Duration::from_secs(3);
        state.reconcile(&page, later);
        assert_eq!(state.entered, now);
        assert_eq!(state.progress(later, Duration::from_millis(160)), 1.0);
        state.reconcile(&Kind::Page("backtest-list".into()), later);
        assert_eq!(state.entered, later);
        assert_eq!(state.progress(later, Duration::ZERO), 1.0);
    }
}
