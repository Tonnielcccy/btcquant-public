use super::{EditorPane, Msg, State};
use crate::code_editor as text_editor;
use crate::{catalog as c, motion::Tone, python_highlighter, theme as th, Message};
use iced::{
    widget::{column, container, horizontal_space, pane_grid, pick_list, row, scrollable, text},
    Alignment, Border, Element, Fill, Font,
};

fn action(label: &'static str, msg: Msg, enabled: bool, tone: Tone) -> Element<'static, Message> {
    c::action(label, None, enabled.then_some(Message::Script(msg)), tone)
}
fn keys(key: text_editor::KeyPress) -> Option<text_editor::Binding<Message>> {
    use iced::keyboard::{key::Named, Key};
    use text_editor::Binding;
    if key.status != text_editor::Status::Focused {
        return None;
    }
    let msg = match key.key.as_ref() {
        Key::Character(c) if key.modifiers.command() && c.eq_ignore_ascii_case("s") => {
            Some(Msg::Save)
        }
        Key::Character(c) if key.modifiers.command() && c.eq_ignore_ascii_case("z") => {
            Some(Msg::EditorUndo(key.modifiers.shift()))
        }
        Key::Character(c) if key.modifiers.command() && c.eq_ignore_ascii_case("y") => {
            Some(Msg::EditorUndo(true))
        }
        Key::Named(Named::F5) => Some(if key.modifiers.shift() {
            Msg::Cancel
        } else {
            Msg::Run
        }),
        Key::Named(Named::Enter) if key.modifiers.control() => Some(Msg::Run),
        Key::Named(Named::Enter) => Some(Msg::EditorEnter),
        Key::Named(Named::Tab) => Some(Msg::EditorIndent(key.modifiers.shift())),
        _ => None,
    };
    msg.map(|msg| Binding::Custom(Message::Script(msg)))
        .or_else(|| Binding::from_key_press(key))
}
impl State {
    pub(super) fn editor_view(&self, width: f32) -> Element<'_, Message> {
        self.editor_layout(width)
    }

    fn editor_layout(&self, width: f32) -> Element<'_, Message> {
        let Some(editor) = &self.editor else {
            return text("正在打开策略工作区…").into();
        };
        let compact = width < 900.0;
        let gutter = (self.font_size as f32
            * 0.60
            * editor.content.line_count().to_string().len().max(3) as f32
            + 28.0)
            .max(54.0);
        let filenames: Vec<String> = editor
            .files
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        let current = editor.current.to_string_lossy().into_owned();
        let file = pick_list(filenames, Some(current), |name| {
            Message::Script(Msg::EditorFile(name.into()))
        })
        .text_size(12)
        .padding([7, 10])
        .width(iced::Length::Fill)
        .style(th::pick_list_style)
        .menu_style(th::menu_style);
        let identity = row![
            c::back(
                "返回历史回测",
                Message::Backtest(crate::backtest::Msg::Tab(crate::backtest::View::History))
            ),
            container(file)
                .width(if compact { 190 } else { 240 })
                .clip(true),
            text(if editor.dirty {
                "● 未保存"
            } else {
                "已保存"
            })
            .size(10)
            .color(if editor.dirty { th::warn() } else { th::dim() }),
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let result = self
            .report_folder()
            .filter(|p| p.is_dir())
            .map(|p| Message::Backtest(crate::backtest::Msg::LoadFolder(p.into())));
        let controls = row![
            action("保存", Msg::Save, !self.busy(), Tone::Secondary),
            action("运行", Msg::Run, !self.busy(), Tone::Primary),
            action("停止", Msg::Cancel, self.running(), Tone::Secondary),
            c::action("回测结果", None, result, Tone::Ghost),
            action("日志", Msg::OpenRunDirectory, true, Tone::Ghost),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let toolbar: Element<Message> = if compact {
            column![identity, controls].spacing(8).into()
        } else {
            row![identity, horizontal_space(), controls]
                .align_y(Alignment::Center)
                .into()
        };
        let grid = pane_grid::PaneGrid::new(&self.panes, |_, pane, _| {
            let content: Element<Message> = match pane {
                EditorPane::Code => {
                    let code = text_editor::TextEditor::new(&editor.content)
                        .font(Font::with_name("Consolas"))
                        .size(self.font_size)
                        .line_height(1.65)
                        .height(Fill)
                        .padding(iced::Padding {
                            top: 12.0,
                            right: 16.0,
                            bottom: 12.0,
                            left: gutter,
                        })
                        .wrapping(iced::widget::text::Wrapping::None)
                        .on_action(|action| Message::Script(Msg::EditorAction(action)))
                        .key_binding(keys)
                        .highlight_with::<python_highlighter::Python>(
                            th::is_light(),
                            python_highlighter::format,
                        )
                        .style(|_, _| text_editor::Style {
                            background: th::editor_bg().into(),
                            border: Border::default(),
                            icon: th::dim(),
                            placeholder: th::dim(),
                            value: th::text(),
                            selection: th::selected(),
                        });
                    column![
                        container(
                            row![
                                text(editor.current.to_string_lossy().into_owned()).size(11),
                                horizontal_space(),
                                text("Python").size(10).color(th::dim())
                            ]
                            .align_y(Alignment::Center)
                        )
                        .padding([10, 14])
                        .width(Fill)
                        .style(|_| container::Style {
                            background: Some(th::editor_panel().into()),
                            ..Default::default()
                        }),
                        code,
                    ]
                    .height(Fill)
                    .into()
                }
                EditorPane::Output => self.console_view(),
            };
            pane_grid::Content::new(content)
        })
        .spacing(6)
        .on_resize(8, |event| Message::Script(Msg::EditorResize(event)))
        .width(Fill)
        .height(Fill);
        let (line, column) = editor.content.cursor_position();
        let column = editor
            .content
            .line(line)
            .and_then(|s| s.get(..column).map(|s| s.chars().count()))
            .unwrap_or(column);
        let mut status = row![text("Python · UTF-8").size(10).color(th::dim())]
            .spacing(12)
            .align_y(Alignment::Center);
        if !compact {
            status = status.push(
                text(if self.running() {
                    "运行中 · 停止后可编辑"
                } else {
                    "Ctrl+S 保存   Ctrl+Enter / F5 运行   Shift+F5 停止"
                })
                .size(10)
                .color(th::dim()),
            );
        }
        status = status
            .push(horizontal_space())
            .push(action(
                "撤销",
                Msg::EditorUndo(false),
                !self.busy(),
                Tone::Ghost,
            ))
            .push(action(
                "重做",
                Msg::EditorUndo(true),
                !self.busy(),
                Tone::Ghost,
            ))
            .push(action("复制代码", Msg::CopyCode, true, Tone::Ghost))
            .push(
                text(format!("行 {}，列 {}", line + 1, column + 1))
                    .size(10)
                    .color(th::dim()),
            );
        let mut body = column![container(toolbar).padding([10, 14]).width(Fill)].spacing(1);
        if let Some(error) = &self.error {
            body = body.push(container(text(error).size(11).color(th::down())).padding([6, 14]));
        }
        body.push(grid)
            .push(
                container(status)
                    .padding([2, 12])
                    .width(Fill)
                    .style(|_| container::Style {
                        background: Some(th::editor_panel().into()),
                        ..Default::default()
                    }),
            )
            .width(Fill)
            .height(Fill)
            .into()
    }

    fn console_view(&self) -> Element<'_, Message> {
        let output = if self.show_stderr {
            &self.stderr
        } else {
            &self.stdout
        };
        let tabs = row![
            action(
                "输出",
                Msg::LogTab(false),
                true,
                Tone::Tab(!self.show_stderr)
            ),
            action(
                if self.stderr.is_empty() {
                    "错误"
                } else {
                    "错误 ●"
                },
                Msg::LogTab(true),
                true,
                Tone::Tab(self.show_stderr)
            ),
            horizontal_space(),
            action("复制", Msg::CopyOutput, !output.is_empty(), Tone::Ghost),
        ]
        .spacing(4)
        .align_y(Alignment::Center);
        let status = row![
            text(self.status.label())
                .size(10)
                .color(self.status.color()),
            horizontal_space(),
            text(format!("{}s", self.duration()))
                .size(10)
                .color(th::dim())
        ]
        .align_y(Alignment::Center);
        let content = if output.is_empty() {
            if self.running() {
                "正在运行，等待策略输出…"
            } else {
                "运行策略后，输出和错误将显示在这里。"
            }
        } else {
            output
        };
        container(
            column![
                container(tabs)
                    .padding([3, 8])
                    .width(Fill)
                    .style(|_| container::Style {
                        background: Some(th::editor_panel().into()),
                        ..Default::default()
                    }),
                container(status).padding([6, 12]).width(Fill),
                scrollable(
                    container(
                        text(content)
                            .wrapping(super::output_wrapping())
                            .font(Font::with_name("Consolas"))
                            .shaping(iced::widget::text::Shaping::Advanced)
                            .size(self.font_size)
                            .line_height(1.65)
                            .color(if output.is_empty() {
                                th::dim()
                            } else {
                                th::text()
                            })
                    )
                    .padding([8, 12])
                    .width(Fill)
                )
                .style(th::scrollable_style)
                .direction(super::output_scroll_direction())
                .width(Fill)
                .height(Fill),
            ]
            .height(Fill),
        )
        .width(Fill)
        .height(Fill)
        .style(|_| container::Style {
            background: Some(th::editor_bg().into()),
            ..Default::default()
        })
        .into()
    }
}
