//! 应用标题栏：统一配色、原生拖动和窗口控制。

use crate::motion::{self, Tone};
use crate::{
    icon::{Glyph, Icon},
    theme as th, Message,
};
use iced::widget::{canvas, container, horizontal_space, image, mouse_area, row, text, tooltip};
use iced::{Alignment, Element, Fill};

const LOGO: &[u8] = include_bytes!("../../../assets/brand/btcquant.png");

pub fn window_icon() -> iced::window::Icon {
    iced::window::icon::from_file_data(LOGO, None).expect("embedded BTCQuant PNG")
}

pub(crate) fn logo(size: f32) -> Element<'static, Message> {
    // Share one texture between the title bar and About.
    static HANDLE: std::sync::OnceLock<image::Handle> = std::sync::OnceLock::new();
    let handle = HANDLE.get_or_init(|| image::Handle::from_bytes(LOGO));
    image(handle.clone()).width(size).height(size).into()
}

fn logo_button(nav_collapsed: bool) -> Element<'static, Message> {
    let button = motion::button(
        container(logo(24.0)).center_x(Fill).center_y(Fill),
        Tone::Ghost,
    )
    .width(th::NAV_W_COLLAPSED)
    .height(th::TITLEBAR_H)
    .padding(0)
    .radius(0.0)
    .on_press(Message::ToggleNav);
    let label = if nav_collapsed {
        "展开侧栏"
    } else {
        "收起侧栏"
    };
    tooltip(button, text(label).size(10), tooltip::Position::Bottom).into()
}

/// 无系统标题栏时保留 Windows 原生边缘缩放。
pub fn initialize() -> iced::Task<Message> {
    #[cfg(windows)]
    {
        iced::window::get_oldest()
            .and_then(|id| iced::window::run_with_handle(id, install_resize_border))
            .discard()
    }
    #[cfg(not(windows))]
    iced::Task::none()
}

#[cfg(windows)]
fn install_resize_border(handle: iced::window::raw_window_handle::WindowHandle<'_>) {
    use iced::window::raw_window_handle::RawWindowHandle;
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    if let RawWindowHandle::Win32(handle) = handle.as_raw() {
        // 回调不持有 Rust 对象；随 HWND 销毁时移除。
        unsafe {
            SetWindowSubclass(handle.hwnd.get() as _, Some(resize_border), 1, 0);
        }
    }
}

#[cfg(windows)]
unsafe extern "system" fn resize_border(
    hwnd: windows_sys::Win32::Foundation::HWND,
    message: u32,
    wparam: usize,
    lparam: isize,
    id: usize,
    _: usize,
) -> isize {
    use windows_sys::Win32::{
        Foundation::RECT,
        UI::{
            HiDpi::GetDpiForWindow,
            Shell::{DefSubclassProc, RemoveWindowSubclass},
            WindowsAndMessaging::{
                GetWindowRect, IsZoomed, HTBOTTOM, HTBOTTOMLEFT, HTBOTTOMRIGHT, HTLEFT, HTRIGHT,
                HTTOP, HTTOPLEFT, HTTOPRIGHT, WM_NCDESTROY, WM_NCHITTEST,
            },
        },
    };
    if message == WM_NCHITTEST && IsZoomed(hwnd) == 0 {
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) != 0 {
            // LPARAM 坐标有符号，兼容位于主屏左侧/上方的显示器。
            let x = (lparam as u16 as i16) as i32;
            let y = ((lparam >> 16) as u16 as i16) as i32;
            let edge = (6 * GetDpiForWindow(hwnd).max(96) / 96) as i32;
            let left = x >= rect.left && x < rect.left + edge;
            let right = x < rect.right && x >= rect.right - edge;
            let top = y >= rect.top && y < rect.top + edge;
            let bottom = y < rect.bottom && y >= rect.bottom - edge;
            let hit = match (left, right, top, bottom) {
                (true, _, true, _) => Some(HTTOPLEFT),
                (_, true, true, _) => Some(HTTOPRIGHT),
                (true, _, _, true) => Some(HTBOTTOMLEFT),
                (_, true, _, true) => Some(HTBOTTOMRIGHT),
                (true, _, _, _) => Some(HTLEFT),
                (_, true, _, _) => Some(HTRIGHT),
                (_, _, true, _) => Some(HTTOP),
                (_, _, _, true) => Some(HTBOTTOM),
                _ => None,
            };
            if let Some(hit) = hit {
                return hit as isize;
            }
        }
    }
    if message == WM_NCDESTROY {
        RemoveWindowSubclass(hwnd, Some(resize_border), id);
    }
    DefSubclassProc(hwnd, message, wparam, lparam)
}

#[derive(Debug, Clone, Copy)]
pub enum Action {
    Drag,
    Minimize,
    Maximize,
    Close,
}

fn icon(glyph: Glyph, color: iced::Color) -> Element<'static, Message> {
    canvas(Icon::new(glyph, 15.0, color))
        .width(15)
        .height(15)
        .into()
}

fn control(glyph: Glyph, action: Action, label: &'static str) -> Element<'static, Message> {
    let button = motion::button(
        container(icon(glyph, th::text()))
            .center_x(Fill)
            .center_y(Fill),
        if matches!(action, Action::Close) {
            Tone::Close
        } else {
            Tone::Ghost
        },
    )
    .width(44)
    .height(th::TITLEBAR_H)
    .padding(0)
    .radius(0.0)
    .on_press(Message::Window(action));
    tooltip(button, text(label).size(10), tooltip::Position::Bottom).into()
}

pub fn view<'a>(
    maximized: bool,
    nav_collapsed: bool,
    heading: Option<Element<'a, Message>>,
) -> Element<'a, Message> {
    let drag = mouse_area(
        container(heading.unwrap_or_else(|| horizontal_space().into()))
            .padding([0, 10])
            .width(Fill)
            .height(th::TITLEBAR_H)
            .align_y(Alignment::Center),
    )
    .on_press(Message::Window(Action::Drag));
    container(
        row![
            logo_button(nav_collapsed),
            drag,
            control(Glyph::Minimize, Action::Minimize, "最小化"),
            control(
                if maximized {
                    Glyph::Restore
                } else {
                    Glyph::Maximize
                },
                Action::Maximize,
                if maximized { "还原" } else { "最大化" }
            ),
            control(Glyph::Close, Action::Close, "关闭"),
        ]
        .align_y(Alignment::Center),
    )
    .width(Fill)
    .height(th::TITLEBAR_H)
    .style(|_| container::Style {
        background: Some(th::panel().into()),
        ..Default::default()
    })
    .into()
}
