//! 研究、回测、模拟共用的列表视觉。列宽固定，刷新不改变操作位置。
#[path = "catalog_text.rs"]
mod ellipsis;
use crate::{
    icon::Glyph,
    motion::{self, Tone},
    theme as th, ui, Message,
};
use iced::widget::{column, container, horizontal_space, row, text, text_input, tooltip};
use iced::{Alignment, Border, Color, Element, Fill, Font, Length};

pub const ACTIONS: f32 = 320.0;
pub const STATUS: f32 = 98.0;
pub const METRIC: f32 = 106.0;
pub const GAP: f32 = 10.0;
pub const PICK: f32 = 32.0;
pub const TEXT_SIZE: u16 = 13;

pub fn scroll_table<'a>(
    content: impl Into<Element<'a, Message>>,
    width: f32,
) -> iced::widget::Scrollable<'a, Message> {
    use iced::widget::scrollable::{Direction, Scrollbar};
    iced::widget::scrollable(container(content).width((width - 40.0).max(920.0))).direction(
        Direction::Both {
            vertical: Scrollbar::default(),
            horizontal: Scrollbar::default(),
        },
    )
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Density {
    Compact,
    #[default]
    Standard,
    Spacious,
}
impl Density {
    pub const ALL: [Self; 3] = [Self::Compact, Self::Standard, Self::Spacious];
    fn height(self) -> u16 {
        match self {
            Self::Compact => 40,
            Self::Standard => 48,
            Self::Spacious => 60,
        }
    }
    fn padding(self) -> u16 {
        match self {
            Self::Compact => 4,
            Self::Standard => 8,
            Self::Spacious => 12,
        }
    }
}
impl std::fmt::Display for Density {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Compact => "紧凑",
            Self::Standard => "标准",
            Self::Spacious => "宽松",
        })
    }
}
static DENSITY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(1);
pub fn set_density(value: Density) {
    DENSITY.store(
        match value {
            Density::Compact => 0,
            Density::Standard => 1,
            Density::Spacious => 2,
        },
        std::sync::atomic::Ordering::Relaxed,
    );
}
fn density() -> Density {
    match DENSITY.load(std::sync::atomic::Ordering::Relaxed) {
        0 => Density::Compact,
        2 => Density::Spacious,
        _ => Density::Standard,
    }
}
#[derive(Debug, Clone)]
pub enum Select {
    Toggle(u64),
    All(Vec<u64>),
    Clear,
}
#[derive(Default)]
pub struct Selection(std::collections::BTreeSet<u64>);
impl Selection {
    pub fn has(&self, id: u64) -> bool {
        self.0.contains(&id)
    }
    pub fn update(&mut self, action: Select) {
        match action {
            Select::Toggle(id) => {
                if !self.0.remove(&id) {
                    self.0.insert(id);
                }
            }
            Select::All(ids) => {
                let all = ids.iter().all(|id| self.has(*id));
                for id in ids {
                    if all {
                        self.0.remove(&id);
                    } else {
                        self.0.insert(id);
                    }
                }
            }
            Select::Clear => self.0.clear(),
        }
    }
    pub fn remove(&mut self, id: u64) {
        self.0.remove(&id);
    }
}
pub fn pick(checked: bool, partial: bool, msg: Option<Message>) -> Element<'static, Message> {
    let mut checkbox = iced::widget::checkbox("", checked || partial)
        .size(18)
        .width(PICK)
        .spacing(0)
        .on_toggle_maybe(msg.map(|msg| move |_| msg.clone()));
    if partial {
        checkbox = checkbox.icon(iced::widget::checkbox::Icon {
            font: Font::MONOSPACE,
            code_point: '-',
            size: Some(iced::Pixels(18.0)),
            line_height: iced::widget::text::LineHeight::default(),
            shaping: iced::widget::text::Shaping::Basic,
        });
    }
    container(checkbox)
        .width(PICK)
        .height(32)
        .align_y(Alignment::Center)
        .into()
}
pub fn selection_bar(
    count: usize,
    delete: Option<Message>,
    clear: Message,
) -> Element<'static, Message> {
    if count == 0 {
        return iced::widget::Space::new(0, 0).into();
    }
    row![
        badge(&format!("已选择 {count} 项"), th::accent()),
        action("取消选择", None, Some(clear), Tone::Ghost),
        horizontal_space(),
        batch_delete(delete)
    ]
    .height(36)
    .width(360)
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}
pub fn selection_info(count: usize, clear: Message) -> Element<'static, Message> {
    row![
        badge(&format!("已选择 {count} 项"), th::accent()),
        action("取消选择", None, Some(clear), Tone::Ghost)
    ]
    .height(36)
    .width(280)
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}
pub fn batch_delete(delete: Option<Message>) -> Element<'static, Message> {
    action("批量删除", Some(Glyph::Delete), delete, Tone::DangerPrimary)
}
pub fn batch_prompt(names: &[String], description: &'static str, action: Message) -> Message {
    Message::RequestDelete(DeletePrompt {
        notice: false,
        name: String::new(),
        count: names.len(),
        description,
        action: Box::new(action),
    })
}
pub fn selectable_item<'a>(
    checked: bool,
    select: Message,
    open: Option<Message>,
    content: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    motion::open_row(
        open,
        motion::list_row(
            container(
                row![pick(checked, false, Some(select)), content.into()]
                    .spacing(GAP)
                    .align_y(Alignment::Center),
            )
            .padding([density().padding(), 16])
            .height(density().height())
            .width(Fill)
            .align_y(Alignment::Center)
            .style(move |_| container::Style {
                background: checked.then(|| th::list_selected().into()),
                ..Default::default()
            }),
        ),
    )
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortBy {
    Name,
    Time,
    Status,
    Return,
    Drawdown,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Sort {
    pub by: SortBy,
    pub descending: bool,
}
impl Default for Sort {
    fn default() -> Self {
        Self {
            by: SortBy::Time,
            descending: true,
        }
    }
}
impl Sort {
    pub fn select(&mut self, by: SortBy) {
        if self.by == by {
            self.descending = !self.descending;
        } else {
            self.by = by;
            self.descending = matches!(by, SortBy::Time | SortBy::Return);
        }
    }
    fn compare(&self, a: &Order, b: &Order) -> std::cmp::Ordering {
        let directional = |order: std::cmp::Ordering| {
            if self.descending {
                order.reverse()
            } else {
                order
            }
        };
        let metric = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => directional(a.total_cmp(&b)),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        };
        let primary = match self.by {
            SortBy::Name => directional(a.name.cmp(&b.name)),
            SortBy::Time => directional(a.time.cmp(&b.time)),
            SortBy::Status => directional(a.status.cmp(&b.status)),
            SortBy::Return => metric(a.total_return, b.total_return),
            SortBy::Drawdown => metric(a.max_drawdown, b.max_drawdown),
        };
        primary
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| b.time.cmp(&a.time))
    }
}
pub struct Order {
    name: String,
    time: i64,
    status: u8,
    total_return: Option<f64>,
    max_drawdown: Option<f64>,
}
impl Order {
    pub fn new(name: impl AsRef<str>, time: i64, status: u8) -> Self {
        Self {
            name: name.as_ref().to_lowercase(),
            time,
            status,
            total_return: None,
            max_drawdown: None,
        }
    }
    pub fn metrics(mut self, total_return: Option<f64>, max_drawdown: Option<f64>) -> Self {
        self.total_return = total_return.filter(|v| v.is_finite());
        self.max_drawdown = max_drawdown.filter(|v| v.is_finite());
        self
    }
    pub fn empty() -> Self {
        Self::new("", 0, 0)
    }
}
pub struct Rows<'a>(Vec<(u64, Order, Element<'a, Message>)>);
impl<'a> Rows<'a> {
    pub fn new() -> Self {
        Self(vec![])
    }
    pub fn push(mut self, id: u64, order: Order, content: Element<'a, Message>) -> Self {
        self.0.push((id, order, motion::identity(id, content)));
        self
    }
}
pub fn sorted_table<'a>(
    header: impl Into<Element<'a, Message>>,
    mut rows: Rows<'a>,
    sort: Sort,
) -> Element<'a, Message> {
    rows.0
        .sort_by(|a, b| sort.compare(&a.1, &b.1).then_with(|| a.0.cmp(&b.0)));
    table(
        header,
        iced::widget::keyed_column(rows.0.into_iter().map(|(id, _, content)| (id, content)))
            .width(Fill),
    )
}
pub fn sort_header(
    label: &'static str,
    width: impl Into<Length>,
    sort: Sort,
    by: SortBy,
    msg: Message,
) -> Element<'static, Message> {
    let color = if sort.by == by {
        th::accent()
    } else {
        th::dim()
    };
    let arrow = if sort.by == by && !sort.descending {
        Glyph::ChevronUp
    } else {
        Glyph::ChevronDown
    };
    motion::button(
        row![
            text(label).size(11).color(color),
            ui::glyph(
                arrow,
                11.0,
                if sort.by == by {
                    color
                } else {
                    th::alpha(color, 0.35)
                }
            )
        ]
        .spacing(6)
        .align_y(Alignment::Center),
        Tone::Ghost,
    )
    .width(width)
    .height(26)
    .padding(0)
    .radius(5.0)
    .on_press(msg)
    .into()
}
pub fn name_time_header(
    label: &'static str,
    sort: Sort,
    name: Message,
    time: Message,
) -> Element<'static, Message> {
    row![
        sort_header(label, Length::Shrink, sort, SortBy::Name, name),
        sort_header("时间", Length::Shrink, sort, SortBy::Time, time)
    ]
    .spacing(18)
    .width(Fill)
    .into()
}
pub fn status_rank(status: &str) -> u8 {
    match status {
        "running" => 0,
        "ready" => 1,
        "completed" => 2,
        "cancelled" => 3,
        "interrupted" => 3,
        "timed_out" => 4,
        "failed" => 5,
        "invalid_report" => 6,
        _ => 7,
    }
}

