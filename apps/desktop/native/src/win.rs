//! HWND、DIB 与定时器仅归 UI 线程所有。回调不借用播放状态，避免同步消息重入。
use crate::atlas::{Clip, Display};
use crate::motion::{Area, Point};
use std::time::Duration;
use windows::core::{w, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const GEOMETRY: u32 = WM_APP + 1;
pub const RELEASED: u32 = WM_APP + 2;
pub const MENU: u32 = WM_APP + 3;
pub const DISMISS: u32 = WM_APP + 4;
pub const RESUME: u32 = WM_APP + 5;

pub fn reduced_motion() -> bool {
    let mut enabled = windows::core::BOOL(0);
    // 读取失败时保持安静，仅保留用户主动点播。
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(std::ptr::from_mut(&mut enabled).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_err()
            || !enabled.as_bool()
    }
}

pub fn context_key(msg: &MSG) -> bool {
    let key = VIRTUAL_KEY(msg.wParam.0 as u16);
    matches!(msg.message, WM_KEYDOWN | WM_SYSKEYDOWN)
        && (key == VK_APPS || (key == VK_F10 && unsafe { GetKeyState(VK_SHIFT.0 as i32) } < 0))
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_POWERBROADCAST if wp.0 == PBT_APMRESUMEAUTOMATIC as usize => {
            let _ = PostMessageW(Some(hwnd), RESUME, WPARAM(0), LPARAM(0));
            LRESULT(1)
        }
        WM_DPICHANGED | WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_CAPTURECHANGED => {
            let event = if msg == WM_CAPTURECHANGED {
                RELEASED
            } else {
                GEOMETRY
            };
            let _ = PostMessageW(Some(hwnd), event, WPARAM(0), LPARAM(0));
            LRESULT(0)
        }
        WM_CLOSE => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn edge(hwnd: HWND) -> u32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    ((224 * dpi.max(96) + 48) / 96).min(1120)
}

pub fn rect(hwnd: HWND) -> Result<RECT> {
    let mut rc = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut rc)?;
    }
    Ok(rc)
}

pub fn monitor(point: Option<Point>) -> Result<MONITORINFO> {
    let p = point.unwrap_or_default();
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        let display = MonitorFromPoint(POINT { x: p.x, y: p.y }, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(display, &mut info).ok()?;
    }
    Ok(info)
}

pub fn area(point: Point, edge: i32) -> Result<Area> {
    let r = monitor(Some(point))?.rcWork;
    Ok(Area::new((r.left, r.top, r.right, r.bottom), edge))
}

pub fn fullscreen(point: Point) -> bool {
    let Ok(m) = monitor(Some(point)) else {
        return true;
    };
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.is_invalid() || hwnd == unsafe { GetShellWindow() } {
        return false;
    }
    let Ok(r) = rect(hwnd) else {
        return false;
    };
    let screen = m.rcMonitor;
    r.left <= screen.left
        && r.top <= screen.top
        && r.right >= screen.right
        && r.bottom >= screen.bottom
}

pub fn cursor() -> Option<Point> {
    let mut p = POINT::default();
    unsafe {
        GetCursorPos(&mut p).ok()?;
    }
    Some(Point { x: p.x, y: p.y })
}

pub fn native_edges(center: Point) -> (bool, bool) {
    let Ok(display) = monitor(Some(center)) else {
        return (false, false);
    };
    let is_outer = |x| unsafe {
        MonitorFromPoint(POINT { x, y: center.y }, MONITOR_DEFAULTTONULL).is_invalid()
    };
    let r = display.rcMonitor;
    (is_outer(r.left.saturating_sub(1)), is_outer(r.right))
}

pub fn foreground(pet: &Pet) -> Option<(i32, i32, i32)> {
    unsafe {
        let active = GetForegroundWindow();
        if active.is_invalid()
            || active == pet.0
            || active == GetShellWindow()
            || IsIconic(active).as_bool()
            || !IsWindowVisible(active).as_bool()
            || MonitorFromWindow(active, MONITOR_DEFAULTTONULL)
                != MonitorFromWindow(pet.0, MONITOR_DEFAULTTONEAREST)
        {
            return None;
        }
        let bounds = rect(active).ok()?;
        Some((bounds.left, bounds.top, bounds.right))
    }
}

pub struct Pet(pub HWND);

