//! 根据实际字体宽度省略列表名称；缓存布局，窗口变宽后自动恢复完整文字。
use iced::advanced::{layout, mouse, renderer, text, widget::tree, Layout, Widget};
use iced::{alignment, Font, Length, Pixels, Rectangle, Renderer, Size, Theme};
use text::{Paragraph as _, Renderer as _};

type Paragraph = <Renderer as text::Renderer>::Paragraph;

pub struct Name(String);
impl Name {
    pub fn new(title: String) -> Self {
        Self(title.replace(['\r', '\n'], " "))
    }
}

#[derive(Default)]
struct State {
    source: String,
    width: Option<f32>,
    font: Font,
    paragraph: Paragraph,
}

fn fit(content: &str, width: f32, mut measure: impl FnMut(&str) -> f32) -> String {
    if measure(content) <= width {
        return content.to_owned();
    }
    if measure("…") > width {
        return String::new();
    }
    let boundaries: Vec<_> = content
        .char_indices()
        .map(|(i, _)| i)
        .chain(std::iter::once(content.len()))
        .collect();
    let (mut low, mut high) = (0, boundaries.len() - 1);
    while low < high {
        let mid = (low + high + 1) / 2;
        let candidate = format!("{}…", &content[..boundaries[mid]]);
        if measure(&candidate) <= width {
            low = mid;
        } else {
            high = mid - 1;
        }
    }
    format!("{}…", &content[..boundaries[low]])
}

fn paragraph(content: &str, font: Font) -> Paragraph {
    Paragraph::with_text(text::Text {
        content,
        bounds: Size::INFINITY,
        size: Pixels(super::TEXT_SIZE as f32),
        line_height: text::LineHeight::default(),
        font,
        horizontal_alignment: alignment::Horizontal::Left,
        vertical_alignment: alignment::Vertical::Top,
        shaping: text::Shaping::Advanced,
        wrapping: text::Wrapping::None,
    })
}

impl<Message> Widget<Message, Theme, Renderer> for Name {
    fn tag(&self) -> tree::Tag {
        tree::Tag::of::<State>()
    }

    fn state(&self) -> tree::State {
        tree::State::new(State::default())
    }

    fn size(&self) -> Size<Length> {
        Size::new(Length::Fill, Length::Shrink)
    }

    fn layout(
        &self,
        tree: &mut tree::Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        let state = tree.state.downcast_mut::<State>();
        let width = limits.max().width;
        let font = renderer.default_font();
        if state.source != self.0 || state.width != Some(width) || state.font != font {
            let display = fit(&self.0, width, |s| paragraph(s, font).min_width());
            state.paragraph = paragraph(&display, font);
            state.source.clone_from(&self.0);
            state.width = Some(width);
            state.font = font;
        }
        layout::Node::new(
            limits.resolve(
                Length::Fill,
                Length::Shrink,
                Size::new(
                    state.paragraph.min_width(),
                    text::LineHeight::default()
                        .to_absolute(Pixels(super::TEXT_SIZE as f32))
                        .0,
                ),
            ),
        )
    }

    fn draw(
        &self,
        tree: &tree::Tree,
        renderer: &mut Renderer,
        _theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        _cursor: mouse::Cursor,
        viewport: &Rectangle,
    ) {
        if let Some(clip) = layout.bounds().intersection(viewport) {
            renderer.fill_paragraph(
                &tree.state.downcast_ref::<State>().paragraph,
                layout.position(),
                style.text_color,
                clip,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fit;

    #[test]
    fn names_fit_mixed_width_chinese_and_latin_without_splitting_utf8() {
        let width = |s: &str| {
            s.chars()
                .map(|c| if c.is_ascii() { 1.0 } else { 2.0 })
                .sum()
        };
        assert_eq!(fit("策略ABC.py", 12.0, width), "策略ABC.py");
        assert_eq!(fit("策略ABC.py", 8.0, width), "策略AB…");
        assert_eq!(fit("策略ABC.py", 2.0, width), "…");
        assert_eq!(fit("策略ABC.py", 1.0, width), "");
        assert_eq!(fit("", 0.0, width), "");
        assert_eq!(fit("abcdefgh", 5.0, width), "abc…");
    }
}
