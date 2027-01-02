//! 分组设置面板；导航和标题固定，设置内容独立滚动。
use super::{Msg, RecordDirectory, SaveDirectory, Section};
use crate::{
    fmt,
    icon::Glyph,
    motion::{self, Tone},
    theme as th, ui, App, Message,
};
use iced::widget::{
    button, column, container, horizontal_rule, horizontal_space, pick_list, row, scrollable,
    slider, text, toggler, tooltip, vertical_rule,
};
use iced::{Alignment, Border, Element, Fill, Font, Padding};

fn action(label: &str, msg: Msg, quiet: bool) -> Element<'static, Message> {
    small_button(
        label,
        if quiet { Tone::Ghost } else { Tone::Secondary },
        Some(Message::Settings(msg)),
    )
}

fn small_button(label: &str, tone: Tone, message: Option<Message>) -> Element<'static, Message> {
    motion::button(text(label.to_owned()).size(12), tone)
        .padding([7, 11])
        .height(32)
        .radius(5.0)
        .on_press_maybe(message)
        .into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct PreviewSize(usize);
impl std::fmt::Display for PreviewSize {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            1024 => f.write_str("1 MB"),
            size => write!(f, "{size} KB"),
        }
    }
}

fn choose(value: &str, choices: &[&str], convert: fn(String) -> Msg) -> Element<'static, Message> {
    pick_list(
        choices.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        Some(value.to_owned()),
        move |s| Message::Settings(convert(s)),
    )
    .text_size(13)
    .padding([8, 11])
    .width(220)
    .style(th::pick_list_style)
    .menu_style(th::menu_style)
    .into()
}

fn rule_style(_: &iced::Theme) -> iced::widget::rule::Style {
    iced::widget::rule::Style {
        color: th::alpha(th::border(), 0.65),
        width: 1,
        radius: 0.0.into(),
        fill_mode: iced::widget::rule::FillMode::Full,
    }
}

fn switch_style(_: &iced::Theme, state: toggler::Status) -> toggler::Style {
    let on = matches!(
        state,
        toggler::Status::Active { is_toggled: true }
            | toggler::Status::Hovered { is_toggled: true }
    );
    let hovered = matches!(state, toggler::Status::Hovered { .. });
    toggler::Style {
        background: if on {
            th::primary()
        } else if hovered {
            th::hover()
        } else {
            th::surface()
        },
        background_border_width: 1.0,
        background_border_color: if on { th::primary() } else { th::border() },
        foreground: if on { iced::Color::WHITE } else { th::dim() },
        foreground_border_width: 0.0,
        foreground_border_color: iced::Color::TRANSPARENT,
    }
}

fn divider() -> Element<'static, Message> {
    horizontal_rule(1).style(rule_style).into()
}

fn label(title: &str) -> Element<'static, Message> {
    text(title.to_owned())
        .size(13)
        .color(th::text())
        .width(Fill)
        .into()
}

pub(crate) fn setting(
    title: &str,
    control: Element<'static, Message>,
    compact: bool,
) -> Element<'static, Message> {
    let content: Element<Message> = if compact {
        column![label(title), control].spacing(10).into()
    } else {
        row![
            label(title),
            container(control).width(220).align_x(Alignment::End)
        ]
        .spacing(24)
        .align_y(Alignment::Center)
        .into()
    };
    container(content).padding([13, 16]).width(Fill).into()
}

pub(crate) fn group(
    title: &str,
    items: Vec<Element<'static, Message>>,
) -> Element<'static, Message> {
    let mut rows = column![];
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            rows = rows.push(container(divider()).padding([0, 16]));
        }
        rows = rows.push(item);
    }
    column![
        text(title.to_owned()).size(12).color(th::dim()),
        container(rows)
            .width(Fill)
            .clip(true)
            .style(|_| container::Style {
                background: Some(th::panel().into()),
                border: Border {
                    color: th::alpha(th::border(), 0.8),
                    width: 1.0,
                    radius: 9.0.into(),
                },
                ..Default::default()
            })
    ]
    .spacing(8)
    .width(Fill)
    .into()
}

