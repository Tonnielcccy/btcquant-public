//! 图层接口。
//!
//! 为什么值得单独定义一个 trait，而不是把所有绘制写在 `draw()` 里：
//!
//! 行情图上要出现的东西会越来越多——基础 K 线、成交量、均线、
//! 研究信号（Python 算出来的箭头）、回测成交记录、持仓线、止盈止损位。
//! 如果它们全都塞在一个函数里，加一个就得改一遍别人的代码；
//! 拆成图层之后，每个图层只读自己需要的数据，互不影响。
//!
//! 原则是：**先定接口，再堆视觉**。

use iced::widget::canvas::{Frame, Text};
use iced::{Color, Point, Rectangle};

use super::view::{Geometry, PriceScale};
use crate::model::Bar;

/// 图层绘制时能拿到的全部上下文。
///
/// 刻意只给"映射函数 + 可见数据"，不给整个 App——
/// 图层不应该知道 HTTP、不知道选中的页面，它只负责把数据画到画布上。
pub struct Ctx<'a> {
    pub appearance: super::Appearance,
    pub frame: &'a mut Frame,
    pub geom: Geometry,
    pub scale: PriceScale,
    /// 可视区间的下标 `[start, end)`
    pub range: (usize, usize),
    pub bars: &'a [Bar],
    /// 每根 K 线占据的横向像素
    pub slot: f32,
    pub origin: f64,
    pub tf: &'a str,
    pub inst: &'a str,
    pub tz: i32,
    pub tick: f64,
    /// 光标在画布内的位置（不在画布上时为 None）
    pub cursor: Option<Point>,
    /// 成交量纵向归一化的上界
    pub max_vol: f64,
}

impl Ctx<'_> {
    /// 下标（可以是小数）→ 屏幕 x（该根 K 线的中心）
    /// K 线实际占用的右边界（右侧留白从这条线开始）。
    ///
    /// 网格线只画到这里：留白区必须是干净的背景，
    /// 不能让人误以为那里还有一截图。
    pub fn content_right(&self) -> f32 {
        let (_, end) = self.range;
        if end == 0 {
            return self.geom.plot.x;
        }
        (self.x_of(end as f32 - 1.0) + self.slot * 0.5).min(self.geom.plot.x + self.geom.plot.width)
    }

    pub fn x_of(&self, idx: f32) -> f32 {
        self.geom.plot.x + (idx - self.origin as f32 + 0.5) * self.slot
    }

    pub fn y_of(&self, price: f64) -> f32 {
        self.scale.y(price)
    }

    /// 光标所在的下标（越界会被夹到范围内）
    pub fn idx_at(&self, x: f32) -> Option<usize> {
        let (_, end) = self.range;
        if self.slot <= 0.0 {
            return None;
        }
        let raw = (self.origin + f64::from((x - self.geom.plot.x) / self.slot)).floor();
        if raw < 0.0 {
            return None;
        }
        let idx = raw as usize;
        // 同时要求落在数据长度内：区间和 bars 长度不一定同步
        (idx < end && idx < self.bars.len()).then_some(idx)
    }

    /// 当前可见区间内的价格极值。
    pub fn extremes(&self) -> (f64, f64) {
        let (start, end) = self.range;
        let stop = end.min(self.bars.len());
        let slice = self.bars.get(start.min(stop)..stop).unwrap_or(&[]);
        let mut hi = f64::MIN;
        let mut lo = f64::MAX;
        for b in slice {
            hi = hi.max(b.high);
            lo = lo.min(b.low);
        }
        if hi <= lo {
            (lo + 1.0, lo)
        } else {
            (hi, lo)
        }
    }
}

/// 一个图层。
pub trait Layer {
    /// 用于调试/日志的名字。图层多了以后，"哪个图层画错了"只能靠它。
    #[allow(dead_code)]
    fn name(&self) -> &'static str;
    fn draw(&self, ctx: &mut Ctx);
}

// ---------------------------------------------------------------- 小工具

/// 虚线。iced 的 Stroke 不支持 dash，手工切段。
pub fn dashed(frame: &mut Frame, a: Point, b: Point, color: Color) {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = (dx * dx + dy * dy).sqrt();
    if len <= 0.0 {
        return;
    }
    let (ux, uy) = (dx / len, dy / len);
    let (dash, gap) = (5.0f32, 4.0f32);
    let mut t = 0.0f32;
    while t < len {
        let t2 = (t + dash).min(len);
        frame.stroke(
            &iced::widget::canvas::Path::line(
                Point::new(a.x + ux * t, a.y + uy * t),
                Point::new(a.x + ux * t2, a.y + uy * t2),
            ),
            iced::widget::canvas::Stroke::default()
                .with_width(1.0)
                .with_color(color),
        );
        t += dash + gap;
    }
}

/// 带背景的小标签（价格轴上的最新价、十字光标读数都用它）。
pub fn tag(
    frame: &mut Frame,
    pos: Point,
    size: iced::Size,
    bg: Color,
    fg: Color,
    text: &str,
    text_size: f32,
) {
    frame.fill_rectangle(pos, size, bg);
    frame.fill_text(Text {
        content: text.to_string(),
        position: Point::new(pos.x + 5.0, pos.y + (size.height - text_size) / 2.0 - 1.0),
        color: fg,
        size: text_size.into(),
        ..Default::default()
    });
}

/// 水平居中的文字宽度估算（等宽数字，够用）。
pub fn approx_width(s: &str, size: f32) -> f32 {
    s.chars().count() as f32 * size * 0.58
}

/// 水平线。
pub fn hline(frame: &mut Frame, rect: Rectangle, y: f32, color: Color) {
    frame.stroke(
        &iced::widget::canvas::Path::line(
            Point::new(rect.x, y),
            Point::new(rect.x + rect.width, y),
        ),
        iced::widget::canvas::Stroke::default()
            .with_width(1.0)
            .with_color(color),
    );
}

/// 垂直线。
pub fn vline(frame: &mut Frame, x: f32, y0: f32, y1: f32, color: Color) {
    frame.stroke(
        &iced::widget::canvas::Path::line(Point::new(x, y0), Point::new(x, y1)),
        iced::widget::canvas::Stroke::default()
            .with_width(1.0)
            .with_color(color),
    );
}
