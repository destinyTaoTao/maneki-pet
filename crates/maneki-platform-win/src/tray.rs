//! 纯 Win32 `Shell_NotifyIconW` 系统托盘、中文弹出菜单与 150 ms 轻关闭去抖追踪器。
//!
//! 零 Tauri 依赖：
//! - [`TrayDismissDebounce`] 解决 Windows 浮出面板失焦（`WM_ACTIVATE(WA_INACTIVE)`）与随后
//!   托盘图标左键弹起之间的竞争，保证点击托盘干净切换收起而不瞬间重开；
//! - [`TrayIcon`] 在调用线程（UI 消息循环线程）创建轻量隐藏消息窗口，托管 `Shell_NotifyIconW`
//!   生命周期，自动监听 `TaskbarCreated` 在资源管理器重启后恢复图标，`Drop` 时干净移除图标并释放句柄。

use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

#[cfg(not(windows))]
use crate::PlatformError;
use crate::PlatformResult;

/// 浮出面板轻关闭后抑制托盘重开的默认去抖窗口（毫秒，见 `docs/architecture.md §10.7`）。
pub const DEFAULT_DISMISS_DEBOUNCE_MS: u64 = 150;

/// 托盘窗口回调自定义消息 ID。
pub const WM_TRAY_CALLBACK: u32 = 0x8000 + 0x4D; // WM_APP + 0x4D

/// 托盘弹出菜单动作枚举（与 v3 桌面菜单一一对应）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrayAction {
    Progress,
    Usage,
    Say,
    ToggleDnd,
    Settings,
    Diagnostics,
    RestorePet,
    QuitAssistant,
}

impl TrayAction {
    /// Win32 菜单命令 ID。
    pub const fn command_id(self) -> u32 {
        match self {
            Self::Progress => 1001,
            Self::Usage => 1002,
            Self::Say => 1003,
            Self::ToggleDnd => 1004,
            Self::Settings => 1005,
            Self::Diagnostics => 1006,
            Self::RestorePet => 1007,
            Self::QuitAssistant => 1008,
        }
    }

    /// 从 Win32 菜单命令 ID 还原动作。
    pub const fn from_command_id(id: u32) -> Option<Self> {
        match id {
            1001 => Some(Self::Progress),
            1002 => Some(Self::Usage),
            1003 => Some(Self::Say),
            1004 => Some(Self::ToggleDnd),
            1005 => Some(Self::Settings),
            1006 => Some(Self::Diagnostics),
            1007 => Some(Self::RestorePet),
            1008 => Some(Self::QuitAssistant),
            _ => None,
        }
    }

    /// 菜单中文展示文案（集中管理，见 `AGENTS.md`）。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Progress => "进度",
            Self::Usage => "用量",
            Self::Say => "来一句",
            Self::ToggleDnd => "勿扰",
            Self::Settings => "设置",
            Self::Diagnostics => "诊断与审计",
            Self::RestorePet => "找回小招",
            Self::QuitAssistant => "退出助理",
        }
    }
}

/// 声明式托盘菜单项条目（项或分隔线）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayMenuItemSpec {
    Action { action: TrayAction, checkable: bool },
    Separator,
}

/// v3 标准中文托盘菜单布局。
pub const TRAY_MENU_ITEMS: &[TrayMenuItemSpec] = &[
    TrayMenuItemSpec::Action {
        action: TrayAction::Progress,
        checkable: false,
    },
    TrayMenuItemSpec::Action {
        action: TrayAction::Usage,
        checkable: false,
    },
    TrayMenuItemSpec::Action {
        action: TrayAction::Say,
        checkable: false,
    },
    TrayMenuItemSpec::Separator,
    TrayMenuItemSpec::Action {
        action: TrayAction::ToggleDnd,
        checkable: true,
    },
    TrayMenuItemSpec::Action {
        action: TrayAction::Settings,
        checkable: false,
    },
    TrayMenuItemSpec::Action {
        action: TrayAction::Diagnostics,
        checkable: false,
    },
    TrayMenuItemSpec::Separator,
    TrayMenuItemSpec::Action {
        action: TrayAction::RestorePet,
        checkable: false,
    },
    TrayMenuItemSpec::Separator,
    TrayMenuItemSpec::Action {
        action: TrayAction::QuitAssistant,
        checkable: false,
    },
];