fn range(
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    suffix: String,
    convert: fn(f32) -> Msg,
) -> Element<'static, Message> {
    row![
        slider(min..=max, value, move |v| Message::Settings(convert(v)))
            .step(step)
            .width(128),
        container(text(suffix).size(12))
            .width(80)
            .align_x(Alignment::End)
    ]
    .spacing(12)
    .align_y(Alignment::Center)
    .into()
}

fn display_path(path: &std::path::Path) -> String {
    crate::data::user_path(path).display().to_string()
}

fn path_value(path: &std::path::Path) -> Element<'static, Message> {
    container(
        text(display_path(path))
            .size(12)
            .font(Font::with_name("Consolas"))
            .shaping(iced::widget::text::Shaping::Advanced)
            .wrapping(iced::widget::text::Wrapping::Glyph)
            .color(th::dim()),
    )
    .padding([9, 11])
    .width(Fill)
    .style(|_| container::Style {
        background: Some(th::bg().into()),
        border: Border {
            color: th::alpha(th::border(), 0.65),
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    })
    .into()
}

fn directory(
    app: &App,
    title: &str,
    kind: SaveDirectory,
    compact: bool,
) -> Element<'static, Message> {
    let mut actions = row![
        action("更改", Msg::PickDirectory(kind), false),
        action("打开", Msg::OpenSaveDirectory(kind), true),
    ]
    .spacing(4);
    let customized = match kind {
        SaveDirectory::Notebook => app.preferences.notebook_dir.is_some(),
        SaveDirectory::BacktestPy => app.preferences.backtest_py_dir.is_some(),
    };
    if customized {
        actions = actions.push(action("恢复默认", Msg::ResetDirectory(kind), true));
    }
    let heading: Element<Message> = if compact {
        column![label(title), actions].spacing(10).into()
    } else {
        row![label(title), actions]
            .spacing(16)
            .align_y(Alignment::Center)
            .into()
    };
    let path = app.preferences.directory(kind);
    let mut body = column![heading, path_value(&path)].spacing(10);
    if kind == SaveDirectory::Notebook && app.jupyter.directory_pending(&path) {
        body = body.push(
            text("新目录将在重启后生效，当前文档仍使用原目录。")
                .size(11)
                .color(th::warn()),
        );
    }
    container(body).padding([14, 16]).width(Fill).into()
}

fn status(label: &str, color: iced::Color) -> Element<'static, Message> {
    container(
        row![
            container(horizontal_space().width(5).height(5)).style(move |_| container::Style {
                background: Some(color.into()),
                border: Border {
                    radius: 3.0.into(),
                    ..Default::default()
                },
                ..Default::default()
            }),
            text(label.to_owned()).size(12).color(color)
        ]
        .spacing(6)
        .align_y(Alignment::Center),
    )
    .padding([5, 8])
    .style(move |_| container::Style {
        background: Some(th::alpha(color, 0.06).into()),
        border: Border {
            color: th::alpha(color, 0.15),
            width: 1.0,
            radius: 5.0.into(),
        },
        ..Default::default()
    })
    .into()
}