impl Pet {
    pub fn create() -> Result<Self> {
        unsafe {
            // 日用版在 Tauri 的进程内，不能再次设置进程级 DPI 策略。
            if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                .0
                .is_null()
            {
                return Err(windows::core::Error::from_thread());
            }
            let instance = HINSTANCE(GetModuleHandleW(None)?.0);
            let class = WNDCLASSW {
                hInstance: instance,
                hCursor: LoadCursorW(None, IDC_HAND)?,
                lpszClassName: w!("ManekiNativePet"),
                lpfnWndProc: Some(procedure),
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(windows::core::Error::from_thread());
            }
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                class.lpszClassName,
                crate::text::PET,
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance),
                None,
            )?;
            Ok(Self(hwnd))
        }
    }

    pub fn show(&self) {
        unsafe {
            let _ = ShowWindow(self.0, SW_SHOWNOACTIVATE);
        }
    }

    pub fn style(&self, top: bool, through: bool) -> Result<()> {
        unsafe {
            let old = GetWindowLongPtrW(self.0, GWL_EXSTYLE);
            let transparent = WS_EX_TRANSPARENT.0 as isize;
            let new = if through {
                old | transparent
            } else {
                old & !transparent
            };
            if old != new {
                SetWindowLongPtrW(self.0, GWL_EXSTYLE, new);
            }
            SetWindowPos(
                self.0,
                Some(if top { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
            )
        }
    }

    pub fn move_to(&self, pos: Point) -> Result<()> {
        unsafe {
            SetWindowPos(
                self.0,
                None,
                pos.x,
                pos.y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            )
        }
    }

    pub fn capture(&self, enable: bool) -> bool {
        unsafe {
            if enable {
                let _ = SetCapture(self.0);
                GetCapture() == self.0
            } else {
                if GetCapture() == self.0 {
                    let _ = ReleaseCapture();
                }
                false
            }
        }
    }
}

impl Drop for Pet {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.0);
        }
    }
}

pub struct Surface {
    display: Display,
    dc: HDC,
    bitmap: HBITMAP,
    original: HGDIOBJ,
    bits: *mut u32,
    pub edge: i32,
}

impl Surface {
    pub fn new(edge: u32) -> Result<Self> {
        let display = Display::new(edge)?;
        let edge = edge as i32;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: edge,
                biHeight: -edge,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(windows::core::Error::from_thread());
            }
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .inspect_err(|_| {
                    let _ = DeleteDC(dc);
                })?;
            let original = SelectObject(dc, bitmap.into());
            let surface = Self {
                display,
                dc,
                bitmap,
                original,
                bits: bits.cast(),
                edge,
            };
            if original.is_invalid() || bits.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            Ok(surface)
        }
    }

    pub fn present(&mut self, pet: &Pet, pos: Point, clip: &Clip, frame: usize) -> Result<()> {
        let size = SIZE {
            cx: self.edge,
            cy: self.edge,
        };
        let at = POINT { x: pos.x, y: pos.y };
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
            BlendFlags: 0,
        };
        unsafe {
            // SAFETY: 顶向下 32 位 DIB，无行填充。位图只在此线程写入，提交后才复用。
            let dst = std::slice::from_raw_parts_mut(self.bits, (self.edge * self.edge) as usize);
            self.display.draw(clip, frame, dst)?;
            UpdateLayeredWindow(
                pet.0,
                None,
                Some(&at),
                Some(&size),
                Some(self.dc),
                Some(&POINT::default()),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            if !self.original.is_invalid() {
                let _ = SelectObject(self.dc, self.original);
            }
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

// 只为下一次真正需要的画面设单次唤醒。鼠标和菜单消息仍可立即唤醒线程。
pub struct Timer(HANDLE);

impl Timer {
    pub fn new() -> Result<Self> {
        let access = (SYNCHRONIZATION_SYNCHRONIZE | TIMER_MODIFY_STATE).0;
        unsafe {
            CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, access)
                .or_else(|_| CreateWaitableTimerExW(None, None, 0, access))
                .map(Self)
        }
    }

    pub fn wait(&self, remaining: Duration) -> Result<()> {
        if remaining.is_zero() {
            return Ok(());
        }
        let due = -(remaining.as_nanos().div_ceil(100) as i64);
        unsafe {
            SetWaitableTimer(self.0, &due, 0, None, None, false)?;
            if MsgWaitForMultipleObjectsEx(
                Some(&[self.0]),
                INFINITE,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            ) == WAIT_FAILED
            {
                return Err(windows::core::Error::from_thread());
            }
        }
        Ok(())
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
