use super::*;
use crate::{catalog as c, icon::Glyph};
use iced::widget::{column, row, scrollable};
impl State {
    pub(super) fn list_view(&self, tz: i32, width: f32) -> Element<'_, Message> {
        let mut tools = row![c::action(
            "新建研究",
            Some(Glyph::NewFile),
            (!self.busy && !self.closing).then_some(Message::Jupyter(Msg::New)),
            Tone::Primary
        ),]
        .spacing(6)
        .align_y(Alignment::Center);
        let directory = Self::configured_directory();
        tools = tools
            .push(c::icon(
                Glyph::Folder,
                &format!(
                    "打开研究目录：{}",
                    crate::data::user_path(&directory).display()
                ),
                Some(Message::Jupyter(Msg::OpenDirectory)),
                false,
            ))
            .push(c::icon(
                Glyph::Refresh,
                "刷新列表",
                (!self.listing).then_some(Message::Jupyter(Msg::Refresh)),
                false,
            ));
        let toolbar = c::toolbar(
            c::search("搜索研究文件名", &self.search, |q| {
                Message::Jupyter(Msg::Search(q))
            }),
            tools,
            width,
        );
        let columns = row![
            c::sort_header(
                "研究文档",
                Fill,
                self.sort,
                c::SortBy::Name,
                Message::Jupyter(Msg::Sort(c::SortBy::Name))
            ),
            c::sort_header(
                "最近修改",
                166.0,
                self.sort,
                c::SortBy::Time,
                Message::Jupyter(Msg::Sort(c::SortBy::Time))
            ),
            c::sort_header(
                "状态",
                c::STATUS,
                self.sort,
                c::SortBy::Status,
                Message::Jupyter(Msg::Sort(c::SortBy::Status))
            ),
            c::label("操作", c::ACTIONS, false)
        ]
        .spacing(c::GAP);
        let mut rows = c::Rows::new();
        let mut visible = vec![];
        let mut chosen = vec![];
        let mut names = vec![];
        let mut can_delete = true;
        let mut shown = 0;
        for item in &self.items {
            if !c::matches(&self.search, &[item.notebook.filename()]) {
                continue;
            }
            shown += 1;
            let opened = self.notebook.as_ref() == Some(&item.notebook);
            let id = c::key(0, item.notebook.filename());
            let checked = self.selection.has(id);
            visible.push(id);
            if checked {
                chosen.push(item.notebook.clone());
                names.push(item.notebook.filename().to_owned());
                can_delete &= !opened && !self.listing;
            }
            let status = if opened {
                if self.closing {
                    "保存中"
                } else if self.busy {
                    "启动中"
                } else {
                    "已打开"
                }
            } else {
                "未打开"
            };
            let actions = c::actions(
                opened.then(|| {
                    c::action(
                        if self.running() {
                            "保存并关闭"
                        } else {
                            "关闭"
                        },
                        None,
                        (!self.closing && !self.busy && !self.rename_pending)
                            .then_some(Message::Jupyter(Msg::Close)),
                        Tone::Ghost,
                    )
                }),
                None,
                c::icon(
                    Glyph::Delete,
                    "删除文档",
                    (!opened && !self.listing).then_some(c::request_delete(
                        item.notebook.filename(),
                        "包含文档及其中保存的输出。",
                        Message::Jupyter(Msg::Delete(item.notebook.clone())),
                    )),
                    true,
                ),
            );
            rows = rows.push(
                c::key(0, item.notebook.filename()),
                c::Order::new(
                    item.notebook.filename(),
                    item.modified,
                    if opened { 0 } else { 2 },
                ),
                c::selectable_item(
                    checked,
                    Message::Jupyter(Msg::Select(c::Select::Toggle(id))),
                    (!self.closing && !self.busy)
                        .then_some(Message::Jupyter(Msg::Open(item.notebook.clone()))),
                    row![
                        c::name(item.notebook.filename().to_owned()),
                        text(crate::fmt::time(
                            item.modified,
                            tz,
                            crate::fmt::TimeStyle::Full
                        ))
                        .size(11)
                        .color(th::dim())
                        .width(166),
                        container(c::badge(
                            status,
                            if opened { th::accent() } else { th::dim() }
                        ))
                        .width(c::STATUS),
                        container(actions).width(c::ACTIONS)
                    ]
                    .spacing(c::GAP)
                    .align_y(Alignment::Center),
                ),
            );
        }
        let count = names.len();
        let all = !visible.is_empty() && count == visible.len();
        let columns = row![
            c::pick(
                all,
                count > 0 && !all,
                (!visible.is_empty())
                    .then_some(Message::Jupyter(Msg::Select(c::Select::All(visible))))
            ),
            columns
        ]
        .spacing(c::GAP)
        .align_y(Alignment::Center);
        let bulk = (count > 0 && can_delete).then(|| {
            c::batch_prompt(
                &names,
                "包含所选文档及其中保存的输出。",
                Message::Jupyter(Msg::DeleteMany(chosen, crate::deletion::Mode::Recycle)),
            )
        });
        let bar = c::selection_bar(count, bulk, Message::Jupyter(Msg::Select(c::Select::Clear)));
        if shown == 0 {
            rows = rows.push(
                u64::MAX,
                c::Order::empty(),
                c::empty(if self.listing {
                    "正在读取文档…"
                } else if !self.search.trim().is_empty() {
                    "没有找到匹配的研究文档。"
                } else {
                    "新建研究，或将 Notebook 保存到研究目录后刷新列表。"
                }),
            );
        }
        let mut body = column![toolbar].spacing(12).padding(20).height(Fill);
        if count > 0 {
            body = body.push(bar);
        }
        body = body.push(
            scrollable(c::sorted_table(columns, rows, self.sort))
                .id(iced::widget::scrollable::Id::new("btcq-research-list"))
                .style(th::scrollable_style)
                .width(Fill)
                .height(Fill),
        );
        if let Some(error) = &self.error {
            body = body.push(text(error).size(12).color(th::down()));
        }
        motion::reveal("research-list", body)
    }
}