fn about(app: &App, compact: bool) -> Element<'static, Message> {
    use crate::update_check::{Link, Msg as Update, State, CURRENT};

    let version = if cfg!(debug_assertions) {
        "开发版".to_owned()
    } else if CURRENT.contains("-rc") {
        format!("预发行版 · v{CURRENT}")
    } else {
        format!("v{CURRENT}")
    };
    let brand = row![
        crate::window_chrome::logo(54.0),
        column![
            text("BTCQuant").size(21).color(th::text()),
            text(version).size(13).color(th::dim()),
        ]
        .spacing(4)
    ]
    .spacing(14)
    .align_y(Alignment::Center);

    let open = |link| Some(Message::Updates(Update::Open(link)));
    let mut actions = row![].align_y(Alignment::Center).spacing(10);
    let mut check = "检查更新";
    let mut install = None;
    let mut note = None;
    match &app.updates {
        State::Idle => {}
        State::Checking => check = "检查中…",
        State::Current => actions = actions.push(text("已是最新版").size(12).color(th::dim())),
        State::Available(v) => {
            if crate::update_check::upgrade::supported(*v) {
                install = Some(("下载更新", Update::Download));
            }
            let label = if cfg!(debug_assertions) {
                "查看发布版"
            } else {
                "查看新版"
            };
            actions = actions.push(small_button(
                &format!("{label} v{v}"),
                Tone::Soft,
                open(Link::Version(*v)),
            ));
        }
        State::Downloading(v, progress) => {
            let pct = progress.load(std::sync::atomic::Ordering::Relaxed);
            let status = if pct >= 100 {
                format!("正在校验 v{v}…")
            } else {
                format!("正在下载 v{v} · {pct}%")
            };
            actions = actions.push(text(status).size(13).color(th::dim()));
        }
        State::DownloadError(v, reason) => {
            actions = actions.push(small_button(
                &format!("查看新版 v{v}"),
                Tone::Ghost,
                open(Link::Version(*v)),
            ));
            note = Some(text(reason.clone()).size(13).color(th::warn()));
            install = Some(("重新下载", Update::Download));
        }
        State::Ready(v, _) => {
            actions = actions.push(text(format!("v{v} 已就绪")).size(13).color(th::dim()));
            note = Some(
                text("升级将重启应用，保留数据和设置。失败时自动回退。")
                    .size(13)
                    .color(th::dim()),
            );
            install = Some(("重启升级", Update::Restart));
        }
        State::Restarting => {
            actions = actions.push(text("正在重启…").size(13).color(th::dim()));
        }
        State::Failed(reason) => {
            actions = actions.push(text(*reason).size(12).color(th::warn()));
            check = "重试";
        }
    }
    if let Some((label, msg)) = install {
        actions = actions.push(small_button(label, Tone::Soft, Some(Message::Updates(msg))));
    } else if !matches!(app.updates, State::Downloading(..) | State::Restarting) {
        actions = actions.push(small_button(
            check,
            Tone::Secondary,
            (!matches!(app.updates, State::Checking)).then_some(Message::Updates(Update::Check)),
        ));
    }
    let heading: Element<Message> = if compact {
        column![brand, actions].spacing(16).into()
    } else {
        row![brand, horizontal_space(), actions]
            .align_y(Alignment::Center)
            .into()
    };
    let link = |name, label, target| {
        setting(
            name,
            small_button(label, Tone::Ghost, open(target)),
            compact,
        )
    };
    column![
        column![heading].push_maybe(note).spacing(10),
        group(
            "相关信息",
            vec![
                link("项目主页", "GitHub", Link::Project),
                link("版本记录", "查看全部版本", Link::Releases),
                link("许可协议", "PolyForm Noncommercial 1.0.0", Link::License),
            ]
        )
    ]
    .spacing(24)
    .into()
}

fn connection_check(app: &App) -> Element<'static, Message> {
    let checking =
        app.market.service_starting || (app.market.status_loading && app.status.is_some());
    small_button(
        if checking {
            "检查中…"
        } else {
            "检查连接"
        },
        Tone::Secondary,
        (!checking).then_some(Message::Settings(Msg::Check)),
    )
}

impl App {
    pub(crate) fn settings_view(&self) -> Element<'_, Message> {
        let p = &self.preferences;
        let margin = if self.window_size.width < 800.0 {
            16.0
        } else {
            28.0
        };
        let panel_width = (self.window_size.width - 2.0 * margin).min(920.0);
        let narrow = panel_width < 700.0;
        let nav_width = if narrow { 112.0 } else { 144.0 };
        let nav_height = if self.window_size.height < 520.0 {
            34
        } else {
            38
        };
        let padding = if panel_width < 800.0 { 18.0 } else { 24.0 };
        let compact = panel_width - nav_width - 2.0 * padding < 480.0;

