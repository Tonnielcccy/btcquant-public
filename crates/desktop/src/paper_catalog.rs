use super::*;
use crate::{catalog as c, fmt, icon::Glyph, motion::Tone, theme as th};
use iced::widget::{column, container, row, text};
use iced::{Alignment, Fill};

fn action_column<'a>(content: impl Into<iced::Element<'a, Message>>) -> iced::Element<'a, Message> {
    container(content).width(c::ACTIONS).into()
}

fn pause_label(reason: &str) -> &'static str {
    if reason.starts_with("盘口新鲜度不足") || reason.starts_with("标记价格过期") {
        "行情延迟"
    } else if reason.contains("时钟") || reason.contains("校时") || reason.contains("校准") {
        "校时等待"
    } else if reason.contains("资金费") {
        "结算等待"
    } else if reason.contains("标记价格") || reason.contains("盘口") {
        "行情等待"
    } else {
        "交易暂停"
    }
}

#[cfg(test)]
mod tests {
    use super::pause_label;
    #[test]
    fn clock_wait_and_old_market_data_have_distinct_statuses() {
        assert_eq!(
            pause_label("交易所时钟尚未校准或已过期，暂停成交"),
            "校时等待"
        );
        assert_eq!(
            pause_label("盘口新鲜度不足，暂停成交（报价年龄 900ms，校时误差 ±300ms）"),
            "行情延迟"
        );
        assert_eq!(pause_label("等待盘口连接"), "行情等待");
    }
}

