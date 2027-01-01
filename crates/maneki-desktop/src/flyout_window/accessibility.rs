//! 为 Direct2D 命中区提供系统原生的按钮名称、焦点和 Invoke。
//! 按钮不绘图，命中穿透到父窗口，按键继续走同一套导航逻辑。

use maneki_render::widgets::{HitTarget, UiRenderOutput};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetFocus, SetFocus};
use windows::Win32::UI::Shell::{DefSubclassProc, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, SendMessageW, BN_CLICKED, BN_SETFOCUS, BS_NOTIFY, BS_OWNERDRAW,
    HTTRANSPARENT, WINDOW_STYLE, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_NCHITTEST, WS_CHILD,
    WS_EX_NOACTIVATE, WS_EX_TRANSPARENT, WS_VISIBLE,
};

use super::SurfaceEvent;

pub(super) fn notification(wparam: WPARAM, lparam: LPARAM) -> Option<SurfaceEvent> {
    let code = ((wparam.0 >> 16) & 0xffff) as u32;
    (lparam.0 != 0 && matches!(code, BN_CLICKED | BN_SETFOCUS)).then_some(
        SurfaceEvent::NativeControl {
            hwnd: lparam.0,
            invoke: code == BN_CLICKED,
        },
    )
}

#[derive(Default)]
pub(crate) struct Buttons {
    children: Vec<(HWND, usize)>,
    dpi: u32,
}

impl Buttons {
    pub(crate) fn resolve<'a>(
        &self,
        raw: isize,
        output: &'a UiRenderOutput,
    ) -> Option<&'a HitTarget> {
        // 只接受当前窗口、当前一帧已登记的子控件，忽略销毁后的排队消息。
        let (_, index) = self
            .children
            .iter()
            .find(|(hwnd, _)| hwnd.0 as isize == raw)?;
        output.hits.get(*index)
    }

    pub(super) fn sync(
        &mut self,
        parent: HWND,
        dpi: u32,
        previous: &UiRenderOutput,
        output: &UiRenderOutput,
        focused: Option<&str>,
    ) {
        let current = unsafe { GetFocus() };
        let owns_focus =
            current == parent || self.children.iter().any(|(hwnd, _)| *hwnd == current);
        if self.dpi != dpi || previous.hits != output.hits {
            if owns_focus && current != parent {
                let _ = unsafe { SetFocus(Some(parent)) };
            }
            self.clear();
            self.dpi = dpi;
            let px = |d: f32| (d * dpi as f32 / 96.).round() as i32;
            for (index, hit) in output.hits.iter().enumerate() {
                if !hit.focusable
                    || hit.accessible_name.is_empty()
                    || hit.rect.width <= 0.
                    || hit.rect.height <= 0.
                {
                    continue;
                }
                // EDIT 始终由原生输入框独立管理，这里只读命中区的名称。
                let r = hit.rect;
                unsafe {
                    let Ok(hwnd) = CreateWindowExW(
                        WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
                        w!("BUTTON"),
                        &HSTRING::from(hit.accessible_name.as_str()),
                        WS_CHILD | WS_VISIBLE | WINDOW_STYLE((BS_OWNERDRAW | BS_NOTIFY) as u32),
                        px(r.x),
                        px(r.y),
                        px(r.width),
                        px(r.height),
                        Some(parent),
                        None,
                        None,
                        None,
                    ) else {
                        continue;
                    };
                    if SetWindowSubclass(hwnd, Some(button_proc), 1, parent.0 as usize).as_bool() {
                        self.children.push((hwnd, index));
                    } else {
                        let _ = DestroyWindow(hwnd);
                    }
                }
            }
        }
        // 悬浮气泡、非活动面板和正在输入的 EDIT 都不能被抢走焦点。
        if owns_focus {
            if let Some((hwnd, _)) = self
                .children
                .iter()
                .find(|(_, i)| Some(output.hits[*i].id.as_str()) == focused)
            {
                if unsafe { GetFocus() } != *hwnd {
                    let _ = unsafe { SetFocus(Some(*hwnd)) };
                }
            }
        }
    }

    pub(super) fn clear(&mut self) {
        for (hwnd, _) in self.children.drain(..) {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
    }
}

