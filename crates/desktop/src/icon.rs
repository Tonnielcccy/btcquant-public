//! 自绘图标。
//!
//! 为什么不用字符图标：`▤ ✎ ⚙ ⛶` 这类符号依赖字体里有没有对应字形，
//! 缺字体时直接变成"带叉的方框"，而且不同机器的字重、基线都不一样。
//! 这里用 canvas 画线条，代价是几十行代码，换来的是任何环境下都一样。
//!
//! 所有图标在 24×24 的方格内构图，再按需要缩放到 16/18/20px。

use iced::widget::canvas::{Frame, Geometry, Path, Program, Stroke};
use iced::{Color, Point, Rectangle, Size};

/// 图标形状。新增图标只需加一个变体 + 一段绘制。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Glyph {
    /// 行情：坐标轴与蜡烛
    Candles,
    /// 研究：Notebook
    Research,
    /// 回测：回放
    Backtest,
    /// 模拟：实验烧瓶
    Paper,
    /// 数据中心：数据库圆柱
    Data,
    /// 设置：调节滑杆
    Settings,
    /// 折叠/展开导航：三条横线
    Menu,
    ChevronDown,
    ChevronUp,
    Calendar,
    ChevronLeft,
    ChevronRight,
    Minimize,
    Maximize,
    Restore,
    Close,
    NewFile,
    Import,
    Folder,
    Refresh,
    Delete,
    Log,
    Play,
    Stop,
    Undo,
}

pub struct Icon {
    pub glyph: Glyph,
    pub size: f32,
    pub color: Color,
}

impl Icon {
    pub fn new(glyph: Glyph, size: f32, color: Color) -> Self {
        Self { glyph, size, color }
    }
}

impl<M> Program<M> for Icon {
    type State = ();

