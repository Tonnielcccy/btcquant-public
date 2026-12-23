//! 标的切换面板。
//!
//! 为什么是"搜索面板"而不是一排预设标签：交易所上有上千个产品，
//! 写死几个标签等于把"能不能看某个标的"交给发版节奏。搜到就能切，
//! 切过去服务端会按需取行情并补实时订阅（见 `market-svc/src/hub.rs`）。
//!
//! 这层只负责交互与展示：查询串直接交给 `/api/search`，排序规则
//! 在服务端（`server-core/src/symbols.rs`），这样界面和 Python SDK
//! 将来可以共用同一份"人话 → instId"的解析。

use iced::widget::{
    container, horizontal_space, mouse_area, opaque, row, scrollable, text, text_input, Space,
};
use iced::{Alignment, Border, Element, Fill, Length, Task};

use crate::client::SymbolDto;
use crate::model::{Inst, LoadState, Page};
use crate::settings::Section;
use crate::{motion, theme as th, ui, App, Message};

/// 搜索框 id：打开面板时要把焦点抢过来，否则用户得先点一下输入框。
pub const INPUT_ID: &str = "symbol-search";
const LIST_ID: &str = "symbol-results";

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum Target {
    #[default]
    Market,
    History,
    Collection,
}

#[derive(Debug, Default)]
pub struct State {
    pub open: bool,
    target: Target,
    batch: Option<Vec<String>>,
    pub query: String,
    pub hits: Vec<SymbolDto>,
    pub load: LoadState,
    /// 键盘高亮行
    pub cursor: usize,
    pub request: u64,
}

#[derive(Debug, Clone)]
pub enum Msg {
    Open,
    OpenBatch,
    ApplyBatch,
    ClearBatch,
    RemoveBatch(String),
    Close,
    Query(String),
    Search(u64, String),
    Focus(u64),
    /// 结果到达。带上当时的查询串，用来丢弃"打字太快"造成的过期响应。
    Loaded(u64, String, Result<Vec<SymbolDto>, String>),
    /// 键盘上下移动
    Move(i32),
    /// 回车 = 选中高亮行
    Submit,
    /// 选中第 n 行
    Pick(usize),
}

impl App {
    fn symbol_target(&self) -> Target {
        if self.page == Page::Settings && self.settings_section == Section::History {
            if self.downloads.tab == crate::download::Tab::Collection {
                Target::Collection
            } else {
                Target::History
            }
        } else {
            Target::Market
        }
    }

