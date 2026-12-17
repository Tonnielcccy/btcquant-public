//! 回测页：单行工具栏、输出区域，次要操作放入菜单。
use super::{Msg, RunStatus, State};
use crate::motion::{self, Tone};
use crate::strategy_files::Choice;
use crate::{fmt, theme as th, Message};
use iced::widget::{
    column, container, horizontal_space, mouse_area, opaque, pick_list, row, scrollable, stack,
    text, tooltip, Space,
};
use iced::{Alignment, Element, Fill};

#[derive(Clone, PartialEq, Eq)]
struct PickerItem {
    choice: Choice,
    label: String,
}
impl std::fmt::Display for PickerItem {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.label)
    }
}
impl RunStatus {
    pub(super) fn color(self) -> iced::Color {
        match self {
            Self::Completed => th::up(),
            Self::Failed => th::down(),
            Self::Running => th::accent(),
            Self::Cancelled | Self::Interrupted => th::warn(),
            Self::Ready => th::dim(),
        }
    }
}
fn hint<'a>(content: impl Into<Element<'a, Message>>, detail: String) -> Element<'a, Message> {
    tooltip(
        content,
        container(text(detail).size(11).width(390))
            .padding(10)
            .style(surface),
        tooltip::Position::Bottom,
    )
    .gap(6)
    .into()
}
fn surface(_: &iced::Theme) -> container::Style {
    container::Style {
        background: Some(th::surface().into()),
        text_color: Some(th::text()),
        border: iced::Border {
            color: th::border(),
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    }
}
fn action(label: &'static str, tone: Tone, msg: Msg, enabled: bool) -> Element<'static, Message> {
    motion::button(text(label).size(11), tone)
        .padding([5, 9])
        .radius(4.0)
        .on_press_maybe(enabled.then_some(Message::Script(msg)))
        .into()
}
fn menu_item(label: &'static str, msg: Msg, enabled: bool) -> Element<'static, Message> {
    motion::button(text(label).size(11), Tone::Ghost)
        .width(Fill)
        .padding([8, 10])
        .radius(4.0)
        .on_press_maybe(enabled.then_some(Message::Script(msg)))
        .into()
}
impl State {
    pub fn view(&self, tz: i32, width: f32) -> Element<'_, Message> {
        if self.catalog_mode && self.opened {
            return self.editor_view(width);
        }
        if !self.opened {
            if self.paper_mode {
                let mut content = column![
                    text("选择模拟策略").size(17),
                    text("直接执行原脚本；品种、周期、资金、费用和策略参数全部从脚本读取")
                        .size(12)
                        .color(th::dim()),
                    row![
                        crate::catalog::back(
                            "返回模拟列表",
                            Message::Paper(crate::paper::Msg::Back)
                        ),
                        action("运行日志", Tone::Ghost, Msg::OpenRunDirectory, true)
                    ]
                    .spacing(10)
                ]
                .spacing(14)
                .padding(16);
                if let Some(error) = &self.error {
                    content = content.push(text(error).size(12).color(th::down()));
                }
                return container(content).width(Fill).into();
            }
            if self.importing {
                return container(motion::spinner())
                    .center_x(Fill)
                    .center_y(Fill)
                    .into();
            }
            return crate::ui::file_start(
                "Python · .py",
                Message::Script(Msg::New),
                Message::Script(Msg::OpenDirectory),
                self.error.as_deref(),
            );
        }
        let mut toolbar = row![].spacing(6).align_y(Alignment::Center);
        if let Some(choice) = &self.selected {
            let mut counts = std::collections::HashMap::new();
            for c in &self.choices {
                *counts.entry(c.filename()).or_insert(0usize) += 1;
            }
            let item = |c: &Choice| {
                let name = c.filename();
                let label = if counts.get(&name).copied().unwrap_or(0) > 1 {
                    let stamp = fmt::time(c.manifest.imported_at, tz, fmt::TimeStyle::Full);
                    format!("{} · {}", name, stamp.get(5..16).unwrap_or(&stamp))
                } else {
                    name
                };
                PickerItem {
                    choice: c.clone(),
                    label,
                }
            };
            let picker = pick_list(
                self.choices.iter().map(item).collect::<Vec<_>>(),
                Some(item(choice)),
                |i| Message::Script(Msg::Select(i.choice)),
            )
            .text_size(12)
            .style(th::pick_list_style)
            .menu_style(th::menu_style)
            .width(260);
            toolbar = toolbar.push(hint(
                picker,
                format!(
                    "运行副本：{}\n原始文件：{}\n导入时间：{}",
                    self.path.display(),
                    choice.manifest.origin.display(),
                    fmt::time(choice.manifest.imported_at, tz, fmt::TimeStyle::Full)
                ),
            ));
            let run: Element<Message> = if self.running() {
                motion::button(
                    row![motion::spinner(), text("取消").size(11)].spacing(6),
                    Tone::Secondary,
                )
                .padding([5, 10])
                .on_press(Message::Script(Msg::Cancel))
                .into()
            } else {
                action("运行", Tone::Primary, Msg::Run, !self.busy())
            };
            if !self.paper_mode {
                toolbar = toolbar.push(hint(
                    run,
                    format!("Ctrl+Enter · 最长 {} 分钟", self.timeout_secs / 60),
                ));
            }
            toolbar = toolbar
                .push(hint(
                    action("编辑", Tone::Ghost, Msg::EditExternal, true),
                    "用外部编辑器打开运行副本".into(),
                ))
                .push(horizontal_space())
                .push(hint(
                    action("打开策略目录", Tone::Ghost, Msg::OpenDirectory, true),
                    "在资源管理器中打开当前策略目录".into(),
                ));
        } else {
            toolbar = toolbar.push(horizontal_space());
        }
        if self.paper_mode {
            toolbar = toolbar.push(hint(
                action("运行日志", Tone::Ghost, Msg::OpenRunDirectory, true),
                if self.folder.is_some() {
                    "打开本次运行的日志文件夹，可查看完整输出和错误记录。"
                } else {
                    "打开历史运行日志目录。"
                }
                .into(),
            ));
        }
        if !self.paper_mode {
            toolbar = toolbar.push(action("更多", Tone::Ghost, Msg::ToggleMore, true));
        }
        let toolbar = container(toolbar)
            .height(42)
            .width(Fill)
            .padding([6, 12])
            .style(|_| container::Style {
                background: Some(th::panel().into()),
                ..Default::default()
            });
        let mut body = column![toolbar].width(Fill).height(if self.paper_mode {
            iced::Length::Shrink
        } else {
            Fill
        });
        // 只有需要处理的错误常驻显示，已有错误输出时不重复提示。
        if let Some(error) = self.error.as_ref().filter(|error| {
            self.paper_mode
                || self.stderr.is_empty()
                || error.as_str() != "脚本执行失败，请查看错误输出。"
        }) {
            let error = if self.paper_mode && !self.stderr.is_empty() {
                "运行失败，请查看运行日志。"
            } else {
                error
            };
            body = body.push(
                container(text(error).size(11).color(th::down()))
                    .padding([8, 16])
                    .width(Fill),
            );
        }
        if !self.paper_mode {
            let mut tabs = row![
                action(
                    "输出",
                    Tone::Tab(!self.show_stderr),
                    Msg::LogTab(false),
                    true
                ),
                action(
                    if self.stderr.is_empty() {
                        "错误"
                    } else {
                        "错误 ·"
                    },
                    Tone::Tab(self.show_stderr),
                    Msg::LogTab(true),
                    true
                ),
                horizontal_space(),
            ]
            .spacing(5)
            .align_y(Alignment::Center);
            if !self.stdout.is_empty() || !self.stderr.is_empty() {
                tabs = tabs.push(action("复制", Tone::Ghost, Msg::CopyOutput, true));
            }
            body = body.push(container(tabs).padding([5, 12]).width(Fill));
            if self.show_output {
                let output = if self.show_stderr {
                    &self.stderr
                } else {
                    &self.stdout
                };
                body = body.push(
                    scrollable(
                        container(
                            text(output)
                                .wrapping(super::output_wrapping())
                                .font(iced::Font::with_name("Noto Sans SC"))
                                .size(self.font_size)
                                .line_height(1.6)
                                .color(th::text()),
                        )
                        .padding([8, 18])
                        .width(Fill),
                    )
                    .direction(super::output_scroll_direction())
                    .width(Fill)
                    .height(Fill),
                );
            } else {
                body = body.push(Space::with_height(Fill));
            }
            if self.status != RunStatus::Ready {
                let status = text(format!("{} · {}s", self.status.label(), self.duration()))
                    .size(10)
                    .color(self.status.color());
                let detail = self
                    .exit_code
                    .map(|c| format!("退出码 {c}"))
                    .unwrap_or_else(|| {
                        if self.paper_mode {
                            "运行至手动停止或脚本设定的结束条件".into()
                        } else {
                            format!("最长 {} 分钟", self.timeout_secs / 60)
                        }
                    });
                body = body.push(
                    container(row![horizontal_space(), hint(status, detail)])
                        .padding([4, 14])
                        .width(Fill)
                        .style(|_| container::Style {
                            background: Some(th::panel().into()),
                            ..Default::default()
                        }),
                );
            }
        }
        if self.paper_mode || !self.more_open {
            return body.into();
        }
        let mut menu = column![
            menu_item("运行目录", Msg::OpenDirectory, true),
            menu_item("刷新脚本", Msg::Refresh, !self.busy()),
        ]
        .spacing(2);
        if self.folder.is_some() {
            menu = menu.push(menu_item("日志目录", Msg::OpenRunDirectory, true));
        }
        if self.opened && !self.paper_mode {
            menu = menu.push(menu_item(
                if self.show_output {
                    "收起输出"
                } else {
                    "展开输出"
                },
                Msg::ToggleOutput,
                true,
            ));
        }
        let popup = container(opaque(container(menu).padding(4).width(156).style(surface)))
            .padding(iced::Padding {
                top: 44.0,
                right: 10.0,
                bottom: 0.0,
                left: 0.0,
            })
            .align_right(Fill)
            .align_top(Fill);
        let dismiss = mouse_area(Space::new(Fill, Fill)).on_press(Message::Script(Msg::ToggleMore));
        stack![body, dismiss, popup].width(Fill).height(Fill).into()
    }
}
