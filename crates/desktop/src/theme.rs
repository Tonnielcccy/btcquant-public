//! 界面配色与尺寸；原生控件和 Canvas 共用当前主题。

use iced::Color;
use std::sync::atomic::{AtomicBool, Ordering};

static LIGHT: AtomicBool = AtomicBool::new(false);

pub fn set_light(light: bool) {
    LIGHT.store(light, Ordering::Relaxed);
}

pub fn is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

const fn rgb(r: u8, g: u8, b: u8) -> Color {
    Color::from_rgb(r as f32 / 255.0, g as f32 / 255.0, b as f32 / 255.0)
}

macro_rules! colors {
    ($($name:ident: $dark:expr, $light:expr;)*) => {
        $(pub fn $name() -> Color { if is_light() { $light } else { $dark } })*
    };
}

colors! {
    bg: rgb(16, 19, 26), rgb(221, 226, 234);
    panel: rgb(21, 25, 34), rgb(234, 237, 242);
    surface: rgb(28, 33, 44), rgb(213, 220, 230);
    hover: rgb(37, 44, 58), rgb(201, 211, 226);
    border: rgb(42, 49, 64), rgb(183, 194, 210);
    grid: rgb(29, 35, 46), rgb(204, 213, 225);
    dim: rgb(139, 151, 172), rgb(95, 110, 132);
    text: rgb(222, 229, 240), rgb(30, 42, 61);
    accent: rgb(133, 164, 255), rgb(54, 88, 184);
    primary: rgb(75, 109, 218), rgb(64, 99, 204);
    selected: rgb(31, 42, 67), rgb(202, 216, 243);
    list_selected: rgb(30, 35, 43), rgb(220, 225, 231);
    editor_bg: rgb(30, 30, 30), rgb(250, 250, 250);
    editor_panel: rgb(37, 37, 38), rgb(240, 240, 240);
    editor_line: rgb(40, 40, 42), rgb(235, 237, 239);
    editor_guide: rgb(61, 61, 64), rgb(209, 213, 218);
    up: rgb(48, 181, 160), rgb(16, 130, 109);
    down: rgb(238, 110, 123), rgb(202, 61, 81);
    warn: rgb(242, 177, 61), rgb(157, 104, 12);
}

/// 导航栏展开宽度
pub const NAV_W: f32 = 160.0;
/// 导航栏折叠宽度
pub const NAV_W_COLLAPSED: f32 = 56.0;
/// 与应用主题统一的可拖动标题栏。
pub const TITLEBAR_H: f32 = 36.0;
/// 行情信息已合并到窗口标题栏，这里仅保留一行图表工具。
pub const TOPBAR_H: f32 = 36.0;
/// 底部状态栏高度
pub const STATUSBAR_H: f32 = 26.0;
/// 价格轴宽度
pub const AXIS_W: f32 = 72.0;
/// 时间轴高度
pub const AXIS_H: f32 = 24.0;

pub fn alpha(color: Color, opacity: f32) -> Color {
    Color {
        a: color.a * opacity,
        ..color
    }
}

pub fn mix(a: Color, b: Color, t: f32) -> Color {
    Color {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
}

pub fn theme() -> iced::Theme {
    static DARK: std::sync::OnceLock<iced::Theme> = std::sync::OnceLock::new();
    static LIGHT: std::sync::OnceLock<iced::Theme> = std::sync::OnceLock::new();
    let theme = if is_light() { &LIGHT } else { &DARK };
    theme
        .get_or_init(|| {
            iced::Theme::custom(
                if is_light() {
                    "BTCQuant Light"
                } else {
                    "BTCQuant Dark"
                }
                .into(),
                iced::theme::Palette {
                    background: bg(),
                    text: text(),
                    primary: primary(),
                    success: up(),
                    danger: down(),
                },
            )
        })
        .clone()
}

pub fn pick_list_style(
    _: &iced::Theme,
    status: iced::widget::pick_list::Status,
) -> iced::widget::pick_list::Style {
    iced::widget::pick_list::Style {
        text_color: text(),
        placeholder_color: dim(),
        handle_color: dim(),
        background: surface().into(),
        border: iced::Border {
            color: if matches!(status, iced::widget::pick_list::Status::Active) {
                border()
            } else {
                accent()
            },
            width: 1.0,
            radius: 6.0.into(),
        },
    }
}

pub fn menu_style(_: &iced::Theme) -> iced::widget::overlay::menu::Style {
    iced::widget::overlay::menu::Style {
        text_color: text(),
        background: surface().into(),
        selected_text_color: accent(),
        selected_background: selected().into(),
        border: iced::Border {
            color: border(),
            width: 1.0,
            radius: 6.0.into(),
        },
    }
}

pub fn scrollable_style(
    _: &iced::Theme,
    status: iced::widget::scrollable::Status,
) -> iced::widget::scrollable::Style {
    use iced::widget::scrollable::{Rail, Scroller, Status, Style};
    let opacity = match status {
        Status::Dragged { .. } => 0.8,
        Status::Hovered {
            is_vertical_scrollbar_hovered: true,
            ..
        }
        | Status::Hovered {
            is_horizontal_scrollbar_hovered: true,
            ..
        } => 0.55,
        _ => 0.3,
    };
    let rail = Rail {
        background: None,
        border: iced::Border::default(),
        scroller: Scroller {
            color: alpha(dim(), opacity),
            border: iced::Border {
                radius: 2.0.into(),
                ..Default::default()
            },
        },
    };
    Style {
        container: iced::widget::container::Style::default(),
        vertical_rail: rail,
        horizontal_rail: rail,
        gap: None,
    }
}
