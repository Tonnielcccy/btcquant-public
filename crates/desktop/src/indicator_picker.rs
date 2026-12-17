use crate::{
    chart::indicators::{Overlay, Pane, Parameter, Parameters},
    motion::{self, Tone},
    theme as th, ui, App, Message,
};
use iced::widget::{
    checkbox, column, container, horizontal_rule, horizontal_space, mouse_area, opaque, row, text,
    text_input,
};
use iced::{Alignment, Border, Element, Fill, Length};

pub struct Editor {
    values: [String; 16],
    pub error: Option<String>,
    pub focus: Option<Pane>,
}

impl Editor {
    pub fn new(params: Parameters) -> Self {
        Self {
            values: std::array::from_fn(|i| params.text(Parameter::ALL[i])),
            error: None,
            focus: None,
        }
    }

    pub fn edit(&mut self, field: Parameter, value: String) {
        self.values[field as usize] = value;
        self.error = None;
    }

    pub fn value(&self, field: Parameter) -> &str {
        &self.values[field as usize]
    }

    pub fn parse(&self) -> Result<Parameters, String> {
        let mut params = Parameters::default();
        for field in Parameter::ALL {
            params.set_text(field, self.value(field))?;
        }
        params.validate()?;
        Ok(params)
    }

    pub fn for_pane(params: Parameters, pane: Pane) -> Self {
        let mut editor = Self::new(params);
        editor.focus = Some(pane);
        editor
    }

    pub fn reset(&mut self) {
        if let Some(pane) = self.focus {
            for &field in pane.parameters() {
                self.values[field as usize] = Parameters::default().text(field);
            }
            self.error = None;
        } else {
            *self = Self::default();
        }
    }
}

impl Default for Editor {
    fn default() -> Self {
        Self::new(Parameters::default())
    }
}

fn divider() -> Element<'static, Message> {
    horizontal_rule(1)
        .style(|_| iced::widget::rule::Style {
            color: th::alpha(th::border(), 0.65),
            width: 1,
            radius: 0.0.into(),
            fill_mode: iced::widget::rule::FillMode::Full,
        })
        .into()
}

fn card<'a>(items: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    let mut rows = column![];
    for (index, item) in items.into_iter().enumerate() {
        if index > 0 {
            rows = rows.push(container(divider()).padding([0, 16]));
        }
        rows = rows.push(item);
    }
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
        .into()
}

fn group<'a>(title: &'static str, items: Vec<Element<'a, Message>>) -> Element<'a, Message> {
    column![text(title).size(11).color(th::dim()), card(items)]
        .spacing(8)
        .width(Fill)
        .into()
}

impl App {
    pub(crate) fn indicator_count(&self) -> usize {
        self.indicators.count() + usize::from(self.show_volume)
    }