        let mut navigation = column![].spacing(5);
        for section in Section::ALL {
            let selected = self.settings_section == section;
            let color = if selected { th::text() } else { th::dim() };
            let label = text(section.label())
                .size(12)
                .height(Fill)
                .align_y(Alignment::Center);
            let nav = button(label)
                .width(Fill)
                .height(nav_height)
                .padding([8, 12])
                .on_press(Message::Settings(Msg::Section(section)))
                .style(move |_, state| button::Style {
                    background: if selected {
                        Some(th::list_selected().into())
                    } else if matches!(state, button::Status::Hovered | button::Status::Pressed) {
                        Some(th::alpha(th::hover(), 0.5).into())
                    } else {
                        None
                    },
                    text_color: color,
                    border: Border {
                        radius: 6.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                });
            navigation = navigation.push(nav);
        }
        let navigation = container(scrollable(navigation).style(th::scrollable_style))
            .padding([14, if narrow { 8 } else { 12 }])
            .width(nav_width)
            .height(Fill);

        let body: Element<'static, Message> = match self.settings_section {
            Section::About => about(self, compact),
            Section::Accounts => self.paper.account_manager(),
            Section::History => self.history_settings_view(compact),
            Section::General => column![
                group(
                    "外观显示",
                    vec![
                        setting(
                            "界面主题",
                            choose(
                                if p.theme == "light" {
                                    "浅色"
                                } else {
                                    "深色"
                                },
                                &["深色", "浅色"],
                                Msg::Theme
                            ),
                            compact
                        ),
                        setting(
                            "减少动画",
                            toggler(p.reduced_motion)
                                .size(20)
                                .style(switch_style)
                                .on_toggle(|v| Message::Settings(Msg::ReducedMotion(v)))
                                .into(),
                            compact
                        ),
                    ]
                ),
                group(
                    "启动与时间",
                    vec![
                        setting(
                            "启动页面",
                            choose(
                                &p.startup_page,
                                &["行情", "研究", "回测", "模拟", "上次工作页面"],
                                Msg::Startup
                            ),
                            compact
                        ),
                        setting(
                            "显示时区",
                            pick_list(
                                fmt::DisplayZone::CHOICES,
                                fmt::DisplayZone::from_code(self.tz),
                                |zone| Message::Settings(Msg::TimeZone(zone))
                            )
                            .text_size(13)
                            .padding([8, 11])
                            .width(220)
                            .style(th::pick_list_style)
                            .menu_style(th::menu_style)
                            .into(),
                            compact
                        ),
                    ]
                ),
                group(
                    "列表习惯",
                    vec![
                        setting(
                            "列表行高",
                            pick_list(
                                crate::catalog::Density::ALL,
                                Some(p.list_density),
                                |value| Message::Settings(Msg::Density(value))
                            )
                            .text_size(13)
                            .padding([8, 11])
                            .width(220)
                            .style(th::pick_list_style)
                            .menu_style(th::menu_style)
                            .into(),
                            compact
                        ),
                        setting(
                            "记住列表排序",
                            toggler(p.remember_sort)
                                .size(20)
                                .style(switch_style)
                                .on_toggle(|value| Message::Settings(Msg::RememberSort(value)))
                                .into(),
                            compact
                        ),
                    ]
                ),
            ]
            .spacing(20)
            .into(),
            Section::Chart => column![group(
                "图表显示",
                vec![
                    setting(
                        "涨跌配色",
                        pick_list(
                            crate::chart::CandleColors::ALL,
                            Some(p.chart.candle_colors),
                            |colors| Message::Settings(Msg::CandleColors(colors))
                        )
                        .text_size(13)
                        .padding([8, 11])
                        .width(220)
                        .style(th::pick_list_style)
                        .menu_style(th::menu_style)
                        .into(),
                        compact
                    ),
                    setting(
                        "显示网格",
                        toggler(p.chart.show_grid)
                            .size(20)
                            .style(switch_style)
                            .on_toggle(|v| Message::Settings(Msg::ChartGrid(v)))
                            .into(),
                        compact
                    ),
                    setting(
                        "最新价标记",
                        toggler(p.chart.show_last_price)
                            .size(20)
                            .style(switch_style)
                            .on_toggle(|v| Message::Settings(Msg::LastPrice(v)))
                            .into(),
                        compact
                    ),
                    setting(
                        "合约持仓量单位",
                        choose(&p.oi_unit, &["USDT", "币", "张"], Msg::OiUnit),
                        compact
                    ),
                ]
            ),]
            .spacing(20)
            .into(),
            Section::Workspace => column![
                group(
                    "编辑器与输出",
                    vec![
                        setting(
                            "代码与输出字号",
                            range(
                                p.editor_font_size as f32,
                                11.0,
                                22.0,
                                1.0,
                                format!("{} px", p.editor_font_size),
                                Msg::FontSize
                            ),
                            compact
                        ),
                        setting(
                            "输出自动换行",
                            toggler(p.output.wrap)
                                .size(20)
                                .style(switch_style)
                                .on_toggle(|value| Message::Settings(Msg::OutputWrap(value)))
                                .into(),
                            compact
                        ),
                        setting(
                            "日志预览上限",
                            pick_list(
                                vec![PreviewSize(64), PreviewSize(256), PreviewSize(1024)],
                                Some(PreviewSize(p.output.preview_kib)),
                                |value| Message::Settings(Msg::PreviewSize(value.0))
                            )
                            .text_size(13)
                            .padding([8, 11])
                            .width(220)
                            .style(th::pick_list_style)
                            .menu_style(th::menu_style)
                            .into(),
                            compact
                        ),
                        setting(
                            "Notebook 自动保存",
                            range(
                                p.autosave_secs as f32,
                                5.0,
                                120.0,
                                5.0,
                                format!("{} 秒", p.autosave_secs),
                                Msg::Autosave
                            ),
                            compact
                        ),
                    ]
                ),
                group(
                    "执行与结果",
                    vec![
                        setting(
                            "回测运行时限",
                            range(
                                p.script_timeout_secs as f32 / 60.0,
                                1.0,
                                120.0,
                                1.0,
                                format!("{} 分钟", p.script_timeout_secs / 60),
                                Msg::Timeout
                            ),
                            compact
                        ),
                        setting(
                            "成交明细每页",
                            pick_list(vec![20usize, 50, 100], Some(p.fills_page_size), |v| {
                                Message::Settings(Msg::FillsPageSize(v))
                            })
                            .text_size(13)
                            .padding([8, 11])
                            .width(220)
                            .style(th::pick_list_style)
                            .menu_style(th::menu_style)
                            .into(),
                            compact
                        ),
                    ]
                ),
            ]
            .spacing(20)
            .into(),
            Section::Storage => column![
                group(
                    "保存位置",
                    vec![
                        directory(self, "研究文档", SaveDirectory::Notebook, compact),
                        directory(self, "策略工作区", SaveDirectory::BacktestPy, compact),
                    ]
                ),
                group(
                    "数据与备份",
                    vec![
                        setting(
                            "偏好设置",
                            tooltip(
                                row![
                                    action("导出", Msg::ExportPreferences, false),
                                    action("导入", Msg::ImportPreferences, false)
                                ]
                                .spacing(8),
                                text("只迁移界面与编辑偏好，保留当前账户和目录。").size(12),
                                tooltip::Position::Bottom
                            )
                            .into(),
                            compact
                        ),
                        setting(
                            "数据目录",
                            action("打开目录", Msg::OpenRecords(RecordDirectory::Data), true),
                            compact
                        ),
                    ]
                ),
            ]
            .spacing(20)
            .into(),
            Section::System => {
                let server_ok = self.status.as_ref().is_some_and(|s| s.server.ok);
                let db_ok = self.status.as_ref().is_some_and(|s| s.db.ok);
                let okx_connected = self.status.as_ref().is_some_and(|s| s.okx.ws_connected);
                let okx_fresh = self.status.as_ref().is_some_and(|s| {
                    s.okx.ws_connected && s.okx.last_tick_age_secs.is_some_and(|age| age <= 30)
                });
                let mut records = Vec::new();
                for (title, directory) in [
                    ("策略运行记录", RecordDirectory::Strategies),
                    ("回测报告", RecordDirectory::Backtests),
                    ("系统日志", RecordDirectory::System),
                ] {
                    records.push(action(title, Msg::OpenRecords(directory), true));
                }
                let records: Element<Message> = if compact {
                    column(records).spacing(8).into()
                } else {
                    row(records).spacing(8).into()
                };
                column![
                    group(
                        "连接状态",
                        vec![
                            setting(
                                "本地服务",
                                status(
                                    if self.market.service_starting {
                                        "连接中"
                                    } else if server_ok {
                                        "已连接"
                                    } else {
                                        "未连接"
                                    },
                                    if server_ok { th::up() } else { th::warn() }
                                ),
                                compact
                            ),
                            setting(
                                "历史数据",
                                status(
                                    if db_ok { "已连接" } else { "未连接" },
                                    if db_ok { th::up() } else { th::warn() }
                                ),
                                compact
                            ),
                            setting(
                                "OKX 行情",
                                status(
                                    if okx_fresh {
                                        "已连接"
                                    } else if okx_connected {
                                        "等待行情"
                                    } else {
                                        "未连接"
                                    },
                                    if okx_fresh { th::up() } else { th::warn() }
                                ),
                                compact
                            ),
                            setting(
                                "桌面行情推送",
                                status(
                                    if server_ok && self.ws_online {
                                        "已连接"
                                    } else {
                                        "未连接"
                                    },
                                    if server_ok && self.ws_online {
                                        th::up()
                                    } else {
                                        th::warn()
                                    }
                                ),
                                compact
                            ),
                        ]
                    ),
                    group(
                        "日志与诊断",
                        vec![
                            container(records).padding([8, 8]).into(),
                            setting(
                                "诊断信息",
                                action("复制诊断", Msg::CopyDiagnostics, false),
                                compact
                            ),
                        ]
                    ),
                ]
                .spacing(20)
                .into()
            }
        };

