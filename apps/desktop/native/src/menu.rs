//! 原生临时菜单。标准按钮保留键盘、读屏名称和点击语义，外观由父窗统一绘制。
pub mod bubble;
mod paint;
pub mod panel;
use crate::text::{self, LOOK_LABEL, NAMES, SHOWS, SHOW_LABEL};
use crate::usage::{Usage, PAGE_SIZE};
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
const USAGE: usize = 7;
const REFRESH: usize = 8;
const MORE: usize = 9;
const FIRST_ROW: usize = 30;
const FIRST_LOOK: usize = 10;
const FIRST_SHOW: usize = 20;

#[derive(Clone, Copy, PartialEq)]
enum Page {
    Home,
    Looks,
    Moves,
    Usage,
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
    usage: Option<Usage>,
}

fn scale(n: i32, dpi: i32) -> i32 {
    (n * dpi + 48) / 96
}

impl Menu {
    pub fn open(pet: &win::Pet, character: &str, roaming: bool) -> Result<Self> {
        let mut menu = Self::create(pet, character, roaming)?;
        menu.layout(Page::Home)?;
        unsafe {
            let _ = ShowWindow(menu.hwnd, SW_SHOW);
            let _ = SetForegroundWindow(menu.hwnd);
            menu.focus_first();
        }
        Ok(menu)
    }

    fn create(pet: &win::Pet, character: &str, roaming: bool) -> Result<Self> {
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
                text::PET,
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
        Ok(Self {
            hwnd,
            pet: pet.0,
            controls: Vec::new(),
            page: Page::Home,
            character,
            roaming,
            hover: HWND::default(),
            usage: None,
        })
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
        if page != Page::Usage {
            self.usage = None;
        }
        self.page = page;
        self.hover = HWND::default();
        let (title, height) = match page {
            Page::Home => (NAMES[self.character], 188),
            Page::Looks => (LOOK_LABEL, 200),
            Page::Moves => (SHOW_LABEL, 200),
            Page::Usage => (text::USAGE_TITLE, 332),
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
                self.add(USAGE, text::VIEW_USAGE, 14, 50, 120, 38)?;
                self.add(
                    ROAM,
                    if self.roaming {
                        text::ROAM_ON
                    } else {
                        text::ROAM_OFF
                    },
                    142,
                    50,
                    120,
                    38,
                )?;
                self.add(LOOK, LOOK_LABEL, 14, 96, 120, 38)?;
                self.add(SHOW, SHOW_LABEL, 142, 96, 120, 38)?;
                self.add(QUIT, text::EXIT, 14, 142, 248, 32)?;
            }
            Page::Usage => {
                for i in 0..PAGE_SIZE {
                    self.add(FIRST_ROW + i, "", 14, 50 + i as i32 * 78, 248, 72)?;
                }
                self.add(REFRESH, text::REFRESH, 14, 284, 120, 34)?;
                self.add(MORE, text::MORE, 142, 284, 120, 34)?;
                self.sync_usage();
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
            self.add(BACK, text::BACK, 170, 10, 54, 30)?;
        }
        self.add(CLOSE, text::CLOSE, 230, 10, 32, 30)?;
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
            USAGE => {
                self.usage = Some(Usage::new(false));
                Page::Usage
            }
            _ if self.page == Page::Usage => {
                if let Some(usage) = &mut self.usage {
                    match id {
                        REFRESH if !usage.reading() => *usage = Usage::new(true),
                        MORE if usage.more() => usage.next_page(),
                        i if i >= FIRST_ROW => usage.cycle(i - FIRST_ROW),
                        _ => (),
                    }
                    self.sync_usage();
                }
                return Action::Stay;
            }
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
                    let controls: Vec<_> = self
                        .controls
                        .iter()
                        .filter(|(_, h)| {
                            IsWindowVisible(*h).as_bool() && IsWindowEnabled(*h).as_bool()
                        })
                        .collect();
                    let count = controls.len();
                    if count == 0 {
                        return true;
                    }
                    let current = controls
                        .iter()
                        .position(|(_, h)| *h == msg.hwnd)
                        .unwrap_or_default();
                    let back =
                        code == VK_UP || (code == VK_TAB && GetKeyState(VK_SHIFT.0 as i32) < 0);
                    let next = (current + if back { count - 1 } else { 1 }) % count;
                    let _ = SetFocus(Some(controls[next].1));
                }
                _ => return false,
            }
        }
        true
    }

    fn sync_usage(&self) {
        let Some(usage) = &self.usage else {
            return;
        };
        for &(id, btn) in &self.controls {
            let text = match id {
                REFRESH => Some(
                    if usage.reading() {
                        text::REFRESHING
                    } else if usage.warning {
                        text::RETRY
                    } else {
                        text::REFRESH
                    }
                    .to_string(),
                ),
                MORE => usage.more().then(|| text::MORE.to_string()),
                i if i >= FIRST_ROW => usage.label(i - FIRST_ROW),
                _ => continue,
            };
            unsafe {
                if id == REFRESH {
                    let width = if usage.more() { 120 } else { 248 };
                    let px = |n| scale(n, GetDpiForWindow(self.hwnd) as i32);
                    let _ = SetWindowPos(
                        btn,
                        None,
                        0,
                        0,
                        px(width),
                        px(34),
                        SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
                    );
                }
                if let Some(title) = text {
                    let _ = SetWindowTextW(btn, &HSTRING::from(title));
                    let _ = ShowWindow(btn, SW_SHOWNOACTIVATE);
                    let _ = InvalidateRect(Some(btn), None, false);
                } else {
                    let _ = ShowWindow(btn, SW_HIDE);
                }
            }
        }
    }

    pub fn update(&mut self) {
        if self.usage.as_mut().is_some_and(Usage::update) {
            self.sync_usage();
        }
    }
}

impl Drop for Menu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