/// 150 ms 托盘轻关闭去抖追踪器。
///
/// 典型时序：
/// 1. 浮出面板打开时，用户点击托盘图标试图收起；
/// 2. 鼠标按下瞬间浮出面板先收到 `WM_ACTIVATE(WA_INACTIVE)` 轻关闭并调用 [`Self::record_light_dismiss`]；
/// 3. 数十毫秒后托盘收到 `WM_LBUTTONUP`，调用 [`Self::should_suppress_reopen`] 返回 `true` 并消费该记录，
///    避免浮窗瞬间重新弹出；若用户随后再次点击或超过 150 ms 窗口，则返回 `false` 正常展开。
#[derive(Debug, Clone)]
pub struct TrayDismissDebounce {
    window: Duration,
    last_dismiss: Option<Instant>,
}

impl Default for TrayDismissDebounce {
    fn default() -> Self {
        Self::new()
    }
}

impl TrayDismissDebounce {
    /// 使用架构默认 150 ms 去抖窗口创建追踪器。
    pub const fn new() -> Self {
        Self::with_window(Duration::from_millis(DEFAULT_DISMISS_DEBOUNCE_MS))
    }

    /// 使用自定义去抖窗口创建追踪器。
    pub const fn with_window(window: Duration) -> Self {
        Self {
            window,
            last_dismiss: None,
        }
    }

    /// 返回当前去抖窗口时长。
    pub const fn window(&self) -> Duration {
        self.window
    }

    /// 记录一次当前时刻发生的浮窗轻关闭事件。
    pub fn record_light_dismiss(&mut self) {
        self.record_light_dismiss_at(Instant::now());
    }

    /// 在指定单调时刻记录浮窗轻关闭事件（便于确定性测试）。
    pub fn record_light_dismiss_at(&mut self, at: Instant) {
        self.last_dismiss = Some(at);
    }

    /// 显式清除待去抖记录（例如浮窗被重新打开时）。
    pub fn clear(&mut self) {
        self.last_dismiss = None;
    }

    /// 非消费式查询指定时刻是否仍处于去抖窗口内。
    pub fn is_within_debounce_at(&self, now: Instant) -> bool {
        self.last_dismiss
            .is_some_and(|at| now.saturating_duration_since(at) < self.window)
    }

    /// 检查当前托盘点击是否应抑制重开；命中或过期后均消费该轻关闭记录，保证下一次点击干净响应。
    pub fn should_suppress_reopen(&mut self) -> bool {
        self.should_suppress_reopen_at(Instant::now())
    }

    /// 在指定单调时刻判定并消费轻关闭去抖状态。
    pub fn should_suppress_reopen_at(&mut self, now: Instant) -> bool {
        let Some(at) = self.last_dismiss.take() else {
            return false;
        };
        now.saturating_duration_since(at) < self.window
    }
}

/// 托盘图标来源。
#[derive(Debug, Clone, Default)]
pub enum TrayIconSource {
    /// 使用进程默认应用图标（未嵌入资源时退回系统默认应用图标）。
    #[default]
    DefaultAppIcon,
    /// 从当前可执行文件内嵌 Win32 图标资源 ID 加载。
    ResourceId(u16),
    /// 从本地 `.ico` 文件路径加载。
    IcoFile(PathBuf),
    /// 从内存 RGBA8 像素直接构造 `HICON`（长度必须等于 `width * height * 4`）。
    Rgba {
        width: u32,
        height: u32,
        pixels: Vec<u8>,
    },
}