        let mut section_title = row![text(self.settings_section.label())
            .size(18)
            .color(th::text())]
        .align_y(Alignment::Center);
        if self.settings_section == Section::History {
            section_title = section_title
                .push(horizontal_space())
                .push(self.history_action());
        } else if self.settings_section == Section::System {
            section_title = section_title
                .push(horizontal_space())
                .push(connection_check(self));
        }
        let details = container(
            column![
                container(section_title).padding(Padding {
                    top: 22.0,
                    bottom: 18.0,
                    ..Padding::ZERO
                }),
                ui::vertical_scroll(body)
                    .id(scrollable::Id::new("settings-content"))
                    .height(Fill)
            ]
            .width(Fill)
            .height(Fill),
        )
        .padding(Padding {
            left: padding,
            right: padding,
            bottom: 18.0,
            ..Padding::ZERO
        })
        .width(Fill)
        .height(Fill)
        .style(|_| container::Style {
            background: Some(th::bg().into()),
            ..Default::default()
        });

        let close = motion::button(ui::glyph(Glyph::Close, 14.0, th::dim()), Tone::Ghost)
            .width(30)
            .height(30)
            .padding(8)
            .radius(5.0)
            .on_press(Message::Settings(Msg::Close));
        let header = row![
            ui::glyph(Glyph::Settings, 18.0, th::dim()),
            text("设置").size(18)
        ]
        .spacing(10)
        .align_y(Alignment::Center);
        let header = header.push(horizontal_space()).push(tooltip(
            close,
            text("关闭 · Esc").size(11),
            tooltip::Position::Bottom,
        ));
        let mut panel_content = column![
            container(header).padding([13, 18]).width(Fill),
            divider(),
            row![navigation, vertical_rule(1).style(rule_style), details].height(Fill)
        ];
        if let Some(notice) = &self.settings_notice {
            panel_content = panel_content.push(divider()).push(
                container(text(notice).size(13))
                    .padding([8, 18])
                    .width(Fill),
            );
        }
        let panel = container(panel_content)
            .width(Fill)
            .height(Fill)
            .max_width(920)
            .max_height(560)
            .clip(true)
            .style(|_| container::Style {
                background: Some(th::panel().into()),
                text_color: Some(th::text()),
                border: Border {
                    color: th::border(),
                    width: 1.0,
                    radius: 12.0.into(),
                },
                shadow: iced::Shadow {
                    color: th::alpha(iced::Color::BLACK, 0.24),
                    offset: iced::Vector::new(0.0, 10.0),
                    blur_radius: 28.0,
                },
            });
        container(iced::widget::opaque(panel))
            .padding(margin)
            .center_x(Fill)
            .center_y(Fill)
            .width(Fill)
            .height(Fill)
            .into()
    }
}
