//! 统一导航下的结果详情与回测记录目录。
use super::*;
use crate::motion::{self, Tone};
use iced::widget::{column, container, horizontal_space, row, text, tooltip};
use iced::{Alignment, Fill};

pub(super) fn button(label: &'static str, msg: Msg, tone: Tone) -> Element<'static, Message> {
    motion::button(text(label).size(11), tone)
        .padding([5, 10])
        .on_press(Message::Backtest(msg))
        .into()
}
pub(super) fn tip<'a>(
    content: impl Into<Element<'a, Message>>,
    detail: &str,
) -> Element<'a, Message> {
    tooltip(
        content,
        container(text(detail.to_owned()).size(11).width(320))
            .padding(10)
            .style(|_| container::Style {
                background: Some(th::surface().into()),
                text_color: Some(th::text()),
                border: iced::Border {
                    color: th::border(),
                    width: 1.0,
                    radius: 5.0.into(),
                },
                ..Default::default()
            }),
        tooltip::Position::Bottom,
    )
    .gap(6)
    .into()
}
const RETURN_HELP: &str = "期末权益相对初始资金的累计变化，包含报告中计入的交易成本。";
const DRAWDOWN_HELP: &str = "净值从历史高点回落的最大幅度。";
const SHARPE_HELP: &str = "逐根收益均值除以标准差后年化；未扣无风险利率，短样本可能失真。";
pub(super) fn number(value: Option<f64>, percentage: bool, signed: bool) -> String {
    let Some(mut value) = value.filter(|v| v.is_finite()) else {
        return "—".into();
    };
    if percentage {
        value *= 100.0;
    }
    if !value.is_finite() {
        return "—".into();
    }
    let mut output = if value.abs() >= 1e6 {
        if signed {
            format!("{value:+.2e}")
        } else {
            format!("{value:.2e}")
        }
    } else if signed {
        format!("{value:+.2}")
    } else {
        format!("{value:.2}")
    };
    if percentage {
        output.push('%');
    }
    output
}
pub(super) fn status_label(status: &str) -> &'static str {
    match status {
        "completed" => "完成",
        "failed" => "失败",
        "cancelled" => "已取消",
        "interrupted" => "已中断",
        "timed_out" => "超时",
        "running" => "运行中",
        "invalid_report" => "报告异常",
        _ => "已结束",
    }
}
pub(super) fn status_color(status: &str) -> iced::Color {
    match status {
        "completed" => th::up(),
        "failed" | "invalid_report" => th::down(),
        "running" => th::accent(),
        _ => th::warn(),
    }
}
impl State {
    pub fn view<'a>(
        &'a self,
        script: &'a crate::script::State,
        tz: i32,
        width: f32,
    ) -> Element<'a, Message> {
        if self.tab == View::History {
            return self.history_view(script, tz, width);
        }
        if self.tab == View::Run && script.opened {
            return script.view(tz, width);
        }
        let header = container(
            row![
                crate::catalog::back("返回历史回测", Message::Backtest(Msg::Tab(View::History))),
                text(if self.tab == View::Run {
                    "策略工作区"
                } else {
                    "回测详情"
                })
                .size(18),
                horizontal_space(),
                crate::catalog::action(
                    "代码",
                    None,
                    script
                        .opened
                        .then_some(Message::Backtest(Msg::Tab(View::Run))),
                    Tone::Tab(self.tab == View::Run)
                ),
                crate::catalog::action(
                    "回测结果",
                    None,
                    if self.result.is_some() {
                        Some(Message::Backtest(Msg::Tab(View::Result)))
                    } else {
                        script
                            .report_folder()
                            .filter(|folder| folder.is_dir())
                            .map(|folder| Message::Backtest(Msg::LoadFolder(folder.into())))
                    },
                    Tone::Tab(self.tab == View::Result)
                )
            ]
            .spacing(12)
            .align_y(Alignment::Center),
        )
        .padding([8, 18])
        .width(Fill);
        let body = if self.tab == View::Run {
            script.view(tz, width)
        } else {
            self.result_view(tz, width)
        };
        motion::reveal(
            format!("backtest-{:?}", self.tab),
            column![header, body].width(Fill).height(Fill),
        )
    }
}
