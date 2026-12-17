use super::*;
use crate::{
    fmt,
    motion::{self, Tone},
    theme as th,
};
use iced::{
    widget::{column, container, horizontal_space, row, scrollable, text},
    Alignment, Border, Element, Fill,
};
use serde_json::Value;
fn button(label: &str, msg: Msg, enabled: bool) -> Element<'static, Message> {
    motion::button(text(label.to_owned()).size(12), Tone::Secondary)
        .padding([7, 11])
        .on_press_maybe(enabled.then_some(Message::Paper(msg)))
        .into()
}
fn card<'a>(content: impl Into<Element<'a, Message>>) -> Element<'a, Message> {
    container(content)
        .padding(14)
        .width(Fill)
        .style(|_| container::Style {
            background: Some(th::panel().into()),
            border: Border {
                color: th::border(),
                width: 1.,
                radius: 8.0.into(),
            },
            ..Default::default()
        })
        .into()
}
fn metric(label: &str, value: String) -> Element<'static, Message> {
    card(
        column![
            text(label.to_owned()).size(11).color(th::dim()),
            text(value).size(21)
        ]
        .spacing(8),
    )
}
fn percent(s: &Snapshot) -> String {
    format!(
        "{:+.4}%",
        (s.equity / s.config.capital - paper_trading::Decimal::ONE)
            * paper_trading::Decimal::from(100)
    )
}
fn status(s: &Snapshot) -> &str {
    if s.recovery_warning.is_some() {
        return "中断待核对";
    }
    if s.running {
        if s.tradable {
            "运行中"
        } else {
            "行情暂停"
        }
    } else {
        "已结束"
    }
}
fn value(v: &Value) -> String {
    match v {
        Value::String(v) => v.clone(),
        Value::Null => "—".into(),
        Value::Bool(enabled) => if *enabled { "启用" } else { "关闭" }.into(),
        _ => v.to_string(),
    }
}
fn label(k: &str) -> String {
    format!("参数（{k}）")
}
fn period_label(period: &Value) -> String {
    let raw = value(period);
    let split = raw.find(|c: char| !c.is_ascii_digit()).unwrap_or(raw.len());
    let unit = match &raw[split..] {
        "m" => "分钟",
        "h" | "H" => "小时",
        "d" | "D" => "天",
        "w" | "W" => "周",
        "M" => "个月",
        "y" | "Y" => "年",
        _ => return raw,
    };
    format!("{}{}", &raw[..split], unit)
}
fn parameter_value(spec: &Value, v: &Value) -> String {
    if spec["format"] == "percentage" {
        if let Ok(rate) = value(v).parse::<paper_trading::Decimal>() {
            return format!(
                "{}%",
                (rate * paper_trading::Decimal::from(100)).normalize()
            );
        }
    }
    value(v)
}
fn parameter_pairs(v: &Value) -> Vec<(String, String)> {
    let Some(params) = v["strategy_parameters"].as_object() else {
        return vec![];
    };
    params
        .iter()
        .filter_map(|(key, val)| {
            if v["parameter_schema"][key]["display"] == false {
                return None;
            }
            let title = v["parameter_schema"][key]["label"]
                .as_str()
                .or_else(|| v["parameter_labels"][key].as_str())
                .map(str::to_owned)
                .unwrap_or_else(|| label(key));
            Some((title, parameter_value(&v["parameter_schema"][key], val)))
        })
        .collect()
}
impl State {
    pub fn view(&self, tz: i32, width: f32) -> Element<'_, Message> {
        self.account_overlay(self.push_overlay(self.launch_overlay(self.content(tz, width))))
    }
    fn content(&self, tz: i32, width: f32) -> Element<'_, Message> {
        let Some(id) = &self.active else {
            return self.list(tz, width);
        };
        let mut body = self.detail(id, tz);
        if let Some(e) = &self.error {
            body = body.push(text(e).size(12).color(th::down()));
        }
        motion::reveal(
            self.active
                .as_ref()
                .map(|id| format!("paper-detail:{id}"))
                .unwrap_or_else(|| "paper-list".into()),
            scrollable(body.spacing(14).padding(24))
                .width(Fill)
                .height(Fill)
                .style(th::scrollable_style),
        )
    }
    fn detail(&self, id: &str, tz: i32) -> iced::widget::Column<'_, Message> {
        let snapshot = self.sessions.iter().find(|s| s.id == id);
        let draft = self
            .library
            .choices()
            .iter()
            .find(|c| paper_store::source_id(c) == id);
        let title = snapshot
            .and_then(|s| s.config.strategy.as_ref())
            .map(|s| s.name.clone())
            .or_else(|| draft.map(|c| c.filename()))
            .unwrap_or("策略详情".into());
        let mut body = column![row![
            crate::catalog::back("返回模拟运行", Message::Paper(Msg::Back)),
            text(title).size(23),
            horizontal_space(),
            button(
                if snapshot
                    .and_then(|s| s.okx_push.as_ref())
                    .is_some_and(|p| p["enabled"] == true)
                {
                    "关闭推送"
                } else {
                    "推送至 OKX"
                },
                Msg::Push(
                    id.to_owned(),
                    !snapshot
                        .and_then(|s| s.okx_push.as_ref())
                        .is_some_and(|p| p["enabled"] == true)
                ),
                snapshot.is_some_and(|s| s.running && s.config.execution == "local")
                    && !self.push_busy.contains(id)
            ),
            button("运行日志", Msg::Logs(Some(id.to_owned())), true)
        ]
        .spacing(12)
        .align_y(Alignment::Center)];
        if let Some(s) = snapshot {
            if let Some(push) = &s.okx_push {
                let enabled = push["enabled"] == true;
                let mut remote = column![
                    row![
                        text(if enabled {
                            "OKX 信号推送"
                        } else {
                            "OKX 推送已关闭"
                        })
                        .size(14),
                        horizontal_space(),
                        text(format!(
                            "提交 {} 次 · 成交 {} 笔",
                            push["sent_signals"].as_u64().unwrap_or(0),
                            push["fill_count"].as_u64().unwrap_or(0)
                        ))
                        .size(11)
                        .color(th::dim())
                    ],
                    text(format!(
                        "权益 {} USDT · 可用 {} USDT · 持仓 {} USDT",
                        push["equity"].as_str().unwrap_or("—"),
                        push["available_balance"].as_str().unwrap_or("—"),
                        push["position"].as_str().unwrap_or("—")
                    ))
                    .size(12),
                ]
                .spacing(9);
                if let Some(error) = push["last_signal_error"].as_str() {
                    remote = remote.push(text(error).size(12).color(th::warn()));
                } else if let Some(reason) = push["reason"].as_str() {
                    remote = remote.push(text(reason).size(11).color(th::dim()));
                }
                if push["retained_position"] == true {
                    remote = remote.push(
                        text("OKX 仍有持仓，关闭推送不会自动平仓。")
                            .size(12)
                            .color(th::warn()),
                    );
                }
                if let Some(fills) = push["fills"].as_array() {
                    for fill in fills.iter().take(5) {
                        remote = remote.push(
                            text(format!(
                                "{} · {} · 价格 {} · 金额 {} USDT",
                                fill["timestamp_ms"]
                                    .as_i64()
                                    .map(|ts| fmt::time(ts / 1000, tz, fmt::TimeStyle::Full))
                                    .unwrap_or_default(),
                                if fill["side"] == "buy" {
                                    "买入"
                                } else {
                                    "卖出"
                                },
                                fill["price"].as_str().unwrap_or("—"),
                                fill["size"].as_str().unwrap_or("—")
                            ))
                            .size(11)
                            .color(th::dim()),
                        );
                    }
                }
                body = body.push(card(remote));
            }
            if let Some(exchange) = &s.exchange {
                body = body.push(card(
                    column![
                        text(format!(
                            "{} · 全仓 · 单向持仓",
                            if s.config.execution == "okx_live" {
                                "OKX 实盘"
                            } else {
                                "OKX 模拟盘"
                            }
                        ))
                        .size(13),
                        text(format!(
                            "USDT 权益 {:.4} · 现金余额 {} · 可用余额 {} · 合约数量 {} 张",
                            s.equity,
                            exchange["cash_balance"].as_str().unwrap_or("—"),
                            exchange["available_balance"].as_str().unwrap_or("—"),
                            exchange["contracts"].as_str().unwrap_or("—")
                        ))
                        .size(12),
                    ]
                    .spacing(7),
                ));
            }
            if let Some(warning) = &s.recovery_warning {
                body = body.push(card(text(warning).size(12).color(th::warn())));
            }
            if s.running && self.received.is_none() {
                body = body.push(
                    text("尚未收到实时账户快照；资金和持仓为最后已知状态，等待连接核对。")
                        .size(12)
                        .color(th::warn()),
                );
            }
            let direction = if s.position > paper_trading::Decimal::ZERO {
                "多头"
            } else if s.position < paper_trading::Decimal::ZERO {
                "空头"
            } else {
                "无持仓"
            };
            let dd = self
                .record(id)
                .and_then(|r| r.state["max_drawdown_pct"].as_str())
                .and_then(|v| v.parse::<f64>().ok())
                .unwrap_or(self.max_drawdown * 100.);
            body = body.push(
                row![
                    metric(
                        if s.exchange.is_some() {
                            "账户收益率"
                        } else {
                            "累计收益率"
                        },
                        percent(s)
                    ),
                    metric(
                        if s.exchange.is_some() {
                            "账户净值"
                        } else {
                            "策略净值"
                        },
                        format!("{:.6}", s.equity / s.config.capital)
                    ),
                    metric(
                        &format!("持仓 USDT · {direction}"),
                        format!("{:.2}", s.position.abs())
                    ),
                    metric("最大回撤", format!("{dd:.4}%"))
                ]
                .spacing(12),
            );
            body = body.push(card(
                column![
                    row![
                        text("净值曲线").size(15),
                        horizontal_space(),
                        text(format!("{} · 初始净值 1", status(s)))
                            .size(11)
                            .color(th::dim())
                    ],
                    iced::widget::canvas(super::chart::EquityLine {
                        points: self.equity.clone()
                    })
                    .width(Fill)
                    .height(120)
                ]
                .spacing(8),
            ));
            let mut trades = column![
                text("开平仓明细").size(16),
                row![
                    text("下单时间").width(165),
                    text("成交时间").width(165),
                    text("方向").width(60),
                    text("成交价格 USDT").width(Fill),
                    text("成交金额 USDT").width(140),
                    text("手续费 USDT").width(115)
                ]
                .spacing(10)
            ]
            .spacing(11);
            let rows = paper_store::trades(s);
            for t in &rows {
                trades = trades.push(
                    row![
                        text(fmt::time(t.submitted / 1000, tz, fmt::TimeStyle::Full))
                            .size(11)
                            .width(165),
                        text(fmt::time(t.filled / 1000, tz, fmt::TimeStyle::Full))
                            .size(11)
                            .width(165),
                        text(t.direction).size(12).width(60),
                        text(format!("{:.4}", t.price)).size(12).width(Fill),
                        text(format!("{:.4}", t.amount)).size(12).width(140),
                        text(format!("{:.6}", t.fee)).size(12).width(115)
                    ]
                    .spacing(10),
                );
            }
            if rows.is_empty() {
                trades = trades.push(text("暂无成交").size(12).color(th::dim()));
            }
            body = body.push(card(trades));
            let mut settings=self.record(id).map(|r|r.settings.clone()).unwrap_or_else(||serde_json::json!({"script_config":{"inst":s.config.inst,"timeframe":s.config.strategy.as_ref().map(|v|v.timeframe.as_str()),"initial_cash":s.config.capital.to_string(),"leverage":s.config.leverage.to_string(),"include_funding":s.config.include_funding,"order_unit":"USDT"},"simulation":{"latency_ms":s.config.latency_ms,"max_age_ms":s.config.max_age_ms},"strategy_variables":s.config.strategy.as_ref().map(|v|&v.parameters)}));
            settings["script_config"]["order_unit"] = "USDT".into();
            settings["legacy_units"] = s.legacy_units.into();
            body = body.push(settings_card(&settings));
            let age = s
                .quote_age_ms
                .map(|ms| {
                    ms + if s.running {
                        self.received
                            .map(|t| t.elapsed().as_millis() as i64)
                            .unwrap_or(0)
                    } else {
                        0
                    }
                })
                .map(|v| v.to_string())
                .unwrap_or("—".into());
            body = body.push(
                text(format!(
                    "{} · 报价年龄 {} ms · 行情到达 P95 {} ms · 浮动盈亏 {:+.4} USDT",
                    s.reason,
                    age,
                    s.transport_p95_ms
                        .map(|v| v.to_string())
                        .unwrap_or("—".into()),
                    s.unrealized
                ))
                .size(11)
                .color(th::dim()),
            );
        } else if let Some(choice) = draft {
            match self.previews.get(&paper_store::source_id(choice)) {
                Some(Ok(v)) => body = body.push(settings_card(v)),
                Some(Err(e)) => body = body.push(text(e).size(12).color(th::down())),
                None => body = body.push(text("正在读取脚本的运行设置…").size(12).color(th::dim())),
            }
        }
        body
    }
}
fn settings_pairs(v: &Value) -> Vec<(String, String)> {
    let config = &v["script_config"];
    let simulation = &v["simulation"];
    let mut pairs = vec![
        ("交易品种".into(), value(&config["inst"])),
        ("信号周期".into(), period_label(&config["timeframe"])),
        (
            "下单与记账单位".into(),
            if v["legacy_units"] == true {
                "USDT（旧归档换算）".into()
            } else {
                "USDT".into()
            },
        ),
        ("权益基准 USDT".into(), value(&config["initial_cash"])),
        ("杠杆".into(), format!("{} 倍", value(&config["leverage"]))),
        ("行情预热（根）".into(), value(&simulation["warmup"])),
        ("执行等待（毫秒）".into(), value(&simulation["latency_ms"])),
        ("行情时限（毫秒）".into(), value(&simulation["max_age_ms"])),
        (
            "触发方式".into(),
            if simulation["event_mode"] == "quote" {
                "实时盘口".into()
            } else {
                format!("{}收盘", period_label(&config["timeframe"]))
            },
        ),
        ("资金费结算".into(), value(&config["include_funding"])),
        (
            "运行时限（秒）".into(),
            if simulation["duration"].is_null() {
                "手动停止".into()
            } else {
                value(&simulation["duration"])
            },
        ),
    ];
    let key = if config["inst"].as_str().unwrap_or("").ends_with("-SWAP") {
        "swap_taker"
    } else {
        "spot_taker"
    };
    if let Some(rate) = config["fees"][key]
        .as_str()
        .and_then(|v| v.parse::<paper_trading::Decimal>().ok())
    {
        pairs.push((
            "单边手续费".into(),
            format!("{}%", rate * paper_trading::Decimal::from(100)),
        ));
    }
    pairs.extend(parameter_pairs(v));
    pairs
}
fn settings_card(v: &Value) -> Element<'static, Message> {
    let pairs = settings_pairs(v);
    let mut body = column![text("运行设置").size(16)].spacing(12);
    if v["strategy_parameters"].is_null() {
        body = body.push(
            text("此旧记录未保存独立参数定义，原始初始状态仍保留在运行日志中。")
                .size(11)
                .color(th::dim()),
        );
    }
    for group in pairs.chunks(3) {
        let mut line = row![].spacing(16);
        for (k, v) in group {
            line = line.push(
                column![
                    text(k.clone()).size(11).color(th::dim()),
                    text(v.clone()).size(13)
                ]
                .spacing(5)
                .width(Fill),
            );
        }
        body = body.push(line);
    }
    card(body)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_runtime_state_is_not_presented_as_strategy_configuration() {
        let v = serde_json::json!({"strategy_variables":{
            "risk":"0.01","cap":"0.90","atr_period":20,"cooldown":5,
            "atr":null,"entered_at":null,"seed":[],"signals":[],"seen":0,
            "volume":"0","weighted_price":"0","session_minutes":0}});
        let pairs = parameter_pairs(&v);
        assert!(pairs.is_empty());
    }
    #[test]
    fn declared_configuration_and_custom_labels_override_legacy_state() {
        let v = serde_json::json!({"strategy_parameters":{"atr":20,"custom":true},
            "parameter_labels":{"atr":"ATR 周期（根）","custom":"允许加仓"},"strategy_variables":{"seen":99}});
        assert_eq!(
            parameter_pairs(&v),
            vec![
                ("ATR 周期（根）".into(), "20".into()),
                ("允许加仓".into(), "启用".into())
            ]
        );
        assert_eq!(period_label(&serde_json::json!("1m")), "1分钟");
        assert_eq!(value(&serde_json::json!(false)), "关闭");
    }
    #[test]
    fn arbitrary_parameter_names_and_structured_values_are_supported() {
        let v = serde_json::json!({"strategy_parameters":{"alpha_xyz":0.7,"weights":[1,2]},
            "parameter_labels":{"alpha_xyz":"平滑系数","weights":"组合权重"}});
        assert_eq!(
            parameter_pairs(&v),
            vec![
                ("平滑系数".into(), "0.7".into()),
                ("组合权重".into(), "[1,2]".into())
            ]
        );
    }
    #[test]
    fn numeric_format_is_schema_driven_instead_of_guessed_from_the_name() {
        assert_eq!(
            parameter_value(&serde_json::json!({}), &serde_json::json!(100)),
            "100"
        );
        assert_eq!(
            parameter_value(
                &serde_json::json!({"format":"percentage"}),
                &serde_json::json!(0.125)
            ),
            "12.5%"
        );
    }
}
