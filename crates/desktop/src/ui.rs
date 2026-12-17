//! 界面组件：左侧导航、顶部行情栏、底部状态栏。
//!
//! 全部用 `container(...).width(Fill)` 显式约束，不依赖子元素的默认尺寸——
//! 之前出现过"canvas 被推到内容区右侧 160px、左侧留出一条死带"的问题，
//! 根因就是布局依赖了子元素的默认对齐行为。

use iced::widget::{column, container, horizontal_space, pick_list, row, text, tooltip, Space};
use iced::{Element, Fill, Length};

use crate::client::StatusDto;
use crate::fmt;
use crate::icon;
use crate::model::Page;
use crate::motion::{self, Tone};
use crate::theme as th;
use crate::{App, Message};

/// 为滚动条预留独立空白：内容和选中背景都不进入右侧拖动区域。
pub fn vertical_scroll<'a>(
    content: impl Into<Element<'a, Message>>,
) -> iced::widget::Scrollable<'a, Message> {
    use iced::widget::scrollable::{Direction, Scrollbar};
    iced::widget::scrollable(container(content).width(Fill).padding(iced::Padding {
        right: 22.0,
        ..iced::Padding::ZERO
    }))
    .width(Fill)
    // 不设置 spacing：保留内容不溢出时自动隐藏滚动条的行为。
    .direction(Direction::Vertical(
        Scrollbar::new().width(6).scroller_width(4).margin(3),
    ))
    .style(th::scrollable_style)
}

/// 文件尚未选择时共用的入口，不创建示例文件或启动运行环境。
pub fn file_start(
    extension: &str,
    new: Message,
    directory: Message,
    error: Option<&str>,
) -> Element<'static, Message> {
    file_actions(
        extension,
        [
            FileAction {
                label: "新建文件",
                glyph: icon::Glyph::NewFile,
                message: new,
            },
            FileAction {
                label: "打开目录",
                glyph: icon::Glyph::Folder,
                message: directory,
            },
        ],
        error,
    )
}

pub struct FileAction {
    pub label: &'static str,
    pub glyph: icon::Glyph,
    pub message: Message,
}

pub fn file_actions(
    extension: &str,
    actions: [FileAction; 2],
    error: Option<&str>,
) -> Element<'static, Message> {
    let [first, second] = actions;
    let mut actions = column![
        row![
            motion::button(
                container(
                    column![
                        glyph(first.glyph, 26.0, th::accent()),
                        text(first.label).size(13),
                    ]
                    .spacing(14)
                    .align_x(iced::Alignment::Center)
                )
                .center_x(Fill)
                .center_y(Fill),
                Tone::Tab(true)
            )
            .width(174)
            .height(116)
            .radius(12.0)
            .on_press(first.message),
            motion::button(
                container(
                    column![
                        glyph(second.glyph, 26.0, th::dim()),
                        text(second.label).size(13),
                    ]
                    .spacing(14)
                    .align_x(iced::Alignment::Center)
                )
                .center_x(Fill)
                .center_y(Fill),
                Tone::Secondary
            )
            .width(174)
            .height(116)
            .radius(12.0)
            .on_press(second.message),
        ]
        .spacing(16),
        text(extension.to_owned())
            .size(11)
            .color(th::alpha(th::dim(), 0.75)),
    ]
    .spacing(20)
    .align_x(iced::Alignment::Center);
    if let Some(error) = error {
        actions = actions.push(text(error.to_owned()).size(12).color(th::down()));
    }
    container(actions)
        .center_x(Fill)
        .center_y(Fill)
        .width(Fill)
        .height(Fill)
        .style(|_| container::Style {
            background: Some(th::bg().into()),
            ..Default::default()
        })
        .into()
}

impl App {
    // ---------------------------------------------------------- 左侧导航

    pub(crate) fn nav(&self) -> Element<'_, Message> {
        let width = self.nav_width();
        let reveal =
            ((width - th::NAV_W_COLLAPSED) / (th::NAV_W - th::NAV_W_COLLAPSED)).clamp(0.0, 1.0);

        let mut col = column![].spacing(4).padding([12, 8]);