#[derive(Debug, Clone)]
pub struct DeletePrompt {
    pub count: usize,
    pub notice: bool,
    pub name: String,
    pub description: &'static str,
    pub action: Box<Message>,
}
pub fn request_delete(
    name: impl Into<String>,
    description: &'static str,
    action: Message,
) -> Message {
    Message::RequestDelete(DeletePrompt {
        count: 1,
        notice: false,
        name: name.into(),
        description,
        action: Box::new(action),
    })
}
impl DeletePrompt {
    pub fn notice(message: String) -> Self {
        Self {
            count: 0,
            notice: true,
            name: message,
            description: "",
            action: Box::new(Message::CancelDelete),
        }
    }
}
pub fn delete_modal<'a>(
    body: Element<'a, Message>,
    prompt: &'a DeletePrompt,
) -> Element<'a, Message> {
    use iced::widget::{mouse_area, opaque, stack};
    let backdrop = opaque(
        mouse_area(
            container(horizontal_space())
                .width(Fill)
                .height(Fill)
                .style(|_| container::Style {
                    background: Some(th::alpha(Color::BLACK, 0.58).into()),
                    ..Default::default()
                }),
        )
        .on_press(Message::CancelDelete),
    );
    let panel = container(
        column![
            row![
                container(ui::glyph(
                    if prompt.notice {
                        Glyph::Log
                    } else {
                        Glyph::Delete
                    },
                    20.0,
                    if prompt.notice {
                        th::accent()
                    } else {
                        th::down()
                    }
                ))
                .padding(10)
                .style(|_| container::Style {
                    background: Some(
                        th::alpha(
                            if prompt.notice {
                                th::accent()
                            } else {
                                th::down()
                            },
                            0.12
                        )
                        .into()
                    ),
                    border: Border::default().rounded(10),
                    ..Default::default()
                }),
                text(if prompt.notice {
                    "运行提示".into()
                } else {
                    format!("删除 {} 项", prompt.count)
                })
                .size(20),
                horizontal_space(),
                if prompt.notice {
                    horizontal_space().into()
                } else {
                    action("×", None, Some(Message::CancelDelete), Tone::Ghost)
                }
            ]
            .spacing(12)
            .align_y(Alignment::Center),
            container(
                iced::widget::scrollable(
                    text(if prompt.notice {
                        &prompt.name
                    } else {
                        prompt.description
                    })
                    .size(14)
                )
                .height(Length::Shrink)
            )
            .max_height(156),
            row![
                horizontal_space(),
                if prompt.notice {
                    horizontal_space().into()
                } else {
                    action(
                        "移入回收站",
                        None,
                        Some(Message::RecycleDelete),
                        Tone::Secondary,
                    )
                },
                action(
                    if prompt.notice {
                        "知道了"
                    } else {
                        "彻底删除"
                    },
                    None,
                    Some(Message::ConfirmDelete),
                    if prompt.notice {
                        Tone::Primary
                    } else {
                        Tone::DangerPrimary
                    }
                )
            ]
            .spacing(10)
        ]
        .spacing(18),
    )
    .padding(24)
    .width(Fill)
    .max_width(490)
    .style(|_| container::Style {
        background: Some(th::panel().into()),
        text_color: Some(th::text()),
        border: Border {
            radius: 14.0.into(),
            width: 1.0,
            color: th::border(),
        },
        shadow: iced::Shadow {
            color: th::alpha(Color::BLACK, 0.25),
            offset: iced::Vector::new(0.0, 12.0),
            blur_radius: 32.0,
        },
    });
    let dialog = container(opaque(panel))
        .padding(24)
        .center_x(Fill)
        .center_y(Fill);
    stack![body, backdrop, dialog]
        .width(Fill)
        .height(Fill)
        .into()
}

