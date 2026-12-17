//! Account selection precedes authentication and forwarding; cancellation before
//! enabling cannot turn a completed read-only connection into an order stream.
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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Phase {
    Selecting,
    Connecting,
    Enabling,
}
pub(super) struct PushDialog {
    pub session: String,
    pub selected: Option<Profile>,
    pub phase: Phase,
}
impl PushDialog {
    pub(super) fn new(session: String) -> Self {
        Self {
            session,
            selected: None,
            phase: Phase::Selecting,
        }
    }
}
impl State {
    pub(super) fn push_request_pending(&self) -> bool {
        self.push_dialog
            .as_ref()
            .is_some_and(|p| p.phase == Phase::Enabling)
    }
    pub(super) fn reset_push_confirmation(&mut self) {
        if let Some(p) = self.push_dialog.as_mut() {
            p.phase = Phase::Selecting;
        }
    }
    fn check_push_source(&self, id: &str) -> Result<(), String> {
        let source = self
            .sessions
            .iter()
            .find(|s| s.id == id)
            .ok_or("本地策略已变化，请刷新列表")?;
        if !source.running || source.config.execution != "local" {
            return Err("请先启动本地模拟，再选择推送账户".into());
        }
        Ok(())
    }
    fn check_push_ready(&self, id: &str) -> Result<(), String> {
        self.check_push_source(id)?;
        let source = self.sessions.iter().find(|s| s.id == id).unwrap();
        if source.position_cost_usdt != paper_trading::Decimal::ZERO
            || source
                .orders
                .iter()
                .any(|o| matches!(o.status.as_str(), "pending" | "unknown"))
        {
            return Err("请等待本地平仓、委托完成后开启推送，避免从半途仓位开始".into());
        }
        Ok(())
    }
    pub(super) fn open_push_picker(&mut self, id: String) -> Task<Message> {
        if self.push_busy.contains(&id) || self.okx_checking {
            return Task::none();
        }
        if let Err(e) = self
            .check_push_source(&id)
            .and_then(|_| self.reload_accounts())
        {
            self.error = Some(e);
            return Task::none();
        }
        self.launch = None;
        self.account_manager_open = false;
        self.account_confirmation = None;
        self.okx_status = None;
        self.push_dialog = Some(PushDialog::new(id));
        Task::none()
    }
    pub(super) fn select_push_account(&mut self, account: RunAccount) -> Task<Message> {
        if self.okx_checking {
            return Task::none();
        }
        if let (Some(dialog), RunAccount::Okx(profile)) = (self.push_dialog.as_mut(), account) {
            if dialog.phase == Phase::Selecting {
                dialog.selected = Some(profile);
                self.account_confirmation = None;
                self.okx_status = None;
            }
        }
        Task::none()
    }
    pub(super) fn confirm_push(&mut self) -> Task<Message> {
        if self.okx_checking
            || self
                .push_dialog
                .as_ref()
                .is_none_or(|p| p.phase != Phase::Selecting)
        {
            return Task::none();
        }
        let Some(profile) = self.push_dialog.as_ref().and_then(|p| p.selected.clone()) else {
            return Task::none();
        };
        if self.has_okx_push() {
            self.account_confirmation = Some(account_view::Confirmation::Switch(profile.id));
            Task::none()
        } else {
            self.connect_push(false)
        }
    }
    pub(super) fn connect_push(&mut self, stop_existing: bool) -> Task<Message> {
        if self.okx_checking {
            return Task::none();
        }
        let Some(dialog) = &self.push_dialog else {
            return Task::none();
        };
        let Some(profile) = dialog.selected.clone() else {
            return Task::none();
        };
        let valid = (|| {
            self.check_push_ready(&dialog.session)?;
            let (fresh, _) = crate::okx_config::Store::default().load_profile(&profile.id)?;
            if fresh.binding() != profile.binding() || fresh.environment != profile.environment {
                return Err("账户配置已变化，请重新选择账户".into());
            }
            Ok(())
        })();
        if let Err(e) = valid {
            let _ = self.reload_accounts();
            self.okx_status = Some(e);
            self.reset_push_confirmation();
            return Task::none();
        }
        self.selected_profile = Some(profile.id.clone());
        self.push_dialog.as_mut().unwrap().phase = Phase::Connecting;
        self.connect_account(profile.id, stop_existing)
    }
    pub(super) fn enable_selected_push(&mut self) -> Task<Message> {
        let Some(dialog) = &self.push_dialog else {
            return Task::none();
        };
        if dialog.phase != Phase::Connecting {
            return Task::none();
        }
        let Some(profile) = dialog.selected.clone() else {
            return Task::none();
        };
        let id = dialog.session.clone();
        let result = self
            .check_push_ready(&id)
            .and_then(|_| self.reload_accounts());
        if let Err(e) = result {
            self.okx_status = Some(e);
            self.reset_push_confirmation();
            return Task::none();
        }
        if !self.okx_connected
            || self.authenticated_profile != Some(profile.binding())
            || self.profiles.current().map(|p| p.binding()) != Some(profile.binding())
        {
            self.okx_status = Some("账户连接已变化，推送未开启，请重新选择账户".into());
            self.reset_push_confirmation();
            return Task::none();
        }
        self.push_dialog.as_mut().unwrap().phase = Phase::Enabling;
        self.okx_status = Some("正在开启推送并核对账户…".into());
        self.send_push(id, Some(profile))
    }
    pub(super) fn send_push(&mut self, id: String, target: Option<Profile>) -> Task<Message> {
        if self.push_busy.contains(&id) {
            return Task::none();
        }
        let enabled = target.is_some();
        let body = serde_json::json!({"enabled":enabled,"profile_id":target.as_ref().map(|p|p.binding()),
            "execution":target.as_ref().map(|p|p.execution()),"live_confirmed":target.as_ref().is_some_and(|p|p.environment=="live")});
        self.push_busy.insert(id.clone());
        let tag = id.clone();
        Task::perform(
            async move {
                let response = http()
                    .post(format!("{}/api/paper/sessions/{id}/okx-push", crate::base()))
                    .timeout(Duration::from_secs(55))
                    .json(&body)
                    .send()
                    .await
                    .map_err(|_| "推送操作尚未确认，请刷新状态后重试".to_string())?;
                let success = response.status().is_success();
                let value: serde_json::Value = response
                    .json()
                    .await
                    .map_err(|_| "请更新本地交易服务后重试".to_string())?;
                if !success {
                    return Err(value["error"]
                        .as_str()
                        .unwrap_or("推送操作失败")
                        .to_string());
                }
                Ok(value)
            },
            move |r| Message::Paper(Msg::PushChanged(tag.clone(), r)),
        )
    }
    pub(super) fn finish_push_request(
        &mut self,
        id: &str,
        result: &Result<serde_json::Value, String>,
    ) {
        if self
            .push_dialog
            .as_ref()
            .is_some_and(|p| p.session == id && p.phase == Phase::Enabling)
        {
            match result {
                Ok(_) => {
                    self.push_dialog = None;
                    self.okx_status = None;
                    self.account_confirmation = None;
                }
                Err(e) => {
                    self.reset_push_confirmation();
                    self.okx_status = Some(e.clone());
                }
            }
        }
    }
    pub(super) fn push_overlay<'a>(&'a self, base: Element<'a, Message>) -> Element<'a, Message> {
        let Some(dialog) = &self.push_dialog else {
            return base;
        };
        let live = dialog
            .selected
            .as_ref()
            .is_some_and(|p| p.environment == "live");
        let busy = self.okx_checking || dialog.phase != Phase::Selecting;
        let choices = self
            .profiles
            .accounts
            .iter()
            .cloned()
            .map(RunAccount::Okx)
            .collect::<Vec<_>>();
        let action = |label: &str, msg: Msg, tone, enabled: bool| {
            motion::button(text(label.to_owned()).size(13), tone)
                .padding([9, 15])
                .on_press_maybe(enabled.then_some(Message::Paper(msg)))
        };
        let strategy = self
            .sessions
            .iter()
            .find(|s| s.id == dialog.session)
            .and_then(|s| s.config.strategy.as_ref())
            .map(|s| s.name.as_str())
            .unwrap_or("本地运行策略");
        let mut body = column![
            text("推送至 OKX").size(19),
            text(strategy).size(14),
            text("推送账户").size(13).color(th::dim()),
            pick_list(choices, dialog.selected.clone().map(RunAccount::Okx), |v| {
                Message::Paper(Msg::SelectPushAccount(v))
            })
            .placeholder("请选择 OKX 账户")
            .text_size(14)
            .padding([11, 13])
            .width(Fill)
            .style(th::pick_list_style)
            .menu_style(th::menu_style)
        ]
        .spacing(14);
        if live {
            body = body.push(
                text("实盘推送将使用所选账户的真实资金执行之后的新信号。")
                    .size(13)
                    .color(th::warn()),
            );
        }
        if self.account_confirmation.is_some() {
            body = body.push(
                text("将停止当前 OKX 任务和旧推送。本地模拟继续运行，原账户持仓保留。")
                    .size(13)
                    .color(th::warn()),
            );
        }
        if let Some(status) = &self.okx_status {
            body = body.push(text(status.clone()).size(12).color(th::warn()));
        }
        let switching = self.account_confirmation.is_some();
        body = body.push(
            row![
                action("账户管理", Msg::ManagePushAccounts, Tone::Ghost, !busy),
                horizontal_space(),
                action(
                    "取消",
                    Msg::CloseOkx,
                    Tone::Ghost,
                    dialog.phase != Phase::Enabling
                ),
                action(
                    if busy {
                        "正在处理…"
                    } else if switching {
                        "停止旧任务并推送"
                    } else if live {
                        "确认实盘推送"
                    } else {
                        "确认推送"
                    },
                    if switching {
                        Msg::ConfirmOkxSwitch
                    } else {
                        Msg::ConfirmPush
                    },
                    if live {
                        Tone::DangerPrimary
                    } else {
                        Tone::Primary
                    },
                    !busy && dialog.selected.is_some()
                )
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

#[cfg(test)]
mod tests {
    use super::*;
    fn running_local() -> State {
        let mut state = State::default();
        let product = paper_trading::Product {
            inst: "BTC-USDT".into(),
            swap: false,
            maintenance_rate: 0.into(),
            max_position_usdt: 1_000_000.into(),
            max_leverage: 1.into(),
        };
        state.sessions.push(
            paper_trading::Engine::new("local-source".into(), Default::default(), product)
                .unwrap()
                .snapshot(1000, 0),
        );
        state
    }
    fn profile() -> Profile {
        Profile {
            id: "1111111111111111".into(),
            revision: 1,
            name: "selected API".into(),
            region: "global".into(),
            environment: "live".into(),
            key_hint: "•••• test".into(),
        }
    }
    #[test]
    fn opening_and_selecting_push_target_never_connects_or_forwards() {
        let mut state = running_local();
        let _ = state.update(Msg::Push("local-source".into(), true));
        assert!(state.push_dialog.as_ref().unwrap().selected.is_none());
        assert!(!state.okx_checking);
        assert!(state.push_busy.is_empty());
        let _ = state.update(Msg::ConfirmPush);
        assert!(!state.okx_checking);
        assert!(state.push_busy.is_empty());
        let _ = state.update(Msg::SelectPushAccount(RunAccount::Okx(profile())));
        assert_eq!(
            state
                .push_dialog
                .as_ref()
                .unwrap()
                .selected
                .as_ref()
                .unwrap()
                .environment,
            "live"
        );
        assert!(!state.okx_checking);
        assert!(state.push_busy.is_empty());
        let _ = state.update(Msg::CloseOkx);
        assert!(state.push_dialog.is_none());
        assert!(state.sessions[0].running);
        assert!(state.sessions[0].okx_push.is_none());
    }
    #[test]
    fn enabling_cannot_be_dismissed_as_if_the_request_were_cancelled() {
        let mut state = running_local();
        state.push_dialog = Some(PushDialog {
            session: "local-source".into(),
            selected: Some(profile()),
            phase: Phase::Enabling,
        });
        let _ = state.update(Msg::CloseOkx);
        assert!(state.push_dialog.is_some());
        state.finish_push_request("other-source", &Ok(serde_json::json!({"enabled":true})));
        assert!(state.push_dialog.is_some());
        state.finish_push_request("local-source", &Ok(serde_json::json!({"enabled":true})));
        assert!(state.push_dialog.is_none());
        assert!(state.sessions[0].running);
    }
    #[test]
    fn account_can_be_selected_while_position_is_open_but_forwarding_waits_for_flat() {
        let mut state = running_local();
        state.sessions[0].position_cost_usdt = 10.into();
        let _ = state.update(Msg::Push("local-source".into(), true));
        assert!(state.push_dialog.is_some());
        let _ = state.update(Msg::SelectPushAccount(RunAccount::Okx(profile())));
        let _ = state.update(Msg::ConfirmPush);
        assert!(!state.okx_checking);
        assert!(state.push_busy.is_empty());
        assert_eq!(state.sessions[0].position_cost_usdt, 10.into());
        assert!(state.okx_status.as_ref().unwrap().contains("平仓"));
    }
    #[cfg(windows)]
    #[test]
    fn cancelled_selection_cannot_resume_after_successful_authentication() {
        let store = crate::okx_config::Store::default();
        let credentials = crate::okx_config::from_fields(
            "push-test-key",
            "push-test-secret",
            "push-test-pass",
            "global",
        )
        .unwrap();
        let profile = store.save(None, "offline push API", &credentials).unwrap();
        let mut state = running_local();
        state.push_dialog = Some(PushDialog {
            session: "local-source".into(),
            selected: Some(profile.clone()),
            phase: Phase::Connecting,
        });
        state.okx_checking = true;
        let _ = state.update(Msg::CloseOkx);
        let _ = state.update(Msg::OkxConnected(
            profile.id.clone(),
            Ok(crate::okx_config::Connection {
                profile_id: profile.binding(),
                message: "connected read-only".into(),
            }),
        ));
        assert!(state.push_dialog.is_none());
        assert!(state.push_busy.is_empty());
        assert!(state.sessions[0].running);
        assert!(state.sessions[0].okx_push.is_none());
        store.delete(&profile.id).unwrap();
    }
    #[cfg(windows)]
    #[test]
    fn edited_credentials_invalidate_the_account_selected_for_push() {
        let store = crate::okx_config::Store::default();
        let mut credentials = crate::okx_config::from_fields(
            "push-version-key",
            "push-version-secret",
            "push-version-pass",
            "global",
        )
        .unwrap();
        let profile = store
            .save(None, "versioned push API", &credentials)
            .unwrap();
        let mut state = running_local();
        let _ = state.update(Msg::Push("local-source".into(), true));
        let _ = state.update(Msg::SelectPushAccount(RunAccount::Okx(profile.clone())));
        credentials.secret = "new-push-version-secret".into();
        store
            .save(Some(&profile.id), "versioned push API", &credentials)
            .unwrap();
        let _ = state.update(Msg::ConfirmPush);
        assert!(!state.okx_checking);
        assert!(state.push_busy.is_empty());
        assert!(state.okx_status.as_ref().unwrap().contains("配置已变化"));
        store.delete(&profile.id).unwrap();
    }
}