    pub(crate) fn indicators_view(&self) -> Element<'_, Message> {
        if let Some(pane) = self.indicator_editor.focus {
            return self.indicator_parameters_view(pane);
        }
        use Parameter::*;
        let compact = self.window_size.width < 640.0;
        let overlays = vec![
            self.indicator_row(
                Overlay::Ma,
                self.indicators.ma,
                "MA 均线",
                &[Ma1, Ma2, Ma3],
                compact,
            ),
            self.indicator_row(
                Overlay::Ema,
                self.indicators.ema,
                "EMA 指数均线",
                &[Ema1, Ema2],
                compact,
            ),
            self.indicator_row(
                Overlay::Boll,
                self.indicators.boll,
                "BOLL 布林带",
                &[BollPeriod, BollMultiplier],
                compact,
            ),
            self.indicator_setting(
                checkbox("VOL 成交量", self.show_volume)
                    .size(16)
                    .text_size(13)
                    .width(Fill)
                    .on_toggle(|_| Message::ToggleVolume)
                    .into(),
                &[],
                compact,
            ),
        ];
        let mut panes = Vec::new();
        for pane in self.indicators.panes.order {
            let config = self.indicators.panes.get(pane);
            panes.push(
                self.indicator_setting(
                    checkbox(pane.label(), config.enabled)
                        .size(16)
                        .text_size(13)
                        .width(Fill)
                        .on_toggle(move |enabled| Message::IndicatorPane(pane, enabled))
                        .into(),
                    if config.enabled {
                        pane.parameters()
                    } else {
                        &[]
                    },
                    compact,
                ),
            );
        }
        let body = column![group("主图", overlays), group("副图", panes)].spacing(20);
        self.indicator_dialog(
            "技术指标".into(),
            ui::vertical_scroll(body).height(Fill).into(),
            760.0,
            true,
        )
    }

    fn indicator_parameters_view(&self, pane: Pane) -> Element<'_, Message> {
        let mut fields = row![].spacing(12);
        for &field in pane.parameters() {
            fields = fields.push(self.indicator_input(field));
        }
        self.indicator_dialog(
            format!("{} 参数", pane.label()),
            card(vec![container(fields).padding(16).into()]),
            500.0,
            false,
        )
    }

    fn indicator_dialog<'a>(
        &'a self,
        title: String,
        body: Element<'a, Message>,
        max_width: f32,
        scroll: bool,
    ) -> Element<'a, Message> {
        let margin = if self.window_size.width < 800.0 {
            16.0
        } else {
            28.0
        };
        let height = if scroll {
            Length::Fixed((self.window_size.height - margin * 2.0).min(560.0))
        } else {
            Length::Shrink
        };
        let header = row![
            text(title).size(18),
            horizontal_space(),
            motion::button(text("关闭").size(12), Tone::Ghost)
                .padding([7, 11])
                .height(32)
                .radius(5.0)
                .on_press(Message::CloseIndicators),
            motion::button(text("保存").size(12), Tone::Primary)
                .padding([7, 14])
                .height(32)
                .radius(5.0)
                .on_press(Message::SaveIndicatorParameters),
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        let mut content = column![
            row![
                motion::button(text("恢复默认参数").size(12), Tone::Secondary)
                    .padding([7, 11])
                    .height(32)
                    .radius(5.0)
                    .on_press(Message::ResetIndicatorParameters),
                horizontal_space(),
            ],
            body,
        ]
        .spacing(18)
        .height(if scroll { Length::Fill } else { Length::Shrink });
        if let Some(error) = &self.indicator_editor.error {
            content = content.push(text(error).size(11).color(th::down()));
        }
        let details = container(content)
            .padding(if self.window_size.width < 800.0 {
                18
            } else {
                24
            })
            .width(Fill)
            .height(if scroll { Length::Fill } else { Length::Shrink })
            .style(|_| container::Style {
                background: Some(th::bg().into()),
                ..Default::default()
            });
        let panel = container(column![
            container(header).padding([13, 18]).width(Fill),
            divider(),
            details,
        ])
        .width((self.window_size.width - 2.0 * margin).min(max_width))
        .height(height)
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
        let backdrop = opaque(
            mouse_area(
                container(horizontal_space())
                    .width(Fill)
                    .height(Fill)
                    .style(|_| container::Style {
                        background: Some(th::alpha(th::bg(), 0.62).into()),
                        ..Default::default()
                    }),
            )
            .on_press(Message::CloseIndicators),
        );
        iced::widget::stack![
            backdrop,
            container(opaque(panel))
                .center_x(Fill)
                .center_y(Fill)
                .width(Fill)
                .height(Fill)
        ]
        .into()
    }

    fn indicator_input(&self, field: Parameter) -> Element<'_, Message> {
        column![
            text(field.label()).size(10).color(th::dim()),
            text_input("", self.indicator_editor.value(field))
                .size(12)
                .padding([7, 10])
                .on_input(move |value| Message::EditIndicatorParameter(field, value))
                .on_submit(Message::SaveIndicatorParameters)
                .style(|_, status| text_input::Style {
                    background: th::bg().into(),
                    border: Border {
                        color: if matches!(status, text_input::Status::Focused) {
                            th::accent()
                        } else {
                            th::border()
                        },
                        width: 1.0,
                        radius: 6.0.into(),
                    },
                    icon: th::dim(),
                    placeholder: th::dim(),
                    value: th::text(),
                    selection: th::selected(),
                }),
        ]
        .spacing(4)
        .width(92)
        .into()
    }

    fn indicator_row(
        &self,
        kind: Overlay,
        enabled: bool,
        label: &'static str,
        fields: &[Parameter],
        compact: bool,
    ) -> Element<'_, Message> {
        self.indicator_setting(
            checkbox(label, enabled)
                .size(16)
                .text_size(13)
                .width(Fill)
                .on_toggle(move |enabled| Message::IndicatorOverlay(kind, enabled))
                .into(),
            fields,
            compact,
        )
    }

    fn indicator_setting<'a>(
        &'a self,
        toggle: Element<'a, Message>,
        fields: &[Parameter],
        compact: bool,
    ) -> Element<'a, Message> {
        let content = if fields.is_empty() {
            toggle
        } else {
            let mut parameters = row![].spacing(10);
            for &field in fields {
                parameters = parameters.push(self.indicator_input(field));
            }
            if compact {
                column![toggle, parameters].spacing(10).into()
            } else {
                row![container(toggle).width(Fill), parameters.width(296)]
                    .spacing(24)
                    .align_y(Alignment::Center)
                    .into()
            }
        };
        container(content).padding([13, 16]).width(Fill).into()
    }
}
