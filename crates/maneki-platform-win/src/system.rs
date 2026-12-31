//! Windows 系统主题、减少动态效果、HKCU 开机自启、多屏工作区夹取/DPI、进程私有内存与电源事件。
//!
//! 纯 Win32 API 实现（零 `winreg`、零 Tauri）：
//! - Light/Dark 主题检测（`HKCU\...\Themes\Personalize\AppsUseLightTheme`）+ `WM_SETTINGCHANGE` 刷新辅助；
//! - 减少动态效果检测（`SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`）；
//! - HKCU `Run` 开机自启读/写/清（严格 `REG_SZ` 归属核验，试用/便携模式直接跳过）；
//! - 工作区显示器夹取（`MonitorFromPoint` + `GetMonitorInfoW` `rcWork`）与每显示器 DPI（`GetDpiForWindow`）；
//! - 当前进程私有内存（`GetProcessMemoryInfo` -> `PrivateUsage` 字节数）；
//! - 电源挂起/恢复事件分类（`WM_POWERBROADCAST`）与可选 RAII 电源通知订阅。

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use maneki_core::routine::AppearanceMode;
use serde::{Deserialize, Serialize};

use crate::{PlatformError, PlatformResult};

// ---------------------------------------------------------------------------
// 主题与减少动态效果
// ---------------------------------------------------------------------------

/// 解析后的有效视觉主题（浅色笺纸 / 深色墨笺）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SystemTheme {
    #[default]
    Light,
    Dark,
}

/// 将用户外观偏好（`Auto` / `Light` / `Dark`）与当前系统主题合并为实际主题。
pub const fn resolve_theme(mode: AppearanceMode, system: SystemTheme) -> SystemTheme {
    match mode {
        AppearanceMode::Auto => system,
        AppearanceMode::Light => SystemTheme::Light,
        AppearanceMode::Dark => SystemTheme::Dark,
    }
}

/// 读取 Windows 当前应用深浅主题（`AppsUseLightTheme`：`0` => `Dark`，非零或缺失 => `Light`）。
pub fn detect_windows_theme() -> SystemTheme {
    #[cfg(windows)]
    {
        native::read_apps_use_light_theme()
            .map(|light| {
                if light == 0 {
                    SystemTheme::Dark
                } else {
                    SystemTheme::Light
                }
            })
            .unwrap_or(SystemTheme::Light)
    }
    #[cfg(not(windows))]
    {
        SystemTheme::Light
    }
}

/// 纯逻辑判断 `WM_SETTINGCHANGE` 的参数名是否可能影响了应用主题。
pub fn is_theme_setting_change(param: Option<&str>) -> bool {
    match param {
        // 广播型 `lParam == 0` 保守触发主题复查。
        None => true,
        Some(name) => name.eq_ignore_ascii_case("ImmersiveColorSet"),
    }
}

/// 判断收到的 `WM_SETTINGCHANGE`（传入原始 `lparam`）是否应刷新系统主题。
///
/// # Safety
/// 当 `lparam != 0` 且运行在 Windows 上时，调用方必须仅传入系统实际派发给 `WM_SETTINGCHANGE`
/// 的 `lParam` 指针（有效、以 NUL 结尾的 UTF-16 字符串）。
pub unsafe fn is_theme_setting_change_lparam(lparam: isize) -> bool {
    #[cfg(windows)]
    {
        if lparam == 0 {
            return true;
        }
        // SAFETY: 依赖调用方遵守函数 `# Safety` 契约，保证 `lparam` 指向系统 `WM_SETTINGCHANGE` 字符串。
        let name = unsafe { native::read_setting_change_name(lparam) };
        is_theme_setting_change(name.as_deref())
    }
    #[cfg(not(windows))]
    {
        let _ = lparam;
        false
    }
}