/// 系统托盘初始化配置。
#[derive(Debug, Clone)]
pub struct TrayConfig {
    pub tooltip: String,
    pub icon: TrayIconSource,
    pub dnd_checked: bool,
    pub icon_id: u32,
}

impl Default for TrayConfig {
    fn default() -> Self {
        Self {
            tooltip: "小招 · Maneki".to_string(),
            icon: TrayIconSource::DefaultAppIcon,
            dnd_checked: false,
            icon_id: 1,
        }
    }
}

/// 托盘交互回调集。
pub struct TrayCallbacks {
    /// 托盘左键点击回调（已过自定义处理前可配合 [`TrayDismissDebounce`] 判断是否抑制重开）。
    pub on_left_click: Box<dyn FnMut()>,
    /// 可选自定义右键回调：返回 `true` 表示调用方已自行展示菜单，返回 `false` 或 `None` 时展示内置 Win32 弹出菜单。
    pub on_right_click: Option<Box<dyn FnMut() -> bool>>,
    /// 内置 Win32 弹出菜单选中具体动作时的回调。
    pub on_action: Box<dyn FnMut(TrayAction)>,
}

/// 将 UTF-8 提示文本安全编码为固定长度 `[u16; 128]`（过滤控制字符，最多 127 UTF-16 码元 + 结尾 NUL）。
pub(crate) fn encode_tooltip_utf16(tooltip: &str) -> [u16; 128] {
    let mut buf = [0u16; 128];
    let mut idx = 0usize;
    for ch in tooltip.chars().filter(|c| !c.is_control()) {
        let mut units = [0u16; 2];
        let encoded = ch.encode_utf16(&mut units);
        if idx + encoded.len() > 127 {
            break;
        }
        buf[idx..idx + encoded.len()].copy_from_slice(encoded);
        idx += encoded.len();
    }
    buf
}

/// 纯 Win32 系统托盘句柄（`Drop` 自动卸载图标、销毁隐藏消息窗与自建 `HICON`）。
pub struct TrayIcon {
    #[cfg(windows)]
    inner: native::Win32TrayIcon,
    #[cfg(not(windows))]
    _unsupported: (),
}

