//! Download closed minutes using the same local service as the chart and backtests.
mod calendar;
mod management;
use crate::{
    client, fmt,
    icon::Glyph,
    model::Inst,
    motion::{self, Tone},
    settings::{group, setting},
    theme as th, ui, App, Message,
};
use calendar::{Endpoint, Picker};
use chrono::{DateTime, Days, NaiveDate, TimeZone, Utc};
use iced::{
    widget::{column, container, horizontal_space, progress_bar, row, text, text_input, tooltip},
    Alignment, Border, Element, Fill, Task,
};
use management::Scan;
pub(crate) use management::Tab;
use serde::Deserialize;
const HISTORY_START: i64 = 1_483_228_800;

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Progress {
    pub id: i64,
    pub inst: String,
    start: i64,
    end: i64,
    state: String,
    stage: String,
    covered: i64,
    total: i64,
    pub written: i64,
    message: String,
    #[serde(default)]
    items: Vec<Item>,
    #[serde(default)]
    repair: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct Item {
    inst: String,
    state: String,
    written: i64,
    message: String,
}

impl Progress {
    pub(super) fn changed_instruments(&self) -> Vec<String> {
        if self.items.is_empty() {
            return if self.written > 0 {
                vec![self.inst.clone()]
            } else {
                vec![]
            };
        }
        self.items
            .iter()
            .filter(|i| i.written > 0)
            .map(|i| i.inst.clone())
            .collect()
    }

    fn snippet(&self) -> String {
        format!("from datetime import datetime, timezone\nfrom btcquant import HttpDataClient\n\nstart = datetime.fromtimestamp({}, timezone.utc)\nend = datetime.fromtimestamp({}, timezone.utc)\nbars = HttpDataClient().bars({}, start, end, timeframe=\"1m\")\nprint(len(bars))\n",
            self.start, self.end, serde_json::to_string(&self.inst).unwrap())
    }

    pub fn active(&self) -> bool {
        matches!(self.state.as_str(), "running" | "cancelling")
    }
}

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Interval {
    inst: String,
    start: i64,
    end: i64,
}

#[derive(Default)]
pub(crate) struct State {
    pub(super) tab: Tab,
    others: Vec<String>,
    scan: Option<Scan>,
    recheck: Option<(i64, i64, i32)>,
    scanning: bool,
    scan_id: u64,
    expanded_gap: Option<usize>,
    changing: Option<String>,
    confirm_stop: Option<String>,
    calendar: Option<Picker>,
    pub(super) show_ranges: bool,
    details_for: Option<i64>,
    intervals: Vec<Interval>,
    loading: bool,
    generation: u64,
    range_error: Option<String>,
    inst: String,
    from: String,
    to: String,
    sending: bool,
    error: Option<String>,
    copied: Option<i64>,
}

#[derive(Clone, Debug)]
pub(crate) enum Msg {
    Tab(Tab),
    SelectMany(Vec<String>),
    Scan,
    Scanned(u64, Result<Scan, String>),
    GapDetails(usize),
    Repair,
    ConfirmStop(Option<String>),
    Collection(String, bool),
    CollectionUpdated(Result<std::collections::BTreeMap<String, String>, String>),
    Calendar(calendar::Event),
    Refresh,
    Intervals(u64, Result<Vec<Interval>, String>),
    UseInterval(Interval),
    Instrument(String),
    From(String),
    To(String),
    ToggleRanges,
    ToggleDetails(i64),
    Start,
    Cancel(i64),
    Resume(i64),
    Copy(i64),
    Submitted(Result<Progress, String>),
}

fn local_date(ts: i64, tz: i32) -> NaiveDate {
    DateTime::from_timestamp(ts + i64::from(fmt::offset_at(ts, tz)), 0)
        .unwrap()
        .date_naive()
}

fn midnight(date: NaiveDate, tz: i32) -> Option<i64> {
    let naive = date.and_hms_opt(0, 0, 0)?;
    match fmt::us_timezone(tz) {
        Some(zone) => zone
            .from_local_datetime(&naive)
            .earliest()
            .map(|v| v.timestamp()),
        None => Some(naive.and_utc().timestamp() - i64::from(tz)),
    }
}

fn stamp(ts: i64, tz: i32) -> String {
    fmt::date_short(ts + i64::from(fmt::offset_at(ts, tz)))
}

impl State {
    pub(crate) fn upgrade_busy(&self) -> bool {
        self.sending || self.scanning || self.changing.is_some()
    }

    pub fn refresh(&mut self) -> Task<Message> {
        self.generation += 1;
        self.loading = true;
        self.range_error = None;
        let id = self.generation;
        Task::perform(
            async {
                let response = client::client()
                    .get(format!("{}/api/history/ranges", crate::base()))
                    .timeout(std::time::Duration::from_secs(45))
                    .send()
                    .await
                    .map_err(|_| "读取本地数据超时，请刷新重试".to_string())?;
                if !response.status().is_success() {
                    return Err(client::api_error(response).await);
                }
                response
                    .json()
                    .await
                    .map_err(|_| "无法解析本地数据范围".to_string())
            },
            move |data| Message::Download(Msg::Intervals(id, data)),
        )
    }

    fn open(&mut self, inst: &Inst, tz: i32, now: i64) {
        if self.inst.is_empty() {
            self.inst = inst.id().to_owned();
            let today = local_date(now, tz);
            self.from = (today - Days::new(7)).to_string();
            self.to = (today - Days::new(1)).to_string();
        }
    }

    fn dates(&self) -> Result<(NaiveDate, NaiveDate), &'static str> {
        let parse = |v: &str| {
            NaiveDate::parse_from_str(v.trim(), "%Y-%m-%d")
                .map_err(|_| "请按 YYYY-MM-DD 填写有效日期")
        };
        Ok((parse(&self.from)?, parse(&self.to)?))
    }

    fn request(&self, tz: i32, now: i64) -> Result<(String, i64, i64), &'static str> {
        if !self
            .inst
            .trim()
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '/' | '_' | ' '))
        {
            return Err("请填写 OKX 品种代码");
        }
        let inst = Inst::parse(&self.inst).ok_or("品种格式示例为 BTC-USDT 或 BTC-USDT-SWAP")?;
        let (from, to) = self.dates()?;
        if from > to {
            return Err("开始日期不能晚于结束日期");
        }
        if to > local_date(now, tz) {
            return Err("结束日期不能晚于今天");
        }
        let start = midnight(from, tz).ok_or("开始日期无效")?;
        let end = midnight(to.succ_opt().ok_or("结束日期无效")?, tz)
            .ok_or("结束日期无效")?
            .min(now.div_euclid(60) * 60);
        if start < HISTORY_START {
            return Err("请选择 2017 年以来的日期");
        }
        if start >= end {
            return Err("所选日期还没有已收盘的分钟线");
        }
        Ok((inst.id().to_owned(), start, end))
    }
}