/// 检测系统是否开启“减少动态效果”（`SPI_GETCLIENTAREAANIMATION == FALSE` 或读取失败时返回 `true`）。
pub fn is_reduce_motion_enabled() -> bool {
    #[cfg(windows)]
    {
        native::is_reduce_motion_enabled()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 纯逻辑判断 `WM_SETTINGCHANGE` 是否可能变更了系统客户端区域动画开关。
pub fn is_motion_setting_change(wparam: usize, param: Option<&str>) -> bool {
    const SPI_GETCLIENTAREAANIMATION_CODE: usize = 0x1042;
    const SPI_SETCLIENTAREAANIMATION_CODE: usize = 0x1043;
    if matches!(
        wparam,
        SPI_GETCLIENTAREAANIMATION_CODE | SPI_SETCLIENTAREAANIMATION_CODE
    ) {
        return true;
    }
    match param {
        None => true,
        Some(name) => name.eq_ignore_ascii_case("VisualEffects"),
    }
}

/// 使用系统派发的 `WM_SETTINGCHANGE` 原始 `(wparam, lparam)` 判断是否应复查减少动态效果设置。
///
/// # Safety
/// 当 `lparam != 0` 且运行在 Windows 上时，调用方必须仅传入系统派发给 `WM_SETTINGCHANGE` 的 `lParam`。
pub unsafe fn is_motion_setting_change_lparam(wparam: usize, lparam: isize) -> bool {
    #[cfg(windows)]
    {
        let name = if lparam == 0 {
            None
        } else {
            // SAFETY: 依赖调用方遵守 `# Safety` 契约。
            unsafe { native::read_setting_change_name(lparam) }
        };
        is_motion_setting_change(wparam, name.as_deref())
    }
    #[cfg(not(windows))]
    {
        let _ = (wparam, lparam);
        false
    }
}

// ---------------------------------------------------------------------------
// 运行模式与 HKCU 开机自启
// ---------------------------------------------------------------------------

/// 运行模式（与 `GET /v1/assistant/diagnostics` 的 `mode` 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppRunMode {
    /// 常规安装模式（允许受控写入 HKCU 自启项）。
    #[default]
    Standard,
    /// `--native-trial` 并行试用模式（禁止修改开机自启与宿主配置）。
    Trial,
    /// `maneki.portable` / `--portable` 便携模式（跳过注册表与开机自启）。
    Portable,
}

/// 仅常规安装模式允许读写 HKCU 开机自启项。
pub const fn autostart_allowed(mode: AppRunMode) -> bool {
    matches!(mode, AppRunMode::Standard)
}

/// 格式化写入 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 的命令字符串。
pub fn format_autostart_command(exe_path: &Path) -> PlatformResult<String> {
    let raw = exe_path.to_str().ok_or_else(|| {
        PlatformError::InvalidInput("executable path is not valid UTF-8".to_string())
    })?;
    if raw.is_empty() || raw.contains('"') || raw.chars().any(char::is_control) {
        return Err(PlatformError::InvalidInput(
            "executable path contains disallowed characters".to_string(),
        ));
    }
    Ok(format!(r#""{raw}""#))
}

/// 原始注册表值抽象（用于将归属核验与写保护逻辑从真实注册表解耦以安全单测）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RawRegValue {
    pub(crate) value_type: u32,
    pub(crate) data: Vec<u8>,
}

/// 标准 `REG_SZ` 类型编号（与 Win32 `REG_SZ.0 == 1` 一致）。
pub(crate) const REG_SZ_TYPE: u32 = 1;

pub(crate) fn encode_reg_sz_bytes(value: &str) -> Vec<u8> {
    let wide: Vec<u16> = value.encode_utf16().chain(std::iter::once(0)).collect();
    let mut bytes = Vec::with_capacity(wide.len() * 2);
    for unit in wide {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    bytes
}

pub(crate) fn is_owned_autostart_value(current: Option<&RawRegValue>, desired_cmd: &str) -> bool {
    let Some(val) = current else {
        return false;
    };
    if val.value_type != REG_SZ_TYPE {
        return false;
    }
    let desired_bytes = encode_reg_sz_bytes(desired_cmd);
    // 兼容末尾有无 NUL 字节的合法 REG_SZ 读取结果。
    val.data == desired_bytes
        || (desired_bytes.len() >= 2 && val.data == desired_bytes[..desired_bytes.len() - 2])
}

/// 纯归属决策：仅操作本安装拥有的 `REG_SZ`，绝不覆盖或删除第三方/其他安装的启动项。
pub(crate) fn apply_autostart_policy(
    current: Option<&RawRegValue>,
    desired_cmd: &str,
    enabled: bool,
    write_sz: impl FnOnce(&[u8]) -> PlatformResult<()>,
    delete_val: impl FnOnce() -> PlatformResult<()>,
) -> PlatformResult<bool> {
    let owned = is_owned_autostart_value(current, desired_cmd);
    if enabled && !owned {
        if current.is_some() {
            return Err(PlatformError::AutostartConflict);
        }
        write_sz(&encode_reg_sz_bytes(desired_cmd))?;
    } else if !enabled && owned {
        delete_val()?;
    }
    Ok(enabled)
}

/// 查询指定可执行文件是否已登记为当前用户的 HKCU 开机启动项。
///
/// 在 `Trial` 或 `Portable` 模式下直接跳过并返回 `Ok(false)`。
pub fn autostart_enabled(exe_path: &Path, mode: AppRunMode) -> PlatformResult<bool> {
    if !autostart_allowed(mode) {
        return Ok(false);
    }
    #[cfg(windows)]
    {
        let desired = format_autostart_command(exe_path)?;
        native::autostart_status(&desired)
    }
    #[cfg(not(windows))]
    {
        let _ = exe_path;
        Err(PlatformError::UnsupportedPlatform)
    }
}

/// 开启或关闭当前用户的 HKCU 开机启动项。
///
/// 在 `Trial` 或 `Portable` 模式下静默跳过、不接触注册表并返回 `Ok(false)`。
pub fn set_autostart(exe_path: &Path, enabled: bool, mode: AppRunMode) -> PlatformResult<bool> {
    if !autostart_allowed(mode) {
        return Ok(false);
    }
    #[cfg(windows)]
    {
        let desired = format_autostart_command(exe_path)?;
        native::set_autostart_value(&desired, enabled)
    }
    #[cfg(not(windows))]
    {
        let _ = (exe_path, enabled);
        Err(PlatformError::UnsupportedPlatform)
    }
}

// ---------------------------------------------------------------------------
// 显示器工作区夹取、DPI 与最近输入空闲
// ---------------------------------------------------------------------------

/// 物理像素坐标点。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PixelPoint {
    pub x: i32,
    pub y: i32,
}

/// 物理像素矩形（左上角 + 宽高）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

impl PixelRect {
    /// 由 `(left, top, right, bottom)` 构造矩形（负宽高夹取为 0）。
    pub const fn from_ltrb(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        let width = right.saturating_sub(left);
        let height = bottom.saturating_sub(top);
        Self {
            x: left,
            y: top,
            width: if width > 0 { width } else { 0 },
            height: if height > 0 { height } else { 0 },
        }
    }

    pub const fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }

    pub const fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }

    pub const fn contains(self, point: PixelPoint) -> bool {
        point.x >= self.x && point.x < self.right() && point.y >= self.y && point.y < self.bottom()
    }

    pub const fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }

    pub const fn covered_by(self, other: Self) -> bool {
        other.x <= self.x
            && other.y <= self.y
            && other.right() >= self.right()
            && other.bottom() >= self.bottom()
    }
}

