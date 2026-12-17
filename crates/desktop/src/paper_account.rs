use super::*;
use crate::{
    catalog as c,
    motion::Tone,
    okx_config::{SecretInput, Store},
    theme as th,
};
use iced::widget::{
    button, canvas, column, container, horizontal_space, mouse_area, opaque, pick_list, row, stack,
    text, text_input,
};
use iced::{Alignment, Border, Element, Fill};

pub(super) struct Form {
    pub id: Option<String>,
    pub name: String,
    pub key: SecretInput,
    pub secret: SecretInput,
    pub passphrase: SecretInput,
    pub region: String,
    pub environment: String,
}
impl Default for Form {
    fn default() -> Self {
        Self {
            id: None,
            name: String::new(),
            key: Default::default(),
            secret: Default::default(),
            passphrase: Default::default(),
            region: "国际站".into(),
            environment: "demo".into(),
        }
    }
}
#[derive(Clone)]
pub(super) enum Confirmation {
    Switch(String),
    Delete(String),
}
fn region_label(region: &str) -> &'static str {
    match region {
        "us" => "美澳站",
        "eea" => "欧洲站",
        _ => "国际站",
    }
}
fn region_code(region: &str) -> &'static str {
    match region {
        "美澳站" => "us",
        "欧洲站" => "eea",
        _ => "global",
    }
}
fn message(label: &str, on_press: Option<Msg>, tone: Tone) -> Element<'static, Message> {
    crate::motion::button(text(label.to_owned()).size(12), tone)
        .padding([8, 12])
        .height(34)
        .radius(6.0)
        .on_press_maybe(on_press.map(Message::Paper))
        .into()
}
struct AddAccountOutline;
impl canvas::Program<Message> for AddAccountOutline {
    type State = ();
    fn draw(
        &self,
        _: &Self::State,
        renderer: &iced::Renderer,
        _: &iced::Theme,
        bounds: iced::Rectangle,
        _: iced::mouse::Cursor,
    ) -> Vec<canvas::Geometry> {
        let mut frame = canvas::Frame::new(renderer, bounds.size());
        let outline = canvas::Path::rounded_rectangle(
            iced::Point::new(0.5, 0.5),
            iced::Size::new(
                (bounds.width - 1.0).max(0.0),
                (bounds.height - 1.0).max(0.0),
            ),
            12.0.into(),
        );
        frame.stroke(
            &outline,
            canvas::Stroke {
                line_dash: canvas::LineDash {
                    segments: &[4.0, 3.0],
                    offset: 0,
                },
                ..canvas::Stroke::default().with_color(th::border())
            },
        );
        vec![frame.into_geometry()]
    }
}
impl State {
    pub fn config_open(&self) -> bool {
        self.account_manager_open || self.launch.is_some() || self.push_dialog.is_some()
    }
    pub(super) fn reload_accounts(&mut self) -> Result<(), String> {
        let catalog = Store::default().catalog()?;
        if catalog.current().map(|p| p.binding()) != self.authenticated_profile {
            self.okx_connected = false;
        }
        if self
            .selected_profile
            .as_deref()
            .is_none_or(|id| catalog.find(id).is_none())
        {
            self.selected_profile = catalog
                .current()
                .or_else(|| catalog.accounts.first())
                .map(|p| p.id.clone());
        }
        self.profiles = catalog;
        Ok(())
    }
    pub(super) fn has_okx_push(&self) -> bool {
        !self.push_busy.is_empty()
            || self.sessions.iter().any(|s| {
                s.running
                    && (s.config.execution != "local"
                        || s.okx_push.as_ref().is_some_and(|p| p["enabled"] == true))
            })
    }
    pub(super) fn connect_account(&mut self, id: String, stop_existing: bool) -> Task<Message> {
        match Store::default().load_profile(&id) {
            Ok((profile, credentials)) => {
                self.okx_checking = true;
                self.okx_status = Some(
                    if stop_existing {
                        "正在停止原推送并切换账户…"
                    } else {
                        "正在连接账户…"
                    }
                    .into(),
                );
                Task::perform(
                    crate::okx_config::connect_profile(profile, credentials, stop_existing),
                    move |result| Message::Paper(Msg::OkxConnected(id.clone(), result)),
                )
            }
            Err(e) => {
                self.okx_status = Some(e);
                self.reset_push_confirmation();
                self.launch = None;
                Task::none()
            }
        }
    }
    pub(super) fn update_account(&mut self, msg: Msg) -> Task<Message> {
        match msg {
            Msg::ConfigureOkx | Msg::AccountsForSettings => {
                self.account_manager_open = matches!(msg, Msg::ConfigureOkx);
                self.account_form = None;
                self.account_confirmation = None;
                if let Err(e) = self.reload_accounts() {
                    self.okx_status = Some(e);
                }
                if self.profiles.accounts.is_empty() {
                    self.account_form = Some(Default::default());
                }
            }
            Msg::CloseOkx => {
                if self.push_request_pending() {
                    self.okx_status = Some("正在确认推送结果，请等待状态同步".into());
                    return Task::none();
                }
                self.push_dialog = None;
                self.launch = None;
                self.account_manager_open = false;
                self.account_form = None;
                self.account_confirmation = None;
                self.reset_push_confirmation();
            }
            Msg::NewOkx => {
                if !self.okx_checking {
                    self.account_form = Some(Default::default());
                    self.account_confirmation = None;
                    self.okx_status = None;
                }
            }
            Msg::UseSavedOkx(ref id) | Msg::EditSavedOkx(ref id) | Msg::DeleteSavedOkx(ref id) => {
                if !self.okx_checking && self.profiles.find(id).is_some() {
                    let action = match &msg {
                        Msg::UseSavedOkx(_) => Msg::ConnectOkx,
                        Msg::EditSavedOkx(_) => Msg::EditOkx,
                        _ => Msg::DeleteOkx,
                    };
                    self.selected_profile = Some(id.clone());
                    self.account_form = None;
                    self.account_confirmation = None;
                    self.okx_status = None;
                    return self.update_account(action);
                }
            }
            Msg::EditOkx => {
                if !self.okx_checking {
                    if let Some(p) = self
                        .selected_profile
                        .as_deref()
                        .and_then(|id| self.profiles.find(id))
                    {
                        self.account_form = Some(Form {
                            id: Some(p.id.clone()),
                            name: p.name.clone(),
                            region: region_label(&p.region).into(),
                            environment: p.environment.clone(),
                            ..Default::default()
                        });
                        self.okx_status = None;
                    }
                }
            }
            Msg::OkxName(value) => {
                if let Some(f) = self.account_form.as_mut() {
                    f.name = value;
                }
            }
            Msg::OkxKey(value) => {
                if let Some(f) = self.account_form.as_mut() {
                    f.key = value;
                }
            }
            Msg::OkxSecret(value) => {
                if let Some(f) = self.account_form.as_mut() {
                    f.secret = value;
                }
            }
            Msg::OkxPassphrase(value) => {
                if let Some(f) = self.account_form.as_mut() {
                    f.passphrase = value;
                }
            }
            Msg::OkxRegion(value) => {
                if let Some(f) = self.account_form.as_mut() {
                    f.region = value;
                }
            }
            Msg::OkxEnvironment(value) => {
                if let Some(f) = self.account_form.as_mut() {
                    f.environment = if value == "实盘" { "live" } else { "demo" }.into();
                }
            }
            Msg::SaveOkx => {
                if self.okx_checking {
                    return Task::none();
                }
                let Some(f) = self.account_form.as_ref() else {
                    return Task::none();
                };
                let result = (|| {
                    let old =
                        f.id.as_deref()
                            .map(|id| Store::default().credentials(id))
                            .transpose()?;
                    let mut credentials =
                        if f.key.0.is_empty() && f.secret.0.is_empty() && f.passphrase.0.is_empty()
                        {
                            old.clone().ok_or("请填写完整的三项 API 凭据")?
                        } else {
                            crate::okx_config::from_fields(
                                &f.key.0,
                                &f.secret.0,
                                &f.passphrase.0,
                                region_code(&f.region),
                            )?
                        };
                    credentials.region = region_code(&f.region).into();
                    if old
                        .as_ref()
                        .is_some_and(|old| old.environment != f.environment)
                        && f.key.0.is_empty()
                        && f.secret.0.is_empty()
                        && f.passphrase.0.is_empty()
                    {
                        return Err("切换账户类型时，请填写对应类型的三项 API 凭据".into());
                    }
                    credentials.environment = f.environment.clone();
                    let changed = old.as_ref() != Some(&credentials);
                    let editing_active = f.id.is_some() && f.id == self.profiles.active;
                    if editing_active && changed && self.has_okx_push() {
                        return Err("当前账户正在推送，请先关闭推送或切换账户，再修改凭据".into());
                    }
                    let p = Store::default().save(f.id.as_deref(), &f.name, &credentials)?;
                    Ok((p, editing_active && changed))
                })();
                match result {
                    Ok((p, invalidate)) => {
                        if invalidate {
                            self.okx_connected = false;
                        }
                        self.selected_profile = Some(p.id);
                        self.account_form = None;
                        if let Err(e) = self.reload_accounts() {
                            self.okx_status = Some(e);
                        } else {
                            self.okx_status = None;
                        }
                    }
                    Err(e) => self.okx_status = Some(e),
                }
            }
            Msg::ConnectOkx => {
                if self.okx_checking {
                    return Task::none();
                }
                self.account_form = None;
                if let Some(id) = self.selected_profile.clone() {
                    if self.has_okx_push() {
                        self.account_confirmation = Some(Confirmation::Switch(id));
                    } else {
                        return self.connect_account(id, false);
                    }
                }
            }
            Msg::ConfirmOkxSwitch => {
                if !self.okx_checking {
                    if let Some(Confirmation::Switch(id)) = self.account_confirmation.take() {
                        if self.push_dialog.is_some() {
                            return self.connect_push(true);
                        }
                        if let Some(launch) = self.launch.as_mut() {
                            launch.requested = true;
                        }
                        return self.connect_account(id, true);
                    }
                }
            }
            Msg::CancelOkxConfirmation => {
                self.account_confirmation = None;
                self.reset_push_confirmation();
                if let Some(launch) = self.launch.as_mut() {
                    launch.requested = false;
                }
                if self.account_form.is_some() {
                    self.account_form = None;
                }
            }
            Msg::DeleteOkx => {
                if !self.okx_checking {
                    if let Some(id) = self.selected_profile.clone() {
                        if self.profiles.active.as_deref() == Some(&id) && self.has_okx_push() {
                            self.okx_status = Some("请先切换账户或关闭推送，再删除当前账户".into());
                        } else {
                            self.account_form = None;
                            self.account_confirmation = Some(Confirmation::Delete(id));
                        }
                    }
                }
            }
            Msg::ConfirmDeleteOkx => {
                if !self.okx_checking {
                    if let Some(Confirmation::Delete(id)) = self.account_confirmation.take() {
                        match Store::default().delete(&id) {
                            Ok(()) => {
                                if self.profiles.active.as_deref() == Some(&id) {
                                    self.okx_connected = false;
                                }
                                self.selected_profile = None;
                                let result = self.reload_accounts();
                                self.okx_status = result.err();
                            }
                            Err(e) => self.okx_status = Some(e),
                        }
                    }
                }
            }
            Msg::OkxConnected(id, result) => {
                self.okx_checking = false;
                match result {
                    Ok(connection) => {
                        if let Err(e) = self.reload_accounts() {
                            self.okx_connected = false;
                            self.okx_status = Some(e);
                            self.reset_push_confirmation();
                            return Task::none();
                        }
                        if self
                            .profiles
                            .find(&id)
                            .is_none_or(|p| connection.profile_id != p.binding())
                        {
                            self.okx_connected = false;
                            self.okx_status = Some("连接账户与所选账户不一致".into());
                            self.reset_push_confirmation();
                            return Task::none();
                        }
                        if let Err(e) = Store::default().activate(&id, &connection.profile_id) {
                            self.okx_connected = false;
                            self.okx_status = Some(format!("当前选择未能保存：{e}"));
                            self.reset_push_confirmation();
                            return Task::none();
                        }
                        if let Err(e) = self.reload_accounts() {
                            self.okx_status = Some(e);
                            self.reset_push_confirmation();
                            return Task::none();
                        }
                        self.authenticated_profile = Some(connection.profile_id.clone());
                        self.okx_connected = self
                            .profiles
                            .current()
                            .is_some_and(|p| p.binding() == connection.profile_id);
                        self.selected_profile = Some(id);
                        self.okx_status = connection
                            .message
                            .contains("补充虚拟资金")
                            .then_some(connection.message);
                        self.account_form = None;
                        self.account_confirmation = None;
                        if self.launch.as_ref().is_some_and(|l| l.requested) {
                            return self.start_selected();
                        }
                        if self
                            .push_dialog
                            .as_ref()
                            .is_some_and(|p| p.phase == super::push_view::Phase::Connecting)
                        {
                            return self.enable_selected_push();
                        }
                    }
                    Err(error) => {
                        self.okx_connected = false;
                        if let Some(launch) = self.launch.as_mut() {
                            launch.requested = false;
                        }
                        self.reset_push_confirmation();
                        if error.contains("确认停止推送后切换") {
                            self.account_confirmation = Some(Confirmation::Switch(id));
                        }
                        self.okx_status = Some(error);
                    }
                }
            }
            _ => {}
        }
        Task::none()
    }
    pub fn account_manager(&self) -> Element<'static, Message> {
        let busy = self.okx_checking;
        let mut content = column![].spacing(12);
        if self.account_form.is_none() && self.account_confirmation.is_none() {
            for profile in &self.profiles.accounts {
                let current = self.profiles.active.as_deref() == Some(&profile.id);
                let connected = current && self.okx_connected;
                let mut identity = row![
                    text(profile.name.clone()).size(15),
                    text(profile.environment_label()).size(12).color(
                        if profile.environment == "live" {
                            th::warn()
                        } else {
                            th::dim()
                        }
                    ),
                    container(iced::widget::Space::new(8, 8)).style(move |_| container::Style {
                        background: Some(if connected { th::up() } else { th::dim() }.into()),
                        border: Border {
                            radius: 4.0.into(),
                            ..Default::default()
                        },
                        ..Default::default()
                    }),
                ]
                .spacing(9)
                .width(Fill)
                .align_y(Alignment::Center);
                if current {
                    identity = identity.push(
                        text(if connected {
                            "已连接"
                        } else {
                            "当前账户"
                        })
                        .size(13)
                        .color(if connected {
                            th::up()
                        } else {
                            th::dim()
                        }),
                    );
                }
                let mut actions = row![].spacing(8).align_y(Alignment::Center);
                if !connected {
                    actions = actions.push(message(
                        if current { "连接" } else { "切换" },
                        (!busy).then(|| Msg::UseSavedOkx(profile.id.clone())),
                        Tone::Secondary,
                    ));
                }
                actions =
                    actions
                        .push(message(
                            "编辑",
                            (!busy).then(|| Msg::EditSavedOkx(profile.id.clone())),
                            Tone::Secondary,
                        ))
                        .push(
                            button(text("删除").size(12))
                                .padding([8, 10])
                                .height(34)
                                .on_press_maybe((!busy).then(|| {
                                    Message::Paper(Msg::DeleteSavedOkx(profile.id.clone()))
                                }))
                                .style(|_, status| button::Style {
                                    background: (status == button::Status::Hovered)
                                        .then(|| th::alpha(th::down(), 0.08).into()),
                                    text_color: if status == button::Status::Disabled {
                                        th::dim()
                                    } else {
                                        th::down()
                                    },
                                    border: Border {
                                        radius: 6.0.into(),
                                        ..Default::default()
                                    },
                                    ..Default::default()
                                }),
                        );
                content = content.push(
                    container(
                        row![identity, actions]
                            .spacing(16)
                            .align_y(Alignment::Center),
                    )
                    .padding([12, 16])
                    .width(Fill)
                    .style(|_| container::Style {
                        background: Some(th::alpha(th::surface(), 0.45).into()),
                        border: Border {
                            color: th::border(),
                            width: 1.0,
                            radius: 14.0.into(),
                        },
                        ..Default::default()
                    }),
                );
            }
            content = content.push(stack![
                canvas(AddAccountOutline).width(Fill).height(48),
                button(
                    container(text("＋ 添加 OKX 账户").size(14))
                        .center_x(Fill)
                        .center_y(48)
                )
                .width(Fill)
                .height(48)
                .padding(0)
                .on_press_maybe((!busy).then_some(Message::Paper(Msg::NewOkx)))
                .style(|_, status| button::Style {
                    background: (status == button::Status::Hovered).then(|| th::alpha(
                        th::hover(),
                        0.5
                    )
                    .into()),
                    text_color: if status == button::Status::Disabled {
                        th::dim()
                    } else {
                        th::text()
                    },
                    border: Border {
                        radius: 12.0.into(),
                        ..Default::default()
                    },
                    ..Default::default()
                }),
            ]);
        }
        if let Some(form) = &self.account_form {
            let input = |label: &'static str,
                         value: &str,
                         on_input: fn(SecretInput) -> Msg|
             -> Element<'static, Message> {
                column![
                    text(label).size(12).color(th::dim()),
                    text_input(
                        if form.id.is_some() {
                            "留空保持原凭据"
                        } else {
                            label
                        },
                        value
                    )
                    .secure(true)
                    .padding(10)
                    .size(13)
                    .on_input(move |v| Message::Paper(on_input(SecretInput(v))))
                    .on_submit(Message::Paper(Msg::SaveOkx))
                ]
                .spacing(6)
                .into()
            };
            content = content.push(
                column![
                    text(if form.id.is_some() {
                        "编辑账户"
                    } else {
                        "新增账户"
                    })
                    .size(15),
                    row![
                        text("账户类型").size(12).color(th::dim()),
                        horizontal_space(),
                        pick_list(
                            vec!["模拟盘".to_string(), "实盘".into()],
                            Some(
                                if form.environment == "live" {
                                    "实盘"
                                } else {
                                    "模拟盘"
                                }
                                .to_string()
                            ),
                            |v| Message::Paper(Msg::OkxEnvironment(v))
                        )
                        .text_size(13)
                        .style(th::pick_list_style)
                        .menu_style(th::menu_style)
                    ]
                    .align_y(Alignment::Center),
                    column![
                        text("账户名称").size(12).color(th::dim()),
                        text_input("例如：双均线模拟账户", &form.name)
                            .padding(10)
                            .size(13)
                            .on_input(|v| Message::Paper(Msg::OkxName(v)))
                    ]
                    .spacing(6),
                    input("API Key", &form.key.0, Msg::OkxKey),
                    input("Secret Key", &form.secret.0, Msg::OkxSecret),
                    input("Passphrase", &form.passphrase.0, Msg::OkxPassphrase),
                    row![
                        text("账户区域").size(12).color(th::dim()),
                        horizontal_space(),
                        pick_list(
                            vec!["国际站".to_string(), "美澳站".into(), "欧洲站".into()],
                            Some(form.region.clone()),
                            |v| Message::Paper(Msg::OkxRegion(v))
                        )
                        .text_size(12)
                        .style(th::pick_list_style)
                        .menu_style(th::menu_style)
                    ]
                    .align_y(Alignment::Center),
                    row![
                        horizontal_space(),
                        message("取消", Some(Msg::CancelOkxConfirmation), Tone::Ghost),
                        message("保存账户", (!busy).then_some(Msg::SaveOkx), Tone::Primary)
                    ]
                    .spacing(8),
                ]
                .spacing(12),
            );
        }
        if let Some(confirmation) = &self.account_confirmation {
            let (prompt, action) = match confirmation {
                Confirmation::Switch(id) => {
                    let name = self
                        .profiles
                        .find(id)
                        .map(|p| p.name.as_str())
                        .unwrap_or("所选账户");
                    (
                        format!(
                            "切换到“{name}”会停止当前 OKX 任务和推送。本地模拟继续运行，原账户持仓保留。"
                        ),
                        ("停止旧任务并切换", Msg::ConfirmOkxSwitch),
                    )
                }
                Confirmation::Delete(id) => {
                    let name = self
                        .profiles
                        .find(id)
                        .map(|p| p.name.as_str())
                        .unwrap_or("所选账户");
                    (
                        format!("删除保存的账户“{name}”？此操作不会关闭 OKX 账户。"),
                        ("确认删除", Msg::ConfirmDeleteOkx),
                    )
                }
            };
            content = content.push(
                column![
                    text(prompt).size(13).color(th::warn()),
                    row![
                        horizontal_space(),
                        message(
                            "取消",
                            (!busy).then_some(Msg::CancelOkxConfirmation),
                            Tone::Ghost
                        ),
                        message(
                            if busy { "正在处理…" } else { action.0 },
                            (!busy).then_some(action.1),
                            Tone::Primary
                        )
                    ]
                    .spacing(8)
                ]
                .spacing(12),
            );
        }
        if let Some(status) = &self.okx_status {
            content = content.push(text(status.clone()).size(12).color(if self.okx_connected {
                th::dim()
            } else {
                th::warn()
            }));
        }
        content.into()
    }
    pub(super) fn account_overlay<'a>(
        &'a self,
        base: Element<'a, Message>,
    ) -> Element<'a, Message> {
        if !self.account_manager_open {
            return base;
        }
        let content = column![
            row![
                text("OKX 账户").size(19),
                horizontal_space(),
                c::icon(
                    crate::icon::Glyph::Close,
                    "关闭",
                    Some(Message::Paper(Msg::CloseOkx)),
                    false
                )
            ]
            .align_y(Alignment::Center),
            self.account_manager()
        ]
        .spacing(18);
        let panel = container(
            iced::widget::scrollable(content)
                .height(Fill)
                .style(th::scrollable_style),
        )
        .padding(22)
        .width(Fill)
        .height(Fill)
        .max_height(640)
        .max_width(570)
        .style(|_| container::Style {
            background: Some(th::panel().into()),
            border: Border {
                color: th::border(),
                width: 1.0,
                radius: 10.0.into(),
            },
            ..Default::default()
        });
        let shade = mouse_area(
            container(iced::widget::Space::new(Fill, Fill))
                .width(Fill)
                .height(Fill)
                .style(|_| container::Style {
                    background: Some(th::alpha(iced::Color::BLACK, 0.5).into()),
                    ..Default::default()
                }),
        )
        .on_press(Message::Paper(Msg::CloseOkx));
        stack![
            base,
            shade,
            container(opaque(panel))
                .padding(16)
                .center_x(Fill)
                .center_y(Fill)
                .width(Fill)
                .height(Fill)
        ]
        .into()
    }
}
