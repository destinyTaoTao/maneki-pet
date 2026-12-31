//! `maneki-platform-win` — Maneki v3 纯 Rust Windows 原生系统集成库。
//!
//! 零 Tauri、零 WebView2、零 PowerShell 子进程；所有 Windows 能力直接经由 `windows` crate
//! 以安全封装暴露，并在非 Windows 平台提供一致的优雅降级桩，保持跨平台 API 清晰。
//!
//! 模块分工：
//! - [`toast`]：WinRT `ToastNotificationManager` 原生通知（实现 `maneki_core::SystemNotifier`）
//! - [`host_detect`]：由 `HostRegistry` 驱动的只读宿主安装线索探测（PATH 前 64 项、拒 UNC/重解析点）
//! - [`window_focus`]：由 `HostRegistry` 驱动的 L1 切窗聚焦、Codex 官方包族协议校验与 PID 创建时间护栏
//! - [`tray`]：纯 Win32 `Shell_NotifyIconW` 系统托盘、中文弹出菜单与 150 ms 轻关闭去抖
//! - [`hotkey`]：纯 Win32 全局快捷键（`Ctrl+Alt+M` / 冲突回退 `Ctrl+Alt+Shift+M`）与 RAII 卸载
//! - [`music`]：直连 WinRT SMTC 只读播放状态与 `Music` 类型检测
//! - [`system`]：系统主题、减少动态效果、HKCU 自启、多屏工作区夹取/DPI、进程私有内存与电源事件

pub mod host_detect;
pub mod hotkey;
pub mod music;
pub mod system;
pub mod toast;
pub mod tray;
pub mod window_focus;

use thiserror::Error;

/// `maneki-platform-win` 统一错误类型。
#[derive(Debug, Error)]
pub enum PlatformError {
    /// 当前平台不支持该 Windows 原生能力。
    #[error("unsupported platform")]
    UnsupportedPlatform,

    /// 调用方传入的参数不合法（如空路径、含非法字符或越界值）。
    #[error("invalid input: {0}")]
    InvalidInput(String),

    /// 开机自启注册表项已被其他安装占用，拒绝覆盖。
    #[error("startup entry belongs to another installation")]
    AutostartConflict,

    /// 底层 Win32 / WinRT 调用失败（仅保留脱敏错误描述与错误码，不含用户路径或密钥）。
    #[error("windows api error ({context}): {detail}")]
    WindowsApi {
        context: &'static str,
        detail: String,
    },
}

/// 本 crate 统一结果别名。
pub type PlatformResult<T> = Result<T, PlatformError>;

pub use host_detect::{
    detect_watchdog_hosts, detect_watchdog_hosts_with_registry, HostDetectionHint,
    HostDetectionMap, COMMAND_EXTENSIONS, MAX_PATH_DIRS,
};
pub use hotkey::{GlobalHotkey, HotkeyStatus, WindowHotkeyGuard};
pub use music::is_music_playing;
pub use system::{
    autostart_allowed, autostart_enabled, clamp_flyout_quadrant, clamp_rect_to_work_area,
    classify_power_broadcast, current_process_private_bytes, detect_windows_theme, dpi_to_scale,
    enable_per_monitor_dpi_awareness, is_motion_setting_change, is_motion_setting_change_lparam,
    is_reduce_motion_enabled, is_theme_setting_change, is_theme_setting_change_lparam,
    last_input_idle_seconds, monitor_at_point, process_private_bytes, resolve_theme, scale_dip,
    set_autostart, window_dpi, AppRunMode, MonitorMetrics, PixelPoint, PixelRect, PowerEvent,
    PowerGenerationTracker, PowerNotificationRegistration, SystemTheme,
};
pub use toast::{
    build_toast_xml, compute_toast_tag, escape_xml_text, sanitize_toast_text, ToastConfig,
    WinRtSystemNotifier, DEFAULT_APP_USER_MODEL_ID, DEFAULT_DISPLAY_NAME, DEFAULT_TOAST_GROUP,
    MAX_TOAST_BODY_CHARS, MAX_TOAST_TITLE_CHARS, TRIAL_APP_USER_MODEL_ID, TRIAL_DISPLAY_NAME,
};
pub use tray::{
    TrayAction, TrayCallbacks, TrayConfig, TrayDismissDebounce, TrayIcon, TrayIconSource,
    TrayMenuItemSpec, DEFAULT_DISMISS_DEBOUNCE_MS, TRAY_MENU_ITEMS,
};
pub use window_focus::{
    can_open_codex_thread, can_open_codex_thread_with_registry, codex_thread_uri,
    codex_thread_uri_with_registry, focus_host_window, focus_host_window_with_registry,
    open_codex_thread, open_codex_thread_with_registry, FocusMethod, FocusOutcome,
    HostFocusRequest, MAX_ANCESTOR_HOPS,
};

/// Windows 线程 COM MTA 生命周期守卫，供 WinRT 调用安全复用。
///
/// 若当前线程已被初始化为 STA（`RPC_E_CHANGED_MODE`），不会重复反初始化，避免破坏调用线程套间。
#[cfg(windows)]
pub(crate) struct ComGuard {
    should_uninit: bool,
}

#[cfg(windows)]
impl ComGuard {
    pub(crate) fn init_mta() -> PlatformResult<Self> {
        use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};

        // SAFETY: 按当前线程套间规则初始化 COM MTA；返回码被严格核对以配对 `CoUninitialize`。
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == S_OK || hr == S_FALSE {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(PlatformError::WindowsApi {
                context: "CoInitializeEx",
                detail: format!("HRESULT 0x{:08X}", hr.0 as u32),
            })
        }
    }
}

#[cfg(windows)]
impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: 仅在与本守卫成功 `CoInitializeEx` 配对的同一线程上反初始化。
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}