pub fn confirmed_action(action: Message, mode: crate::deletion::Mode) -> Message {
    use crate::{backtest, jupyter, paper};
    match action {
        Message::Backtest(backtest::Msg::DeleteSource(choice)) => Message::Backtest(
            backtest::Msg::DeleteMany(vec![backtest::DeleteTarget::Source(choice)], mode),
        ),
        Message::Backtest(backtest::Msg::DeleteReport(folder)) => Message::Backtest(
            backtest::Msg::DeleteMany(vec![backtest::DeleteTarget::Report(folder)], mode),
        ),
        Message::Backtest(backtest::Msg::DeleteMany(targets, _)) => {
            Message::Backtest(backtest::Msg::DeleteMany(targets, mode))
        }
        Message::Paper(paper::Msg::Delete(id)) => {
            Message::Paper(paper::Msg::DeleteMany(vec![id], mode))
        }
        Message::Paper(paper::Msg::DeleteMany(ids, _)) => {
            Message::Paper(paper::Msg::DeleteMany(ids, mode))
        }
        Message::Jupyter(jupyter::Msg::Delete(notebook)) => {
            Message::Jupyter(jupyter::Msg::DeleteMany(vec![notebook], mode))
        }
        Message::Jupyter(jupyter::Msg::DeleteMany(notebooks, _)) => {
            Message::Jupyter(jupyter::Msg::DeleteMany(notebooks, mode))
        }
        action => action,
    }
}

