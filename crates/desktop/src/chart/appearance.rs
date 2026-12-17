//! 图表外观偏好；与指标参数、交易策略配置分开保存。
use iced::Color;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandleColors {
    #[default]
    GreenUp,
    RedUp,
}

impl CandleColors {
    pub const ALL: [Self; 2] = [Self::GreenUp, Self::RedUp];

    pub fn color(self, rising: bool) -> Color {
        if rising == (self == Self::GreenUp) {
            crate::theme::up()
        } else {
            crate::theme::down()
        }
    }
}

impl std::fmt::Display for CandleColors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::GreenUp => "绿涨红跌",
            Self::RedUp => "红涨绿跌",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    pub candle_colors: CandleColors,
    pub show_grid: bool,
    pub show_last_price: bool,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            candle_colors: CandleColors::default(),
            show_grid: true,
            show_last_price: true,
        }
    }
}