impl TrayIcon {
    /// 在当前 UI 线程创建并注册 Windows 系统托盘图标。
    pub fn new(config: TrayConfig, callbacks: TrayCallbacks) -> PlatformResult<Self> {
        #[cfg(windows)]
        {
            Ok(Self {
                inner: native::Win32TrayIcon::new(config, callbacks)?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = (config, callbacks);
            Err(PlatformError::UnsupportedPlatform)
        }
    }

    /// 更新托盘悬停提示文案。
    pub fn set_tooltip(&mut self, tooltip: &str) -> PlatformResult<()> {
        #[cfg(windows)]
        {
            self.inner.set_tooltip(tooltip)
        }
        #[cfg(not(windows))]
        {
            let _ = tooltip;
            Err(PlatformError::UnsupportedPlatform)
        }
    }

    /// 同步托盘菜单中「勿扰」项的勾选状态。
    pub fn set_dnd_checked(&mut self, checked: bool) {
        #[cfg(windows)]
        {
            self.inner.set_dnd_checked(checked);
        }
        #[cfg(not(windows))]
        {
            let _ = checked;
        }
    }

    /// 动态更换托盘图标。
    pub fn set_icon(&mut self, icon: TrayIconSource) -> PlatformResult<()> {
        #[cfg(windows)]
        {
            self.inner.set_icon(icon)
        }
        #[cfg(not(windows))]
        {
            let _ = icon;
            Err(PlatformError::UnsupportedPlatform)
        }
    }

    /// 返回关联的隐藏消息窗口句柄值（供宿主进程做调试或消息投递）。
    pub fn raw_hwnd(&self) -> isize {
        #[cfg(windows)]
        {
            self.inner.raw_hwnd()
        }
        #[cfg(not(windows))]
        {
            0
        }
    }
}

#[cfg(windows)]
mod native {
    use super::{
        encode_tooltip_utf16, TrayAction, TrayCallbacks, TrayConfig, TrayIconSource,
        TrayMenuItemSpec, TRAY_MENU_ITEMS, WM_TRAY_CALLBACK,
    };
    use crate::{PlatformError, PlatformResult};
    use std::cell::{Cell, RefCell};
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::{
        CreateBitmap, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, GetCursorPos, GetWindowLongPtrW, LoadIconW,
        LoadImageW, PostMessageW, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow,
        SetWindowLongPtrW, TrackPopupMenuEx, UnregisterClassW, GWLP_USERDATA, HICON, ICONINFO,
        IDI_APPLICATION, IMAGE_ICON, LR_DEFAULTSIZE, LR_LOADFROMFILE, MF_CHECKED, MF_SEPARATOR,
        MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_LEFTALIGN, TPM_NONOTIFY, TPM_RETURNCMD,
        TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WINDOW_STYLE, WM_CONTEXTMENU, WM_LBUTTONUP, WM_NCDESTROY,
        WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
    };

    static CLASS_COUNTER: AtomicU64 = AtomicU64::new(1);

    struct OwnedIcon {
        hicon: HICON,
        owned: bool,
    }

    impl OwnedIcon {
        fn load(source: &TrayIconSource) -> PlatformResult<Self> {
            match source {
                TrayIconSource::DefaultAppIcon => {
                    // SAFETY: 加载系统默认应用共享图标，不归调用方销毁（`owned = false`）。
                    let hicon = unsafe { LoadIconW(None, IDI_APPLICATION) }.map_err(|e| {
                        PlatformError::WindowsApi {
                            context: "LoadIconW(IDI_APPLICATION)",
                            detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
                        }
                    })?;
                    Ok(Self {
                        hicon,
                        owned: false,
                    })
                }
                TrayIconSource::ResourceId(id) => {
                    // SAFETY: 从当前进程模块加载指定资源 ID 的图标。
                    let hmodule = unsafe { GetModuleHandleW(None) }.map_err(|e| {
                        PlatformError::WindowsApi {
                            context: "GetModuleHandleW",
                            detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
                        }
                    })?;
                    let hicon = unsafe {
                        LoadImageW(
                            Some(HINSTANCE(hmodule.0)),
                            PCWSTR::from_raw(*id as usize as *const u16),
                            IMAGE_ICON,
                            0,
                            0,
                            LR_DEFAULTSIZE,
                        )
                    }
                    .map_err(|e| PlatformError::WindowsApi {
                        context: "LoadImageW(ResourceId)",
                        detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
                    })?;
                    Ok(Self {
                        hicon: HICON(hicon.0),
                        owned: true,
                    })
                }
                TrayIconSource::IcoFile(path) => {
                    let wide: Vec<u16> = OsStr::new(path)
                        .encode_wide()
                        .chain(std::iter::once(0))
                        .collect();
                    // SAFETY: `wide` 为 NUL 结尾 UTF-16 路径，`LR_LOADFROMFILE` 返回独占图标句柄。
                    let handle = unsafe {
                        LoadImageW(
                            None,
                            PCWSTR::from_raw(wide.as_ptr()),
                            IMAGE_ICON,
                            0,
                            0,
                            LR_LOADFROMFILE | LR_DEFAULTSIZE,
                        )
                    }
                    .map_err(|e| PlatformError::WindowsApi {
                        context: "LoadImageW(IcoFile)",
                        detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
                    })?;
                    Ok(Self {
                        hicon: HICON(handle.0),
                        owned: true,
                    })
                }
                TrayIconSource::Rgba {
                    width,
                    height,
                    pixels,
                } => create_hicon_from_rgba(*width, *height, pixels),
            }
        }
    }

    impl Drop for OwnedIcon {
        fn drop(&mut self) {
            if self.owned && !self.hicon.is_invalid() {
                // SAFETY: 仅销毁由本结构独占创建的 `HICON`。
                unsafe {
                    let _ = DestroyIcon(self.hicon);
                }
            }
        }
    }

    fn create_hicon_from_rgba(width: u32, height: u32, pixels: &[u8]) -> PlatformResult<OwnedIcon> {
        if width == 0 || height == 0 || width > 512 || height > 512 {
            return Err(PlatformError::InvalidInput(
                "tray icon dimensions must be within 1..=512".into(),
            ));
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| PlatformError::InvalidInput("tray icon size overflow".into()))?;
        if pixels.len() != expected {
            return Err(PlatformError::InvalidInput(
                "tray icon RGBA buffer length mismatch".into(),
            ));
        }

        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width as i32,
                biHeight: -(height as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        // SAFETY: 创建临时 32 位 BGRA DIB 与单色掩码位图构造 `HICON`，函数返回前释放全部临时 GDI 对象。
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(PlatformError::WindowsApi {
                    context: "CreateCompatibleDC",
                    detail: "invalid DC".into(),
                });
            }
            let mut bits = std::ptr::null_mut();
            let color_bmp =
                match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(bmp) => bmp,
                    Err(e) => {
                        let _ = DeleteDC(dc);
                        return Err(PlatformError::WindowsApi {
                            context: "CreateDIBSection",
                            detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
                        });
                    }
                };
            let _ = DeleteDC(dc);
            if bits.is_null() {
                let _ = DeleteObject(color_bmp.into());
                return Err(PlatformError::WindowsApi {
                    context: "CreateDIBSection",
                    detail: "null pixel buffer".into(),
                });
            }

            let dst = std::slice::from_raw_parts_mut(bits.cast::<u8>(), expected);
            for (src_px, dst_px) in pixels.chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
                // RGBA -> BGRA
                dst_px[0] = src_px[2];
                dst_px[1] = src_px[1];
                dst_px[2] = src_px[0];
                dst_px[3] = src_px[3];
            }

            let mask_bmp = CreateBitmap(width as i32, height as i32, 1, 1, None);
            if mask_bmp.is_invalid() {
                let _ = DeleteObject(color_bmp.into());
                return Err(PlatformError::WindowsApi {
                    context: "CreateBitmap",
                    detail: "invalid mask bitmap".into(),
                });
            }

            let info = ICONINFO {
                fIcon: true.into(),
                xHotspot: 0,
                yHotspot: 0,
                hbmMask: mask_bmp,
                hbmColor: color_bmp,
            };
            let hicon = CreateIconIndirect(&info);
            let _ = DeleteObject(mask_bmp.into());
            let _ = DeleteObject(color_bmp.into());

            let hicon = hicon.map_err(|e| PlatformError::WindowsApi {
                context: "CreateIconIndirect",
                detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
            })?;
            Ok(OwnedIcon { hicon, owned: true })
        }
    }

    struct TrayWindowState {
        icon_id: u32,
        taskbar_created_msg: u32,
        dnd_checked: Cell<bool>,
        menu_open: Cell<bool>,
        tooltip: RefCell<[u16; 128]>,
        icon: RefCell<OwnedIcon>,
        callbacks: RefCell<TrayCallbacks>,
    }

    impl TrayWindowState {
        fn build_nid(&self, hwnd: HWND) -> NOTIFYICONDATAW {
            NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: self.icon_id,
                uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                uCallbackMessage: WM_TRAY_CALLBACK,
                hIcon: self.icon.borrow().hicon,
                szTip: *self.tooltip.borrow(),
                ..Default::default()
            }
        }
    }

    fn show_popup_menu(hwnd: HWND, dnd_checked: bool) -> Option<TrayAction> {
        // SAFETY: 在当前 UI 线程创建临时 Win32 弹出菜单并在返回前销毁。
        unsafe {
            let Ok(hmenu) = CreatePopupMenu() else {
                return None;
            };
            for item in TRAY_MENU_ITEMS {
                match item {
                    TrayMenuItemSpec::Separator => {
                        let _ = AppendMenuW(hmenu, MF_SEPARATOR, 0, PCWSTR::null());
                    }
                    TrayMenuItemSpec::Action { action, checkable } => {
                        let mut flags = MF_STRING;
                        if *checkable && *action == TrayAction::ToggleDnd {
                            flags |= if dnd_checked {
                                MF_CHECKED
                            } else {
                                MF_UNCHECKED
                            };
                        }
                        let label = HSTRING::from(action.label());
                        let _ = AppendMenuW(hmenu, flags, action.command_id() as usize, &label);
                    }
                }
            }

            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            // Microsoft 文档要求的托盘菜单前景窗口切换与收尾 WM_NULL，确保点外部可正常收起菜单。
            let _ = SetForegroundWindow(hwnd);
            let cmd = TrackPopupMenuEx(
                hmenu,
                (TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RIGHTBUTTON | TPM_RETURNCMD | TPM_NONOTIFY)
                    .0,
                pt.x,
                pt.y,
                hwnd,
                None,
            );
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(hmenu);

            if cmd.0 > 0 {
                TrayAction::from_command_id(cmd.0 as u32)
            } else {
                None
            }
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut TrayWindowState;
        if state_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        // SAFETY: `state_ptr` 由 `Win32TrayIcon::new` 通过 `Box::into_raw` 安装，仅在 `WM_NCDESTROY` 回收。
        let state = &*state_ptr;

        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(state_ptr));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        if state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg {
            // Explorer 重启后自动重新注册托盘图标。
            let nid = state.build_nid(hwnd);
            let _ = Shell_NotifyIconW(NIM_ADD, &nid);
            return LRESULT(0);
        }

        if msg == WM_TRAY_CALLBACK {
            let event = (lparam.0 as u32) & 0xFFFF;
            match event {
                WM_LBUTTONUP => {
                    if let Ok(mut cbs) = state.callbacks.try_borrow_mut() {
                        (cbs.on_left_click)();
                    }
                    return LRESULT(0);
                }
                WM_RBUTTONUP | WM_CONTEXTMENU => {
                    if state.menu_open.replace(true) {
                        return LRESULT(0);
                    }
                    let handled_by_custom = state
                        .callbacks
                        .try_borrow_mut()
                        .ok()
                        .and_then(|mut cbs| cbs.on_right_click.as_mut().map(|cb| cb()))
                        .unwrap_or(false);
                    if !handled_by_custom {
                        let dnd = state.dnd_checked.get();
                        // 在调用嵌套模态循环 `TrackPopupMenuEx` 前不持有任何 `RefCell` 借用！
                        let chosen = show_popup_menu(hwnd, dnd);
                        if let Some(action) = chosen {
                            if let Ok(mut cbs) = state.callbacks.try_borrow_mut() {
                                (cbs.on_action)(action);
                            }
                        }
                    }
                    state.menu_open.set(false);
                    return LRESULT(0);
                }
                _ => {}
            }
        }

        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub(super) struct Win32TrayIcon {
        hwnd: HWND,
        class_name: HSTRING,
        hinstance: HINSTANCE,
        icon_id: u32,
    }

    impl Win32TrayIcon {
        pub(super) fn new(config: TrayConfig, callbacks: TrayCallbacks) -> PlatformResult<Self> {
            let icon = OwnedIcon::load(&config.icon)?;
            let tooltip = encode_tooltip_utf16(&config.tooltip);

            // SAFETY: 注册唯一隐藏窗口类、创建消息窗口、附加状态并向壳层添加托盘图标。
            unsafe {
                let hmodule = GetModuleHandleW(None).map_err(|e| PlatformError::WindowsApi {
                    context: "GetModuleHandleW",
                    detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
                })?;
                let hinstance = HINSTANCE(hmodule.0);
                let seq = CLASS_COUNTER.fetch_add(1, Ordering::Relaxed);
                let class_name =
                    HSTRING::from(format!("ManekiTrayWindow_{}_{}", std::process::id(), seq));
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(tray_wnd_proc),
                    hInstance: hinstance,
                    lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                    ..Default::default()
                };
                if RegisterClassExW(&wc) == 0 {
                    return Err(PlatformError::WindowsApi {
                        context: "RegisterClassExW",
                        detail: format!("{:?}", windows::core::Error::from_thread().code()),
                    });
                }

                let hwnd = match CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    PCWSTR::from_raw(class_name.as_ptr()),
                    w!("ManekiTrayHost"),
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    None,
                    None,
                    Some(hinstance),
                    None,
                ) {
                    Ok(hwnd) => hwnd,
                    Err(e) => {
                        let _ = UnregisterClassW(
                            PCWSTR::from_raw(class_name.as_ptr()),
                            Some(hinstance),
                        );
                        return Err(PlatformError::WindowsApi {
                            context: "CreateWindowExW",
                            detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
                        });
                    }
                };

                let taskbar_created_msg = RegisterWindowMessageW(w!("TaskbarCreated"));
                let state = Box::new(TrayWindowState {
                    icon_id: config.icon_id,
                    taskbar_created_msg,
                    dnd_checked: Cell::new(config.dnd_checked),
                    menu_open: Cell::new(false),
                    tooltip: RefCell::new(tooltip),
                    icon: RefCell::new(icon),
                    callbacks: RefCell::new(callbacks),
                });
                let state_ptr = Box::into_raw(state);
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);

                let nid = (*state_ptr).build_nid(hwnd);
                if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                    let _ = DestroyWindow(hwnd);
                    let _ =
                        UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(hinstance));
                    return Err(PlatformError::WindowsApi {
                        context: "Shell_NotifyIconW(NIM_ADD)",
                        detail: "failed to register tray icon".into(),
                    });
                }

                Ok(Self {
                    hwnd,
                    class_name,
                    hinstance,
                    icon_id: config.icon_id,
                })
            }
        }

        fn with_state<R>(&self, f: impl FnOnce(&TrayWindowState) -> R) -> Option<R> {
            // SAFETY: `self.hwnd` 在 `Drop` 前始终存活且指向有效 `TrayWindowState`。
            let ptr =
                unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) } as *const TrayWindowState;
            if ptr.is_null() {
                None
            } else {
                Some(f(unsafe { &*ptr }))
            }
        }

        pub(super) fn set_tooltip(&mut self, tooltip: &str) -> PlatformResult<()> {
            let encoded = encode_tooltip_utf16(tooltip);
            let nid = self
                .with_state(|state| {
                    *state.tooltip.borrow_mut() = encoded;
                    state.build_nid(self.hwnd)
                })
                .ok_or_else(|| PlatformError::WindowsApi {
                    context: "TrayIcon::set_tooltip",
                    detail: "tray state unavailable".into(),
                })?;
            // SAFETY: 更新已注册托盘图标的悬停提示。
            if unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool() {
                Ok(())
            } else {
                Err(PlatformError::WindowsApi {
                    context: "Shell_NotifyIconW(NIM_MODIFY)",
                    detail: "failed to update tooltip".into(),
                })
            }
        }

        pub(super) fn set_dnd_checked(&mut self, checked: bool) {
            self.with_state(|state| state.dnd_checked.set(checked));
        }

        pub(super) fn set_icon(&mut self, source: TrayIconSource) -> PlatformResult<()> {
            let new_icon = OwnedIcon::load(&source)?;
            let nid = self
                .with_state(|state| {
                    *state.icon.borrow_mut() = new_icon;
                    state.build_nid(self.hwnd)
                })
                .ok_or_else(|| PlatformError::WindowsApi {
                    context: "TrayIcon::set_icon",
                    detail: "tray state unavailable".into(),
                })?;
            // SAFETY: 更新已注册托盘图标图像。
            if unsafe { Shell_NotifyIconW(NIM_MODIFY, &nid) }.as_bool() {
                Ok(())
            } else {
                Err(PlatformError::WindowsApi {
                    context: "Shell_NotifyIconW(NIM_MODIFY)",
                    detail: "failed to update icon".into(),
                })
            }
        }

        pub(super) fn raw_hwnd(&self) -> isize {
            self.hwnd.0 as isize
        }
    }

    impl Drop for Win32TrayIcon {
        fn drop(&mut self) {
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: self.hwnd,
                uID: self.icon_id,
                ..Default::default()
            };
            // SAFETY: 先从任务栏删除图标，再销毁隐藏消息窗口（`WM_NCDESTROY` 回收 `TrayWindowState`）并注销窗口类。
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
                let _ = DestroyWindow(self.hwnd);
                let _ = UnregisterClassW(
                    PCWSTR::from_raw(self.class_name.as_ptr()),
                    Some(self.hinstance),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_dismiss_debounce_enforces_150ms_window_and_consumes_on_trigger() {
        let mut debounce = TrayDismissDebounce::new();
        assert_eq!(
            debounce.window(),
            Duration::from_millis(DEFAULT_DISMISS_DEBOUNCE_MS)
        );
        let t0 = Instant::now();

        // 初始无轻关闭记录 -> 不抑制
        assert!(!debounce.should_suppress_reopen_at(t0));

        // 记录轻关闭后 149 ms 内点击托盘 -> 抑制重开并消费记录
        debounce.record_light_dismiss_at(t0);
        assert!(debounce.is_within_debounce_at(t0 + Duration::from_millis(149)));
        assert!(!debounce.is_within_debounce_at(t0 + Duration::from_millis(150)));
        assert!(debounce.should_suppress_reopen_at(t0 + Duration::from_millis(80)));
        // 已被首次点击消费，紧接着第二次点击可正常重新打开
        assert!(!debounce.should_suppress_reopen_at(t0 + Duration::from_millis(100)));

        // 恰好 150 ms 或之后点击 -> 窗口已过期，不抑制
        debounce.record_light_dismiss_at(t0);
        assert!(!debounce.should_suppress_reopen_at(t0 + Duration::from_millis(150)));

        // 显式 clear 立即取消抑制
        debounce.record_light_dismiss_at(t0);
        debounce.clear();
        assert!(!debounce.should_suppress_reopen_at(t0 + Duration::from_millis(10)));
    }

    #[test]
    fn tray_menu_contains_all_eight_v3_chinese_actions_with_unique_ids() {
        let actions: Vec<TrayAction> = TRAY_MENU_ITEMS
            .iter()
            .filter_map(|item| match item {
                TrayMenuItemSpec::Action { action, .. } => Some(*action),
                TrayMenuItemSpec::Separator => None,
            })
            .collect();
        assert_eq!(
            actions,
            vec![
                TrayAction::Progress,
                TrayAction::Usage,
                TrayAction::Say,
                TrayAction::ToggleDnd,
                TrayAction::Settings,
                TrayAction::Diagnostics,
                TrayAction::RestorePet,
                TrayAction::QuitAssistant,
            ]
        );
        let labels: Vec<&str> = actions.iter().map(|a| a.label()).collect();
        assert_eq!(
            labels,
            vec![
                "进度",
                "用量",
                "来一句",
                "勿扰",
                "设置",
                "诊断与审计",
                "找回小招",
                "退出助理",
            ]
        );
        for action in actions {
            assert_eq!(
                TrayAction::from_command_id(action.command_id()),
                Some(action)
            );
        }
    }

    #[test]
    fn encodes_tooltip_safely_within_win32_128_utf16_limit() {
        let long = "招".repeat(200);
        let encoded = encode_tooltip_utf16(&long);
        assert_eq!(encoded[127], 0);
        assert_ne!(encoded[126], 0);
    }
}
