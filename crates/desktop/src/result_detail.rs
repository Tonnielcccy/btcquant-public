//! 结果详情：密集摘要配合按需分区，说明放在悬停提示中。
use super::result_view::{button, number, status_color, status_label, tip};
use super::*;
use crate::motion::{self, Tone};
use iced::widget::{column, container, horizontal_space, row, text};
use iced::{Alignment, Fill};

fn signed_color(value: Option<f64>) -> iced::Color {
    match value {
        Some(v) if v < 0.0 => th::down(),
        Some(_) => th::up(),
        None => th::dim(),
    }
}
fn card(label: &str, value: String, help: &str, color: iced::Color) -> Element<'static, Message> {
    container(
        column![
            tip(text(label.to_owned()).size(10).color(th::dim()), help),
            text(value).size(18).color(color)
        ]
        .spacing(6),
    )
    .padding([10, 12])
    .width(Fill)
    .style(|_| container::Style {
        background: Some(th::panel().into()),
        border: iced::Border {
            radius: 5.0.into(),
            ..Default::default()
        },
        ..Default::default()
    })
    .into()
}
fn page_scroll(body: iced::widget::Column<'_, Message>) -> Element<'_, Message> {
    scrollable(container(body.spacing(14)).padding([14, 18]).width(Fill))
        .id(scrollable::Id::new("btcq-result-content"))
        .width(Fill)
        .height(Fill)
        .into()
}
fn pages(
    current: usize,
    count: usize,
    size: usize,
    msg: fn(usize) -> Msg,
) -> Element<'static, Message> {
    let total = count.saturating_sub(1) / size.max(1) + 1;
    row![
        motion::button(text("上一页").size(11), Tone::Ghost)
            .on_press_maybe((current > 0).then(|| Message::Backtest(msg(current - 1)))),
        text(format!("{} / {} · {} 条", current + 1, total, count))
            .size(10)
            .color(th::dim()),
        motion::button(text("下一页").size(11), Tone::Ghost)
            .on_press_maybe((current + 1 < total).then(|| Message::Backtest(msg(current + 1))))
    ]
    .spacing(10)
    .align_y(Alignment::Center)
    .into()
}
impl State {
    pub(super) fn result_view(&self, tz: i32, width: f32) -> Element<'_, Message> {
        let Some(done) = &self.result else {
            let mut body = column![text(if self.loading {
                "读取中…"
            } else {
                "暂无结果"
            })
            .size(12)
            .color(th::dim())]
            .spacing(12);
            if let Some(error) = &self.error {
                body = body.push(text(error).size(11).color(th::down()));
            }
            return container(body).center_x(Fill).center_y(Fill).into();
        };
        let summary = choice_from_completed(done);
        let mut title = row![
            text(summary.label).size(16),
            horizontal_space(),
            text(status_label(&summary.status))
                .size(10)
                .color(status_color(&summary.status)),
            button("目录", Msg::OpenReport, Tone::Ghost)
        ]
        .spacing(12)
        .align_y(Alignment::Center);
        if let Some(r) = &done.report {
            title = title.push(tip(
                text(format!("{} · {}", r.config.inst, r.config.timeframe))
                    .size(10)
                    .color(th::dim()),
                &format!(
                    "{} → {} · {}",
                    report_time(r.data.first_ts, tz),
                    report_time(r.data.last_ts, tz),
                    crate::fmt::tz_label(tz)
                ),
            ));
        }
        let mut tabs = row![].spacing(3);
        for (label, page) in [
            ("收益概览", ResultPage::Overview),
            ("交易明细", ResultPage::Trades),
            ("图形复盘", ResultPage::Review),
            ("每日持仓", ResultPage::Daily),
            ("日志", ResultPage::Logs),
            ("运行分析", ResultPage::Performance),
        ] {
            tabs = tabs.push(button(
                label,
                Msg::ResultPage(page),
                Tone::Tab(self.result_page == page),
            ));
        }
        tabs = tabs.push(horizontal_space());
        if let Some(r) = &done.report {
            if !r.warnings.is_empty() {
                tabs = tabs.push(button(
                    if self.warnings_open {
                        "收起提示"
                    } else {
                        "数据提示"
                    },
                    Msg::ToggleWarnings,
                    Tone::Ghost,
                ));
            }
        }
        let mut header = column![title, tabs].spacing(10);
        if let Some(error) = &self.error {
            header = header.push(text(error).size(11).color(th::down()));
        }
        if let Some(error) = &done.report_error {
            header = header.push(text(error).size(11).color(th::warn()));
        }
        if self.warnings_open {
            if let Some(r) = &done.report {
                for warning in &r.warnings {
                    header = header.push(text(warning).size(10).color(th::warn()));
                }
            }
        }
        let body = match self.result_page {
            ResultPage::Overview => {
                if let Some(r) = &done.report {
                    self.overview(done, r, tz, width)
                } else {
                    self.logs(done)
                }
            }
            ResultPage::Trades => self.trades(tz, width),
            ResultPage::Review => self.review_view(tz),
            ResultPage::Daily => {
                if let Some(r) = &done.report {
                    self.daily(r, tz, width)
                } else {
                    container(text("暂无持仓记录").size(12).color(th::dim()))
                        .padding(18)
                        .into()
                }
            }
            ResultPage::Logs => self.logs(done),
            ResultPage::Performance => self.performance(done, tz),
        };
        column![container(header).padding([12, 18]).width(Fill), body]
            .height(Fill)
            .into()
    }
    fn overview<'a>(
        &'a self,
        done: &'a Completed,
        r: &'a Report,
        tz: i32,
        width: f32,
    ) -> Element<'a, Message> {
        let specs=[
            ("策略收益","total_return",true,true,"期末权益 / 初始资金 − 1，含已计入账户的手续费、滑点和资金费。期末持仓按市值计入。"),
            ("年化收益","annual_return",true,true,"按实际覆盖时间复合年化，全年按 365 天。短样本只是外推，无法表示稳定获利能力。"),
            ("基准收益","benchmark_return",true,true,"同一标的首根至末根收盘价涨幅，无杠杆、不计费用。仅使用本次回测已取得的 K 线。"),
            ("超额收益","excess_return",true,true,"策略累计收益率减去价格基准累计收益率，数值是百分点差。"),
            ("最大回撤","max_drawdown",true,false,"权益相对历史高点回落的最大幅度，包括初始资金。精确值取完整曲线，绘图采样不影响指标。"),
            ("夏普","sharpe",false,false,"逐根收益均值 / 样本标准差 × √年 K 线数，无风险利率为 0。365 天年化；短样本和缺口会影响解释。"),
            ("Alpha","alpha",true,true,"逐根策略收益减 Beta × 基准收益的均值后复合年化；无风险利率取 0。基准方差为零或缺少价格时留空。"),
            ("Beta","beta",false,false,"同一时间戳的逐根收益协方差 / 基准收益方差。基准是无杠杆的标的价格涨幅。"),
            ("索提诺","sortino",false,false,"逐根收益均值 / 下行偏差 × √年 K 线数；目标收益为 0，下行偏差以全部有效样本为分母。无下行波动时留空。"),
            ("信息比率","information_ratio",false,false,"逐根主动收益的年化均值 / 年化跟踪误差，主动收益为策略收益减基准收益。"),
            ("策略波动率","volatility",true,false,"逐根收益样本标准差 × √年 K 线数。365 天连续交易年化。"),
            ("基准波动率","benchmark_volatility",true,false,"标的价格逐根收益样本标准差 × √年 K 线数。"),
            ("平仓盈利率","win_rate",true,false,"盈利成交笔数 / 有非零已实现盈亏的成交笔数。未按完整往返交易配对，也未逐笔分摊开仓费用。"),
            ("盈亏比","payoff_ratio",false,false,"盈利成交的平均已实现盈亏 / 亏损成交的平均亏损绝对值；没有亏损成交时留空。"),
            ("盈利因子","profit_factor",false,false,"盈利成交的已实现盈亏之和 / 亏损成交的已实现亏损绝对值之和。未单独分摊手续费；没有亏损时留空。"),
            ("持仓占比","exposure",true,false,"有非零持仓的净值记录数 / 全部净值记录数。"),
            ("日胜率","daily_win_rate",true,false,"UTC 自然日中权益上涨的天数 / 有记录的天数，含首尾不完整自然日。"),
            ("跟踪误差","tracking_error",true,false,"策略与基准逐根收益之差的样本标准差，按 365 天年化。"),
        ];
        let cols = if width >= 1050.0 {
            6
        } else if width >= 760.0 {
            4
        } else {
            3
        };
        let mut grid = column![].spacing(8);
        for chunk in specs.chunks(cols) {
            let mut line = row![].spacing(8);
            for (label, key, percent, signed, help) in chunk {
                let value = if *key == "win_rate" && r.metric("closed_trades") == Some(0.0) {
                    None
                } else {
                    r.metric(key)
                };
                line = line.push(card(
                    label,
                    number(value, *percent, *signed),
                    help,
                    if *signed {
                        signed_color(value)
                    } else {
                        th::text()
                    },
                ));
            }
            grid = grid.push(line);
        }
        let mut controls = row![
            text("● 策略").size(10).color(th::up()),
            tip(
                text("● 价格基准")
                    .size(10)
                    .color(if r.analysis.benchmark_start_price.is_some() {
                        th::accent()
                    } else {
                        th::dim()
                    }),
                r.analysis
                    .benchmark_label
                    .as_deref()
                    .unwrap_or("旧报告未保存标的价格，重新运行后可显示基准。")
            ),
            button("超额", Msg::ToggleExcess, Tone::Tab(self.show_excess)),
            horizontal_space()
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        for (label, range) in [
            ("1周", ChartRange::Week),
            ("1月", ChartRange::Month),
            ("全部", ChartRange::All),
        ] {
            controls = controls.push(button(
                label,
                Msg::ChartRange(range),
                Tone::Tab(self.chart_range == range),
            ));
        }
        for (label, mode) in [("收益率", ChartMode::Returns), ("净值", ChartMode::Equity)] {
            controls = controls.push(button(
                label,
                Msg::ChartMode(mode),
                Tone::Tab(self.chart_mode == mode),
            ));
        }
        let end = done.curve.last().map(|p| p.ts).unwrap_or(0);
        let begin = match self.chart_range {
            ChartRange::Week => end - 7 * 86400,
            ChartRange::Month => end - 30 * 86400,
            ChartRange::All => i64::MIN,
        };
        let start = done
            .curve
            .partition_point(|p| p.ts < begin)
            .saturating_sub(1);
        let chart = canvas(result_chart::ReturnChart {
            points: &done.curve[start..],
            initial: r.metrics.initial_cash,
            benchmark: r.analysis.benchmark_start_price,
            mode: self.chart_mode,
            excess: self.show_excess,
            tz,
        })
        .width(Fill)
        .height(270);
        let mut body = column![grid, controls, chart];
        let mut funds = row![].spacing(8);
        for (label, key) in [
            ("初始资金", "initial_cash"),
            ("期末权益", "final_equity"),
            ("手续费", "fees"),
            ("资金费", "funding"),
            ("已实现盈亏", "realized_pnl"),
            ("成交额", "turnover"),
        ] {
            funds = funds.push(card(
                label,
                r.metric(key)
                    .map(|v| format!("{v:.2}"))
                    .unwrap_or_else(|| "—".into()),
                "金额单位 USDT；正资金费表示付出，负值表示收入。",
                th::text(),
            ));
        }
        body = body.push(funds);
        let count = |key| {
            r.metric(key)
                .map(|v| format!("{v:.0}"))
                .unwrap_or_else(|| "—".into())
        };
        let metric_time = |key| {
            r.text_metric(key)
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| report_time(d.timestamp(), tz))
                .unwrap_or_else(|| "—".into())
        };
        body = body.push(
            row![
                text(format!(
                    "{} 根 K 线 · 成交 {} · 盈利 {} / 亏损 {} · 拒单 {}",
                    r.data.bars,
                    count("fills"),
                    count("winning_fills"),
                    count("losing_fills"),
                    count("rejections")
                ))
                .size(10)
                .color(th::dim()),
                horizontal_space(),
                text(format!(
                    "回撤区间 {} → {}",
                    metric_time("mdd_start"),
                    metric_time("mdd_end")
                ))
                .size(10)
                .color(th::dim())
            ]
            .spacing(8),
        );
        page_scroll(body)
    }
    fn trades(&self, tz: i32, width: f32) -> Element<'_, Message> {
        let table_width = (width - 36.0).max(760.0);
        let values_width = table_width - 84.0;
        let mut filters = row![].spacing(5);
        for (label, filter) in [
            ("全部成交", TradeFilter::All),
            ("买入", TradeFilter::Buy),
            ("卖出", TradeFilter::Sell),
            ("拒单", TradeFilter::Rejected),
        ] {
            filters = filters.push(button(
                label,
                Msg::TradeFilter(filter),
                Tone::Tab(self.trade_filter == filter),
            ));
        }
        let mut body = column![filters];
        let Some(details) = &self.details else {
            return page_scroll(
                body.push(
                    text(if self.details_loading {
                        "读取明细…"
                    } else {
                        "暂无成交明细"
                    })
                    .size(12)
                    .color(th::dim()),
                ),
            );
        };
        let count = details.len(self.trade_filter);
        let mut table = column![].spacing(10);
        if self.trade_filter == TradeFilter::Rejected {
            table = table.push(row![
                text("委托编号").size(10).color(th::dim()).width(190),
                text("拒单原因").size(10).color(th::dim())
            ]);
            for item in details
                .rejections
                .iter()
                .skip(self.fill_page * self.page_size)
                .take(self.page_size)
            {
                table = table.push(row![
                    text(&item.coid).size(11).width(190),
                    text(&item.reason).size(11).color(th::warn())
                ]);
            }
        } else {
            table = table.push(
                row![
                    fill_row(
                        [
                            crate::fmt::tz_label(tz),
                            "方向",
                            "价格",
                            "数量",
                            "手续费",
                            "已实现盈亏",
                            "标签",
                        ],
                        th::dim(),
                        values_width,
                    ),
                    text("操作").size(10).color(th::dim())
                ]
                .spacing(8),
            );
            for index in
                self.fill_page * self.page_size..((self.fill_page + 1) * self.page_size).min(count)
            {
                if let Some(f) = details.fill(self.trade_filter, index) {
                    let original = details
                        .fill_index(self.trade_filter, index)
                        .unwrap_or(index);
                    table = table.push(
                        row![
                            fill_row(
                                [
                                    &report_time(f.ts, tz),
                                    if f.side == "buy" { "买入" } else { "卖出" },
                                    &f.price
                                        .parse::<f64>()
                                        .map(|p| format!("{p:.2}"))
                                        .unwrap_or_else(|_| f.price.clone()),
                                    &trim_decimal(&f.size),
                                    &compact(&f.fee),
                                    &compact(&f.realized_pnl),
                                    &f.tag,
                                ],
                                if self.review_selected == Some(original) {
                                    th::accent()
                                } else {
                                    th::text()
                                },
                                values_width,
                            ),
                            button("定位图表", Msg::ReviewSelect(original), Tone::Ghost)
                        ]
                        .spacing(8),
                    );
                }
            }
        }
        if count == 0 {
            table = table.push(text("暂无记录").size(12).color(th::dim()));
        }
        body = body
            .push(scrollable(table).direction(scrollable::Direction::Horizontal(scrollbar())))
            .push(pages(self.fill_page, count, self.page_size, Msg::FillsPage));
        page_scroll(body)
    }
    fn daily<'a>(&'a self, r: &'a Report, tz: i32, width: f32) -> Element<'a, Message> {
        let days = if crate::fmt::us_timezone(tz).is_some() {
            self.daily_cache
                .get(&tz)
                .map(|rows| rows.as_slice())
                .unwrap_or(&[])
        } else {
            r.daily(tz)
        };
        let mut body = column![row![
            text(format!("每日盈亏 · USDT · {}", crate::fmt::tz_label(tz))).size(12),
            horizontal_space(),
            text("图表展示最近 180 天").size(10).color(th::dim())
        ]];
        body = body.push(
            canvas(result_chart::DailyChart {
                points: &days[days.len().saturating_sub(180)..],
                tz,
            })
            .height(145)
            .width(Fill),
        );
        let widths = [92.0, 90.0, 88.0, 80.0, 90.0, 100.0, 96.0, 55.0, 78.0];
        let scale = (((width - 36.0).max(850.0) - 64.0) / widths.iter().sum::<f32>()).max(1.0);
        let row_of = |values: Vec<String>, color| {
            let mut line = row![].spacing(8);
            for (value, width) in values.into_iter().zip(widths) {
                line = line.push(text(value).size(11).color(color).width(width * scale));
            }
            line
        };
        let unit = if r.config.inst.ends_with("-SWAP") {
            "持仓 / 张"
        } else {
            "持仓 / BTC"
        };
        let mut table = column![row_of(
            vec![
                "日期",
                "权益",
                "当日盈亏",
                "日收益",
                "现金",
                unit,
                "收盘价",
                "成交",
                "手续费"
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            th::dim()
        )]
        .spacing(12);
        for d in days
            .iter()
            .rev()
            .skip(self.daily_page * self.page_size)
            .take(self.page_size)
        {
            let date = report_time(d.ts, tz).chars().take(10).collect();
            let dec = |v: Option<f64>, n: usize| {
                v.map(|v| format!("{v:.n$}")).unwrap_or_else(|| "—".into())
            };
            table = table.push(row_of(
                vec![
                    date,
                    format!("{:.2}", d.equity),
                    format!("{:+.2}", d.pnl),
                    number(d.daily_return, true, true),
                    dec(d.cash, 2),
                    dec(d.position, 6),
                    dec(d.price, 2),
                    d.fills.to_string(),
                    format!("{:.4}", d.fees),
                ],
                th::text(),
            ));
        }
        if days.is_empty() {
            let message = if self.daily_jobs.contains(&tz) {
                "正在按所选时区汇总每日记录…"
            } else {
                "暂无每日记录"
            };
            table = table.push(text(message).size(12).color(th::dim()));
        }
        body = body
            .push(scrollable(table).direction(scrollable::Direction::Horizontal(scrollbar())))
            .push(pages(
                self.daily_page,
                days.len(),
                self.page_size,
                Msg::DailyPage,
            ));
        page_scroll(body)
    }
    fn logs<'a>(&self, done: &'a Completed) -> Element<'a, Message> {
        let mut body = column![];
        if done.stdout.is_empty() && done.stderr.is_empty() {
            body = body.push(text("暂无输出").size(12).color(th::dim()));
        }
        if !done.stdout.is_empty() {
            body = body.push(text("标准输出").size(11).color(th::dim())).push(
                text(&done.stdout)
                    .shaping(iced::widget::text::Shaping::Advanced)
                    .wrapping(crate::script::output_wrapping())
                    .size(crate::script::output_font_size())
                    .font(iced::Font::MONOSPACE)
                    .line_height(1.5),
            );
        }
        if !done.stderr.is_empty() {
            body = body.push(text("错误输出").size(11).color(th::dim())).push(
                text(&done.stderr)
                    .shaping(iced::widget::text::Shaping::Advanced)
                    .wrapping(crate::script::output_wrapping())
                    .size(crate::script::output_font_size())
                    .font(iced::Font::MONOSPACE)
                    .color(th::down())
                    .line_height(1.5),
            );
        }
        scrollable(container(body.spacing(14)).padding([14, 18]).width(Fill))
            .id(scrollable::Id::new("btcq-result-content"))
            .direction(crate::script::output_scroll_direction())
            .width(Fill)
            .height(Fill)
            .into()
    }
    fn performance<'a>(&'a self, done: &'a Completed, tz: i32) -> Element<'a, Message> {
        let mut body = column![];
        if let Some(e) = &done.execution {
            body = body.push(
                text(format!(
                    "{} · 脚本耗时 {}s · 退出码 {}",
                    crate::fmt::time(e.started_at, tz, crate::fmt::TimeStyle::Full),
                    e.duration_secs,
                    e.exit_code
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "—".into())
                ))
                .size(11)
                .color(th::dim()),
            );
        }
        let get = |key: &str| done.performance.get(key).and_then(|v| v.as_f64());
        let total = [
            "load_ms",
            "simulation_ms",
            "statistics_ms",
            "analysis_ms",
            "export_ms",
        ]
        .iter()
        .filter_map(|k| get(k))
        .sum::<f64>()
        .max(1.0);
        body = body.push(text("运行阶段").size(13));
        for (label, key) in [
            ("数据与初始化", "load_ms"),
            ("撮合与策略", "simulation_ms"),
            ("基础统计", "statistics_ms"),
            ("扩展分析", "analysis_ms"),
            ("报告与导出", "export_ms"),
        ] {
            let value = get(key);
            let bar = container(text("").size(1))
                .height(5)
                .width(
                    value
                        .map(|v| (v / total * 220.0).max(1.0) as f32)
                        .unwrap_or(1.0),
                )
                .style(|_| container::Style {
                    background: Some(th::primary().into()),
                    ..Default::default()
                });
            body = body.push(
                row![
                    text(label).size(11).width(120),
                    text(
                        value
                            .map(|v| format!("{v:.1} ms"))
                            .unwrap_or_else(|| "—".into())
                    )
                    .size(11)
                    .width(110),
                    bar
                ]
                .align_y(Alignment::Center)
                .spacing(12),
            );
        }
        body = body.push(
            text(
                get("bars_per_second")
                    .map(|v| format!("处理速度 {v:.0} 根/秒"))
                    .unwrap_or_else(|| "旧报告未记录分阶段耗时".into()),
            )
            .size(11)
            .color(th::dim()),
        );
        body = body.push(text("结果读取").size(13));
        for (label, value) in [
            ("首次加载", format!("{:.1} ms", done.parse_ms)),
            (
                "读取数据",
                format!(
                    "{:.2} MB / 完整报告 {:.2} MB",
                    done.loaded_bytes as f64 / 1048576.0,
                    done.source_bytes as f64 / 1048576.0
                ),
            ),
            ("绘图点数", format!("{} 个", done.curve.len())),
            (
                "成交明细",
                self.details
                    .as_ref()
                    .map(|d| format!("{} 条 · {:.1} ms", d.fills.len(), d.parse_ms))
                    .unwrap_or_else(|| "按需读取".into()),
            ),
        ] {
            body = body.push(
                row![
                    text(label).size(11).width(120),
                    text(value).size(11).color(th::dim())
                ]
                .spacing(12),
            );
        }
        if let Some(r) = &done.report {
            body = body.push(text("数据覆盖").size(13)).push(
                text(format!(
                    "{} → {} · {} 根 · 排除 {} 根未完成 K 线 · 资金费记录 {} · 保证金阶梯 {}",
                    report_time(r.data.first_ts, tz),
                    report_time(r.data.last_ts, tz),
                    r.data.bars,
                    r.data.skipped,
                    r.data.funding_records,
                    r.data.tier_records
                ))
                .size(11)
                .color(th::dim()),
            );
            let longest = r
                .metric("longest_drawdown_bars")
                .map(|v| format!("{v:.0}"))
                .unwrap_or_else(|| "—".into());
            body = body.push(
                text(format!("最长水下持续 {longest} 根 K 线"))
                    .size(11)
                    .color(th::dim()),
            );
        }
        page_scroll(body)
    }
}