impl State {
    pub(super) fn list(&self, tz: i32, width: f32) -> iced::Element<'_, Message> {
        let columns = row![
            c::name_time_header(
                "策略名称",
                self.sort,
                Message::Paper(Msg::Sort(c::SortBy::Name)),
                Message::Paper(Msg::Sort(c::SortBy::Time))
            ),
            c::sort_header(
                "状态",
                c::STATUS,
                self.sort,
                c::SortBy::Status,
                Message::Paper(Msg::Sort(c::SortBy::Status))
            ),
            c::sort_header(
                "收益率",
                c::METRIC,
                self.sort,
                c::SortBy::Return,
                Message::Paper(Msg::Sort(c::SortBy::Return))
            ),
            c::label("持仓 USDT", 118.0, false),
            action_column(c::label("操作", c::ACTIONS, false))
        ]
        .spacing(c::GAP);
        let mut rows = c::Rows::new();
        let mut visible = vec![];
        let mut chosen = vec![];
        let mut names = vec![];
        let mut can_delete = true;
        let mut seen_runs = HashSet::new();
        let mut count = 0;
        for s in &self.sessions {
            let Some(spec) = s.config.strategy.as_ref() else {
                continue;
            };
            let group = self
                .record(&s.id)
                .filter(|r| !r.origin.as_os_str().is_empty())
                .map(|r| {
                    crate::data::user_path(&r.origin)
                        .to_string_lossy()
                        .to_lowercase()
                })
                .unwrap_or_else(|| spec.name.clone());
            if !seen_runs.insert(group) && !s.running {
                continue;
            }
            let filename = self.choice_for(s).map(|c| c.filename()).unwrap_or_default();
            if !c::matches(
                &self.search,
                &[&spec.name, &filename, &s.config.inst, &spec.timeframe],
            ) {
                continue;
            }
            count += 1;
            let started =
                s.id.strip_prefix("paper-")
                    .and_then(|v| v.split('-').next())
                    .and_then(|v| v.parse::<i64>().ok())
                    .unwrap_or(0)
                    / 1000;
            let stamp =
                s.id.strip_prefix("paper-")
                    .and_then(|v| v.split('-').next())
                    .and_then(|v| v.parse::<i64>().ok())
                    .map(|v| fmt::time(v / 1000, tz, fmt::TimeStyle::Full))
                    .unwrap_or_default();
            let id = c::key(0, &s.id);
            let checked = self.selection.has(id);
            visible.push(id);
            if checked {
                chosen.push(s.id.clone());
                names.push(format!("{} · {}", spec.name, stamp));
                can_delete &= !s.running;
            }
            let pushing = s.okx_push.as_ref().is_some_and(|p| p["enabled"] == true);
            let push_failed = s
                .okx_push
                .as_ref()
                .is_some_and(|p| p["last_signal_error"].is_string() || p["tradable"] == false);
            let launch = Some(if s.running {
                let mut controls = row![c::icon(
                    Glyph::Stop,
                    "停止策略",
                    Some(Message::Paper(Msg::Stop(s.id.clone()))),
                    false
                )];
                if s.config.execution == "local" {
                    controls = controls.push(c::action(
                        if self.push_busy.contains(&s.id) {
                            "连接中…"
                        } else if pushing {
                            "关闭推送"
                        } else {
                            "推送至 OKX"
                        },
                        None,
                        (!self.push_busy.contains(&s.id))
                            .then_some(Message::Paper(Msg::Push(s.id.clone(), !pushing))),
                        if pushing { Tone::Soft } else { Tone::Secondary },
                    ));
                }
                controls.spacing(5).align_y(Alignment::Center).into()
            } else {
                c::run_actions(Message::Paper(Msg::StartSession(s.id.clone())), None)
            });
            let actions = c::actions(
                launch,
                Some(c::icon(
                    Glyph::Log,
                    "打开运行日志",
                    Some(Message::Paper(Msg::Logs(Some(s.id.clone())))),
                    false,
                )),
                c::icon(
                    Glyph::Delete,
                    "删除运行记录",
                    (!s.running).then_some(c::request_delete(
                        format!("{} · {}", spec.name, stamp),
                        "包含该策略的运行记录、输出和日志。",
                        Message::Paper(Msg::Delete(s.id.clone())),
                    )),
                    true,
                ),
            );
            let state = if s.recovery_warning.is_some() {
                "中断待核对"
            } else if s.running {
                if s.tradable {
                    if pushing {
                        if push_failed {
                            "推送暂停"
                        } else {
                            if s.okx_push
                                .as_ref()
                                .is_some_and(|p| p["execution"] == "okx_live")
                            {
                                "实盘推送"
                            } else {
                                "模拟推送"
                            }
                        }
                    } else {
                        if s.config.execution == "okx_live" {
                            "实盘运行"
                        } else if s.config.execution == "okx_demo" {
                            "模拟盘运行"
                        } else {
                            "本地运行"
                        }
                    }
                } else {
                    pause_label(&s.reason)
                }
            } else {
                "已结束"
            };
            let color = if s.recovery_warning.is_some() {
                th::warn()
            } else if !s.running {
                th::dim()
            } else if s.tradable && !(pushing && push_failed) {
                th::up()
            } else {
                th::warn()
            };
            let change = (s.equity / s.config.capital - paper_trading::Decimal::ONE)
                .to_string()
                .parse::<f64>()
                .unwrap_or(0.0)
                * 100.0;
            let change = if change.abs() < 0.00005 { 0.0 } else { change };
            let return_color = if change > 0.0 {
                th::up()
            } else if change < 0.0 {
                th::down()
            } else {
                th::text()
            };
            rows = rows.push(
                c::key(0, &s.id),
                c::Order::new(
                    &spec.name,
                    started,
                    if s.running {
                        if s.tradable {
                            0
                        } else {
                            1
                        }
                    } else {
                        3
                    },
                )
                .metrics(Some(change), None),
                c::selectable_item(
                    checked,
                    Message::Paper(Msg::Select(c::Select::Toggle(id))),
                    Some(Message::Paper(Msg::Detail(s.id.clone()))),
                    row![
                        c::name(
                            if let Some(name) =
                                s.okx_push.as_ref().and_then(|p| p["account_name"].as_str())
                            {
                                format!(
                                    "{} · {}（{}）",
                                    spec.name,
                                    name,
                                    if s.okx_push
                                        .as_ref()
                                        .is_some_and(|p| p["execution"] == "okx_live")
                                    {
                                        "实盘"
                                    } else {
                                        "模拟盘"
                                    }
                                )
                            } else if let Some(name) = &s.config.account_name {
                                format!(
                                    "{} · {}（{}）",
                                    spec.name,
                                    name,
                                    if s.config.execution == "okx_live" {
                                        "实盘"
                                    } else {
                                        "模拟盘"
                                    }
                                )
                            } else {
                                spec.name.clone()
                            }
                        ),
                        container(c::badge(state, color)).width(c::STATUS),
                        c::numeric(format!("{change:+.4}%"), c::METRIC, return_color),
                        c::numeric(format!("{:.2}", s.position.abs()), 118.0, th::text()),
                        action_column(actions)
                    ]
                    .spacing(c::GAP)
                    .align_y(Alignment::Center),
                ),
            );
        }
        let mut seen = HashSet::new();
        for choice in self.library.choices() {
            if self
                .deleted
                .iter()
                .any(|e| e.hidden_sources.contains(&choice.key()))
            {
                continue;
            }
            let origin = crate::data::user_path(&choice.manifest.origin)
                .to_string_lossy()
                .to_lowercase();
            if !seen.insert(origin)
                || self.sessions.iter().any(|s| {
                    self.record(&s.id)
                        .is_some_and(|r| paper_store::same_path(&r.origin, &choice.manifest.origin))
                })
            {
                continue;
            }
            let id = paper_store::source_id(choice);
            let preview = self.previews.get(&id).and_then(|r| r.as_ref().ok());
            let inst = preview
                .and_then(|v| v["script_config"]["inst"].as_str())
                .unwrap_or("");
            let tf = preview
                .and_then(|v| v["script_config"]["timeframe"].as_str())
                .unwrap_or("");
            if !c::matches(&self.search, &[&choice.filename(), inst, tf]) {
                continue;
            }
            count += 1;
            let busy = self.busy_source(choice);
            let key = c::key(1, &id);
            let checked = self.selection.has(key);
            visible.push(key);
            if checked {
                chosen.push(choice.key());
                names.push(choice.filename());
                can_delete &= !busy;
            }
            let actions = c::actions(
                Some(c::action(
                    "开始",
                    Some(Glyph::Play),
                    Some(Message::Paper(Msg::Start(choice.clone()))),
                    Tone::Soft,
                )),
                None,
                c::icon(
                    Glyph::Delete,
                    "删除策略入口",
                    (!busy).then_some(c::request_delete(
                        choice.filename(),
                        "包含策略副本及对应的输出、日志。",
                        Message::Paper(Msg::Delete(choice.key())),
                    )),
                    true,
                ),
            );
            rows = rows.push(
                c::key(1, &id),
                c::Order::new(
                    choice.filename(),
                    choice.manifest.imported_at,
                    if busy { 0 } else { 2 },
                ),
                c::selectable_item(
                    checked,
                    Message::Paper(Msg::Select(c::Select::Toggle(key))),
                    Some(Message::Paper(Msg::Detail(id.clone()))),
                    row![
                        c::name(choice.filename()),
                        container(c::badge(
                            if busy { "启动中" } else { "待运行" },
                            if busy { th::accent() } else { th::dim() }
                        ))
                        .width(c::STATUS),
                        c::numeric("—".into(), c::METRIC, th::dim()),
                        c::numeric("0.00".into(), 118.0, th::dim()),
                        action_column(actions)
                    ]
                    .spacing(c::GAP)
                    .align_y(Alignment::Center),
                ),
            );
        }
        let selected = names.len();
        let all = !visible.is_empty() && selected == visible.len();
        let columns = row![
            c::pick(
                all,
                selected > 0 && !all,
                (!visible.is_empty())
                    .then_some(Message::Paper(Msg::Select(c::Select::All(visible))))
            ),
            columns
        ]
        .spacing(c::GAP)
        .align_y(Alignment::Center);
        let bulk = (selected > 0 && can_delete).then(|| {
            c::batch_prompt(
                &names,
                "包含所选项目及对应的输出、日志。",
                Message::Paper(Msg::DeleteMany(chosen, crate::deletion::Mode::Recycle)),
            )
        });
        let bar = c::selection_info(selected, Message::Paper(Msg::Select(c::Select::Clear)));
        if count == 0 {
            rows = rows.push(
                u64::MAX,
                c::Order::empty(),
                c::empty(if self.service_waiting {
                    "正在连接模拟服务…"
                } else if !self.search.trim().is_empty() {
                    "没有找到匹配的模拟策略。"
                } else {
                    "暂无模拟策略。请先在历史回测新建策略，再到此启动模拟。"
                }),
            );
        }
        let account_label = self
            .profiles
            .current()
            .map(|p| format!("{} · {}", p.name, p.environment_label()))
            .unwrap_or_else(|| "OKX 账户".into());
        let mut tools = row![
            crate::motion::button(text(account_label).size(13), Tone::Secondary)
                .padding([8, 12])
                .height(36)
                .radius(7.0)
                .on_press(Message::Paper(Msg::ConfigureOkx))
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        tools = tools
            .push(c::icon(
                Glyph::Folder,
                "打开模拟运行日志",
                Some(Message::Paper(Msg::Logs(None))),
                false,
            ))
            .push(c::icon(
                Glyph::Refresh,
                "刷新列表",
                (!self.loading && !self.service_waiting).then_some(Message::Paper(Msg::Refresh)),
                false,
            ));
        let tools = row![c::batch_delete(bulk), tools]
            .spacing(8)
            .align_y(Alignment::Center);
        let search = if selected > 0 {
            bar
        } else {
            c::search("搜索策略、品种或周期", &self.search, |q| {
                Message::Paper(Msg::Search(q))
            })
        };
        let toolbar = c::toolbar(search, tools, width);
        let mut body = column![toolbar].spacing(12).padding(20).height(Fill);
        body = body.push(
            c::scroll_table(c::sorted_table(columns, rows, self.sort), width)
                .id(iced::widget::scrollable::Id::new("btcq-paper-list"))
                .style(th::scrollable_style)
                .width(Fill)
                .height(Fill),
        );
        if self.service_waiting || self.connection_error.is_some() {
            body = body.push(
                row![
                    text(if self.service_waiting {
                        "正在连接本地服务…"
                    } else {
                        "本地服务暂时不可用，正在重新连接…"
                    })
                    .size(13)
                    .color(th::warn()),
                    c::action(
                        "重新连接",
                        None,
                        (!self.service_waiting).then_some(Message::RetryBars),
                        Tone::Secondary
                    )
                ]
                .spacing(12)
                .align_y(Alignment::Center),
            );
        }
        if let Some(error) = &self.error {
            body = body.push(text(error).size(12).color(th::down()));
        }
        crate::motion::reveal("paper-list", body)
    }
}
