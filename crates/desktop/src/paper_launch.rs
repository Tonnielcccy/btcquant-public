//! A run is bound to the account explicitly selected for this launch.
use super::*;
use crate::{
    motion::{self, Tone},
    okx_config::Profile,
    theme as th,
};
use iced::{
    widget::{
        column, container, horizontal_space, mouse_area, opaque, pick_list, row, stack, text,
    },
    Alignment, Border, Element, Fill,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunAccount {
    Local,
    Okx(Profile),
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn selecting_and_cancelling_a_live_account_does_not_start_a_job_or_connect() {
        let root = std::env::temp_dir().join(format!(
            "btcq-account-launch-{:016x}",
            rand::random::<u64>()
        ));
        let choice = crate::strategy_files::create_blank_into(&root).unwrap();
        let mut state = State::default();
        let _ = state.update(Msg::Start(choice));
        assert!(matches!(
            state.launch.as_ref().unwrap().selected,
            RunAccount::Local
        ));
        assert!(state.workers.is_empty());
        let profile = Profile {
            id: "1111111111111111".into(),
            revision: 1,
            name: "offline live".into(),
            region: "global".into(),
            key_hint: "•••• test".into(),
            environment: "live".into(),
        };
        let _ = state.update(Msg::SelectRunAccount(RunAccount::Okx(profile)));
        assert!(!state.okx_checking);
        assert!(state.workers.is_empty());
        let _ = state.update(Msg::CloseOkx);
        assert!(state.launch.is_none());
        assert!(state.workers.is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }
}
impl std::fmt::Display for RunAccount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Local => f.write_str("本地模拟 · WSL"),
            Self::Okx(p) => write!(f, "{} · OKX {}", p.name, p.environment_label()),
        }
    }
}
pub(super) struct Launch {
    pub choice: Choice,
    pub selected: RunAccount,
    pub requested: bool,
}
impl State {
    pub(super) fn confirm_start(&mut self) -> Task<Message> {
        if self.okx_checking {
            return Task::none();
        }
        let Some(launch) = self.launch.as_ref() else {
            return Task::none();
        };
        if self.busy_source(&launch.choice) || self.service_waiting {
            self.okx_status = Some("策略已经运行或服务尚未就绪，请稍后重试".into());
            return Task::none();
        }
        match launch.selected.clone() {
            RunAccount::Local => self.start_selected(),
            RunAccount::Okx(profile) => {
                let loaded = crate::okx_config::Store::default().load_profile(&profile.id);
                if !loaded.is_ok_and(|(p, _)| p.binding() == profile.binding()) {
                    self.okx_status = Some("账户配置已变化，请关闭窗口后重新选择账户".into());
                    return Task::none();
                }
                self.selected_profile = Some(profile.id);
                self.launch.as_mut().unwrap().requested = true;
                self.update(Msg::ConnectOkx)
            }
        }
    }
    pub(super) fn start_selected(&mut self) -> Task<Message> {
        let Some(launch) = self.launch.as_ref() else {
            return Task::none();
        };
        let (execution, profile_id, live) = match launch.selected.clone() {
            RunAccount::Local => ("local", None, false),
            RunAccount::Okx(profile) => {
                if !self.okx_connected
                    || self.authenticated_profile.as_deref() != Some(&profile.binding())
                    || self.profiles.current().map(|p| p.binding()) != Some(profile.binding())
                {
                    self.okx_status = Some("账户未确认，策略未启动，请重新选择账户".into());
                    return Task::none();
                }
                (
                    profile.execution(),
                    Some(profile.binding()),
                    profile.environment == "live",
                )
            }
        };
        if self.busy_source(&launch.choice) || self.service_waiting {
            return Task::none();
        }
        let launch = self.launch.take().unwrap();
        let mut runner = script::State::default();
        runner.font_size = self.library.font_size;
        runner.paper_mode = true;
        runner.paper_execution = execution.into();
        runner.paper_profile = profile_id;
        runner.live_confirmed = live;
        let _ = runner.update(script::Msg::Select(launch.choice.clone()));
        let id = format!(
            "script-{}-{:016x}",
            chrono::Utc::now().timestamp_millis(),
            rand::random::<u64>()
        );
        runner.paper_run_id = Some(id.clone());
        let tag = id.clone();
        let task = runner
            .update(script::Msg::Run)
            .map(move |m| worker_map(tag.clone(), m));
        self.workers.insert(
            id,
            Worker {
                runner,
                choice: launch.choice,
            },
        );
        self.error = None;
        self.account_confirmation = None;
        task
    }
    pub(super) fn launch_overlay<'a>(&'a self, base: Element<'a, Message>) -> Element<'a, Message> {
        let Some(launch) = &self.launch else {
            return base;
        };
        let live = matches!(&launch.selected, RunAccount::Okx(p) if p.environment == "live");
        let choices = std::iter::once(RunAccount::Local)
            .chain(self.profiles.accounts.iter().cloned().map(RunAccount::Okx))
            .collect::<Vec<_>>();
        let action = |label: &str, msg: Msg, tone| {
            motion::button(text(label.to_owned()).size(13), tone)
                .padding([9, 15])
                .on_press_maybe((!self.okx_checking).then_some(Message::Paper(msg)))
        };
        let mut body = column![
            text("运行策略").size(19),
            text(launch.choice.filename()).size(14),
            text("运行账户").size(13).color(th::dim()),
            pick_list(choices, Some(launch.selected.clone()), |v| Message::Paper(
                Msg::SelectRunAccount(v)
            ))
            .text_size(14)
            .padding([11, 13])
            .width(Fill)
            .style(th::pick_list_style)
            .menu_style(th::menu_style),
        ]
        .spacing(14);
        if live {
            body = body.push(
                text("实盘运行将使用所选账户的真实资金执行策略订单。")
                    .size(13)
                    .color(th::warn()),
            );
        }
        if self.account_confirmation.is_some() {
            body = body.push(
                text("切换账户将停止当前 OKX 任务和推送，本地模拟继续运行，原账户持仓保留。")
                    .size(13)
                    .color(th::warn()),
            );
        }
        if let Some(status) = &self.okx_status {
            body = body.push(text(status.clone()).size(12).color(th::warn()));
        }
        body = body.push(
            row![
                action("账户管理", Msg::ManageRunAccounts, Tone::Ghost),
                horizontal_space(),
                action("取消", Msg::CloseOkx, Tone::Ghost),
                if self.account_confirmation.is_some() {
                    action(
                        "停止旧任务并运行",
                        Msg::ConfirmOkxSwitch,
                        if live {
                            Tone::DangerPrimary
                        } else {
                            Tone::Primary
                        },
                    )
                } else {
                    action(
                        if self.okx_checking {
                            "正在连接…"
                        } else if live {
                            "开始实盘交易"
                        } else {
                            "开始运行"
                        },
                        Msg::ConfirmStart,
                        if live {
                            Tone::DangerPrimary
                        } else {
                            Tone::Primary
                        },
                    )
                }
            ]
            .spacing(8)
            .align_y(Alignment::Center),
        );
        let panel = container(body)
            .padding(24)
            .width(Fill)
            .max_width(540)
            .style(|_| container::Style {
                background: Some(th::panel().into()),
                border: Border {
                    color: th::border(),
                    width: 1.0,
                    radius: 12.0.into(),
                },
                ..Default::default()
            });
        let shade = mouse_area(
            container(iced::widget::Space::new(Fill, Fill))
                .width(Fill)
                .height(Fill)
                .style(|_| container::Style {
                    background: Some(th::alpha(iced::Color::BLACK, 0.55).into()),
                    ..Default::default()
                }),
        )
        .on_press(Message::Paper(Msg::CloseOkx));
        stack![
            base,
            shade,
            container(opaque(panel))
                .padding(20)
                .center_x(Fill)
                .center_y(Fill)
        ]
        .into()
    }
}