unsafe extern "system" fn button_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    _: usize,
    parent: usize,
) -> LRESULT {
    match msg {
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_ERASEBKGND => LRESULT(1),
        WM_KEYDOWN | WM_KEYUP => SendMessageW(HWND(parent as *mut _), msg, Some(wp), Some(lp)),
        _ => DefSubclassProc(hwnd, msg, wp, lp),
    }
}

pub(super) fn enable_edit_navigation(hwnd: HWND) {
    if !hwnd.is_invalid() {
        let _ = unsafe { SetWindowSubclass(hwnd, Some(edit_proc), 1, 0) };
    }
}

unsafe extern "system" fn edit_proc(
    hwnd: HWND,
    msg: u32,
    wp: WPARAM,
    lp: LPARAM,
    id: usize,
    composing: usize,
) -> LRESULT {
    use windows::Win32::UI::Input::KeyboardAndMouse::{VK_ESCAPE, VK_TAB};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetParent, WM_CHAR, WM_IME_ENDCOMPOSITION, WM_IME_STARTCOMPOSITION,
    };
    // 输入法组字时让 EDIT 处理候选、Tab 和 Esc，不打断中文输入。
    if matches!(msg, WM_IME_STARTCOMPOSITION | WM_IME_ENDCOMPOSITION) {
        let _ = SetWindowSubclass(
            hwnd,
            Some(edit_proc),
            id,
            usize::from(msg == WM_IME_STARTCOMPOSITION),
        );
    } else if composing == 0 && (wp.0 == VK_TAB.0 as usize || wp.0 == VK_ESCAPE.0 as usize) {
        if msg == WM_CHAR {
            return LRESULT(0);
        }
        if msg == WM_KEYDOWN {
            if let Ok(parent) = GetParent(hwnd) {
                return SendMessageW(parent, msg, Some(wp), Some(lp));
            }
        }
    }
    DefSubclassProc(hwnd, msg, wp, lp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flyout_window::{LayeredOverlayWindow, SurfaceEvent};
    use maneki_render::widgets::{HitAction, RectDip};
    use windows::Win32::UI::WindowsAndMessaging::{GetWindowTextW, IsWindow, BM_CLICK};

    #[test]
    fn native_control_exposes_label_forwards_activation_and_expires_with_scene() {
        let window = LayeredOverlayWindow::create(false).unwrap();
        let parent = HWND(window.raw_hwnd() as *mut _);
        let mut buttons = Buttons::default();
        let mut output = UiRenderOutput::new(100., 60.);
        output.push_hit(
            "show",
            RectDip::new(2., 3., 70., 40.),
            HitAction::Close,
            "影分身",
        );
        buttons.sync(parent, 144, &UiRenderOutput::default(), &output, None);
        let button = buttons.children[0].0;
        let raw = button.0 as isize;
        let mut buf = [0u16; 16];
        unsafe {
            let len = GetWindowTextW(button, &mut buf);
            assert_eq!(String::from_utf16_lossy(&buf[..len as usize]), "影分身");
            assert_eq!(
                SendMessageW(button, WM_NCHITTEST, None, None).0,
                HTTRANSPARENT as isize
            );
            let _ = SendMessageW(button, BM_CLICK, None, None);
        }
        assert!(std::iter::from_fn(|| window.try_recv()).any(|event| {
            matches!(event, SurfaceEvent::NativeControl { hwnd, invoke: true } if hwnd == raw)
        }));
        assert_eq!(buttons.resolve(raw, &output).unwrap().id, "show");
        assert!(buttons.resolve(window.raw_hwnd(), &output).is_none());
        buttons.sync(parent, 144, &output, &output, None);
        assert_eq!(buttons.children[0].0, button);
        buttons.clear();
        assert!(!unsafe { IsWindow(Some(button)) }.as_bool());
        assert!(buttons.resolve(raw, &output).is_none());
    }
}