    fn draw(
        &self,
        _state: &(),
        renderer: &iced::Renderer,
        _theme: &iced::Theme,
        bounds: Rectangle,
        _cursor: iced::mouse::Cursor,
    ) -> Vec<Geometry> {
        let mut frame = Frame::new(renderer, bounds.size());
        // 统一按 24 的内框作图，留 2px 给线宽，再缩放到实际尺寸。
        let s = bounds.width.min(bounds.height) / 24.0;
        let p = |x: f32, y: f32| Point::new(x * s, y * s);
        let stroke = Stroke::default().with_width(1.7 * s).with_color(self.color);
        let thin = Stroke::default().with_width(1.3 * s).with_color(self.color);

        match self.glyph {
            Glyph::Calendar => {
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(4., 5.));
                        b.line_to(p(20., 5.));
                        b.line_to(p(20., 21.));
                        b.line_to(p(4., 21.));
                        b.close();
                        b.move_to(p(4., 10.));
                        b.line_to(p(20., 10.));
                        for x in [8., 16.] {
                            b.move_to(p(x, 3.));
                            b.line_to(p(x, 7.));
                        }
                    }),
                    stroke,
                );
                frame.stroke(&Path::line(p(8., 15.), p(11., 15.)), stroke);
            }
            Glyph::ChevronLeft | Glyph::ChevronRight => {
                let (a, b) = if self.glyph == Glyph::ChevronLeft {
                    (15., 8.)
                } else {
                    (9., 16.)
                };
                frame.stroke(
                    &Path::new(|line| {
                        line.move_to(p(a, 5.));
                        line.line_to(p(b, 12.));
                        line.line_to(p(a, 19.));
                    }),
                    stroke,
                );
            }
            Glyph::ChevronUp => {
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(5.0, 15.0));
                        b.line_to(p(12.0, 8.0));
                        b.line_to(p(19.0, 15.0));
                    }),
                    stroke,
                );
            }
            Glyph::Refresh => {
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(20.0, 10.0));
                        b.bezier_curve_to(p(18.0, 2.0), p(5.0, 2.0), p(4.0, 12.0));
                        b.bezier_curve_to(p(3.0, 21.0), p(17.0, 23.0), p(20.0, 15.0));
                    }),
                    stroke,
                );
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(16.0, 10.0));
                        b.line_to(p(21.0, 10.0));
                        b.line_to(p(21.0, 5.0));
                    }),
                    stroke,
                );
            }
            Glyph::Delete => {
                frame.stroke(&Path::line(p(4.0, 7.0), p(20.0, 7.0)), stroke);
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(9.0, 7.0));
                        b.line_to(p(9.0, 4.0));
                        b.line_to(p(15.0, 4.0));
                        b.line_to(p(15.0, 7.0));
                    }),
                    thin,
                );
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(6.0, 7.0));
                        b.line_to(p(7.0, 20.0));
                        b.line_to(p(17.0, 20.0));
                        b.line_to(p(18.0, 7.0));
                    }),
                    stroke,
                );
                for x in [10.0, 14.0] {
                    frame.stroke(&Path::line(p(x, 11.0), p(x, 17.0)), thin);
                }
            }
            Glyph::Log => {
                frame.stroke(
                    &Path::rectangle(p(5.0, 3.0), Size::new(14.0 * s, 18.0 * s)),
                    stroke,
                );
                for y in [8.0, 12.0, 16.0] {
                    frame.stroke(&Path::line(p(9.0, y), p(15.0, y)), thin);
                }
            }
            Glyph::Play => frame.stroke(
                &Path::new(|b| {
                    b.move_to(p(8.0, 5.0));
                    b.line_to(p(19.0, 12.0));
                    b.line_to(p(8.0, 19.0));
                    b.close();
                }),
                stroke,
            ),
            Glyph::Stop => frame.stroke(
                &Path::rectangle(p(6.0, 6.0), Size::new(12.0 * s, 12.0 * s)),
                stroke,
            ),
            Glyph::Undo => {
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(4.0, 10.0));
                        b.line_to(p(14.0, 10.0));
                        b.bezier_curve_to(p(23.0, 10.0), p(23.0, 21.0), p(13.0, 21.0));
                    }),
                    stroke,
                );
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(9.0, 5.0));
                        b.line_to(p(4.0, 10.0));
                        b.line_to(p(9.0, 15.0));
                    }),
                    stroke,
                );
            }
            Glyph::ChevronDown => {
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(5.0, 9.0));
                        b.line_to(p(12.0, 16.0));
                        b.line_to(p(19.0, 9.0));
                    }),
                    stroke,
                );
            }
            Glyph::Folder => {
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(3.0, 7.0));
                        b.line_to(p(3.0, 5.0));
                        b.line_to(p(9.0, 5.0));
                        b.line_to(p(11.0, 8.0));
                        b.line_to(p(21.0, 8.0));
                        b.line_to(p(21.0, 19.0));
                        b.line_to(p(3.0, 19.0));
                        b.close();
                    }),
                    stroke,
                );
                frame.stroke(&Path::line(p(3.0, 9.0), p(20.0, 9.0)), thin);
            }
            Glyph::NewFile => {
                frame.stroke(&Path::line(p(12.0, 5.0), p(12.0, 19.0)), stroke);
                frame.stroke(&Path::line(p(5.0, 12.0), p(19.0, 12.0)), stroke);
            }
            Glyph::Import => {
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(14.0, 4.0));
                        b.line_to(p(20.0, 4.0));
                        b.line_to(p(20.0, 20.0));
                        b.line_to(p(6.0, 20.0));
                        b.line_to(p(6.0, 16.0));
                    }),
                    stroke,
                );
                frame.stroke(&Path::line(p(3.0, 10.0), p(14.0, 10.0)), stroke);
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(10.0, 6.0));
                        b.line_to(p(14.0, 10.0));
                        b.line_to(p(10.0, 14.0));
                    }),
                    stroke,
                );
            }
            // 行情：坐标框内的两根蜡烛，缩小后仍保留清晰轮廓。
            Glyph::Candles => {
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(3.0, 4.0));
                        b.line_to(p(3.0, 21.0));
                        b.line_to(p(21.0, 21.0));
                    }),
                    stroke,
                );
                for (x, top, y, bottom) in [(10.0, 4.0, 7.0, 18.0), (18.0, 2.0, 5.0, 14.0)] {
                    frame.stroke(&Path::line(p(x, top), p(x, y)), stroke);
                    frame.stroke(
                        &Path::rectangle(p(x - 2.0, y), Size::new(4.0 * s, 5.0 * s)),
                        stroke,
                    );
                    frame.stroke(&Path::line(p(x, y + 5.0), p(x, bottom)), stroke);
                }
            }
            // 研究：带装订线的 Notebook。
            Glyph::Research => {
                frame.stroke(
                    &Path::rectangle(p(5.0, 3.0), Size::new(14.0 * s, 18.0 * s)),
                    stroke,
                );
                frame.stroke(&Path::line(p(9.0, 3.0), p(9.0, 21.0)), stroke);
                for y in [8.0, 12.0] {
                    frame.stroke(&Path::line(p(12.0, y), p(16.0, y)), stroke);
                }
                for y in [7.0, 12.0, 17.0] {
                    frame.stroke(&Path::line(p(3.0, y), p(6.5, y)), stroke);
                }
            }
            // 回测：回放环与播放标记。
            Glyph::Backtest => {
                frame.stroke(&Path::circle(p(12.0, 12.0), 8.0 * s), stroke);
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(3.0, 3.0));
                        b.line_to(p(3.0, 9.0));
                        b.line_to(p(9.0, 9.0));
                    }),
                    stroke,
                );
                frame.fill(
                    &Path::new(|b| {
                        b.move_to(p(10.0, 8.5));
                        b.line_to(p(15.5, 12.0));
                        b.line_to(p(10.0, 15.5));
                        b.close();
                    }),
                    self.color,
                );
            }
            // 模拟：实验烧瓶。
            Glyph::Paper => {
                frame.stroke(&Path::line(p(8.0, 3.0), p(16.0, 3.0)), stroke);
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(9.0, 3.0));
                        b.line_to(p(9.0, 9.0));
                        b.line_to(p(4.0, 19.0));
                        b.line_to(p(5.0, 21.0));
                        b.line_to(p(19.0, 21.0));
                        b.line_to(p(20.0, 19.0));
                        b.line_to(p(15.0, 9.0));
                        b.line_to(p(15.0, 3.0));
                    }),
                    stroke,
                );
                frame.stroke(&Path::line(p(7.0, 15.0), p(17.0, 15.0)), stroke);
            }
            // 数据库圆柱
            Glyph::Data => {
                let cylinder = Path::new(|b| {
                    b.move_to(p(4.0, 6.0));
                    b.bezier_curve_to(p(4.0, 2.0), p(20.0, 2.0), p(20.0, 6.0));
                    b.line_to(p(20.0, 18.0));
                    b.bezier_curve_to(p(20.0, 22.0), p(4.0, 22.0), p(4.0, 18.0));
                    b.close();
                    for y in [6.0, 12.0] {
                        b.move_to(p(4.0, y));
                        b.bezier_curve_to(p(4.0, y + 4.0), p(20.0, y + 4.0), p(20.0, y));
                    }
                });
                frame.stroke(&cylinder, stroke);
            }
            // 设置：三条调节滑杆。
            Glyph::Settings => {
                for (y, x) in [(6.0, 8.0), (12.0, 16.0), (18.0, 10.0)] {
                    frame.stroke(&Path::line(p(3.0, y), p(x - 2.5, y)), stroke);
                    frame.stroke(&Path::line(p(x + 2.5, y), p(21.0, y)), stroke);
                    frame.stroke(&Path::circle(p(x, y), 2.5 * s), stroke);
                }
            }
            // 三条横线
            Glyph::Menu => {
                for y in [7.0, 12.0, 17.0] {
                    let line = Path::line(p(5.0, y), p(19.0, y));
                    frame.stroke(&line, stroke);
                }
            }
            Glyph::Minimize => frame.stroke(&Path::line(p(5.0, 13.0), p(19.0, 13.0)), thin),
            Glyph::Maximize => frame.stroke(
                &Path::rectangle(p(5.0, 5.0), Size::new(14.0 * s, 14.0 * s)),
                thin,
            ),
            Glyph::Restore => {
                frame.stroke(
                    &Path::rectangle(p(5.0, 9.0), Size::new(10.0 * s, 10.0 * s)),
                    thin,
                );
                frame.stroke(
                    &Path::new(|b| {
                        b.move_to(p(9.0, 7.0));
                        b.line_to(p(9.0, 5.0));
                        b.line_to(p(19.0, 5.0));
                        b.line_to(p(19.0, 15.0));
                        b.line_to(p(17.0, 15.0));
                    }),
                    thin,
                );
            }
            Glyph::Close => {
                frame.stroke(&Path::line(p(6.0, 6.0), p(18.0, 18.0)), thin);
                frame.stroke(&Path::line(p(18.0, 6.0), p(6.0, 18.0)), thin);
            }
        }

        vec![frame.into_geometry()]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_glyph_has_a_distinct_identity() {
        // 只是防止有人加变体时忘了 match（Rust 会报未覆盖，这里再钉一次意图）
        let all = [
            Glyph::Candles,
            Glyph::Research,
            Glyph::Backtest,
            Glyph::Paper,
            Glyph::Data,
            Glyph::Calendar,
            Glyph::ChevronLeft,
            Glyph::ChevronRight,
            Glyph::Settings,
            Glyph::Menu,
            Glyph::Minimize,
            Glyph::Maximize,
            Glyph::Restore,
            Glyph::Close,
            Glyph::NewFile,
            Glyph::Import,
            Glyph::Folder,
        ];
        assert_eq!(all.len(), 17);
        for (index, glyph) in all.iter().enumerate() {
            assert!(!all[..index].contains(glyph));
        }
    }
}
