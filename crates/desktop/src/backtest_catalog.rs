use super::result_view::{number, status_color, status_label};
use super::*;
use crate::{catalog as c, icon::Glyph, motion::Tone};
use iced::widget::{column, container, row, text};
use iced::{Alignment, Fill};

impl State {
    pub(super) fn history_view<'a>(
        &'a self,
        script: &'a crate::script::State,
        tz: i32,
        width: f32,
    ) -> Element<'a, Message> {
        let compact = width < 1080.0;
        let mut tools = row![c::action(
            "新建策略",
            Some(Glyph::NewFile),
            (!script.running()).then_some(Message::Script(crate::script::Msg::New)),
            Tone::Primary
        )]
        .spacing(6)
        .align_y(Alignment::Center);
        tools = tools
            .push(c::icon(
                Glyph::Folder,
                "打开回测运行目录",
                Some(Message::Backtest(Msg::OpenRoot)),
                false,
            ))
            .push(c::icon(
                Glyph::Refresh,
                "刷新列表",
                (!self.history_loading).then_some(Message::Backtest(Msg::Refresh)),
                false,
            ));
        let name_header = if compact {
            c::name_time_header(
                "策略 / 回测记录",
                self.sort,
                Message::Backtest(Msg::Sort(c::SortBy::Name)),
                Message::Backtest(Msg::Sort(c::SortBy::Time)),
            )
        } else {
            c::sort_header(
                "策略 / 回测记录",
                Fill,
                self.sort,
                c::SortBy::Name,
                Message::Backtest(Msg::Sort(c::SortBy::Name)),
            )
        };
        let mut columns = row![name_header].spacing(c::GAP);
        if !compact {
            columns = columns.push(c::sort_header(
                "时间",
                154.0,
                self.sort,
                c::SortBy::Time,
                Message::Backtest(Msg::Sort(c::SortBy::Time)),
            ));
        }
        columns = columns
            .push(c::sort_header(
                "收益率",
                c::METRIC,
                self.sort,
                c::SortBy::Return,
                Message::Backtest(Msg::Sort(c::SortBy::Return)),
            ))
            .push(c::sort_header(
                "最大回撤",
                c::METRIC,
                self.sort,
                c::SortBy::Drawdown,
                Message::Backtest(Msg::Sort(c::SortBy::Drawdown)),
            ));
        columns = columns
            .push(c::sort_header(
                "状态",
                c::STATUS,
                self.sort,
                c::SortBy::Status,
                Message::Backtest(Msg::Sort(c::SortBy::Status)),
            ))
            .push(c::label("操作", c::ACTIONS, false));
        let query = self.search.trim().to_lowercase();
        let mut rows = c::Rows::new();
        let mut visible = vec![];
        let mut chosen = vec![];
        let mut names = vec![];
        let mut can_delete = true;
        let mut shown = 0usize;
        let mut sources: Vec<_> = script.choices().iter().collect();
        sources.sort_by_key(|c| !script.source_running(c));
        let mut seen = std::collections::HashSet::new();
        for choice in sources {
            if self
                .deleted
                .iter()
                .any(|e| e.hidden_sources.contains(&choice.key()))
            {
                continue;
            }
            let active = script.source_running(choice);
            let origin = crate::data::user_path(&choice.manifest.origin)
                .to_string_lossy()
                .to_lowercase();
            let has_report = self.choices.iter().any(|r| {
                r.origin
                    .as_ref()
                    .is_some_and(|o| crate::paper_store::same_path(o, &choice.manifest.origin))
            });
            let active_report_listed = self
                .choices
                .iter()
                .any(|r| script.run_folder() == Some(r.folder.as_path()));
            if !seen.insert(origin)
                || has_report && (!active || active_report_listed)
                || !choice.filename().to_lowercase().contains(&query)
            {
                continue;
            }
            shown += 1;
            let id = c::key(1, &choice.folder);
            let checked = self.selection.has(id);
            visible.push(id);
            if checked {
                chosen.push(DeleteTarget::Source(choice.clone()));
                names.push(choice.filename());
                can_delete &= !active;
            }
            let actions = c::actions(
                Some(if active {
                    c::action(
                        "停止",
                        Some(Glyph::Stop),
                        Some(Message::Script(crate::script::Msg::Cancel)),
                        Tone::Secondary,
                    )
                } else {
                    c::action(
                        "打开策略",
                        Some(Glyph::Play),
                        (!script.running())
                            .then_some(Message::Backtest(Msg::OpenStrategy(choice.clone()))),
                        Tone::Soft,
                    )
                }),
                None,
                c::icon(
                    Glyph::Delete,
                    "删除策略入口",
                    (!active).then_some(c::request_delete(
                        choice.filename(),
                        "包含策略副本及对应的输出、日志。",
                        Message::Backtest(Msg::DeleteSource(choice.clone())),
                    )),
                    true,
                ),
            );
            let date =
                crate::fmt::time(choice.manifest.imported_at, tz, crate::fmt::TimeStyle::Full);
            let mut cells = row![c::name(choice.filename())]
                .spacing(c::GAP)
                .align_y(Alignment::Center);
            if !compact {
                cells = cells.push(text(date).size(c::TEXT_SIZE).color(th::dim()).width(154));
            }
            cells = cells.push(c::numeric("—".into(), c::METRIC, th::dim()));
            cells = cells.push(c::numeric("—".into(), c::METRIC, th::dim()));
            cells = cells
                .push(
                    container(c::badge(
                        if active { "运行中" } else { "未回测" },
                        if active { th::accent() } else { th::dim() },
                    ))
                    .width(c::STATUS),
                )
                .push(container(actions).width(c::ACTIONS));
            rows = rows.push(
                c::key(1, &choice.folder),
                c::Order::new(
                    choice.filename(),
                    choice.manifest.imported_at,
                    if active { 0 } else { 1 },
                ),
                c::selectable_item(
                    checked,
                    Message::Backtest(Msg::SelectRows(c::Select::Toggle(id))),
                    Some(Message::Backtest(Msg::OpenStrategy(choice.clone()))),
                    cells,
                ),
            );
        }
        for choice in &self.choices {
            if !format!("{} {} {}", choice.label, choice.inst, choice.timeframe)
                .to_lowercase()
                .contains(&query)
            {
                continue;
            }
            shown += 1;
            let id = c::key(2, &choice.folder);
            let checked = self.selection.has(id);
            visible.push(id);
            if checked {
                chosen.push(DeleteTarget::Report(choice.folder.clone()));
                names.push(format!(
                    "{} · {}",
                    choice.label,
                    crate::fmt::time(choice.created_at, tz, crate::fmt::TimeStyle::Full)
                ));
                can_delete &= choice.status != "running";
            }
            let actions = c::actions(
                Some(if choice.status == "running" {
                    c::action(
                        if self.stopping.contains(&choice.folder) {
                            "停止中…"
                        } else {
                            "停止"
                        },
                        Some(Glyph::Stop),
                        (!self.stopping.contains(&choice.folder))
                            .then_some(Message::Backtest(Msg::StopReport(choice.folder.clone()))),
                        Tone::Secondary,
                    )
                } else {
                    c::action(
                        "打开策略",
                        Some(Glyph::Play),
                        (!script.running())
                            .then_some(Message::Backtest(Msg::OpenReportEditor(choice.clone()))),
                        Tone::Soft,
                    )
                }),
                Some(c::icon(
                    Glyph::Log,
                    "打开运行日志",
                    Some(Message::Backtest(Msg::OpenLog(choice.folder.clone()))),
                    false,
                )),
                c::icon(
                    Glyph::Delete,
                    "删除回测记录",
                    (choice.status != "running").then_some(c::request_delete(
                        format!(
                            "{} · {}",
                            choice.label,
                            crate::fmt::time(choice.created_at, tz, crate::fmt::TimeStyle::Full)
                        ),
                        "包含本次回测的全部输出和日志。",
                        Message::Backtest(Msg::DeleteReport(choice.folder.clone())),
                    )),
                    true,
                ),
            );
            let date = crate::fmt::time(choice.created_at, tz, crate::fmt::TimeStyle::Full);
            let return_color = match choice.total_return {
                Some(v) if v > 0.0 => th::up(),
                Some(v) if v < 0.0 => th::down(),
                _ => th::text(),
            };
            let mut cells = row![c::name(choice.label.clone())]
                .spacing(c::GAP)
                .align_y(Alignment::Center);
            if !compact {
                cells = cells.push(text(date).size(c::TEXT_SIZE).color(th::dim()).width(154));
            }
            cells = cells.push(c::numeric(
                number(choice.total_return, true, true),
                c::METRIC,
                return_color,
            ));
            cells = cells.push(c::numeric(
                number(choice.max_drawdown, true, false),
                c::METRIC,
                th::dim(),
            ));
            cells = cells
                .push(
                    container(c::badge(
                        status_label(&choice.status),
                        status_color(&choice.status),
                    ))
                    .width(c::STATUS),
                )
                .push(container(actions).width(c::ACTIONS));
            rows = rows.push(
                c::key(2, &choice.folder),
                c::Order::new(
                    &choice.label,
                    choice.created_at,
                    c::status_rank(&choice.status),
                )
                .metrics(choice.total_return, choice.max_drawdown),
                c::selectable_item(
                    checked,
                    Message::Backtest(Msg::SelectRows(c::Select::Toggle(id))),
                    Some(Message::Backtest(Msg::OpenReportEditor(choice.clone()))),
                    cells,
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
                    .then_some(Message::Backtest(Msg::SelectRows(c::Select::All(visible))))
            ),
            columns
        ]
        .spacing(c::GAP)
        .align_y(Alignment::Center);
        let bulk = (count > 0 && can_delete).then(|| {
            c::batch_prompt(
                &names,
                "包含所选项目及对应的输出、日志。",
                Message::Backtest(Msg::DeleteMany(chosen, crate::deletion::Mode::Recycle)),
            )
        });
        let bar = c::selection_info(count, Message::Backtest(Msg::SelectRows(c::Select::Clear)));
        let tools = row![c::batch_delete(bulk), tools]
            .spacing(8)
            .align_y(Alignment::Center);
        if shown == 0 {
            rows = rows.push(
                u64::MAX,
                c::Order::empty(),
                c::empty(if self.history_loading {
                    "正在读取回测…"
                } else if query.is_empty() {
                    "新建策略，开始第一次回测。"
                } else {
                    "没有找到匹配的策略或记录。"
                }),
            );
        }
        let search = if count > 0 {
            bar
        } else {
            c::search("搜索策略、品种或周期", &self.search, |v| {
                Message::Backtest(Msg::Search(v))
            })
        };
        let toolbar = c::toolbar(search, tools, width);
        let table = c::sorted_table(columns, rows, self.sort);
        let mut body = column![toolbar].spacing(12).padding(20).height(Fill);
        body = body.push(
            c::scroll_table(table, width)
                .id(iced::widget::scrollable::Id::new("btcq-history-list"))
                .on_scroll(|viewport| {
                    Message::Backtest(Msg::HistoryScroll(viewport.absolute_offset()))
                })
                .style(th::scrollable_style)
                .width(Fill)
                .height(Fill),
        );
        if let Some(e) = self.error.as_ref().or(script.error.as_ref()) {
            body = body.push(text(e).size(12).color(th::down()));
        }
        motion::reveal("backtest-list", body)
    }
}
