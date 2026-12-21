//! 历史数据的起止日历。选中日期前，翻页只移动日历，不改表单。
use super::{local_date, Msg, State, HISTORY_START};
use crate::{
    icon::Glyph,
    motion::{self, Tone},
    theme as th, ui, Message,
};
use chrono::{Datelike, Months, NaiveDate};
use iced::{
    widget::{
        button, column, container, horizontal_space, mouse_area, opaque, pick_list, row, stack,
        text, Space,
    },
    Alignment, Border, Element, Fill,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Endpoint {
    Start,
    End,
}

impl Endpoint {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Start => "开始时间",
            Self::End => "结束时间",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum Event {
    Open(Endpoint),
    Month(NaiveDate),
    Select(NaiveDate),
    Close,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Picker {
    endpoint: Endpoint,
    month: NaiveDate,
}

fn first(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap()
}

// 服务只接收 UTC 起点之后的完整分钟。午夜尚未收盘时，最后可选日仍为昨天。
fn bounds(tz: i32, now: i64) -> (NaiveDate, NaiveDate) {
    let lower = local_date(HISTORY_START - 1, tz).succ_opt().unwrap();
    let upper = local_date(now.div_euclid(60) * 60 - 1, tz);
    (lower, upper)
}

fn date_at(month: NaiveDate, index: u32) -> Option<NaiveDate> {
    let offset = month.weekday().num_days_from_monday();
    month.with_day(index.checked_sub(offset)? + 1)
}

impl State {
    pub(super) fn update_calendar(&mut self, event: Event, tz: i32, now: i64) {
        let (min, max) = bounds(tz, now);
        match event {
            Event::Open(endpoint) => {
                let (focus, other) = match endpoint {
                    Endpoint::Start => (&self.from, &self.to),
                    Endpoint::End => (&self.to, &self.from),
                };
                let day = focus
                    .parse::<NaiveDate>()
                    .or_else(|_| other.parse())
                    .unwrap_or(max);
                self.calendar = Some(Picker {
                    endpoint,
                    month: first(day.clamp(min, max)),
                });
            }
            Event::Month(day) => {
                if let Some(picker) = &mut self.calendar {
                    picker.month = first(day).clamp(first(min), first(max));
                }
            }
            Event::Select(day) => {
                let Some(picker) = self.calendar else { return };
                if first(day) != picker.month || !(min..=max).contains(&day) {
                    return;
                }
                // 用户可以先选任一端。若跨过另一端，先合为一天，便于继续选择。
                match picker.endpoint {
                    Endpoint::Start => {
                        self.from = day.to_string();
                        if self.to.parse::<NaiveDate>().is_ok_and(|end| end < day) {
                            self.to = self.from.clone();
                        }
                    }
                    Endpoint::End => {
                        self.to = day.to_string();
                        if self
                            .from
                            .parse::<NaiveDate>()
                            .is_ok_and(|start| start > day)
                        {
                            self.from = self.to.clone();
                        }
                    }
                }
                self.calendar = None;
            }
            Event::Close => self.calendar = None,
        }
    }
}

fn send(event: Event) -> Message {
    Message::Download(Msg::Calendar(event))
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Month(u32);
impl std::fmt::Display for Month {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} 月", self.0)
    }
}

fn arrow(icon: Glyph, target: Option<NaiveDate>) -> Element<'static, Message> {
    let color = if target.is_some() {
        th::text()
    } else {
        th::alpha(th::dim(), 0.4)
    };
    motion::button(ui::glyph(icon, 14., color), Tone::Ghost)
        .radius(5.)
        .padding(8)
        .on_press_maybe(target.map(|date| send(Event::Month(date))))
        .into()
}

impl Picker {
    pub(super) fn view(self, form: &State, tz: i32, now: i64) -> Element<'static, Message> {
        let (min, max) = bounds(tz, now);
        let month = self.month;
        let year = month.year();
        let current = match self.endpoint {
            Endpoint::Start => &form.from,
            Endpoint::End => &form.to,
        }
        .parse::<NaiveDate>()
        .ok();
        let range = form.dates().ok();
        let today = local_date(now, tz);
        let years = (min.year()..=max.year()).rev().collect::<Vec<_>>();
        let months = (1..=12)
            .filter(|&m| {
                let d = month.with_month(m).unwrap();
                d >= first(min) && d <= first(max)
            })
            .map(Month)
            .collect::<Vec<_>>();
        let heading = row![
            text(self.endpoint.label()).size(15),
            horizontal_space(),
            motion::button(ui::glyph(Glyph::Close, 14., th::dim()), Tone::Ghost)
                .padding(8)
                .radius(5.)
                .on_press(send(Event::Close))
        ]
        .align_y(Alignment::Center);
        let controls = row![
            arrow(
                Glyph::ChevronLeft,
                month
                    .checked_sub_months(Months::new(1))
                    .filter(|d| *d >= first(min))
            ),
            horizontal_space(),
            pick_list(years, Some(year), move |y| send(Event::Month(
                month.with_year(y).unwrap()
            )))
            .width(88)
            .text_size(13)
            .padding([7, 10])
            .style(th::pick_list_style)
            .menu_style(th::menu_style),
            pick_list(months, Some(Month(month.month())), move |m| send(
                Event::Month(month.with_month(m.0).unwrap())
            ))
            .width(80)
            .text_size(13)
            .padding([7, 10])
            .style(th::pick_list_style)
            .menu_style(th::menu_style),
            horizontal_space(),
            arrow(
                Glyph::ChevronRight,
                month
                    .checked_add_months(Months::new(1))
                    .filter(|d| *d <= first(max))
            ),
        ]
        .spacing(6)
        .align_y(Alignment::Center);
        let mut weekdays = row![].spacing(4);
        for name in ["一", "二", "三", "四", "五", "六", "日"] {
            weekdays =
                weekdays.push(container(text(name).size(12).color(th::dim())).center_x(Fill));
        }
        let mut grid = column![].spacing(3);
        for week in 0..6 {
            let mut days = row![].spacing(4);
            for i in 0..7 {
                let Some(date) = date_at(month, week * 7 + i) else {
                    days = days.push(Space::new(Fill, 32));
                    continue;
                };
                let enabled = (min..=max).contains(&date);
                let selected = enabled && Some(date) == current;
                let in_range = enabled && range.is_some_and(|(a, b)| date >= a && date <= b);
                let cell = button(
                    container(text(date.day().to_string()).size(13))
                        .center_x(Fill)
                        .center_y(Fill),
                )
                .width(Fill)
                .height(32)
                .padding(0)
                .style(move |_, state| {
                    let hover = matches!(state, button::Status::Hovered | button::Status::Pressed);
                    let bg = if selected {
                        th::primary()
                    } else if hover {
                        th::hover()
                    } else if in_range {
                        th::selected()
                    } else {
                        iced::Color::TRANSPARENT
                    };
                    button::Style {
                        background: Some(bg.into()),
                        text_color: if !enabled {
                            th::alpha(th::dim(), 0.4)
                        } else if selected {
                            iced::Color::WHITE
                        } else {
                            th::text()
                        },
                        border: Border {
                            radius: 6.0.into(),
                            width: if date == today && enabled && !selected {
                                1.
                            } else {
                                0.
                            },
                            color: th::accent(),
                        },
                        ..Default::default()
                    }
                })
                .on_press_maybe(enabled.then_some(send(Event::Select(date))));
                days = days.push(cell);
            }
            grid = grid.push(days);
        }
        let panel = container(column![heading, controls, weekdays, grid].spacing(10))
            .padding(16)
            .width(322)
            .style(|_| container::Style {
                background: Some(th::panel().into()),
                text_color: Some(th::text()),
                border: Border {
                    color: th::border(),
                    width: 1.,
                    radius: 10.0.into(),
                },
                ..Default::default()
            });
        let backdrop = opaque(
            mouse_area(
                container(horizontal_space())
                    .width(Fill)
                    .height(Fill)
                    .style(|_| container::Style {
                        background: Some(th::alpha(th::bg(), 0.64).into()),
                        ..Default::default()
                    }),
            )
            .on_press(send(Event::Close)),
        );
        stack![
            backdrop,
            container(opaque(panel)).center_x(Fill).center_y(Fill)
        ]
        .width(Fill)
        .height(Fill)
        .into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        model::Page,
        settings::{Msg as SettingsMsg, Section},
        App,
    };

    fn day(s: &str) -> NaiveDate {
        s.parse().unwrap()
    }
    fn now() -> i64 {
        day("2026-12-21")
            .and_hms_opt(1, 30, 45)
            .unwrap()
            .and_utc()
            .timestamp()
    }
    fn form_with_dates() -> State {
        State {
            inst: "ETH-USDT".into(),
            from: "2024-02-01".into(),
            to: "2024-03-04".into(),
            ..Default::default()
        }
    }

    #[test]
    fn monday_grid_handles_leap_day_and_six_week_months() {
        let feb = day("2024-02-01");
        assert_eq!(date_at(feb, 2), None);
        assert_eq!(date_at(feb, 3), Some(feb));
        assert_eq!(date_at(feb, 31), Some(day("2024-02-29")));
        assert_eq!(date_at(feb, 32), None);
        assert_eq!(date_at(day("2026-03-01"), 36), Some(day("2026-03-31")));
        assert_eq!(date_at(day("2025-02-01"), 33), None);
    }

    #[test]
    fn calendar_changes_only_the_requested_edge_and_feeds_the_inclusive_request() {
        let mut form = form_with_dates();
        form.update_calendar(Event::Open(Endpoint::Start), 0, now());
        form.update_calendar(Event::Select(day("2024-02-29")), 0, now());
        assert_eq!(form.from, "2024-02-29");
        assert_eq!(form.to, "2024-03-04");
        assert!(form.calendar.is_none());
        form.update_calendar(Event::Open(Endpoint::End), 0, now());
        form.update_calendar(Event::Select(day("2024-03-01")), 0, now());
        let (_, a, b) = form.request(0, now()).unwrap();
        assert_eq!(b - a, 2 * 86400);
        form.update_calendar(Event::Open(Endpoint::End), 0, now());
        form.update_calendar(Event::Month(day("2023-12-01")), 0, now());
        assert_eq!(form.to, "2024-03-01");
        form.update_calendar(Event::Select(day("2023-12-31")), 0, now());
        assert_eq!(form.from, "2023-12-31");
        assert_eq!(form.to, form.from);
        form.update_calendar(Event::Open(Endpoint::Start), 0, now());
        form.update_calendar(Event::Month(day("2024-01-01")), 0, now());
        form.update_calendar(Event::Select(day("2024-01-03")), 0, now());
        assert_eq!(form.to, "2024-01-03");
        assert_eq!(form.to, form.from);
    }

    #[test]
    fn future_and_stale_clicks_cannot_select_outside_the_current_month() {
        let mut form = form_with_dates();
        form.update_calendar(Event::Open(Endpoint::End), 0, now());
        form.update_calendar(Event::Month(day("2030-12-01")), 0, now());
        assert_eq!(form.calendar.unwrap().month, day("2026-12-01"));
        for d in ["2026-12-22", "2026-11-30"] {
            form.update_calendar(Event::Select(day(d)), 0, now());
            assert_eq!(form.to, "2024-03-04");
        }
        form.update_calendar(Event::Select(day("2026-12-21")), 0, now());
        assert_eq!(form.request(0, now()).unwrap().2, now().div_euclid(60) * 60);
        let midnight = now() - 90 * 60;
        assert_eq!(bounds(0, midnight).1, day("2026-12-20"));
        assert_eq!(bounds(8 * 3600, midnight).1, day("2026-12-21"));
        assert_eq!(bounds(0, now()).0, day("2017-01-01"));
        assert_eq!(bounds(8 * 3600, now()).0, day("2017-01-02"));
    }

    #[test]
    fn both_calendars_open_immediately_and_dismiss_without_changing_dates() {
        let (mut app, _) = App::new();
        let _ = app.update_inner(Message::Page(Page::Settings));
        let _ = app.update_inner(Message::Settings(SettingsMsg::Section(Section::History)));
        let dates = app.downloads.dates().unwrap();
        let _ = app.update_inner(send(Event::Open(Endpoint::Start)));
        assert!(app.calendar_open());
        let _ = app.update_inner(send(Event::Month(day("2022-01-01"))));
        let _ = app.update_inner(Message::Escape);
        assert_eq!(app.page, Page::Settings);
        assert!(!app.calendar_open());
        let _ = app.update_inner(send(Event::Open(Endpoint::End)));
        assert!(app.calendar_open());
        let _ = app.update_inner(Message::Settings(SettingsMsg::Section(Section::Chart)));
        assert!(!app.calendar_open());
        let _ = app.update_inner(Message::Settings(SettingsMsg::Section(Section::History)));
        assert_eq!(app.downloads.dates().unwrap(), dates);
    }
}