/// 单个显示器的物理范围、工作区与 DPI 指标。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorMetrics {
    pub monitor_rect: PixelRect,
    pub work_area: PixelRect,
    pub dpi: u32,
    pub scale_factor: f64,
    pub is_primary: bool,
}

/// 将 Windows DPI 换算为逻辑缩放倍数（最低按 96 DPI = 1.0）。
pub fn dpi_to_scale(dpi: u32) -> f64 {
    f64::from(dpi.max(96)) / 96.0
}

/// 将逻辑像素（dip）按四舍五入换算为物理像素。
pub const fn scale_dip(dip: u32, dpi: u32) -> u32 {
    let effective_dpi = if dpi < 96 { 96 } else { dpi };
    ((dip as u64 * effective_dpi as u64 + 48) / 96) as u32
}

/// 将期望窗口矩形夹取到显示器工作区内部，确保标题栏与操作按钮永不越界。
///
/// 若窗口尺寸大于工作区本身，安全对齐至工作区左上角（绝不触发 `clamp` 边界倒置 panic）。
pub fn clamp_rect_to_work_area(desired: PixelRect, work_area: PixelRect) -> PixelPoint {
    let max_x = work_area
        .right()
        .saturating_sub(desired.width.max(0))
        .max(work_area.x);
    let max_y = work_area
        .bottom()
        .saturating_sub(desired.height.max(0))
        .max(work_area.y);
    PixelPoint {
        x: desired.x.clamp(work_area.x, max_x),
        y: desired.y.clamp(work_area.y, max_y),
    }
}

/// Tier 3 浮出面板 4 象限自动避让（优先角色右侧 → 左侧 → 上方 → 下方）并夹取至工作区。
pub fn clamp_flyout_quadrant(
    anchor: PixelRect,
    flyout_width: i32,
    flyout_height: i32,
    gap: i32,
    work_area: PixelRect,
) -> PixelPoint {
    let w = flyout_width.max(0);
    let h = flyout_height.max(0);
    let g = gap.max(0);

    let center_x = anchor.x.saturating_add((anchor.width - w) / 2);
    let align_bottom_y = anchor.bottom().saturating_sub(h);

    let right_x = anchor.right().saturating_add(g);
    let left_x = anchor.x.saturating_sub(g).saturating_sub(w);
    let above_y = anchor.y.saturating_sub(g).saturating_sub(h);
    let below_y = anchor.bottom().saturating_add(g);

    let desired = if right_x.saturating_add(w) <= work_area.right() {
        PixelRect {
            x: right_x,
            y: align_bottom_y,
            width: w,
            height: h,
        }
    } else if left_x >= work_area.x {
        PixelRect {
            x: left_x,
            y: align_bottom_y,
            width: w,
            height: h,
        }
    } else if above_y >= work_area.y {
        PixelRect {
            x: center_x,
            y: above_y,
            width: w,
            height: h,
        }
    } else {
        PixelRect {
            x: center_x,
            y: below_y,
            width: w,
            height: h,
        }
    };

    clamp_rect_to_work_area(desired, work_area)
}

/// 查询包含或最邻近指定物理像素点的显示器工作区与 DPI。
pub fn monitor_at_point(point: PixelPoint) -> PlatformResult<MonitorMetrics> {
    #[cfg(windows)]
    {
        native::monitor_at_point(point)
    }
    #[cfg(not(windows))]
    {
        let _ = point;
        Err(PlatformError::UnsupportedPlatform)
    }
}

