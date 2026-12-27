//! 原生临时菜单。标准按钮保留键盘、读屏名称和点击语义，外观由父窗统一绘制。
mod paint;
use crate::{player::CHARACTERS, win};
use std::sync::OnceLock;
use windows::core::{w, Result, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::DRAWITEMSTRUCT;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLOSE: usize = 1;
const BACK: usize = 2;
const ROAM: usize = 3;
const QUIT: usize = 4;
const LOOK: usize = 5;
const SHOW: usize = 6;
const FIRST_LOOK: usize = 10;
const FIRST_SHOW: usize = 20;
const NAMES: [&str; 3] = ["星夜小招", "桃桃猴", "青团龙"];
const SHOWS: [(&str, &str); 6] = [
    ("招招手", "wave"),
    ("比心", "finger-heart"),
    ("转个圈", "spin"),
    ("伸懒腰", "stretch"),
    ("跳支舞", "dance"),
    ("打哈欠", "yawn"),
];

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Home,
    Looks,
    Moves,
}

pub enum Action {
    Stay,
    Close,
    Quit,
    Toggle,
    Select(&'static str),
    Play(&'static str),
}

unsafe fn notify(hwnd: HWND, msg: u32, id: usize) {
    if let Ok(owner) = GetWindow(hwnd, GW_OWNER) {
        let _ = PostMessageW(Some(owner), msg, WPARAM(id), LPARAM(hwnd.0 as isize));
    }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => return LRESULT(1),
        WM_PAINT => paint::background(hwnd),
        WM_DRAWITEM if lp.0 != 0 => {
            // SAFETY: WM_DRAWITEM 的结构体仅在系统回调期间借用。
            paint::button(hwnd, &*(lp.0 as *const DRAWITEMSTRUCT));
            return LRESULT(1);
        }
        WM_COMMAND if wp.0 >> 16 == BN_CLICKED as usize => notify(hwnd, win::MENU, wp.0 & 0xffff),
        WM_ACTIVATE if wp.0 & 0xffff == WA_INACTIVE as usize => notify(hwnd, win::DISMISS, 0),
        WM_CLOSE => notify(hwnd, win::DISMISS, 0),
        WM_RBUTTONUP => notify(hwnd, win::MENU, BACK),
        _ => return DefWindowProcW(hwnd, msg, wp, lp),
    }
    LRESULT(0)
}

pub struct Menu {
    hwnd: HWND,
    pet: HWND,
    controls: Vec<(usize, HWND)>,
    page: Page,
    character: usize,
    roaming: bool,
    hover: HWND,
}

fn scale(n: i32, dpi: i32) -> i32 {
    (n * dpi + 48) / 96
}

impl Menu {
    pub fn open(pet: &win::Pet, character: &str, roaming: bool) -> Result<Self> {
        let rect = win::rect(pet.0)?;
        let name = w!("ManekiNativeMenu");
        let hwnd = unsafe {
            static REGISTERED: OnceLock<bool> = OnceLock::new();
            let module = HINSTANCE(GetModuleHandleW(None)?.0);
            let cursor = LoadCursorW(None, IDC_ARROW)?;
            if !REGISTERED.get_or_init(|| {
                RegisterClassW(&WNDCLASSW {
                    hInstance: module,
                    hCursor: cursor,
                    lpszClassName: name,
                    lpfnWndProc: Some(procedure),
                    ..Default::default()
                }) != 0
            }) {
                return Err(windows::core::Error::from_thread());
            }
            CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                name,
                w!("小招"),
                WS_POPUP | WS_CLIPCHILDREN,
                rect.left,
                rect.top,
                1,
                1,
                Some(pet.0),
                None,
                Some(module),
                None,
            )?
        };
        let character = CHARACTERS
            .iter()
            .position(|c| *c == character)
            .unwrap_or_default();
        let mut menu = Self {
            hwnd,
            pet: pet.0,
            controls: Vec::new(),
            page: Page::Home,
            character,
            roaming,
            hover: HWND::default(),
        };
        menu.layout(Page::Home)?;
        unsafe {
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            menu.focus_first();
        }
        Ok(menu)
    }

    pub fn id(&self) -> isize {
        self.hwnd.0 as isize
    }