#[cfg(test)]
mod delete_tests {
    use super::*;
    #[test]
    fn batch_prompt_keeps_a_count_instead_of_joining_filenames_and_binds_the_selected_mode() {
        let names: Vec<_> = (0..24).map(|_| "script.py".to_owned()).collect();
        let action = Message::Backtest(crate::backtest::Msg::DeleteMany(
            vec![crate::backtest::DeleteTarget::Report("fixture".into())],
            crate::deletion::Mode::Recycle,
        ));
        let Message::RequestDelete(prompt) = batch_prompt(&names, "包含输出和日志", action)
        else {
            panic!()
        };
        assert_eq!(prompt.count, 24);
        assert!(prompt.name.is_empty());
        let action = confirmed_action(*prompt.action, crate::deletion::Mode::Permanent);
        assert!(matches!(
            action,
            Message::Backtest(crate::backtest::Msg::DeleteMany(
                _,
                crate::deletion::Mode::Permanent
            ))
        ));
    }
}

pub fn processing_layer(body: Element<'_, Message>, busy: bool) -> Element<'_, Message> {
    if !busy {
        return body;
    }
    let backdrop = iced::widget::opaque(
        container(horizontal_space())
            .width(Fill)
            .height(Fill)
            .style(|_| container::Style {
                background: Some(th::alpha(th::bg(), 0.8).into()),
                ..Default::default()
            }),
    );
    let message = container(
        row![motion::spinner(), text("正在处理…").size(15)]
            .spacing(12)
            .align_y(Alignment::Center),
    )
    .padding(24)
    .style(|_| container::Style {
        background: Some(th::panel().into()),
        border: Border::default().rounded(10),
        ..Default::default()
    });
    iced::widget::stack![
        motion::overlay_gate(true, body),
        backdrop,
        container(message).center_x(Fill).center_y(Fill)
    ]
    .into()
}
pub fn delete_layer<'a>(
    body: Element<'a, Message>,
    prompt: Option<&'a DeletePrompt>,
) -> Element<'a, Message> {
    // 始终保留相同的根结构，弹窗不重建列表和滚动状态。
    let body = motion::overlay_gate(prompt.is_some(), body);
    if let Some(prompt) = prompt {
        delete_modal(body, prompt)
    } else {
        iced::widget::stack![body].width(Fill).height(Fill).into()
    }
}
pub fn actions(
    run: Option<Element<'static, Message>>,
    logs: Option<Element<'static, Message>>,
    delete: Element<'static, Message>,
) -> Element<'static, Message> {
    // 启停状态、脚本可用性变化时，日志和删除仍固定在同一列。
    row![
        container(run.unwrap_or_else(|| horizontal_space().into())).width(180),
        container(logs.unwrap_or_else(|| horizontal_space().into())).width(52),
        container(delete).width(52)
    ]
    .spacing(8)
    .align_y(Alignment::Center)
    .width(ACTIONS)
    .into()
}
pub fn run_actions(start: Message, stop: Option<Message>) -> Element<'static, Message> {
    let mut controls = row![action("开始", Some(Glyph::Play), Some(start), Tone::Soft)]
        .spacing(4)
        .align_y(Alignment::Center);
    if let Some(stop) = stop {
        controls = controls.push(icon(Glyph::Stop, "停止运行", Some(stop), false));
    }
    controls.into()
}
pub fn back(label: &'static str, msg: Message) -> Element<'static, Message> {
    motion::button(
        row![
            ui::glyph(Glyph::Undo, 14.0, th::accent()),
            text(label).size(13)
        ]
        .spacing(6)
        .align_y(Alignment::Center),
        Tone::Soft,
    )
    .height(32)
    .padding([6, 12])
    .radius(7.0)
    .on_press(msg)
    .into()
}
pub fn key<T: std::hash::Hash + ?Sized>(kind: u8, value: &T) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    kind.hash(&mut hash);
    value.hash(&mut hash);
    hash.finish()
}