/// 读取指定窗口的每显示器 DPI（通过 `GetDpiForWindow`，失败或非 Windows 返回 96）。
pub fn window_dpi(raw_hwnd: isize) -> u32 {
    #[cfg(windows)]
    {
        native::window_dpi(raw_hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = raw_hwnd;
        96
    }
}

/// 为当前进程（或当前线程回退）声明 `PER_MONITOR_AWARE_V2` DPI 感知。
pub fn enable_per_monitor_dpi_awareness() -> bool {
    #[cfg(windows)]
    {
        native::enable_per_monitor_dpi_awareness()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// 读取系统自上次键鼠输入以来的空闲秒数（不读取按键内容或光标位置）。
pub fn last_input_idle_seconds() -> Option<u32> {
    #[cfg(windows)]
    {
        native::last_input_idle_seconds()
    }
    #[cfg(not(windows))]
    {
        None
    }
}

// ---------------------------------------------------------------------------
// 进程私有内存（GetProcessMemoryInfo -> PrivateUsage）
// ---------------------------------------------------------------------------

/// 读取当前进程提交私有字节数（`PROCESS_MEMORY_COUNTERS_EX.PrivateUsage`）。
///
/// 供 `GET /v1/assistant/diagnostics` 与设置「诊断与审计」内存预算条复用。
pub fn current_process_private_bytes() -> PlatformResult<u64> {
    #[cfg(windows)]
    {
        native::current_process_private_bytes()
    }
    #[cfg(not(windows))]
    {
        Err(PlatformError::UnsupportedPlatform)
    }
}

/// 只读读取指定 PID 进程的私有字节数（`PrivateUsage`）。
pub fn process_private_bytes(pid: u32) -> PlatformResult<u64> {
    if pid == 0 {
        return Err(PlatformError::InvalidInput("pid must be > 0".to_string()));
    }
    #[cfg(windows)]
    {
        native::process_private_bytes(pid)
    }
    #[cfg(not(windows))]
    {
        Err(PlatformError::UnsupportedPlatform)
    }
}

// ---------------------------------------------------------------------------
// 电源挂起/恢复事件分类与通知订阅
// ---------------------------------------------------------------------------

/// `WM_POWERBROADCAST` 常见 `wParam` 常量值。
pub const PBT_APMSUSPEND_CODE: usize = 0x0004;
pub const PBT_APMRESUMESUSPEND_CODE: usize = 0x0007;
pub const PBT_APMRESUMEAUTOMATIC_CODE: usize = 0x0012;
pub const PBT_POWERSETTINGCHANGE_CODE: usize = 0x8013;

/// 分类后的系统电源广播事件。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerEvent {
    Suspend,
    ResumeAutomatic,
    ResumeUser,
    PowerSettingChange,
}

impl PowerEvent {
    /// 是否属于会导致系统时钟或久坐计时中断的休眠/唤醒跃迁。
    pub const fn is_suspend_or_resume(self) -> bool {
        matches!(
            self,
            Self::Suspend | Self::ResumeAutomatic | Self::ResumeUser
        )
    }
}

/// 对 `WM_POWERBROADCAST` 的 `wParam` 进行分类。
pub const fn classify_power_broadcast(wparam: usize) -> Option<PowerEvent> {
    match wparam {
        PBT_APMSUSPEND_CODE => Some(PowerEvent::Suspend),
        PBT_APMRESUMESUSPEND_CODE => Some(PowerEvent::ResumeUser),
        PBT_APMRESUMEAUTOMATIC_CODE => Some(PowerEvent::ResumeAutomatic),
        PBT_POWERSETTINGCHANGE_CODE => Some(PowerEvent::PowerSettingChange),
        _ => None,
    }
}

/// 电源休眠/唤醒代际计数器（用于让久坐计时与额度缓存检测休眠唤醒）。
#[derive(Debug, Default)]
pub struct PowerGenerationTracker {
    generation: AtomicU64,
}

impl PowerGenerationTracker {
    pub const fn new() -> Self {
        Self {
            generation: AtomicU64::new(0),
        }
    }

    /// 传入 `WM_POWERBROADCAST` 的 `wParam`；属于挂起或唤醒时递增代际并返回事件分类。
    pub fn observe_wparam(&self, wparam: usize) -> Option<PowerEvent> {
        let event = classify_power_broadcast(wparam)?;
        if event.is_suspend_or_resume() {
            self.generation.fetch_add(1, Ordering::SeqCst);
        }
        Some(event)
    }

    /// 返回当前电源代际值。
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }
}

/// RAII Windows 电源挂起/恢复回调订阅守卫（`Drop` 自动调用 `PowerUnregisterSuspendResumeNotification`）。
pub struct PowerNotificationRegistration {
    #[cfg(windows)]
    _inner: native::Win32PowerRegistration,
    #[cfg(not(windows))]
    _unsupported: (),
}

impl PowerNotificationRegistration {
    /// 向 Windows 电源服务注册回调；每当系统挂起或恢复时回调 `on_event`。
    pub fn register(on_event: impl Fn(PowerEvent) + Send + Sync + 'static) -> PlatformResult<Self> {
        #[cfg(windows)]
        {
            Ok(Self {
                _inner: native::Win32PowerRegistration::register(on_event)?,
            })
        }
        #[cfg(not(windows))]
        {
            let _ = on_event;
            Err(PlatformError::UnsupportedPlatform)
        }
    }
}

#[cfg(windows)]
mod native {
    use super::{
        apply_autostart_policy, classify_power_broadcast, dpi_to_scale, is_owned_autostart_value,
        MonitorMetrics, PixelPoint, PixelRect, PowerEvent, RawRegValue,
    };
    use crate::{PlatformError, PlatformResult};
    use std::ffi::c_void;
    use std::sync::Arc;
    use windows::core::{w, PCWSTR};
    use windows::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, HANDLE, HWND, POINT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    use windows::Win32::System::Power::{
        PowerRegisterSuspendResumeNotification, PowerUnregisterSuspendResumeNotification,
        DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS, HPOWERNOTIFY,
    };
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
        REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE, RRF_RT_REG_DWORD,
    };
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::HiDpi::{
        GetDpiForMonitor, GetDpiForWindow, SetProcessDpiAwarenessContext,
        SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        MDT_EFFECTIVE_DPI,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{
        SystemParametersInfoW, DEVICE_NOTIFY_CALLBACK, MONITORINFOF_PRIMARY,
        SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    const PERSONALIZE_SUBKEY: PCWSTR =
        w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
    const APPS_USE_LIGHT_THEME: PCWSTR = w!("AppsUseLightTheme");

    const RUN_SUBKEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
    const MANEKI_RUN_VALUE: PCWSTR = w!("Maneki");

    pub(super) fn read_apps_use_light_theme() -> Option<u32> {
        let mut value: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        // SAFETY: 只读查询 `HKCU\...\Personalize\AppsUseLightTheme` 的 DWORD 值写入栈变量。
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                PERSONALIZE_SUBKEY,
                APPS_USE_LIGHT_THEME,
                RRF_RT_REG_DWORD,
                None,
                Some(std::ptr::from_mut(&mut value).cast()),
                Some(&mut size),
            )
        };
        status.is_ok().then_some(value)
    }

    pub(super) unsafe fn read_setting_change_name(lparam: isize) -> Option<String> {
        if lparam == 0 {
            return None;
        }
        // SAFETY: 由调用方保证 `lparam` 来自系统派发的 `WM_SETTINGCHANGE`（以 NUL 结尾的 UTF-16 字符串），
        // 且长度限制在 256 码元内防止异常指针越界扫描。
        unsafe {
            let ptr = lparam as *const u16;
            let mut len = 0usize;
            while len < 256 && *ptr.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(ptr, len);
            Some(String::from_utf16_lossy(slice))
        }
    }

    pub(super) fn is_reduce_motion_enabled() -> bool {
        let mut animation_enabled = windows::core::BOOL(0);
        // SAFETY: 仅查询系统客户端区域动画布尔值；查询失败时保守按减少动态处理。
        unsafe {
            SystemParametersInfoW(
                SPI_GETCLIENTAREAANIMATION,
                0,
                Some(std::ptr::from_mut(&mut animation_enabled).cast()),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
            .is_err()
                || !animation_enabled.as_bool()
        }
    }

    fn query_raw_value(hkey: HKEY, name: PCWSTR) -> PlatformResult<Option<RawRegValue>> {
        let mut value_type = REG_VALUE_TYPE(0);
        let mut byte_len: u32 = 0;
        // SAFETY: 首次调用仅查询类型与字节长度。
        let status = unsafe {
            RegQueryValueExW(
                hkey,
                name,
                None,
                Some(&mut value_type),
                None,
                Some(&mut byte_len),
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status.is_err() {
            return Err(PlatformError::WindowsApi {
                context: "RegQueryValueExW(size)",
                detail: format!("WIN32_ERROR {}", status.0),
            });
        }
        if byte_len > 64 * 1024 {
            return Err(PlatformError::WindowsApi {
                context: "RegQueryValueExW",
                detail: "registry value exceeds 64 KiB safety limit".into(),
            });
        }
        let mut data = vec![0u8; byte_len as usize];
        // SAFETY: 传入准确容量缓冲读取实际值字节。
        let status2 = unsafe {
            RegQueryValueExW(
                hkey,
                name,
                None,
                Some(&mut value_type),
                Some(data.as_mut_ptr()),
                Some(&mut byte_len),
            )
        };
        if status2 == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status2.is_err() {
            return Err(PlatformError::WindowsApi {
                context: "RegQueryValueExW(data)",
                detail: format!("WIN32_ERROR {}", status2.0),
            });
        }
        data.truncate(byte_len as usize);
        Ok(Some(RawRegValue {
            value_type: value_type.0,
            data,
        }))
    }

    pub(super) fn autostart_status(desired_cmd: &str) -> PlatformResult<bool> {
        let mut hkey = HKEY::default();
        // SAFETY: 只读打开 `HKCU\...\Run` 键，随后立即关闭句柄。
        let status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                RUN_SUBKEY,
                Some(0),
                KEY_QUERY_VALUE,
                &mut hkey,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if status.is_err() {
            return Err(PlatformError::WindowsApi {
                context: "RegOpenKeyExW(Run)",
                detail: format!("WIN32_ERROR {}", status.0),
            });
        }
        let result = query_raw_value(hkey, MANEKI_RUN_VALUE);
        // SAFETY: 关闭前面打开的注册表句柄。
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        let current = result?;
        Ok(is_owned_autostart_value(current.as_ref(), desired_cmd))
    }

    pub(super) fn set_autostart_value(desired_cmd: &str, enabled: bool) -> PlatformResult<bool> {
        let mut hkey = HKEY::default();
        let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
        // SAFETY: 打开或创建 `HKCU\...\Run` 键，全部路径离开前统一关闭 `hkey`。
        let open_status = unsafe {
            if enabled {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    RUN_SUBKEY,
                    Some(0),
                    None,
                    REG_OPTION_NON_VOLATILE,
                    access,
                    None,
                    &mut hkey,
                    None,
                )
            } else {
                RegOpenKeyExW(HKEY_CURRENT_USER, RUN_SUBKEY, Some(0), access, &mut hkey)
            }
        };
        if !enabled && open_status == ERROR_FILE_NOT_FOUND {
            return Ok(false);
        }
        if open_status.is_err() {
            return Err(PlatformError::WindowsApi {
                context: "RegOpen/CreateKeyExW(Run)",
                detail: format!("WIN32_ERROR {}", open_status.0),
            });
        }

        let outcome = (|| {
            let current = query_raw_value(hkey, MANEKI_RUN_VALUE)?;
            apply_autostart_policy(
                current.as_ref(),
                desired_cmd,
                enabled,
                |bytes| {
                    // SAFETY: 仅写入本安装拥有的普通 `REG_SZ` 值。
                    let ws = unsafe {
                        RegSetValueExW(hkey, MANEKI_RUN_VALUE, Some(0), REG_SZ, Some(bytes))
                    };
                    if ws.is_ok() {
                        Ok(())
                    } else {
                        Err(PlatformError::WindowsApi {
                            context: "RegSetValueExW(Run)",
                            detail: format!("WIN32_ERROR {}", ws.0),
                        })
                    }
                },
                || {
                    // SAFETY: 仅删除已确认为本安装拥有的同名项。
                    let ds = unsafe { RegDeleteValueW(hkey, MANEKI_RUN_VALUE) };
                    if ds.is_ok() || ds == ERROR_FILE_NOT_FOUND {
                        Ok(())
                    } else {
                        Err(PlatformError::WindowsApi {
                            context: "RegDeleteValueW(Run)",
                            detail: format!("WIN32_ERROR {}", ds.0),
                        })
                    }
                },
            )
        })();

        // SAFETY: 关闭前面打开的注册表句柄。
        unsafe {
            let _ = RegCloseKey(hkey);
        }
        outcome
    }

    pub(super) fn monitor_at_point(point: PixelPoint) -> PlatformResult<MonitorMetrics> {
        // SAFETY: 只读查询显示器工作区与有效 DPI。
        unsafe {
            let hmon = MonitorFromPoint(
                POINT {
                    x: point.x,
                    y: point.y,
                },
                MONITOR_DEFAULTTONEAREST,
            );
            if hmon.is_invalid() {
                return Err(PlatformError::WindowsApi {
                    context: "MonitorFromPoint",
                    detail: "no monitor found".into(),
                });
            }
            let mut info = MONITORINFO {
                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                ..Default::default()
            };
            if !GetMonitorInfoW(hmon, &mut info).as_bool() {
                return Err(PlatformError::WindowsApi {
                    context: "GetMonitorInfoW",
                    detail: "failed to read monitor info".into(),
                });
            }
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let dpi = if GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y).is_ok()
                && dpi_x >= 96
            {
                dpi_x
            } else {
                96
            };
            Ok(MonitorMetrics {
                monitor_rect: PixelRect::from_ltrb(
                    info.rcMonitor.left,
                    info.rcMonitor.top,
                    info.rcMonitor.right,
                    info.rcMonitor.bottom,
                ),
                work_area: PixelRect::from_ltrb(
                    info.rcWork.left,
                    info.rcWork.top,
                    info.rcWork.right,
                    info.rcWork.bottom,
                ),
                dpi,
                scale_factor: dpi_to_scale(dpi),
                is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
            })
        }
    }

    pub(super) fn window_dpi(raw_hwnd: isize) -> u32 {
        if raw_hwnd == 0 {
            return 96;
        }
        // SAFETY: 对非空窗口句柄只读查询每显示器 DPI，无效句柄返回 0 时回退 96。
        let dpi = unsafe { GetDpiForWindow(HWND(raw_hwnd as *mut c_void)) };
        if dpi >= 96 {
            dpi
        } else {
            96
        }
    }

    pub(super) fn enable_per_monitor_dpi_awareness() -> bool {
        // SAFETY: 优先进程级设置，若进程已设定过（如宿主环境）则回退线程级设置。
        unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_ok()
                || !SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)
                    .0
                    .is_null()
        }
    }

    pub(super) fn last_input_idle_seconds() -> Option<u32> {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        // SAFETY: 只读查询上次系统输入时间滴答，不读取任何输入内容。
        unsafe {
            GetLastInputInfo(&mut info)
                .as_bool()
                .then(|| GetTickCount().wrapping_sub(info.dwTime) / 1000)
        }
    }

    fn read_private_usage_from_handle(handle: HANDLE) -> PlatformResult<u64> {
        let mut counters = PROCESS_MEMORY_COUNTERS_EX {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32,
            ..Default::default()
        };
        // SAFETY: Windows 文档明文规定将 `PROCESS_MEMORY_COUNTERS_EX*` 转为 `PROCESS_MEMORY_COUNTERS*`
        // 并传入 `sizeof(PROCESS_MEMORY_COUNTERS_EX)` 即可填充 `PrivateUsage`。
        unsafe {
            GetProcessMemoryInfo(
                handle,
                std::ptr::from_mut(&mut counters).cast::<PROCESS_MEMORY_COUNTERS>(),
                counters.cb,
            )
            .map_err(|e| PlatformError::WindowsApi {
                context: "GetProcessMemoryInfo",
                detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
            })?;
        }
        Ok(counters.PrivateUsage as u64)
    }

    pub(super) fn current_process_private_bytes() -> PlatformResult<u64> {
        // SAFETY: `GetCurrentProcess()` 返回伪句柄，无需关闭。
        let handle = unsafe { GetCurrentProcess() };
        read_private_usage_from_handle(handle)
    }

    pub(super) fn process_private_bytes(pid: u32) -> PlatformResult<u64> {
        // SAFETY: 仅申请 `PROCESS_QUERY_LIMITED_INFORMATION` 权限并在查询后立即关闭句柄。
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }
            .map_err(|e| PlatformError::WindowsApi {
                context: "OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)",
                detail: format!("HRESULT 0x{:08X}", e.code().0 as u32),
            })?;
        let res = read_private_usage_from_handle(handle);
        // SAFETY: 关闭前面成功打开的进程句柄。
        unsafe {
            let _ = CloseHandle(handle);
        }
        res
    }

    type PowerCallback = Arc<dyn Fn(PowerEvent) + Send + Sync>;

    struct PowerCallbackBox {
        cb: PowerCallback,
    }

    unsafe extern "system" fn power_callback(
        context: *const c_void,
        event_type: u32,
        _setting: *const c_void,
    ) -> u32 {
        if !context.is_null() {
            // SAFETY: `context` 指向 `Win32PowerRegistration` 持有的堆上 `PowerCallbackBox`，
            // 在 `PowerUnregisterSuspendResumeNotification` 返回前始终存活。
            let boxed = &*(context as *const PowerCallbackBox);
            if let Some(event) = classify_power_broadcast(event_type as usize) {
                (boxed.cb)(event);
            }
        }
        0
    }

    pub(super) struct Win32PowerRegistration {
        handle: HPOWERNOTIFY,
        params_ptr: *mut DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS,
        context_ptr: *mut PowerCallbackBox,
    }

    // SAFETY: `handle`、`params_ptr` 与 `context_ptr` 仅在注册与 `Drop` 注销时访问；回调本身满足 `Send + Sync`。
    unsafe impl Send for Win32PowerRegistration {}

    impl Win32PowerRegistration {
        pub(super) fn register(
            on_event: impl Fn(PowerEvent) + Send + Sync + 'static,
        ) -> PlatformResult<Self> {
            let context_ptr = Box::into_raw(Box::new(PowerCallbackBox {
                cb: Arc::new(on_event),
            }));
            // 必须堆分配 `DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS`，因为 `PowrProf` 会保存该指针直到注销！
            let params_ptr = Box::into_raw(Box::new(DEVICE_NOTIFY_SUBSCRIBE_PARAMETERS {
                Callback: Some(power_callback),
                Context: context_ptr.cast::<c_void>(),
            }));
            let mut raw_handle: *mut c_void = std::ptr::null_mut();
            // SAFETY: `params_ptr` 与 `context_ptr` 均为堆分配并存活至 `Drop` 调用注销完成后。
            let status = unsafe {
                PowerRegisterSuspendResumeNotification(
                    DEVICE_NOTIFY_CALLBACK,
                    HANDLE(params_ptr.cast::<c_void>()),
                    &mut raw_handle,
                )
            };
            if status.is_err() || raw_handle.is_null() {
                // SAFETY: 注册失败，立即回收未交付给系统的回调结构体与上下文。
                unsafe {
                    drop(Box::from_raw(params_ptr));
                    drop(Box::from_raw(context_ptr));
                }
                return Err(PlatformError::WindowsApi {
                    context: "PowerRegisterSuspendResumeNotification",
                    detail: format!("WIN32_ERROR {}", status.0),
                });
            }
            Ok(Self {
                handle: HPOWERNOTIFY(raw_handle as isize),
                params_ptr,
                context_ptr,
            })
        }
    }

    impl Drop for Win32PowerRegistration {
        fn drop(&mut self) {
            // SAFETY: 先等待系统注销回调，确保不会再触发 `power_callback`，再按逆序释放堆内存。
            unsafe {
                let _ = PowerUnregisterSuspendResumeNotification(self.handle);
                if !self.params_ptr.is_null() {
                    drop(Box::from_raw(self.params_ptr));
                    self.params_ptr = std::ptr::null_mut();
                }
                if !self.context_ptr.is_null() {
                    drop(Box::from_raw(self.context_ptr));
                    self.context_ptr = std::ptr::null_mut();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_resolution_and_setting_change_classification_work() {
        assert_eq!(
            resolve_theme(AppearanceMode::Auto, SystemTheme::Dark),
            SystemTheme::Dark
        );
        assert_eq!(
            resolve_theme(AppearanceMode::Auto, SystemTheme::Light),
            SystemTheme::Light
        );
        assert_eq!(
            resolve_theme(AppearanceMode::Light, SystemTheme::Dark),
            SystemTheme::Light
        );
        assert_eq!(
            resolve_theme(AppearanceMode::Dark, SystemTheme::Light),
            SystemTheme::Dark
        );

        assert!(is_theme_setting_change(Some("ImmersiveColorSet")));
        assert!(is_theme_setting_change(Some("immersivecolorset")));
        assert!(is_theme_setting_change(None));
        assert!(!is_theme_setting_change(Some("Environment")));
        assert!(is_motion_setting_change(0x1043, Some("Other")));
        assert!(is_motion_setting_change(0, Some("VisualEffects")));
        assert!(!is_motion_setting_change(0, Some("Environment")));
    }

    #[test]
    fn autostart_skips_trial_and_portable_modes_without_touching_registry() {
        let exe = Path::new(r"C:\Maneki\maneki-desktop.exe");
        assert!(autostart_allowed(AppRunMode::Standard));
        assert!(!autostart_allowed(AppRunMode::Trial));
        assert!(!autostart_allowed(AppRunMode::Portable));

        assert!(!autostart_enabled(exe, AppRunMode::Trial).unwrap());
        assert!(!autostart_enabled(exe, AppRunMode::Portable).unwrap());
        assert!(!set_autostart(exe, true, AppRunMode::Trial).unwrap());
        assert!(!set_autostart(exe, true, AppRunMode::Portable).unwrap());
    }

    #[test]
    fn autostart_policy_enforces_reg_sz_ownership_and_preserves_foreign_entries() {
        let desired =
            format_autostart_command(Path::new(r"C:\Program Files\Maneki\maneki.exe")).unwrap();
        assert_eq!(desired, r#""C:\Program Files\Maneki\maneki.exe""#);

        // 拒绝含引号或控制字符的可执行路径
        assert!(format_autostart_command(Path::new(r#"C:\bad"path\maneki.exe"#)).is_err());
        assert!(format_autostart_command(Path::new("C:\\bad\npath\\maneki.exe")).is_err());

        // 空槽位启用 -> 写入 REG_SZ
        let mut written = None;
        let mut deleted = false;
        assert!(apply_autostart_policy(
            None,
            &desired,
            true,
            |b| {
                written = Some(b.to_vec());
                Ok(())
            },
            || {
                deleted = true;
                Ok(())
            },
        )
        .unwrap());
        assert_eq!(
            written.as_deref(),
            Some(encode_reg_sz_bytes(&desired).as_slice())
        );
        assert!(!deleted);

        // 已属于本安装的 REG_SZ 关闭 -> 删除
        let owned_val = RawRegValue {
            value_type: REG_SZ_TYPE,
            data: encode_reg_sz_bytes(&desired),
        };
        assert!(!apply_autostart_policy(
            Some(&owned_val),
            &desired,
            false,
            |_| panic!("should not write"),
            || {
                deleted = true;
                Ok(())
            },
        )
        .unwrap());
        assert!(deleted);

        // 同文本但类型为 REG_EXPAND_SZ（2）视为外部项：启用报冲突，关闭不误删！
        let foreign_expand = RawRegValue {
            value_type: 2, // REG_EXPAND_SZ
            data: encode_reg_sz_bytes(&desired),
        };
        assert!(matches!(
            apply_autostart_policy(
                Some(&foreign_expand),
                &desired,
                true,
                |_| panic!("must not overwrite foreign entry"),
                || panic!("must not delete foreign entry"),
            ),
            Err(PlatformError::AutostartConflict)
        ));
        assert!(!apply_autostart_policy(
            Some(&foreign_expand),
            &desired,
            false,
            |_| panic!("must not write"),
            || panic!("must not delete foreign entry"),
        )
        .unwrap());
    }

    #[test]
    fn monitor_work_area_clamping_and_quadrant_placement_never_invert_or_overflow() {
        let work = PixelRect::from_ltrb(0, 0, 1920, 1032);
        // 右下越界夹取
        assert_eq!(
            clamp_rect_to_work_area(
                PixelRect {
                    x: 1800,
                    y: 950,
                    width: 348,
                    height: 420,
                },
                work
            ),
            PixelPoint {
                x: 1920 - 348,
                y: 1032 - 420,
            }
        );
        // 左上越界夹取（支持负坐标副屏）
        let left_screen = PixelRect::from_ltrb(-1920, 0, 0, 1032);
        assert_eq!(
            clamp_rect_to_work_area(
                PixelRect {
                    x: -2100,
                    y: -50,
                    width: 300,
                    height: 360,
                },
                left_screen
            ),
            PixelPoint { x: -1920, y: 0 }
        );
        // 超小屏幕绝不 panic
        let tiny = PixelRect::from_ltrb(48, 20, 300, 300);
        assert_eq!(
            clamp_rect_to_work_area(
                PixelRect {
                    x: 999,
                    y: 999,
                    width: 500,
                    height: 600,
                },
                tiny
            ),
            PixelPoint { x: 48, y: 20 }
        );

        // 4 象限避让：宠物在屏幕右缘时应自动放到左侧
        let pet_right_edge = PixelRect {
            x: 1650,
            y: 700,
            width: 224,
            height: 224,
        };
        let pos = clamp_flyout_quadrant(pet_right_edge, 348, 420, 12, work);
        assert_eq!(pos.x, 1650 - 12 - 348);
        assert!(pos.y >= work.y && pos.y + 420 <= work.bottom());

        // DPI 缩放换算
        assert!((dpi_to_scale(96) - 1.0).abs() < f64::EPSILON);
        assert!((dpi_to_scale(144) - 1.5).abs() < f64::EPSILON);
        assert_eq!(scale_dip(224, 96), 224);
        assert_eq!(scale_dip(224, 144), 336);
        assert_eq!(scale_dip(224, 0), 224);
    }

    #[test]
    fn power_broadcast_classification_and_generation_tracker() {
        let tracker = PowerGenerationTracker::new();
        assert_eq!(tracker.generation(), 0);
        assert_eq!(
            tracker.observe_wparam(PBT_APMSUSPEND_CODE),
            Some(PowerEvent::Suspend)
        );
        assert_eq!(tracker.generation(), 1);
        assert_eq!(
            tracker.observe_wparam(PBT_APMRESUMEAUTOMATIC_CODE),
            Some(PowerEvent::ResumeAutomatic)
        );
        assert_eq!(tracker.generation(), 2);
        assert_eq!(
            tracker.observe_wparam(PBT_APMRESUMESUSPEND_CODE),
            Some(PowerEvent::ResumeUser)
        );
        assert_eq!(tracker.generation(), 3);
        // 电源设置变更不计入休眠/唤醒代际
        assert_eq!(
            tracker.observe_wparam(PBT_POWERSETTINGCHANGE_CODE),
            Some(PowerEvent::PowerSettingChange)
        );
        assert_eq!(tracker.generation(), 3);
        assert_eq!(tracker.observe_wparam(0x9999), None);
        assert_eq!(tracker.generation(), 3);
    }

    #[cfg(windows)]
    #[test]
    fn live_windows_system_queries_succeed_safely() {
        let private_bytes = current_process_private_bytes().expect("PrivateUsage query failed");
        assert!(
            private_bytes > 0,
            "current process private bytes should be > 0, got {private_bytes}"
        );
        let by_pid = process_private_bytes(std::process::id()).expect("pid memory query failed");
        assert!(by_pid > 0);

        let theme = detect_windows_theme();
        assert!(matches!(theme, SystemTheme::Light | SystemTheme::Dark));

        // 仅验证无 panic 且返回确定布尔值
        let _reduced = is_reduce_motion_enabled();

        let monitor = monitor_at_point(PixelPoint { x: 0, y: 0 }).expect("monitor query failed");
        assert!(monitor.work_area.width > 0 && monitor.work_area.height > 0);
        assert!(monitor.dpi >= 96 && monitor.scale_factor >= 1.0);

        // 验证可安全注册并 RAII 卸载电源通知
        let reg = PowerNotificationRegistration::register(|_| {})
            .expect("power notification register failed");
        drop(reg);
    }
}