        for p in Page::ALL {
            let selected = p == self.page;
            if p == Page::Settings {
                col = col.push(Space::with_height(Fill));
            }
            let color = if selected { th::accent() } else { th::dim() };
            let body = row![
                container(self.icon(glyph_of(p), 18.0, color))
                    .width(20)
                    .center_x(20),
                container(
                    text(p.label())
                        .size(12)
                        .wrapping(iced::widget::text::Wrapping::None)
                        .color(th::alpha(color, reveal))
                )
                .width((width - 74.0).max(0.0))
                .clip(true),
            ]
            .spacing(10.0 * reveal)
            .align_y(iced::Alignment::Center);
            let btn = motion::button(body, Tone::Nav(selected))
                .width(Fill)
                .height(38)
                .padding([9, 10])
                .on_press(Message::Page(p));
            // 设置弹窗中的分类导航会覆盖侧栏，避免背景提示浮到弹窗之上。
            let entry: Element<Message> = if width < 90.0 && self.page != Page::Settings {
                tooltip(btn, text(p.label()).size(11), tooltip::Position::Right).into()
            } else {
                btn.into()
            };
            col = col.push(entry);
        }

        container(col)
            .width(Length::Fixed(width))
            .height(Fill)
            .style(|_| container::Style {
                background: Some(th::panel().into()),
                ..Default::default()
            })
            .into()
    }

    // ---------------------------------------------------------- 顶部行情栏

    /// 行情信息直接放入窗口顶部；空白和文字区域可拖动，品种切换仍独立响应。
    pub(crate) fn market_heading(&self) -> Element<'_, Message> {
        row![
            // 标的本身是个按钮：点它就能搜别的（也可以 Ctrl+K）
            self.symbol_pill(),
            self.kind_switch(),
            vertical_rule(),
            self.quote_block(),
            horizontal_space(),
            if self.window_size.width >= 1200.0 {
                self.perp_block()
            } else {
                Space::new(0, 0).into()
            },
        ]
        .spacing(10)
        .align_y(iced::Alignment::Center)
        .height(th::TITLEBAR_H)
        .width(Fill)
        .into()
    }

    pub(crate) fn workspace_heading(&self) -> Element<'_, Message> {
        let page = self.workspace_page();
        let (title, summary) = match page {
            Page::Market => return self.market_heading(),
            Page::Research => self.jupyter.heading(),
            Page::Backtest => self.backtest.heading(&self.script),
            Page::Paper => self.paper.heading(),
            Page::Settings => unreachable!("设置使用弹窗显示"),
        };
        let mut heading = row![text(title).size(16)]
            .spacing(16)
            .align_y(iced::Alignment::Center);
        if self.window_size.width >= 760.0 {
            heading = heading.push(text(summary).size(11).color(th::dim()));
        }
        heading.width(Fill).into()
    }

    /// 图表工具单独占一行，不重复保留一条空标题栏。
    pub(crate) fn topbar(&self) -> Element<'_, Message> {
        let stale = !self.view.follows(self.bars.len());
        let row2 = row![
            self.tf_switch(),
            vertical_rule(),
            motion::button(
                text(if self.indicator_count() == 0 {
                    "指标".into()
                } else {
                    format!("指标 · {}", self.indicator_count())
                })
                .size(11),
                Tone::Tab(self.indicator_count() > 0),
            )
            .padding([4, 8])
            .on_press(Message::OpenIndicators),
            self.action_btn(
                if self.view.price_is_auto() {
                    "价格轴：自动"
                } else {
                    "价格轴：手动"
                },
                true,
                Message::ResetPrice
            ),
            // 两个一次性操作：常规样式，不用主色（主色留给"已开启"的开关）
            self.action_btn("回到最新", stale, Message::BackToLatest),
            self.action_btn(
                if self.chart_max {
                    "退出全屏"
                } else {
                    "全屏"
                },
                true,
                Message::ToggleChartMax
            ),
            horizontal_space(),
            self.data_source_badge(),
            pick_list(
                fmt::DisplayZone::CHOICES,
                fmt::DisplayZone::from_code(self.tz),
                |zone| Message::Settings(crate::settings::Msg::TimeZone(zone))
            )
            .text_size(11)
            .padding([4, 8])
            .style(th::pick_list_style)
            .menu_style(th::menu_style),
        ]
        .spacing(6)
        .align_y(iced::Alignment::Center)
        .height(28);

        container(row2)
            .width(Fill)
            .height(Length::Fixed(th::TOPBAR_H))
            .padding([4, 10])
            .style(|_| container::Style {
                background: Some(th::panel().into()),
                ..Default::default()
            })
            .into()
    }

    fn data_source_badge(&self) -> Element<'_, Message> {
        let (label, help, color) = match self.collected {
            Some(false) => (
                "临时行情 · 暂不支持回测",
                "行情按需获取，仅供查看。当前品种尚未持续采集历史数据。",
                th::warn(),
            ),
            Some(true) => (
                "历史已采集",
                "行情来自本地采集历史。回测前仍需确认所选日期的覆盖范围和缺口。",
                th::dim(),
            ),
            None => (
                "数据源确认中",
                "加载行情后显示当前品种的数据来源。",
                th::dim(),
            ),
        };
        tooltip(
            text(label).size(10).color(color),
            text(help).size(11).width(270),
            tooltip::Position::Bottom,
        )
        .padding(8)
        .into()
    }

    /// 行情行：最新价（大字）+ 24h 口径的涨跌幅/高低/成交额。
    ///
    /// 每个数字都带口径前缀（`24h`），否则用户无法判断这是哪个窗口的统计。
    fn quote_block(&self) -> Element<'_, Message> {
        let last = self.tick_val(|t| t.last.as_deref());
        let change = self.tick_val(|t| t.change_pct.as_deref());
        let hi = self.tick_val(|t| t.high_24h.as_deref());
        let lo = self.tick_val(|t| t.low_24h.as_deref());
        let vol_ccy = self.tick_val(|t| t.vol_24h.as_deref());
        let vol_quote = self.tick_val(|t| t.vol_quote_24h.as_deref());

        let color = match (last, change) {
            (Some(_), Some(c)) if c >= 0.0 => th::up(),
            (Some(_), Some(_)) => th::down(),
            _ => th::dim(),
        };
        let price_txt = match last {
            Some(v) => fmt::price(v, self.tick),
            None => "--".to_string(),
        };
        let change_txt = match change {
            Some(c) => format!("24h {}", fmt::pct(c)),
            None => "24h --".to_string(),
        };

        let item = |label: &'static str, value: String| -> Element<'_, Message> {
            column![
                text(label).size(9).color(th::dim()),
                text(value).size(12).color(th::text()),
            ]
            .spacing(0)
            .into()
        };

        let mut quote = row![
            text(price_txt).size(24).color(color),
            text(change_txt).size(13).color(color),
        ]
        .spacing(12)
        .align_y(iced::Alignment::Center);
        // 窄窗口优先保留品种、价格与涨跌幅，为窗口控制留出空间。
        if self.window_size.width < 860.0 {
            return quote.into();
        }
        quote = quote.extend([
            vertical_rule(),
            item(
                "24h 高",
                hi.map(|v| fmt::price(v, self.tick))
                    .unwrap_or_else(|| "--".into()),
            ),
            item(
                "24h 低",
                lo.map(|v| fmt::price(v, self.tick))
                    .unwrap_or_else(|| "--".into()),
            ),
            item(
                "24h 额",
                vol_quote
                    .map(|v| format!("{} {}", fmt::compact(v), self.inst.quote()))
                    .unwrap_or_else(|| "--".into()),
            ),
            item(
                "24h 量",
                vol_ccy
                    .map(|v| format!("{} {}", fmt::compact(v), self.coin_label()))
                    .unwrap_or_else(|| "--".into()),
            ),
        ]);
        quote.into()
    }

    /// 币量单位：跟着当前标的走，不是永远写 BTC。
    ///
    /// 永续的 24h 量是**张数**，现货是币——两者用同一个字段名，界面必须分开标。
    fn coin_label(&self) -> &str {
        if self.inst.is_perp() {
            "张"
        } else {
            self.inst.base()
        }
    }

    /// 永续专属信息：资金费率 / 下次结算 / 持仓量。
    /// 现货页不占位，直接返回空行。
    fn perp_block(&self) -> Element<'_, Message> {
        if !self.inst.is_perp() {
            return row![].into();
        }
        let parse = |v: Option<&String>| v.and_then(|s| s.parse::<f64>().ok());
        let d = self.derivs.as_ref();

        let funding = parse(d.and_then(|d| d.funding_rate.as_ref()))
            .map(|v| fmt::pct_fine(v * 100.0))
            .unwrap_or_else(|| "--".into());
        let next = d
            .and_then(|d| d.next_funding_in_secs)
            .map(countdown)
            .unwrap_or_else(|| "--".into());
        let oi_value = match self.preferences.oi_unit.as_str() {
            "币" => d.and_then(|d| d.oi_ccy.as_ref()),
            "张" => d.and_then(|d| d.oi.as_ref()),
            _ => d.and_then(|d| d.oi_notional.as_ref()),
        };
        // "币" 是通用单位，具体显示哪个币要跟着标的走
        let oi_unit = match self.preferences.oi_unit.as_str() {
            "币" => self.inst.base(),
            other => other,
        };
        let age = d
            .and_then(|d| d.oi_ts)
            .map(|ts| (chrono::Utc::now().timestamp() - ts).max(0));
        let oi = parse(oi_value)
            .map(|v| {
                format!(
                    "{} {}{}",
                    fmt::compact(v),
                    oi_unit,
                    if age.is_some_and(|a| a > 90) {
                        " · 过期"
                    } else {
                        ""
                    }
                )
            })
            .unwrap_or_else(|| "--".into());
        let contracts = parse(d.and_then(|d| d.oi.as_ref()))
            .map(|v| fmt::price(v, 0.01))
            .unwrap_or_else(|| "--".into());
        let coins = parse(d.and_then(|d| d.oi_ccy.as_ref()))
            .map(|v| fmt::price(v, 0.0001))
            .unwrap_or_else(|| "--".into());
        let source = format!("来源：OKX 当前合约的市场持仓总量\n公开接口 /api/v5/public/open-interest\n本地服务每 30 秒采集，非个人账户持仓\n名义价值 = 张数 × 合约面值 × 最新 K 线价格（USDT 估算）\n原始持仓：{contracts} 张 / {coins} {base}\n更新时间：{}{}\n在设置中可切换 USDT、「币」或张。", d.and_then(|d| d.oi_ts).map(|ts| format!("{} · {}", fmt::time(ts, self.tz, fmt::TimeStyle::Full), fmt::tz_label(self.tz))).unwrap_or_else(|| "暂无数据".into()), age.map(|a| format!("（{a} 秒前）")).unwrap_or_default(), base = self.inst.base());

        let item = |label: &'static str, value: String| -> Element<'_, Message> {
            column![
                text(label).size(9).color(th::dim()),
                text(value).size(12).color(th::text()),
            ]
            .spacing(0)
            .into()
        };

        row![
            item("资金费率", funding),
            item("下次结算", next),
            tooltip(
                item("市场持仓 ⓘ", oi),
                container(text(source).size(11).width(370))
                    .padding(12)
                    .style(|_| container::Style {
                        background: Some(th::surface().into()),
                        text_color: Some(th::text()),
                        border: iced::Border {
                            width: 1.0,
                            color: th::border(),
                            radius: 8.0.into()
                        },
                        ..Default::default()
                    }),
                tooltip::Position::Bottom
            )
            .gap(8),
        ]
        .spacing(12)
        .align_y(iced::Alignment::Center)
        .into()
    }
    fn kind_switch(&self) -> Element<'_, Message> {
        let mut r = row![].spacing(2);
        // 现货/永续是同一个交易对的两个形态，切它不该经过搜索：
        // 看 BTC 的人经常要在两者之间来回比。
        for perp in [false, true] {
            let label = if perp { "永续" } else { "现货" };
            let available =
                perp == self.inst.is_perp() || self.counterpart_available != Some(false);
            r = r.push(tooltip(
                motion::button(text(label).size(11), Tone::Tab(perp == self.inst.is_perp()))
                    .padding([3, 9])
                    .radius(5.0)
                    .on_press_maybe(available.then_some(Message::SetKind(perp))),
                text(if available {
                    "切换同一交易对的现货 / 永续"
                } else {
                    "交易所没有对应产品，请用标的搜索选择其他品种"
                })
                .size(11),
                tooltip::Position::Bottom,
            ));
        }
        segment(r.into())
    }

    fn tf_switch(&self) -> Element<'_, Message> {
        row![
            text("周期").size(10).color(th::dim()),
            motion::button(
                row![
                    text(self.tf.label()).size(11),
                    self.icon(icon::Glyph::ChevronDown, 10.0, th::dim()),
                ]
                .spacing(10)
                .align_y(iced::Alignment::Center),
                Tone::Secondary
            )
            .padding([4, 10])
            .radius(6.0)
            .on_press(Message::OpenTimeframe),
        ]
        .spacing(8)
        .align_y(iced::Alignment::Center)
        .into()
    }

    /// 自绘图标控件。用 canvas 而不是字符，避免缺字体变成方框。
    fn icon(&self, g: icon::Glyph, size: f32, color: iced::Color) -> Element<'static, Message> {
        iced::widget::canvas(icon::Icon::new(g, size, color))
            .width(Length::Fixed(size))
            .height(Length::Fixed(size))
            .into()
    }

    /// 一次性操作按钮：中性样式。
    ///
    /// 和开关区分开：主色只代表"这个开关现在是开的"，
    /// 不然 MA / 成交量 / 回到最新 全是蓝底，用户分不清哪个是状态、哪个是动作。
    fn action_btn(
        &self,
        label: &'static str,
        enabled: bool,
        msg: Message,
    ) -> Element<'static, Message> {
        motion::button(text(label).size(11), Tone::Ghost)
            .padding([4, 8])
            .on_press_maybe(enabled.then_some(msg))
            .into()
    }

    // ---------------------------------------------------------- 底部状态栏

    pub(crate) fn statusbar(&self) -> Element<'_, Message> {
        let mut r = row![].spacing(10).align_y(iced::Alignment::Center);

        // 1. 本地服务
        r = r.push(tooltip(
            dot(
                self.status.as_ref().is_some_and(|s| s.server.ok && s.db.ok),
                "本地服务",
            ),
            text(&self.status_line).size(11),
            tooltip::Position::Top,
        ));

        if let Some(stage) = self
            .status
            .as_ref()
            .and_then(|s| s.history.get(self.inst.id()))
        {
            let (label, color) = match stage.as_str() {
                "ready" => ("历史已同步", th::up()),
                "degraded" => ("历史同步失败 · 重试中", th::warn()),
                _ => ("历史准备中", th::warn()),
            };
            r = r.push(text(label).size(10).color(color));
        }

        // 2. OKX 行情（独立判断：连上了但没数据，同样要报警）
        let okx = match &self.status {
            None => ("○", th::dim(), "OKX 行情".to_string()),
            Some(s) if s.okx.ws_connected && s.okx.last_tick_age_secs.is_none() => {
                ("◐", th::warn(), "OKX 等待行情".to_string())
            }
            Some(s) if s.okx.ws_connected => {
                let age = s.okx.last_tick_age_secs.unwrap_or(999);
                if age <= 15 {
                    ("●", th::up(), format!("OKX 行情 {age}s 前"))
                } else {
                    ("◐", th::warn(), format!("OKX 行情 已 {age}s 无数据"))
                }
            }
            Some(_) => ("○", th::down(), "OKX 行情 断开".to_string()),
        };
        r = r.push(text(okx.0).size(10).color(okx.1));
        r = r.push(text(okx.2).size(10).color(th::dim()));

        // 3. 实时推送（服务 → 本程序）
        let live_color = if self.ws_online { th::up() } else { th::down() };
        r = r.push(
            text(if self.ws_online { "●" } else { "○" })
                .size(10)
                .color(live_color),
        );
        r = r.push(text("实时推送").size(10).color(th::dim()));

        // 5. 数据（根数 + 缺口）
        let data = self
            .status
            .as_ref()
            .and_then(|s| s.instruments.iter().find(|i| i.inst == self.inst.id()));
        if let Some(d) = data.filter(|_| self.collected != Some(false)) {
            r = r.push(
                text(if d.gaps_open > 0 { "◐" } else { "●" })
                    .size(10)
                    .color(if d.gaps_open > 0 {
                        th::warn()
                    } else {
                        th::up()
                    }),
            );
            r = r.push(
                text(format!(
                    "库存 {} 根 · 缺口 {}",
                    fmt::with_thousands(d.bars as f64, 0),
                    d.gaps_open
                ))
                .size(10)
                .color(th::dim()),
            );
        }

        // 覆盖反馈：不点开数据页也能看到"手上这段数据是什么范围"
        if let (Some(first), Some(last)) = (self.bars.first(), self.bars.last()) {
            r = r.push(text("覆盖").size(10).color(th::dim()));
            r = r.push(
                text(format!(
                    "{} → {}",
                    fmt::time(first.ts, self.tz, fmt::TimeStyle::YmdHm),
                    fmt::time(last.ts, self.tz, fmt::TimeStyle::YmdHm)
                ))
                .size(10)
                .color(th::text()),
            );
            r = r.push(
                text(format!("{} 根", self.bars.len()))
                    .size(10)
                    .color(th::dim()),
            );
        }

        r = r.push(horizontal_space());

        // Python：就绪 ≠ 正在跑。两者必须分开显示，否则"有 Python"
        // 会被误读成"策略在运行"。
        let (py_glyph, py_color, py_text) = if self.script.running() {
            ("●", th::warn(), "Python 运行中")
        } else if self.jupyter.running() {
            ("●", th::up(), "Jupyter 已启动")
        } else if crate::python_path().is_some() {
            ("○", th::up(), "Python 就绪")
        } else {
            ("○", th::down(), "Python 未安装")
        };
        r = r.push(
            row![
                text(py_glyph).size(10).color(py_color),
                text(py_text).size(10).color(th::dim()),
            ]
            .spacing(4),
        );

        r = r.push(
            text(format!(
                "{} · {}",
                fmt::tz_label_at(chrono::Utc::now().timestamp(), self.tz),
                crate::fmt::time(
                    chrono::Utc::now().timestamp(),
                    self.tz,
                    crate::fmt::TimeStyle::Hm
                )
            ))
            .size(10)
            .color(th::text()),
        );

        container(r)
            .width(Fill)
            .height(Length::Fixed(th::STATUSBAR_H))
            .padding([4, 10])
            .style(|_| container::Style {
                background: Some(th::panel().into()),
                ..Default::default()
            })
            .into()
    }

    fn tick_val<F>(&self, f: F) -> Option<f64>
    where
        F: Fn(&crate::client::TickerDto) -> Option<&str>,
    {
        self.ticker
            .as_ref()
            .and_then(f)
            .and_then(|s| s.parse::<f64>().ok())
    }
}