    pub(crate) fn update_symbol(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::ApplyBatch | Msg::ClearBatch | Msg::RemoveBatch(_) => {
                if !self.symbol.open
                    || self.symbol.target != Target::History
                    || self.symbol_target() != Target::History
                {
                    return Task::none();
                }
                if let Some(batch) = &mut self.symbol.batch {
                    match msg {
                        Msg::ApplyBatch if !batch.is_empty() => {
                            self.symbol.open = false;
                            let ids = std::mem::take(batch);
                            return self.update_download(crate::download::Msg::SelectMany(ids));
                        }
                        Msg::ClearBatch => batch.clear(),
                        Msg::RemoveBatch(id) => batch.retain(|item| item != &id),
                        _ => {}
                    }
                }
                Task::none()
            }
            Msg::Open | Msg::OpenBatch => {
                self.timeframe_open = false;
                self.indicators_open = false;
                if self.symbol.open {
                    return Task::none();
                }
                self.symbol.target = self.symbol_target();
                self.symbol.batch = (self.symbol.target == Target::History
                    && matches!(msg, Msg::OpenBatch))
                .then(|| self.downloads.selection());
                self.symbol.open = true;
                self.symbol.cursor = 0;
                self.symbol.query.clear();
                self.symbol.load = LoadState::Loading;
                self.symbol.hits.clear();
                self.symbol.request += 1;
                let request = self.symbol.request;
                Task::batch([
                    crate::load_symbols(request, String::new()),
                    Task::perform(
                        async move {
                            tokio::time::sleep(std::time::Duration::from_millis(30)).await;
                            request
                        },
                        |request| Message::Symbol(Msg::Focus(request)),
                    ),
                ])
            }
            Msg::Close => {
                self.symbol.open = false;
                Task::none()
            }
            Msg::Query(query) => {
                if !self.symbol.open || query == self.symbol.query {
                    return Task::none();
                }
                self.symbol.query = query.clone();
                self.symbol.cursor = 0;
                self.symbol.load = LoadState::Loading;
                self.symbol.hits.clear();
                self.symbol.request += 1;
                let request = self.symbol.request;
                Task::perform(
                    async move {
                        tokio::time::sleep(std::time::Duration::from_millis(180)).await;
                        (request, query)
                    },
                    |(request, query)| Message::Symbol(Msg::Search(request, query)),
                )
            }
            Msg::Focus(request) => {
                if self.symbol.open && request == self.symbol.request {
                    text_input::focus(text_input::Id::new(INPUT_ID))
                } else {
                    Task::none()
                }
            }
            Msg::Search(request, query) => {
                if !self.symbol.open || request != self.symbol.request || query != self.symbol.query
                {
                    return Task::none();
                }
                crate::load_symbols(request, query)
            }
            Msg::Loaded(request, query, result) => {
                // 过期响应：用户已经改了查询串，这份结果对应的是旧输入
                if !self.symbol.open || request != self.symbol.request || query != self.symbol.query
                {
                    return Task::none();
                }
                match result {
                    Ok(hits) => {
                        self.symbol.hits = hits;
                        self.symbol.load = LoadState::Ready;
                        self.symbol.cursor = 0;
                    }
                    Err(error) => {
                        crate::log_line(&format!("标的搜索失败：{error}"));
                        self.symbol.hits.clear();
                        self.symbol.load = LoadState::Failed(error);
                    }
                }
                scrollable::snap_to(
                    scrollable::Id::new(LIST_ID),
                    scrollable::RelativeOffset::START,
                )
            }
            Msg::Move(delta) => {
                if !self.symbol.open
                    || !matches!(self.symbol.load, LoadState::Ready)
                    || self.symbol.hits.is_empty()
                {
                    return Task::none();
                }
                let last = self.symbol.hits.len() as i32 - 1;
                let next = (self.symbol.cursor as i32 + delta).clamp(0, last);
                self.symbol.cursor = next as usize;
                let offset = self.symbol.cursor as f32 / (self.symbol.hits.len() - 1).max(1) as f32;
                scrollable::snap_to(
                    scrollable::Id::new(LIST_ID),
                    scrollable::RelativeOffset { x: 0.0, y: offset },
                )
            }
            Msg::Submit => {
                // 回车是全局绑定（输入框里回车也走 on_submit，会重复触发），
                // 面板没开时它必须什么都不做——否则在 Notebook 里回车
                // 会拿上一次的搜索结果把图换掉
                if !self.symbol.open {
                    return Task::none();
                }
                let cursor = self.symbol.cursor;
                // 输入框和全局快捷键都可能提交回车。多选时只添加一次。
                if self.symbol.batch.as_ref().is_some_and(|ids| {
                    self.symbol
                        .hits
                        .get(cursor)
                        .is_some_and(|hit| ids.contains(&hit.inst_id))
                }) {
                    return Task::none();
                }
                self.update_symbol(Msg::Pick(cursor))
            }
            Msg::Pick(index) => {
                if !self.symbol.open || !matches!(self.symbol.load, LoadState::Ready) {
                    return Task::none();
                }
                let Some(hit) = self.symbol.hits.get(index).cloned() else {
                    return Task::none();
                };
                if self.symbol.target != self.symbol_target() {
                    self.symbol.open = false;
                    return Task::none();
                }
                if let Some(ids) = &mut self.symbol.batch {
                    if ids.contains(&hit.inst_id) {
                        ids.retain(|inst| inst != &hit.inst_id);
                    } else if ids.len() < 50 {
                        ids.push(hit.inst_id);
                    }
                    return Task::none();
                }
                if self.symbol.target == Target::Collection {
                    if !hit.is_live() || hit.collected == Some(true) {
                        return Task::none();
                    }
                    self.symbol.open = false;
                    return self
                        .update_download(crate::download::Msg::Collection(hit.inst_id, true));
                }
                self.symbol.open = false;
                if self.symbol.target == Target::History {
                    // 指定下载品种时不变更图表、订阅或采集状态。
                    return self.update_download(crate::download::Msg::Instrument(hit.inst_id));
                }
                let inst = Inst::new(&hit.inst_id);
                crate::log_line(&format!(
                    "标的切换 → {}（{}，{}）",
                    hit.inst_id,
                    hit.pair(),
                    hit.kind_label()
                ));
                let task = self.switch_inst(inst);
                self.collected = hit.collected;
                self.apply_tick_size(hit.tick_sz.as_deref());
                task
            }
        }
    }

    /// 顶栏那个可点的标的名字。
    pub(crate) fn symbol_pill(&self) -> Element<'_, Message> {
        let label = row![
            text(self.inst.pair()).size(13).color(th::text()),
            text(self.inst.kind_label())
                .size(9)
                .color(th::alpha(th::dim(), 0.9)),
            iced::widget::canvas(crate::icon::Icon::new(
                crate::icon::Glyph::ChevronDown,
                10.0,
                th::dim()
            ))
            .width(10)
            .height(10),
        ]
        .spacing(5)
        .align_y(Alignment::Center);

        let button = motion::button(label, motion::Tone::Ghost)
            .padding([2, 6])
            .radius(6.0)
            .on_press(Message::Symbol(Msg::Open));

        iced::widget::tooltip(
            button,
            text("切换标的（Ctrl+K）：可搜索交易所上任意产品，例如 XAU、ETH-USDT、SOL")
                .size(11)
                .width(320),
            iced::widget::tooltip::Position::Bottom,
        )
        .gap(6)
        .padding(8)
        .style(|_: &iced::Theme| container::Style {
            background: Some(th::panel().into()),
            text_color: Some(th::text()),
            border: Border {
                width: 1.0,
                color: th::border(),
                radius: 6.0.into(),
            },
            ..Default::default()
        })
        .into()
    }

    /// 搜索面板本身（含压暗背景）。
    pub(crate) fn symbol_view(&self) -> Element<'_, Message> {
        let history = self.symbol.target != Target::Market;
        let input = text_input(
            if history {
                "搜索品种，如 ETH、BTC、XAU"
            } else {
                "搜标的：BTC、ETH-USDT、XAU、SOL-USDT-SWAP…"
            },
            &self.symbol.query,
        )
        .id(text_input::Id::new(INPUT_ID))
        .size(13)
        .padding([8, 10])
        .on_input(|q| Message::Symbol(Msg::Query(q)))
        // 回车 = 选中当前高亮行；输入框内的回车不该被当成"确认输入"
        .on_submit(Message::Symbol(Msg::Submit))
        .style(|theme, status| {
            let mut style = text_input::default(theme, status);
            style.background = th::surface().into();
            style.border.radius = 8.0.into();
            style.border.color = if matches!(status, text_input::Status::Focused) {
                th::accent()
            } else {
                th::border()
            };
            style.value = th::text();
            style.placeholder = th::dim();
            style
        });

        let mut list = iced::widget::column![].spacing(2).width(Fill);
        match &self.symbol.load {
            LoadState::Loading if self.symbol.hits.is_empty() => {
                list = list.push(self.symbol_hint("正在搜索…".into()));
            }
            LoadState::Failed(error) => {
                list = list.push(self.symbol_hint(format!("搜索失败：{error}")));
            }
            _ => {}
        }
        for (index, hit) in self.symbol.hits.iter().enumerate() {
            list = list.push(self.symbol_row(index, hit));
        }
        if self.symbol.hits.is_empty()
            && !matches!(self.symbol.load, LoadState::Loading | LoadState::Failed(_))
        {
            list = list.push(self.symbol_hint(
                "没有找到。可以只输币种（XAU、PAXG），或者输完整的 BTC-USDT。".into(),
            ));
        }

        let mut body = iced::widget::column![
            row![
                text(if self.symbol.target == Target::Collection {
                    "添加采集品种"
                } else if self.symbol.batch.is_some() {
                    "批量选择品种"
                } else if history {
                    "选择交易品种"
                } else {
                    "切换标的"
                })
                .size(15)
                .color(th::text()),
                horizontal_space(),
                motion::button(text("关闭").size(11), motion::Tone::Ghost)
                    .on_press(Message::Symbol(Msg::Close)),
            ]
            .align_y(Alignment::Center)
            .width(Fill),
            input,
            container(
                ui::vertical_scroll(list)
                    .id(scrollable::Id::new(LIST_ID))
                    .height(Length::Fixed(
                        (self.window_size.height
                            - if self.symbol.batch.is_some() {
                                344.0
                            } else {
                                212.0
                            })
                        .clamp(96.0, 320.0)
                    ))
            )
            .width(Fill),
        ];
        if let Some(ids) = &self.symbol.batch {
            {
                let mut picked = iced::widget::column![].spacing(2);
                for id in ids {
                    picked = picked.push(
                        motion::button(
                            row![
                                text(id.clone()).size(12),
                                horizontal_space(),
                                text("移除").color(th::dim()).size(12)
                            ],
                            motion::Tone::Ghost,
                        )
                        .width(Fill)
                        .padding([4, 10])
                        .on_press(Message::Symbol(Msg::RemoveBatch(id.clone()))),
                    );
                }
                body = body.push(ui::vertical_scroll(picked).height(Length::Fixed(78.0)));
            }
            body = body.push(
                row![
                    text(format!("已选 {} / 50", ids.len()))
                        .size(13)
                        .color(if ids.len() == 50 {
                            th::warn()
                        } else {
                            th::text()
                        }),
                    horizontal_space(),
                    motion::button(text("清空").size(13), motion::Tone::Ghost)
                        .padding([7, 12])
                        .on_press(Message::Symbol(Msg::ClearBatch)),
                    motion::button(text("确定").size(13), motion::Tone::Secondary)
                        .padding([7, 16])
                        .on_press_maybe(
                            (!ids.is_empty()).then_some(Message::Symbol(Msg::ApplyBatch))
                        )
                ]
                .align_y(Alignment::Center)
                .spacing(8),
            );
        }
        if !history {
            body = body.push(
                row![text("↑↓ 选择 · Enter 切换 · Esc 关闭")
                    .size(10)
                    .color(th::dim())]
                .width(Fill)
                .align_y(Alignment::Center),
            );
        }
        let body = body.spacing(10).width(Length::Fixed(
            (self.window_size.width - 80.0).clamp(280.0, 560.0),
        ));

        let panel = container(body).padding(16).style(|_| container::Style {
            background: Some(th::panel().into()),
            text_color: Some(th::text()),
            border: Border {
                color: th::border(),
                width: 1.0,
                radius: 14.0.into(),
            },
            shadow: iced::Shadow {
                color: th::alpha(iced::Color::BLACK, 0.18),
                offset: iced::Vector::new(0.0, 12.0),
                blur_radius: 32.0,
            },
            ..Default::default()
        });

        // 投一层压暗背景：面板之外点一下就关，和设置弹窗一致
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
            .on_press(Message::Symbol(Msg::Close)),
        );

        iced::widget::stack![
            backdrop,
            container(opaque(panel))
                .padding(24)
                .center_x(Fill)
                .center_y(Fill)
                .width(Fill)
                .height(Fill),
        ]
        .width(Fill)
        .height(Fill)
        .into()
    }

    fn symbol_row(&self, index: usize, hit: &SymbolDto) -> Element<'_, Message> {
        let selected = index == self.symbol.cursor;
        let badge: Element<'_, Message> = if hit.is_live() {
            Space::new(0, 0).into()
        } else {
            text("停牌").size(10).color(th::down()).into()
        };

        let content = if self.symbol.target != Target::Market {
            let label = if self.symbol.target == Target::Collection {
                if hit.collected == Some(true) {
                    "已添加"
                } else if hit.is_live() {
                    "添加"
                } else {
                    ""
                }
            } else if let Some(ids) = &self.symbol.batch {
                if ids.contains(&hit.inst_id) {
                    "已选"
                } else if ids.len() == 50 {
                    "已达上限"
                } else {
                    "选择"
                }
            } else {
                ""
            };
            row![
                text(hit.pair()).size(13).width(Fill).color(if selected {
                    th::accent()
                } else {
                    th::text()
                }),
                badge,
                text(hit.kind_label()).size(13).color(th::dim()),
                text(label).size(13).color(if label == "已选" {
                    th::accent()
                } else {
                    th::dim()
                }),
            ]
        } else {
            row![
                text(hit.pair())
                    .size(13)
                    .width(Length::Fixed(120.0))
                    .color(if selected { th::accent() } else { th::text() }),
                text(hit.inst_id.clone()).size(10).color(th::dim()),
                horizontal_space(),
                text(match hit.collected {
                    Some(true) => "已采集",
                    Some(false) => "临时行情",
                    None => "",
                })
                .size(10)
                .color(if hit.collected == Some(false) {
                    th::warn()
                } else {
                    th::dim()
                }),
                badge,
                text(hit.kind_label()).size(10).color(th::dim()),
            ]
        }
        .spacing(10)
        .align_y(Alignment::Center);

        mouse_area(
            container(content)
                .width(Fill)
                .padding([7, 10])
                .style(move |_| container::Style {
                    background: selected.then(|| th::selected().into()),
                    border: Border {
                        radius: 7.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
        )
        .on_press(Message::Symbol(Msg::Pick(index)))
        .into()
    }

    fn symbol_hint(&self, message: String) -> Element<'_, Message> {
        container(text(message).size(11).color(th::dim()))
            .padding([10, 4])
            .width(Fill)
            .into()
    }
}
