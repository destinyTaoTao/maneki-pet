//! 无激活气泡。正文按原生字体实测折行，绝不把用户文本用作格式或命令。
use super::*;
use crate::motion::Point;

pub struct Bubble {
    pub hwnd: HWND,
    pub id: u64,
    pub reading: bool,
    more_top: Option<i32>,
}

const FOOTER: i32 = 30;
const COMPACT: isize = 1;
const OVERVIEW: isize = 2;

// None 表示焦点还给桌宠，false/true 分别表示正文和概览。
fn tab_target(current: Option<bool>, has_more: bool, reverse: bool) -> Option<bool> {
    match current {
        None => Some(has_more && reverse),
        Some(more) if has_more && more == reverse => Some(!more),
        _ => None,
    }
}

unsafe fn layout(hwnd: HWND, dc: HDC, width: i32, draw: bool) -> i32 {
    let px = |n| scale(n, GetDpiForWindow(hwnd).max(96) as i32);
    let label = paint::label(hwnd);
    let (head, body) = label.split_once('\n').unwrap_or(("", &label));
    let (body, more) = body.split_once('\n').unwrap_or((body, ""));
    let footer = if more.is_empty() { 0 } else { px(FOOTER) };
    if GetWindowLongPtrW(hwnd, GWLP_USERDATA) & COMPACT != 0 {
        let height = px(32);
        if draw {
            paint::text(
                dc,
                RECT {
                    left: px(6),
                    top: 0,
                    right: width - px(6),
                    bottom: height,
                },
                body,
                px(13),
                600,
                0x435bb4,
                DT_CENTER,
            );
        }
        return height;
    }
    let top = if head.is_empty() { px(11) } else { px(32) };
    let font = CreateFontW(
        -px(14),
        0,
        0,
        0,
        500,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        0,
        w!("Microsoft YaHei UI"),
    );
    let before = SelectObject(dc, font.into());
    let mut bounds = RECT {
        left: px(16),
        top,
        right: width - px(16),
        bottom: top + px(162),
    };
    let flags = DT_LEFT | DT_WORDBREAK | DT_NOPREFIX | DT_EDITCONTROL;
    let mut data: Vec<_> = body.encode_utf16().collect();
    if !data.is_empty() {
        if draw {
            let _ = SetBkMode(dc, TRANSPARENT);
            let _ = SetTextColor(dc, paint::rgb(0x242b46));
            let mut area = RECT::default();
            let _ = GetClientRect(hwnd, &mut area);
            bounds.bottom = area.bottom - px(8) - footer;
            DrawTextW(dc, &mut data, &mut bounds, flags | DT_END_ELLIPSIS);
            if !more.is_empty() {
                paint::text(
                    dc,
                    RECT {
                        left: px(16),
                        right: width - px(16),
                        top: area.bottom - footer,
                        bottom: area.bottom - px(7),
                    },
                    more,
                    px(13),
                    600,
                    0x435bb4,
                    DT_RIGHT,
                );
            }
            if !head.is_empty() {
                paint::text(
                    dc,
                    RECT {
                        left: px(16),
                        right: width - px(14),
                        top: px(7),
                        bottom: px(30),
                    },
                    head,
                    px(12),
                    600,
                    0x435bb4,
                    DT_LEFT,
                );
            }
        } else {
            DrawTextW(dc, &mut data, &mut bounds, flags | DT_CALCRECT);
        }
    }
    let _ = SelectObject(dc, before);
    let _ = DeleteObject(font.into());
    bounds.bottom.clamp(top + px(19), top + px(162)) + px(12) + footer
}

unsafe extern "system" fn window(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_SETFOCUS | WM_KILLFOCUS => {
            let _ = InvalidateRect(Some(hwnd), None, false);
        }
        WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
        WM_PAINT => {
            let mut paint = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut paint);
            let mut r = RECT::default();
            let _ = GetClientRect(hwnd, &mut r);
            paint::rounded(
                dc,
                r,
                scale(16, GetDpiForWindow(hwnd) as i32),
                0xffffff,
                0xc4d1f4,
            );
            layout(hwnd, dc, r.right, true);
            if GetFocus() == hwnd {
                let px = |n| scale(n, GetDpiForWindow(hwnd) as i32);
                let mut focus = RECT {
                    left: px(9),
                    top: px(5),
                    right: r.right - px(9),
                    bottom: r.bottom - px(5),
                };
                if GetWindowLongPtrW(hwnd, GWLP_USERDATA) & OVERVIEW != 0 {
                    focus.top = r.bottom - px(FOOTER);
                } else if !paint::label(hwnd).ends_with('\n') {
                    focus.bottom = r.bottom - px(FOOTER);
                }
                let _ = DrawFocusRect(dc, &focus);
            }
            let _ = EndPaint(hwnd, &paint);
        }
        WM_CLOSE => {}
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

impl Bubble {
    pub fn focused(&self) -> bool {
        unsafe { GetFocus() == self.hwnd }
    }