fn submit(path: &'static str, body: serde_json::Value) -> Task<Message> {
    Task::perform(
        management::post(format!("history/{path}"), body),
        |result| Message::Download(Msg::Submitted(result)),
    )
}

fn date_field(value: &str, endpoint: Endpoint) -> Element<'static, Message> {
    let action = match endpoint {
        Endpoint::Start => Msg::From,
        Endpoint::End => Msg::To,
    };
    let input = text_input("YYYY-MM-DD", value)
        .on_input(move |v| Message::Download(action(v)))
        .size(13)
        .padding([8, 11])
        .width(Fill)
        .style(|_, status| text_input::Style {
            background: th::surface().into(),
            border: Border {
                radius: 6.0.into(),
                width: 1.0,
                color: if matches!(status, text_input::Status::Focused) {
                    th::accent()
                } else {
                    th::border()
                },
            },
            value: th::text(),
            icon: th::dim(),
            placeholder: th::dim(),
            selection: th::selected(),
        });
    let open = motion::button(ui::glyph(Glyph::Calendar, 16., th::text()), Tone::Secondary)
        .padding(9)
        .radius(6.)
        .width(34)
        .height(34)
        .on_press(Message::Download(Msg::Calendar(calendar::Event::Open(
            endpoint,
        ))));
    row![input, open]
        .spacing(6)
        .align_y(Alignment::Center)
        .width(220)
        .into()
}

fn action(label: &str, msg: Option<Msg>, tone: Tone) -> Element<'static, Message> {
    motion::button(text(label.to_owned()).size(12), tone)
        .padding([7, 11])
        .height(32)
        .radius(5.0)
        .on_press_maybe(msg.map(Message::Download))
        .into()
}

fn disclosure(label: String, expanded: bool, msg: Msg) -> Element<'static, Message> {
    let arrow = if expanded {
        Glyph::ChevronUp
    } else {
        Glyph::ChevronDown
    };
    motion::button(
        row![text(label).size(13), ui::glyph(arrow, 14., th::dim())]
            .align_y(Alignment::Center)
            .spacing(8),
        Tone::Ghost,
    )
    .padding([7, 8])
    .radius(5.0)
    .on_press(Message::Download(msg))
    .into()
}

fn notice(message: &str) -> Element<'static, Message> {
    container(text(message.to_owned()).color(th::warn()).size(13))
        .width(Fill)
        .padding([12, 16])
        .into()
}

impl App {
    pub(super) fn calendar_open(&self) -> bool {
        self.downloads.calendar.is_some()
    }

    pub(super) fn close_calendar(&mut self) {
        self.downloads.calendar = None;
    }