pub fn search<'a>(
    placeholder: &'a str,
    value: &'a str,
    on_input: impl Fn(String) -> Message + 'a,
) -> Element<'a, Message> {
    text_input(placeholder, value)
        .on_input(on_input)
        .size(12)
        .padding([9, 12])
        .width(280)
        .style(|_, status| text_input::Style {
            background: th::panel().into(),
            border: Border {
                radius: 6.0.into(),
                width: 1.0,
                color: if matches!(status, text_input::Status::Focused) {
                    th::alpha(th::accent(), 0.55)
                } else {
                    th::border()
                },
            },
            icon: th::dim(),
            placeholder: th::dim(),
            value: th::text(),
            selection: th::selected(),
        })
        .into()
}

pub fn toolbar<'a>(
    search: Element<'a, Message>,
    actions: impl Into<Element<'a, Message>>,
    width: f32,
) -> Element<'a, Message> {
    let search = container(search).height(38).align_y(Alignment::Center);
    if width < 880.0 {
        column![search, actions.into()]
            .spacing(10)
            .width(Fill)
            .into()
    } else {
        row![search, horizontal_space(), actions.into()]
            .spacing(12)
            .align_y(Alignment::Center)
            .width(Fill)
            .into()
    }
}

pub fn matches(query: &str, fields: &[&str]) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty() || fields.iter().any(|s| s.to_lowercase().contains(&query))
}
pub fn action(
    label: &'static str,
    glyph: Option<Glyph>,
    msg: Option<Message>,
    tone: Tone,
) -> Element<'static, Message> {
    let mut content = row![].spacing(6).align_y(Alignment::Center);
    if let Some(glyph) = glyph {
        let color = if msg.is_none() {
            th::alpha(th::dim(), 0.45)
        } else if matches!(tone, Tone::Primary | Tone::DangerPrimary) {
            Color::WHITE
        } else if matches!(tone, Tone::Soft) {
            th::accent()
        } else {
            th::dim()
        };
        content = content.push(ui::glyph(glyph, 14.0, color));
    }
    content = content.push(text(label).size(13));
    motion::button(content, tone)
        .height(36)
        .padding([8, 12])
        .radius(7.0)
        .on_press_maybe(msg)
        .into()
}
pub fn icon(
    glyph: Glyph,
    description: impl Into<String>,
    msg: Option<Message>,
    danger: bool,
) -> Element<'static, Message> {
    let button = motion::button(
        ui::glyph(
            glyph,
            15.0,
            if msg.is_some() {
                th::dim()
            } else {
                th::alpha(th::dim(), 0.45)
            },
        ),
        if danger { Tone::Danger } else { Tone::Ghost },
    )
    .width(40)
    .height(36)
    .padding([10, 12])
    .radius(7.0)
    .on_press_maybe(msg);
    tooltip(
        button,
        container(text(description.into()).size(11))
            .padding([6, 9])
            .style(|_| container::Style {
                background: Some(th::surface().into()),
                text_color: Some(th::text()),
                border: Border {
                    radius: 6.0.into(),
                    color: th::border(),
                    width: 1.0,
                },
                ..Default::default()
            }),
        tooltip::Position::Bottom,
    )
    .gap(6)
    .into()
}
pub fn badge(label: &str, color: Color) -> Element<'static, Message> {
    container(text(label.to_owned()).size(TEXT_SIZE).color(color))
        .padding([4, 8])
        .style(move |_| container::Style {
            background: Some(th::alpha(color, 0.09).into()),
            border: Border::default().rounded(5),
            ..Default::default()
        })
        .into()
}
pub fn name(title: String) -> Element<'static, Message> {
    tooltip(
        Element::new(ellipsis::Name::new(title.clone())),
        container(text(title).size(TEXT_SIZE).width(Length::Shrink))
            .max_width(480)
            .padding([8, 10])
            .style(|_| container::Style {
                background: Some(th::surface().into()),
                text_color: Some(th::text()),
                border: Border {
                    color: th::border(),
                    width: 1.0,
                    radius: 6.0.into(),
                },
                ..Default::default()
            }),
        tooltip::Position::Bottom,
    )
    .gap(6)
    .into()
}
pub fn label(value: &'static str, width: f32, right: bool) -> Element<'static, Message> {
    text(value)
        .size(11)
        .color(th::dim())
        .width(width)
        .align_x(if right {
            Alignment::End
        } else {
            Alignment::Start
        })
        .into()
}
pub fn numeric(value: String, width: f32, color: Color) -> Element<'static, Message> {
    text(value)
        .size(TEXT_SIZE)
        .color(color)
        .width(width)
        .align_x(Alignment::Start)
        .into()
}
pub fn table_header<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding([11, 16])
        .width(Fill)
        .style(|_| container::Style {
            background: Some(th::mix(th::panel(), th::surface(), 0.45).into()),
            border: Border {
                radius: iced::border::Radius {
                    top_left: 9.0,
                    top_right: 9.0,
                    ..Default::default()
                },
                ..Default::default()
            },
            ..Default::default()
        })
        .into()
}
pub fn item<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    motion::list_row(
        container(content)
            .padding([density().padding(), 16])
            .height(density().height() + 8)
            .width(Fill)
            .align_y(Alignment::Center),
    )
}
pub fn table<'a>(
    header: impl Into<Element<'a, Message>>,
    rows: impl Into<Element<'a, Message>>,
) -> Element<'a, Message> {
    container(column![table_header(header), rows.into()])
        .padding(1)
        .width(Fill)
        .style(|_| container::Style {
            background: Some(th::panel().into()),
            border: Border {
                width: 1.0,
                color: th::alpha(th::border(), 0.8),
                radius: 10.0.into(),
            },
            ..Default::default()
        })
        .into()
}
pub fn empty(message: &'static str) -> Element<'static, Message> {
    // Keyed Column 直接 diff 子项，空状态和正常行必须保留相同的根控件类型。
    motion::list_row(
        container(text(message).size(12).color(th::dim()))
            .padding([35, 20])
            .center_x(Fill),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metrics_sort_numerically_in_both_directions_and_keep_missing_values_last() {
        let values = [
            Order::new("large", 1, 2).metrics(Some(1.2), Some(0.35)),
            Order::new("small", 1, 2).metrics(Some(0.09), Some(0.01)),
            Order::new("negative", 1, 2).metrics(Some(-0.2), Some(0.1)),
            Order::new("zero", 1, 2).metrics(Some(0.0), Some(0.0)),
            Order::new("pending", 1, 1),
            Order::new("invalid", 1, 2).metrics(Some(f64::NAN), Some(f64::INFINITY)),
        ];
        let ids = |sort: Sort| {
            let mut ids: Vec<_> = (0..values.len()).collect();
            ids.sort_by(|a, b| sort.compare(&values[*a], &values[*b]));
            ids
        };
        let mut sort = Sort::default();
        sort.select(SortBy::Return);
        assert_eq!(ids(sort), vec![0, 1, 3, 2, 5, 4]);
        sort.select(SortBy::Return);
        assert_eq!(ids(sort), vec![2, 3, 1, 0, 5, 4]);
        sort.select(SortBy::Drawdown);
        assert_eq!(ids(sort), vec![3, 1, 2, 0, 5, 4]);
        sort.select(SortBy::Drawdown);
        assert_eq!(ids(sort), vec![0, 2, 1, 3, 5, 4]);
        assert_eq!(
            serde_json::from_str::<Sort>(&serde_json::to_string(&sort).unwrap()).unwrap(),
            sort
        );
    }

    #[test]
    fn search_accepts_chinese_case_insensitive_symbols_and_empty_queries() {
        let fields = ["均线策略.py", "BTC-USDT-SWAP", "15m"];
        assert!(matches("均线", &fields));
        assert!(matches("  btc-usdt  ", &fields));
        assert!(matches("15M", &fields));
        assert!(matches("", &fields));
        assert!(!matches("ETH", &fields));
    }
    use iced::{advanced::widget::Tree, widget::keyed_column};
    #[test]
    fn selection_is_bound_to_ids_and_select_all_handles_partial_selection() {
        let mut selected = Selection::default();
        selected.update(Select::Toggle(12));
        assert!(selected.has(12) && !selected.has(13));
        selected.update(Select::All(vec![11, 12, 13]));
        assert!([11, 12, 13].iter().all(|id| selected.has(*id)));
        selected.update(Select::All(vec![13, 11, 12]));
        assert!([11, 12, 13].iter().all(|id| !selected.has(*id)));
        selected.update(Select::Toggle(12));
        selected.update(Select::All(vec![13, 14]));
        assert!(selected.has(12) && selected.has(13) && selected.has(14));
        selected.remove(13);
        assert!(!selected.has(13) && selected.has(12));
        selected.update(Select::Clear);
        assert!(!selected.has(12) && !selected.has(14));
    }

    #[test]
    fn sorting_toggles_direction_and_orders_names_times_and_statuses_with_stable_ties() {
        let values = [
            Order::new("beta.py", 100, 0),
            Order::new("Alpha.py", 300, 5),
            Order::new("alpha.py", 200, 2),
        ];
        let ids = |sort: Sort| {
            let mut indexes = vec![0usize, 1, 2];
            indexes.sort_by(|a, b| sort.compare(&values[*a], &values[*b]));
            indexes
        };
        let mut sort = Sort::default();
        assert_eq!(ids(sort), vec![1, 2, 0]);
        sort.select(SortBy::Time);
        assert_eq!(ids(sort), vec![0, 2, 1]);
        sort.select(SortBy::Name);
        assert_eq!(ids(sort), vec![1, 2, 0]);
        sort.select(SortBy::Name);
        assert_eq!(ids(sort), vec![0, 1, 2]);
        sort.select(SortBy::Status);
        assert_eq!(ids(sort), vec![0, 2, 1]);
        sort.select(SortBy::Status);
        assert_eq!(ids(sort), vec![1, 2, 0]);
    }

    #[test]
    fn empty_loading_rows_and_filtering_reconcile_without_incompatible_state() {
        let empty_list: Element<Message> = keyed_column([(u64::MAX, empty("正在读取…"))]).into();
        let loaded_list: Element<Message> = keyed_column([
            (key(0, "first"), item(text("first"))),
            (key(0, "second"), item(text("second"))),
        ])
        .into();
        let mut tree = Tree::new(&empty_list);
        tree.diff(&loaded_list);
        assert_eq!(tree.children.len(), 2);
        tree.diff(&empty_list);
        assert_eq!(tree.children.len(), 1);
        tree.diff(&loaded_list);
        assert_eq!(tree.children.len(), 2);
    }
}