    pub fn on_overview(&self) -> bool {
        unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) & OVERVIEW != 0 }
    }

    // 不主动激活气泡。仅处理焦点已在当前桌宠或当前气泡上的按键。
    pub fn key(&self, pet: HWND, msg: &MSG) -> bool {
        if msg.message != WM_KEYDOWN || msg.hwnd != pet && msg.hwnd != self.hwnd {
            return false;
        }
        let key = VIRTUAL_KEY(msg.wParam.0 as u16);
        let focused = self.focused();
        if key != VK_TAB && !(focused && key == VK_ESCAPE) {
            return false;
        }
        unsafe {
            let next = if key == VK_ESCAPE {
                None
            } else {
                tab_target(
                    focused.then(|| self.on_overview()),
                    self.more_top.is_some(),
                    GetKeyState(VK_SHIFT.0 as i32) < 0,
                )
            };
            if let Some(more) = next {
                let flags = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) & COMPACT;
                SetWindowLongPtrW(
                    self.hwnd,
                    GWLP_USERDATA,
                    flags | if more { OVERVIEW } else { 0 },
                );
                let _ = SetFocus(Some(self.hwnd));
                let _ = InvalidateRect(Some(self.hwnd), None, false);
            } else {
                let _ = SetFocus(Some(pet));
            }
        }
        true
    }

    pub fn activate(&self, msg: &MSG) -> Option<bool> {
        if msg.hwnd != self.hwnd {
            return None;
        }
        match msg.message {
            WM_LBUTTONUP | WM_RBUTTONUP => Some(self.more_at((msg.lParam.0 >> 16) as i16 as i32)),
            WM_KEYDOWN
                if self.focused()
                    && matches!(VIRTUAL_KEY(msg.wParam.0 as u16), VK_RETURN | VK_SPACE) =>
            {
                Some(self.on_overview())
            }
            _ => None,
        }
    }

    pub fn more_at(&self, y: i32) -> bool {
        self.more_top.is_some_and(|top| y >= top)
    }

    // 同一待答仅变更计数，保留窗口和悬停计时。
    pub fn update_more(&self, more: &str) -> Result<()> {
        unsafe {
            let label = paint::label(self.hwnd);
            if let (Some(_), Some((text, _))) = (self.more_top, label.rsplit_once('\n')) {
                SetWindowTextW(self.hwnd, &HSTRING::from(format!("{text}\n{more}")))?;
                let _ = RedrawWindow(Some(self.hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
            }
            Ok(())
        }
    }

    pub fn open(
        pet: &win::Pet,
        id: u64,
        heading: &str,
        body: &str,
        more: &str,
        through: bool,
        compact: bool,
    ) -> Result<Self> {
        let rect = win::rect(pet.0)?;
        let work = win::monitor(Some(Point {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        }))?
        .rcWork;
        let name = w!("ManekiNativeBubble");
        unsafe {
            static REGISTERED: OnceLock<bool> = OnceLock::new();
            let module = HINSTANCE(GetModuleHandleW(None)?.0);
            let hand = LoadCursorW(None, IDC_HAND)?;
            if !REGISTERED.get_or_init(|| {
                RegisterClassW(&WNDCLASSW {
                    hInstance: module,
                    hCursor: hand,
                    lpszClassName: name,
                    lpfnWndProc: Some(window),
                    ..Default::default()
                }) != 0
            }) {
                return Err(windows::core::Error::from_thread());
            }
            let mut ex = WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            if through {
                ex |= WS_EX_TRANSPARENT | WS_EX_LAYERED;
            }
            let label = HSTRING::from(format!("{heading}\n{body}\n{more}"));
            let hwnd = CreateWindowExW(
                ex,
                name,
                &label,
                WS_POPUP,
                rect.left,
                rect.top,
                1,
                1,
                Some(pet.0),
                None,
                Some(module),
                None,
            )?;
            let mut result = Self {
                hwnd,
                id,
                reading: false,
                more_top: None,
            };
            if through {
                SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA)?;
            }
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            let dc = GetDC(Some(hwnd));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, compact as isize);
            let width = if compact {
                (paint::text_width(dc, body, scale(13, dpi), 600) + scale(28, dpi))
                    .clamp(scale(68, dpi), scale(210, dpi))
            } else {
                scale(246, dpi)
            };
            let height = layout(hwnd, dc, width, false);
            ReleaseDC(Some(hwnd), dc);
            if !more.is_empty() {
                result.more_top = Some(height - scale(FOOTER, dpi));
            }
            panel::place(hwnd, rect, work, width, height, dpi, 16)?;
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            let _ = RedrawWindow(Some(hwnd), None, None, RDW_INVALIDATE | RDW_UPDATENOW);
            Ok(result)
        }
    }
}

impl Drop for Bubble {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

#[test]
fn tab_moves_between_the_pet_the_notice_and_its_overview_without_trapping_focus() {
    assert_eq!(tab_target(None, true, false), Some(false));
    assert_eq!(tab_target(Some(false), true, false), Some(true));
    assert_eq!(tab_target(Some(true), true, false), None);
    assert_eq!(tab_target(None, true, true), Some(true));
    assert_eq!(tab_target(Some(true), true, true), Some(false));
    assert_eq!(tab_target(Some(false), true, true), None);
    assert_eq!(tab_target(Some(false), false, false), None);
}