    pub(super) fn calendar_view(&self) -> Option<Element<'static, Message>> {
        self.downloads
            .calendar
            .map(|picker| picker.view(&self.downloads, self.tz, Utc::now().timestamp()))
    }

    pub(super) fn open_history_settings(&mut self) -> Task<Message> {
        self.downloads
            .open(&self.inst, self.tz, Utc::now().timestamp());
        if self.downloads.show_ranges && self.status.is_some() {
            self.downloads.refresh()
        } else {
            Task::none()
        }
    }

    pub(super) fn update_download(&mut self, msg: Msg) -> Task<Message> {
        let form = &mut self.downloads;
        if matches!(&msg, Msg::Scanned(id,_) if *id!=form.scan_id) {
            return Task::none();
        }
        if !matches!(
            &msg,
            Msg::Intervals(..) | Msg::Refresh | Msg::ToggleDetails(_) | Msg::GapDetails(_)
        ) {
            form.error = None;
        }
        if matches!(
            &msg,
            Msg::Instrument(_)
                | Msg::From(_)
                | Msg::To(_)
                | Msg::SelectMany(_)
                | Msg::Calendar(calendar::Event::Select(_))
                | Msg::UseInterval(_)
        ) {
            form.clear_scan();
        }
        match msg {
            Msg::Tab(tab) => {
                form.tab = tab;
                form.confirm_stop = None;
                form.calendar = None;
                return iced::widget::scrollable::snap_to(
                    iced::widget::scrollable::Id::new("settings-content"),
                    iced::widget::scrollable::RelativeOffset::START,
                );
            }
            Msg::SelectMany(ids) if !ids.is_empty() => {
                let mut ids = ids.into_iter();
                form.inst = ids.next().unwrap();
                form.others = ids.collect();
            }
            Msg::Scan if !form.scanning => return form.check_gaps(self.tz),
            Msg::Scanned(_, result) => {
                form.scanning = false;
                match result {
                    Ok(scan) => form.scan = Some(scan),
                    Err(error) => form.error = Some(error),
                }
            }
            Msg::GapDetails(idx) => {
                form.expanded_gap = (form.expanded_gap != Some(idx)).then_some(idx)
            }
            Msg::Repair if !form.sending => {
                if let Some(scan) = form.scan.as_ref().filter(|s| s.tz == self.tz) {
                    let ids = scan.incomplete();
                    if !ids.is_empty() {
                        let (start, end) = (scan.start, scan.end);
                        form.clear_scan();
                        form.recheck = Some((start, end, self.tz));
                        return form.launch(ids, start, end, true);
                    }
                }
            }
            Msg::ConfirmStop(id) => form.confirm_stop = id,
            Msg::Collection(inst, enabled) if form.changing.is_none() => {
                form.confirm_stop = None;
                form.changing = Some(inst.clone());
                return management::change(inst, enabled);
            }
            Msg::CollectionUpdated(result) => {
                form.changing = None;
                match result {
                    Ok(history) => {
                        form.clear_scan();
                        if let Some(mut status) = self.status.clone() {
                            status.history = history;
                            return self.status_updated(status);
                        }
                    }
                    Err(e) => form.error = Some(e),
                }
            }
            Msg::Calendar(event) => {
                if self.page == crate::model::Page::Settings
                    && self.settings_section == crate::settings::Section::History
                    && !self.symbol.open
                {
                    form.update_calendar(event, self.tz, Utc::now().timestamp());
                }
            }
            Msg::Refresh => return form.refresh(),
            Msg::ToggleRanges => {
                form.show_ranges = !form.show_ranges;
                if form.show_ranges && self.status.is_some() {
                    return form.refresh();
                }
            }
            Msg::ToggleDetails(id) => {
                form.details_for = (form.details_for != Some(id)).then_some(id);
            }
            Msg::Intervals(id, result) if id == form.generation => {
                form.loading = false;
                match result {
                    Ok(rows) => form.intervals = rows,
                    Err(e) => form.range_error = Some(e),
                }
            }
            Msg::UseInterval(v) => {
                form.calendar = None;
                form.show_ranges = false;
                form.inst = v.inst;
                form.others.clear();
                form.from = local_date(v.start, self.tz).to_string();
                form.to = local_date(v.end - 60, self.tz).to_string();
            }
            Msg::Instrument(v) => {
                form.inst = v;
                form.others.clear();
            }
            Msg::From(v) => form.from = v,
            Msg::To(v) => form.to = v,
            Msg::Start if !form.sending => match form.request(self.tz, Utc::now().timestamp()) {
                Ok((inst, start, end)) => {
                    form.inst = inst;
                    form.clear_scan();
                    return form.launch(form.selection(), start, end, false);
                }
                Err(e) => form.error = Some(e.into()),
            },
            Msg::Copy(id) => {
                if let Some(job) = self
                    .status
                    .as_ref()
                    .and_then(|s| s.download.as_ref())
                    .filter(|p| p.id == id && p.state == "done")
                {
                    form.copied = Some(id);
                    return iced::clipboard::write(job.snippet());
                }
            }
            Msg::Resume(id) if !form.sending => {
                if let Some(job) = self
                    .status
                    .as_ref()
                    .and_then(|s| s.download.as_ref())
                    .filter(|p| p.id == id && !p.active())
                {
                    let ids = if job.items.is_empty() {
                        vec![job.inst.clone()]
                    } else {
                        job.items
                            .iter()
                            .filter(|i| i.state != "done")
                            .map(|i| i.inst.clone())
                            .collect()
                    };
                    if ids.is_empty() {
                        return Task::none();
                    }
                    form.inst = ids[0].clone();
                    form.others = ids[1..].to_vec();
                    form.clear_scan();
                    form.from = local_date(job.start, self.tz).to_string();
                    form.to = local_date(job.end - 60, self.tz).to_string();
                    if job.repair {
                        form.tab = Tab::Gaps;
                        form.recheck = Some((job.start, job.end, self.tz));
                    }
                    return form.launch(ids, job.start, job.end, job.repair);
                }
            }
            Msg::Cancel(id) if !form.sending => {
                form.sending = true;
                return submit("cancel", serde_json::json!({"id":id}));
            }
            Msg::Submitted(result) => {
                form.sending = false;
                match result {
                    Ok(p) => {
                        if let Some(status) = self.status.as_mut() {
                            status.download = Some(p);
                        }
                    }
                    Err(e) => {
                        form.recheck = None;
                        form.error = Some(e)
                    }
                }
            }
            _ => {}
        }
        Task::none()
    }

    pub(crate) fn history_action(&self) -> Element<'static, Message> {
        let form = &self.downloads;
        let status = self.status.as_ref();
        let online = status.is_some_and(|s| s.server.ok && s.db.ok);
        if form.tab == Tab::Collection {
            return motion::button(text("添加品种").size(12), Tone::Secondary)
                .padding([7, 11])
                .height(32)
                .radius(5.0)
                .on_press_maybe(
                    (online && form.changing.is_none())
                        .then_some(Message::Symbol(crate::symbol::Msg::Open)),
                )
                .into();
        }
        if let Some(job) = status
            .and_then(|s| s.download.as_ref())
            .filter(|j| j.active())
        {
            let cancelling = job.state == "cancelling" || form.sending;
            return action(
                if cancelling {
                    "正在取消"
                } else if job.repair {
                    "取消补齐"
                } else {
                    "取消下载"
                },
                (online && !cancelling).then_some(Msg::Cancel(job.id)),
                Tone::Secondary,
            );
        }
        let ready =
            online && !form.sending && form.request(self.tz, Utc::now().timestamp()).is_ok();
        if form.tab == Tab::Gaps {
            return action(
                if form.scanning {
                    "检查中"
                } else {
                    "检查缺口"
                },
                (ready && !form.scanning).then_some(Msg::Scan),
                Tone::Secondary,
            );
        }
        action(
            if form.sending {
                "提交中"
            } else {
                "开始下载"
            },
            ready.then_some(Msg::Start),
            Tone::Secondary,
        )
    }

    pub(crate) fn history_settings_view(&self, compact: bool) -> Element<'static, Message> {
        let form = &self.downloads;
        let now = Utc::now().timestamp();
        let online = self.status.as_ref().is_some_and(|s| s.server.ok && s.db.ok);
        let tabs = form.tabs();
        if form.tab == Tab::Collection {
            return column![tabs, self.collection_view(online, compact)]
                .spacing(16)
                .into();
        }
        let selected = if form.others.is_empty() {
            Inst::parse(&form.inst)
                .map(|inst| inst.display())
                .unwrap_or_else(|| "选择品种".to_owned())
        } else {
            format!("已选 {} 个品种", form.others.len() + 1)
        };
        let picker = iced::widget::button(
            row![
                text(selected).size(13).width(Fill),
                ui::glyph(Glyph::ChevronDown, 14., th::dim())
            ]
            .align_y(Alignment::Center)
            .spacing(6),
        )
        .padding([8, 11])
        .width(Fill)
        .style(|_, state| iced::widget::button::Style {
            background: Some(th::surface().into()),
            text_color: th::text(),
            border: Border {
                radius: 6.0.into(),
                width: 1.0,
                color: if matches!(
                    state,
                    iced::widget::button::Status::Hovered | iced::widget::button::Status::Pressed
                ) {
                    th::accent()
                } else {
                    th::border()
                },
            },
            ..Default::default()
        })
        .on_press(Message::Symbol(if form.others.is_empty() {
            crate::symbol::Msg::Open
        } else {
            crate::symbol::Msg::OpenBatch
        }));
        let mut instrument = row![
            picker,
            motion::button(text("多选").size(12), Tone::Ghost)
                .padding([7, 5])
                .on_press(Message::Symbol(crate::symbol::Msg::OpenBatch))
        ]
        .align_y(Alignment::Center)
        .spacing(6)
        .width(220);
        if form.inst != self.inst.id() || !form.others.is_empty() {
            instrument = instrument.push(tooltip(
                motion::button(ui::glyph(Glyph::Undo, 15., th::dim()), Tone::Ghost)
                    .padding(7)
                    .on_press(Message::Download(Msg::Instrument(self.inst.id().into()))),
                text(format!("使用当前行情 {}", self.inst.id())).size(12),
                tooltip::Position::Top,
            ));
        }
        let mut fields = vec![
            setting("交易品种", instrument.into(), compact),
            setting(
                Endpoint::Start.label(),
                date_field(&form.from, Endpoint::Start),
                compact,
            ),
            setting(
                Endpoint::End.label(),
                date_field(&form.to, Endpoint::End),
                compact,
            ),
        ];
        if !online {
            fields.push(notice("等待行情服务连接"));
        } else if let Some(error) = form
            .error
            .as_deref()
            .or_else(|| form.request(self.tz, now).err())
        {
            fields.push(notice(error));
        }

        let mut content = column![
            tabs,
            group(
                if form.tab == Tab::Gaps {
                    "检查范围"
                } else {
                    "行情下载"
                },
                fields
            )
        ]
        .spacing(16);
        if form.tab == Tab::Gaps {
            if let Some(scan) = form.scan.as_ref().filter(|s| s.tz == self.tz) {
                let can_repair = online
                    && !form.sending
                    && !self
                        .status
                        .as_ref()
                        .and_then(|s| s.download.as_ref())
                        .is_some_and(Progress::active);
                content = content.push(form.gaps_view(scan, self.tz, can_repair, compact));
            }
        }
        let mut local = vec![];
        if let Some(job) = self.status.as_ref().and_then(|s| s.download.as_ref()) {
            let expanded = form.details_for == Some(job.id);
            let state = match job.state.as_str() {
                "done" => "已完成",
                "running" if job.repair => "补齐中",
                "running" => "下载中",
                "cancelling" => "取消中",
                "cancelled" => "已取消",
                _ => "未完成",
            };
            local.push(setting(
                if job.repair {
                    "最近补齐"
                } else {
                    "最近下载"
                },
                disclosure(
                    if job.items.len() > 1 {
                        let completed = job.items.iter().filter(|i| i.state == "done").count();
                        format!("{completed} / {} · {state}", job.items.len())
                    } else {
                        format!("{} · {state}", job.inst)
                    },
                    expanded,
                    Msg::ToggleDetails(job.id),
                ),
                compact,
            ));
            if job.active() {
                let mut progress = job.covered as f32 / job.total.max(1) as f32;
                if job.items.len() > 1 {
                    let finished = job
                        .items
                        .iter()
                        .filter(|item| matches!(item.state.as_str(), "done" | "failed"))
                        .count();
                    progress = (finished as f32 + progress) / job.items.len() as f32;
                }
                local.push(
                    container(
                        row![
                            text(if job.items.len() > 1 {
                                format!("{} · {}", job.inst, job.stage)
                            } else {
                                job.stage.clone()
                            })
                            .size(13),
                            progress_bar(0.0..=1.0, progress.clamp(0., 1.)).height(5),
                            text(format!("{:.0}%", progress * 100.)).size(13)
                        ]
                        .spacing(14)
                        .align_y(Alignment::Center),
                    )
                    .padding([13, 16])
                    .width(Fill)
                    .into(),
                );
            }
            let failed = job.state == "failed";
            if failed && !job.message.is_empty() && job.items.len() <= 1 {
                local.push(notice(&job.message));
            }
            if expanded {
                let mut info = column![
                    text(format!(
                        "{} 至 {}",
                        stamp(job.start, self.tz),
                        stamp(job.end - 60, self.tz)
                    ))
                    .size(13),
                    text(if job.items.len() > 1 {
                        let written: i64 = job.items.iter().map(|item| item.written).sum();
                        format!(
                            "共写入 {} 根",
                            written + if job.active() { job.written } else { 0 }
                        )
                    } else {
                        format!(
                            "已覆盖 {} / {} 分钟，本次写入 {} 根",
                            job.covered, job.total, job.written
                        )
                    })
                    .color(th::dim())
                    .size(13)
                ]
                .spacing(8);
                if !failed && !job.message.is_empty() {
                    info = info.push(text(job.message.clone()).size(13).color(th::dim()));
                }
                if job.items.len() > 1 {
                    for item in &job.items {
                        let state = match item.state.as_str() {
                            "done" => format!("已写入 {} 根", item.written),
                            "queued" => "等待中".into(),
                            "running" => "处理中".into(),
                            "cancelled" => "已取消".into(),
                            _ => item.message.clone(),
                        };
                        info = info.push(
                            row![
                                text(item.inst.clone()).size(13),
                                horizontal_space(),
                                text(state).size(13).color(if item.state == "failed" {
                                    th::warn()
                                } else {
                                    th::dim()
                                })
                            ]
                            .spacing(10),
                        );
                    }
                }
                if job.state == "done" && job.items.len() <= 1 {
                    info = info.push(action(
                        if form.copied == Some(job.id) {
                            "已复制"
                        } else {
                            "复制 Python 代码"
                        },
                        Some(Msg::Copy(job.id)),
                        Tone::Secondary,
                    ));
                }
                local.push(container(info).padding([13, 16]).width(Fill).into());
            }
            if !job.active() && job.state != "done" {
                local.push(setting(
                    "未完成的任务",
                    action(
                        if job.repair {
                            "继续补齐"
                        } else {
                            "继续下载"
                        },
                        (online && !form.sending).then_some(Msg::Resume(job.id)),
                        Tone::Secondary,
                    ),
                    compact,
                ));
            }
        }
        local.push(setting(
            "已保存区间",
            disclosure(
                if form.show_ranges { "收起" } else { "查看" }.into(),
                form.show_ranges,
                Msg::ToggleRanges,
            ),
            compact,
        ));
        if form.show_ranges {
            let mut list = column![].spacing(4);
            if let Some(error) = &form.range_error {
                list = list.push(notice(error));
            } else if !form.loading && form.intervals.is_empty() {
                list = list.push(text("暂无本地数据").size(13).color(th::dim()));
            }
            for entry in form.intervals.iter().take(200) {
                let range = text(format!(
                    "{} 至 {}",
                    stamp(entry.start, self.tz),
                    stamp(entry.end - 60, self.tz)
                ))
                .size(13)
                .color(th::dim());
                let inst = text(entry.inst.clone()).size(13).width(Fill);
                let content: Element<Message> = if compact {
                    column![inst, range].spacing(5).into()
                } else {
                    row![inst, range]
                        .spacing(12)
                        .align_y(Alignment::Center)
                        .into()
                };
                let source = if self
                    .status
                    .as_ref()
                    .is_some_and(|s| s.history.contains_key(&entry.inst))
                {
                    "持续采集"
                } else {
                    "历史下载"
                };
                let help = format!(
                    "{source} · {} 根分钟线 · 点击填入日期",
                    (entry.end - entry.start) / 60
                );
                list = list.push(tooltip(
                    motion::button(content, Tone::Ghost)
                        .width(Fill)
                        .padding([9, 8])
                        .on_press(Message::Download(Msg::UseInterval(entry.clone()))),
                    text(help).size(12),
                    tooltip::Position::Top,
                ));
            }
            let mut footer = row![].align_y(Alignment::Center);
            if form.intervals.len() > 200 {
                footer = footer.push(text("仅显示最近 200 个区间").size(13).color(th::dim()));
            }
            footer = footer.push(horizontal_space()).push(action(
                if form.loading { "读取中" } else { "刷新" },
                (online && !form.loading).then_some(Msg::Refresh),
                Tone::Ghost,
            ));
            local.push(
                container(list.push(footer))
                    .padding([8, 10])
                    .width(Fill)
                    .into(),
            );
        }
        content.push(group("本地数据", local)).into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::Page,
        settings::{Msg as SettingsMsg, Section},
    };

    #[test]
    fn history_is_a_settings_section_and_preserves_the_workspace_and_form() {
        let (mut app, _) = App::new();
        assert!(Section::ALL.contains(&Section::History));
        assert_eq!(
            Page::ALL.map(Page::label),
            ["行情", "研究", "回测", "模拟", "设置"]
        );
        app.page = Page::Research;
        let _ = app.update_inner(Message::Page(Page::Settings));
        let _ = app.update_inner(Message::Settings(SettingsMsg::Section(Section::History)));
        assert_eq!(app.page, Page::Settings);
        assert_eq!(app.workspace_page(), Page::Research);
        assert_eq!(app.downloads.inst, app.inst.id());
        let (from, to) = app.downloads.dates().unwrap();
        assert_eq!(to - from, chrono::Duration::days(6));
        assert!(!app.downloads.show_ranges);
        let _ = app.update_inner(Message::Download(Msg::Instrument("SOL-USDT".into())));
        let _ = app.update_inner(Message::Download(Msg::From("2024-04-01".into())));
        let _ = app.update_inner(Message::Download(Msg::To("2024-04-02".into())));
        let _ = app.update_inner(Message::Settings(SettingsMsg::Section(Section::Chart)));
        let _ = app.update_inner(Message::Settings(SettingsMsg::Section(Section::History)));
        let _ = app.update_inner(Message::Escape);
        assert_eq!(app.page, Page::Research);
        let _ = app.update_inner(Message::Page(Page::Settings));
        assert_eq!(app.settings_section, Section::History);
        assert_eq!(app.downloads.inst, "SOL-USDT");
        assert_eq!(app.downloads.from, "2024-04-01");
        assert_eq!(app.downloads.to, "2024-04-02");
    }

    fn search_for_eth(app: &mut App) {
        use crate::symbol::Msg as Search;
        let _ = app.update_inner(Message::Symbol(Search::Open));
        let _ = app.update_inner(Message::Symbol(Search::Query("eth".into())));
        let hits = [("ETH-USDT", "SPOT"), ("ETH-USDT-SWAP", "SWAP")]
            .into_iter()
            .map(|(id, kind)| {
                serde_json::from_value(serde_json::json!({
                    "inst_id": id, "inst_type": kind, "state":"live",
                    "base_ccy":"ETH", "quote_ccy":"USDT", "collected": false
                }))
                .unwrap()
            })
            .collect();
        let _ = app.update_inner(Message::Symbol(Search::Loaded(
            app.symbol.request,
            "eth".into(),
            Ok(hits),
        )));
    }

    #[test]
    fn batch_picks_are_applied_together_and_collection_does_not_change_chart() {
        use crate::symbol::Msg as Search;
        let (mut app, _) = App::new();
        app.inst = Inst::new("BTC-USDT");
        let _ = app.update_inner(Message::Page(Page::Settings));
        let _ = app.update_inner(Message::Settings(SettingsMsg::Section(Section::History)));
        let _ = app.update_download(Msg::Instrument("BTC-USDT".into()));
        let _ = app.update_inner(Message::Symbol(Search::OpenBatch));
        search_for_eth(&mut app);
        let _ = app.update_inner(Message::Symbol(Search::Submit));
        let _ = app.update_inner(Message::Symbol(Search::Submit));
        let _ = app.update_inner(Message::Symbol(Search::Pick(1)));
        assert!(app.symbol.open);
        assert_eq!(app.downloads.selection(), ["BTC-USDT"]);
        let _ = app.update_inner(Message::Symbol(Search::RemoveBatch("BTC-USDT".into())));
        let _ = app.update_inner(Message::Symbol(Search::ApplyBatch));
        assert!(!app.symbol.open);
        assert_eq!(app.downloads.selection(), ["ETH-USDT", "ETH-USDT-SWAP"]);
        let _ = app.update_download(Msg::Tab(Tab::Gaps));
        let _ = app.update_inner(Message::Symbol(Search::OpenBatch));
        let _ = app.update_inner(Message::Symbol(Search::ClearBatch));
        let _ = app.update_inner(Message::Escape);
        assert_eq!(app.downloads.selection(), ["ETH-USDT", "ETH-USDT-SWAP"]);
        let _ = app.update_download(Msg::Tab(Tab::Collection));
        search_for_eth(&mut app);
        let _ = app.update_inner(Message::Symbol(Search::Pick(1)));
        assert_eq!(app.downloads.changing.as_deref(), Some("ETH-USDT-SWAP"));
        assert_eq!(app.inst.id(), "BTC-USDT");
        assert!(!app.downloads.sending);
    }

    #[test]
    fn changing_the_range_discards_a_late_scan() {
        let (mut app, _) = App::new();
        app.downloads = form("2024-04-01");
        let _ = app.update_download(Msg::Scan);
        let id = app.downloads.scan_id;
        assert!(app.downloads.scanning);
        let _ = app.update_download(Msg::To("2024-04-02".into()));
        let _ = app.update_download(Msg::Scanned(id, Err("stale".into())));
        assert!(app.downloads.error.is_none());
        assert!(!app.downloads.scanning);
    }

    #[test]
    fn picking_history_spot_or_swap_does_not_switch_the_chart_or_start_a_download() {
        use crate::symbol::Msg as Search;
        let (mut app, _) = App::new();
        app.inst = Inst::new("BTC-USDT");
        app.collected = Some(true);
        let _ = app.update_inner(Message::Page(Page::Settings));
        let _ = app.update_inner(Message::Settings(SettingsMsg::Section(Section::History)));
        app.downloads = form("2024-04-01");
        for (key, expected) in [(true, "ETH-USDT-SWAP"), (false, "ETH-USDT")] {
            search_for_eth(&mut app);
            if key {
                let _ = app.update_inner(Message::ArrowKey(1));
                let _ = app.update_inner(Message::Symbol(Search::Submit));
            } else {
                let _ = app.update_inner(Message::Symbol(Search::Pick(0)));
            }
            assert!(!app.symbol.open && !app.downloads.sending);
            assert_eq!(app.page, Page::Settings);
            assert_eq!(app.settings_section, Section::History);
            assert_eq!(app.downloads.request(0, 1797764640).unwrap().0, expected);
            assert_eq!(app.downloads.from, "2024-04-01");
            assert_eq!(app.inst.id(), "BTC-USDT");
            assert_eq!(app.collected, Some(true));
        }
    }

    #[test]
    fn dismissing_history_search_keeps_the_dialog_and_ignores_stale_results() {
        use crate::symbol::Msg as Search;
        let (mut app, _) = App::new();
        let _ = app.update_inner(Message::Page(Page::Settings));
        let _ = app.update_inner(Message::Settings(SettingsMsg::Section(Section::History)));
        app.downloads.inst = "SOL-USDT".into();
        search_for_eth(&mut app);
        let old = app.symbol.request;
        let stale = app.symbol.hits.clone();
        let _ = app.update_inner(Message::CapturedEscape);
        assert!(!app.symbol.open);
        assert_eq!(app.page, Page::Settings);
        let _ = app.update_inner(Message::Symbol(Search::Open));
        let _ = app.update_inner(Message::Symbol(Search::Query("eth".into())));
        let _ = app.update_inner(Message::Symbol(Search::Loaded(
            old,
            "eth".into(),
            Ok(stale),
        )));
        let _ = app.update_inner(Message::Symbol(Search::Submit));
        assert!(app.symbol.hits.is_empty());
        assert_eq!(app.downloads.inst, "SOL-USDT");
        let _ = app.update_inner(Message::Escape);
        assert!(!app.symbol.open);
        assert_eq!(app.page, Page::Settings);
    }

    fn form(date: &str) -> State {
        State {
            inst: "eth/usdt".into(),
            from: date.into(),
            to: date.into(),
            ..Default::default()
        }
    }

    #[test]
    fn first_open_uses_seven_local_days_and_submits_the_displayed_dates() {
        let mut form = State::default();
        let now = Utc
            .with_ymd_and_hms(2024, 3, 1, 16, 5, 0)
            .unwrap()
            .timestamp();
        let tz = 8 * 3600;
        let inst = Inst::new("BTC-USDT");
        form.open(&inst, tz, now);
        assert_eq!(form.from, "2024-02-24");
        assert_eq!(form.to, "2024-03-01");
        let request = form.request(tz, now).unwrap();
        assert_eq!(request.2 - request.1, 7 * 86400);
        assert_eq!(request.2, now - 300);
        form.open(&inst, tz, now + 86400);
        assert_eq!(form.request(tz, now + 86400).unwrap(), request);
    }

    #[test]
    fn picking_local_history_reveals_dates_and_closes_the_list() {
        let (mut app, _) = App::new();
        app.tz = 8 * 3600;
        let _ = app.update_download(Msg::ToggleRanges);
        assert!(app.downloads.show_ranges);
        let _ = app.update_download(Msg::UseInterval(Interval {
            inst: "ETH-USDT".into(),
            start: 1711900800,
            end: 1711987200,
        }));
        assert!(!app.downloads.show_ranges);
        assert_eq!(app.downloads.from, "2024-04-01");
        assert_eq!(app.downloads.to, "2024-04-01");
        assert_eq!(app.downloads.inst, "ETH-USDT");
        let _ = app.update_download(Msg::ToggleDetails(42));
        assert_eq!(app.downloads.details_for, Some(42));
        let _ = app.update_download(Msg::ToggleDetails(42));
        assert_eq!(app.downloads.details_for, None);
    }

    #[test]
    fn inclusive_dates_follow_the_selected_calendar() {
        let now = 1797764640;
        let (id, start, end) = form("2024-04-01").request(8 * 3600, now).unwrap();
        assert_eq!(id, "ETH-USDT");
        assert_eq!((start, end), (1711900800, 1711987200));
        for (date, hours) in [("2024-03-10", 23), ("2024-11-03", 25)] {
            let (_, a, b) = form(date).request(-8 * 3600, now).unwrap();
            assert_eq!(b - a, hours * 3600);
        }
        assert_eq!(form("2026-12-20").request(0, now + 45).unwrap().2, now);
    }

    #[test]
    fn invalid_input_cannot_fall_back_to_another_symbol_or_day() {
        let now = 1797764640;
        for day in ["2024-02-30", "2028-05-05", "2010-01-01", ""] {
            assert!(form(day).request(0, now).is_err());
        }
        let mut invalid = form("2024-04-01");
        invalid.to = "2024-03-31".into();
        assert!(invalid.request(0, now).is_err());
        invalid.to = invalid.from.clone();
        invalid.inst = "ETH$-USDT".into();
        assert!(invalid.request(0, now).is_err());
    }
}