    fn add(
        &mut self,
        id: usize,
        label: &str,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
    ) -> Result<()> {
        unsafe {
            let dpi = GetDpiForWindow(self.hwnd) as i32;
            let px = |v| scale(v, dpi);
            let style = WS_CHILD | WS_VISIBLE | WS_TABSTOP | WINDOW_STYLE(BS_OWNERDRAW as u32);
            let button = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("BUTTON"),
                &HSTRING::from(label),
                style,
                px(x),
                px(y),
                px(width),
                px(height),
                Some(self.hwnd),
                Some(HMENU(id as *mut _)),
                None,
                None,
            )?;
            self.controls.push((id, button));
        }
        Ok(())
    }

    fn focus_first(&self) {
        if let Some((_, target)) = self.controls.first() {
            unsafe {
                let _ = SetFocus(Some(*target));
            }
        }
    }

    fn layout(&mut self, page: Page) -> Result<()> {
        self.page = page;
        self.hover = HWND::default();
        let (title, height) = match page {
            Page::Home => (NAMES[self.character], 188),
            Page::Looks => ("换个伙伴", 200),
            Page::Moves => ("互动动作", 200),
        };
        let rect = win::rect(self.pet)?;
        let center = crate::motion::Point {
            x: (rect.left + rect.right) / 2,
            y: (rect.top + rect.bottom) / 2,
        };
        let work = win::monitor(Some(center))?.rcWork;
        let dpi = unsafe { GetDpiForWindow(self.pet) } as i32;
        let px = |v| scale(v, dpi);
        let w = px(276);
        let h = px(height);
        let x = (center.x - w / 2).clamp(work.left, (work.right - w).max(work.left));
        let y = if rect.top - h >= work.top {
            rect.top - h
        } else {
            rect.bottom
        };
        let y = y.clamp(work.top, (work.bottom - h).max(work.top));
        unsafe {
            for (_, button) in self.controls.drain(..) {
                DestroyWindow(button)?;
            }
            SetWindowTextW(self.hwnd, &HSTRING::from(title))?;
            SetWindowPos(
                self.hwnd,
                None,
                x,
                y,
                w,
                h,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOREDRAW,
            )?;
            let shape = CreateRoundRectRgn(0, 0, w + 1, h + 1, px(32), px(32));
            if SetWindowRgn(self.hwnd, Some(shape), false) == 0 {
                let _ = DeleteObject(shape.into());
                return Err(windows::core::Error::from_thread());
            }
        }
        match page {
            Page::Home => {
                self.add(
                    ROAM,
                    if self.roaming {
                        "自由漫游   ·   开"
                    } else {
                        "自由漫游   ·   关"
                    },
                    14,
                    50,
                    248,
                    38,
                )?;
                self.add(LOOK, "换个伙伴", 14, 96, 120, 38)?;
                self.add(SHOW, "互动动作", 142, 96, 120, 38)?;
                self.add(QUIT, "退出预览", 14, 142, 248, 32)?;
            }
            Page::Looks => {
                for (i, label) in NAMES.iter().enumerate() {
                    let name = if self.character == i {
                        format!("{label}   ✓")
                    } else {
                        label.to_string()
                    };
                    self.add(FIRST_LOOK + i, &name, 14, 50 + 46 * i as i32, 248, 40)?;
                }
            }
            Page::Moves => {
                for (i, (label, _)) in SHOWS.iter().enumerate() {
                    self.add(
                        FIRST_SHOW + i,
                        label,
                        14 + 128 * (i % 2) as i32,
                        50 + 46 * (i / 2) as i32,
                        120,
                        40,
                    )?;
                }
            }
        }
        if page != Page::Home {
            self.add(BACK, "返回", 170, 10, 54, 30)?;
        }
        self.add(CLOSE, "×", 230, 10, 32, 30)?;
        unsafe {
            let _ = RedrawWindow(
                Some(self.hwnd),
                None,
                None,
                RDW_INVALIDATE | RDW_ALLCHILDREN | RDW_UPDATENOW,
            );
        }
        Ok(())
    }

    pub fn action(&mut self, id: usize) -> Action {
        let page = match id {
            BACK if self.page != Page::Home => Page::Home,
            BACK | CLOSE => return Action::Close,
            _ if !self.controls.iter().any(|(number, _)| *number == id) => return Action::Stay,
            ROAM => return Action::Toggle,
            QUIT => return Action::Quit,
            LOOK => Page::Looks,
            SHOW => Page::Moves,
            _ if self.page == Page::Looks => return Action::Select(CHARACTERS[id - FIRST_LOOK]),
            _ if self.page == Page::Moves => return Action::Play(SHOWS[id - FIRST_SHOW].1),
            _ => return Action::Stay,
        };
        if self.layout(page).is_err() {
            return Action::Close;
        }
        self.focus_first();
        Action::Stay
    }

    pub fn route(&mut self, msg: &MSG) -> bool {
        unsafe {
            if msg.hwnd != self.hwnd && !IsChild(self.hwnd, msg.hwnd).as_bool() {
                return false;
            }
            if msg.message == WM_MOUSEMOVE && self.hover != msg.hwnd {
                for h in [self.hover, msg.hwnd] {
                    if !h.is_invalid() {
                        let _ = InvalidateRect(Some(h), None, false);
                    }
                }
                self.hover = msg.hwnd;
            }
            if msg.message != WM_KEYDOWN {
                return false;
            }
            let code = VIRTUAL_KEY(msg.wParam.0 as u16);
            match code {
                VK_ESCAPE => notify(self.hwnd, win::MENU, BACK),
                VK_RETURN => notify(self.hwnd, win::MENU, GetDlgCtrlID(msg.hwnd) as usize),
                VK_TAB | VK_UP | VK_DOWN => {
                    let count = self.controls.len();
                    let current = self
                        .controls
                        .iter()
                        .position(|(_, h)| *h == msg.hwnd)
                        .unwrap_or_default();
                    let back =
                        code == VK_UP || (code == VK_TAB && GetKeyState(VK_SHIFT.0 as i32) < 0);
                    let next = (current + if back { count - 1 } else { 1 }) % count;
                    let _ = SetFocus(Some(self.controls[next].1));
                }
                _ => return false,
            }
        }
        true
    }

    pub fn update(&mut self) {}
}

impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