/// 页面 → 图标。放在 ui 层，模型层不需要知道"长什么样"。
fn glyph_of(p: crate::model::Page) -> icon::Glyph {
    use crate::model::Page;
    match p {
        Page::Market => icon::Glyph::Candles,
        Page::Research => icon::Glyph::Research,
        Page::Backtest => icon::Glyph::Backtest,
        Page::Paper => icon::Glyph::Paper,
        Page::Settings => icon::Glyph::Settings,
    }
}

pub fn glyph(g: icon::Glyph, size: f32, color: iced::Color) -> Element<'static, Message> {
    iced::widget::canvas(icon::Icon::new(g, size, color))
        .width(size)
        .height(size)
        .into()
}

fn segment(content: Element<'_, Message>) -> Element<'_, Message> {
    container(content)
        .padding(2)
        .style(|_| container::Style {
            background: Some(th::surface().into()),
            border: iced::Border::default().rounded(7),
            ..Default::default()
        })
        .into()
}

/// 顶栏里的竖向分隔：比横线更省空间，也比留白更能表达"这之后换了话题"。
fn vertical_rule() -> Element<'static, Message> {
    container(iced::widget::Space::new(1, 16))
        .width(Length::Fixed(1.0))
        .height(Length::Fixed(18.0))
        .style(|_| container::Style {
            background: Some(th::border().into()),
            ..Default::default()
        })
        .into()
}

fn dot(ok: bool, label: &'static str) -> Element<'static, Message> {
    row![
        text(if ok { "●" } else { "○" })
            .size(10)
            .color(if ok { th::up() } else { th::down() }),
        text(label).size(10).color(th::dim()),
    ]
    .spacing(4)
    .into()
}

fn countdown(secs: i64) -> String {
    if secs <= 0 {
        return "结算中".to_string();
    }
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    if h > 0 {
        format!("{h}h{m:02}m 后")
    } else {
        format!("{m}m 后")
    }
}

/// 供 main.rs 使用：把 `StatusDto` 里当前品种的覆盖信息取出来
pub fn current_coverage<'a>(
    s: &'a StatusDto,
    inst: &str,
) -> Option<&'a crate::client::InstCoverageDto> {
    s.instruments.iter().find(|i| i.inst == inst)
}
