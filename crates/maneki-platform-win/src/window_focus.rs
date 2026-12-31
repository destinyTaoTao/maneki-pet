//! 由 `HostRegistry` 驱动的 Windows L1 只读切窗聚焦与 Codex 官方协议直达。
//!
//! 安全与行为不变量（见 `docs/architecture.md §4.1、§4.2、§10.7`）：
//! - 宿主白名单、首选/允许进程名、待剥离应用标题后缀与 Codex 包族全部来自
//!   [`maneki_core::host_registry::HostRegistry`]，零重复硬编码；
//! - Codex 线程直达仅接受 RFC 4122/9562 规范 UUID（[`is_codex_thread_uuid`]），先核验官方
//!   Codex 包族声明支持该协议，再绑定该包族安全交接（不信任第三方协议劫持）；
//! - PID 祖先链追溯（`CreateToolhelp32Snapshot`，最多 12 层）强制启用 `focusPidAt` 创建时间护栏
//!   （`GetProcessTimes`）：缺少时间戳、进程创建时间晚于 `focusPidAt`、或父进程晚于子进程时一律拒信；
//! - 窗口标题匹配前剥离宿主后缀与管理员前后缀，保留真实同名项目目录（如 `code` / `cursor`），
//!   拒绝空白/欢迎/中性标题；存在 ≥2 个同等最高分候选时返回 [`FocusOutcome::Ambiguous`] 交由 UI 展示回退卡；
//! - 仅恢复最小化并切至前台（含临时 `AttachThreadInput` 辅助并严格成对解除），绝不启动新进程或注入键鼠输入。

use std::collections::HashMap;

use maneki_core::host_registry::{
    focus_spec_for_app, HostRegistry, WindowFocusSpec, TERMINAL_TITLE_SUFFIXES,
};
use maneki_core::observation::{is_codex_thread_uuid, FocusHintApp, FOCUS_HINT_APPS};
use maneki_core::security::is_control_or_bidi_char;
use serde::{Deserialize, Serialize};

/// 进程树向上追溯最大层数（见 `docs/architecture.md §4.2`）。
pub const MAX_ANCESTOR_HOPS: usize = 12;

/// 默认 Codex 官方线程协议前缀（可被 `HostRegistry` 覆盖）。
const DEFAULT_CODEX_URI_PREFIX: &str = "codex://threads/";

/// L1 切窗聚焦请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostFocusRequest {
    pub host: String,
    #[serde(default)]
    pub project_name: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub focus_pid_at: Option<u64>,
    #[serde(default)]
    pub app: Option<String>,
}

/// 切窗命中方式（用于桌面轻反馈与诊断，绝不含路径或正文）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FocusMethod {
    CodexProtocol,
    PidAncestor,
    ProjectTitle,
}

/// L1 切窗聚焦结果（显式区分歧义、未找到与激活失败，供 UI 渲染单屏回退卡片）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum FocusOutcome {
    /// 成功聚焦唯一匹配窗口或将 Codex 协议交接给官方宿主。
    Focused { via: FocusMethod },
    /// 存在多个同等最高分候选窗口，拒绝按 Z 序盲切。
    Ambiguous { count: usize },
    /// 未找到满足白名单与项目/进程条件的可聚焦窗口。
    NotFound,
    /// 请求字段不合法（未知宿主、非法项目名、零 PID 等）。
    InvalidRequest,
    /// 候选窗口在激活瞬间失效、变更或系统拒绝切换前台。
    ActivationFailed,
    /// 目标协议在当前机器不可用（如未安装官方 Codex）。
    ProtocolUnavailable,
    /// 非 Windows 平台不支持。
    Unsupported,
}

impl FocusOutcome {
    /// 是否成功聚焦。
    pub const fn is_focused(&self) -> bool {
        matches!(self, Self::Focused { .. })
    }
}

/// 内部窗口枚举候选快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WindowCandidate {
    pub(crate) pid: u32,
    pub(crate) exe_lower: String,
    pub(crate) title: String,
}

/// 内部窗口筛选结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowPick {
    Unique { index: usize, via: FocusMethod },
    Ambiguous { count: usize },
    NotFound,
}

/// 构造 Codex 官方线程直达 URI（仅接受规范 UUID，拒绝注入查询串/路径/新会话路由）。
pub fn codex_thread_uri(session_id: &str) -> Option<String> {
    codex_thread_uri_with_registry(&HostRegistry::builtin(), session_id)
}

/// 使用指定 `HostRegistry` 构造 Codex 官方线程直达 URI。
pub fn codex_thread_uri_with_registry(registry: &HostRegistry, session_id: &str) -> Option<String> {
    if !is_codex_thread_uuid(session_id) {
        return None;
    }
    let prefix = registry
        .get("codex")
        .and_then(|s| s.window_focus.protocol_uri_prefix.as_deref())
        .unwrap_or(DEFAULT_CODEX_URI_PREFIX);
    Some(format!("{prefix}{}", session_id.to_ascii_lowercase()))
}

/// 校验 L1 切窗请求合法性（宿主由 `HostRegistry` 驱动，拒绝非法项目名与零 PID）。
pub fn validate_focus_request(registry: &HostRegistry, req: &HostFocusRequest) -> bool {
    if !registry.contains(&req.host) {
        return false;
    }
    if let Some(app) = req.app.as_deref() {
        if FocusHintApp::parse(app).is_none() {
            return false;
        }
    }
    if req.pid == Some(0) {
        return false;
    }
    if let Some(project) = req.project_name.as_deref() {
        if project.encode_utf16().count() > 80
            || project
                .chars()
                .any(|c| c == '\\' || c == '/' || is_control_or_bidi_char(c))
        {
            return false;
        }
    }
    true
}

/// 规范化项目名用于标题匹配；空白与占位名称不可作为定位依据。
fn normalized_project_token(project_name: Option<&str>) -> Option<String> {
    let trimmed = project_name?.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("unknown-project")
        || trimmed == "Cursor 工作区"
    {
        return None;
    }
    Some(trimmed.to_ascii_lowercase())
}

/// 从 `HostRegistry` 及内置 `FocusHintApp` 收集某可执行文件对应的待剥离应用标题后缀。
fn title_suffixes_for_exe(registry: &HostRegistry, exe_lower: &str) -> Vec<String> {
    fn push_unique(list: &mut Vec<String>, s: &str) {
        if !list.iter().any(|existing| existing == s) {
            list.push(s.to_string());
        }
    }

    let mut suffixes = Vec::new();

    for spec in registry.all() {
        if spec
            .window_focus
            .preferred_exes
            .iter()
            .any(|e| e == exe_lower)
        {
            for suffix in &spec.window_focus.title_suffixes {
                push_unique(&mut suffixes, suffix);
            }
        }
    }
    for &app in FOCUS_HINT_APPS {
        let spec = focus_spec_for_app(app);
        if spec.preferred_exes.iter().any(|e| e == exe_lower) {
            for suffix in &spec.title_suffixes {
                push_unique(&mut suffixes, suffix);
            }
        }
    }

    if suffixes.is_empty() {
        for &suffix in TERMINAL_TITLE_SUFFIXES {
            push_unique(&mut suffixes, suffix);
        }
    }
    suffixes
}

/// 剥离窗口标题中的管理员标记与宿主应用名段，保留真实项目目录名，并拒绝中性/空白标题。
///
/// 传入 `title_lower` 应为已转小写的窗口标题（ASCII 小写）。
pub fn strip_app_title_suffix<'a>(
    registry: &HostRegistry,
    exe_lower: &str,
    title_lower: &'a str,
) -> &'a str {
    const SEPARATORS: [&str; 5] = [" - ", " — ", " – ", " | ", " · "];

    let title = title_lower.trim();
    let title = ["administrator: ", "管理员: ", "管理员："]
        .iter()
        .find_map(|prefix| title.strip_prefix(*prefix))
        .unwrap_or(title)
        .trim_start();
    let title = title
        .strip_suffix(" [administrator]")
        .or_else(|| title.strip_suffix(" [管理员]"))
        .unwrap_or(title)
        .trim();

    if title.is_empty() {
        return "";
    }

    let suffixes = title_suffixes_for_exe(registry, exe_lower);
    let stem = exe_lower.strip_suffix(".exe").unwrap_or(exe_lower);
    let mut project = title;

    for label in suffixes.iter().map(String::as_str).chain([stem, exe_lower]) {
        if title == label {
            return "";
        }
        if let Some(head) = title.strip_suffix(label) {
            if let Some(prefix) = SEPARATORS.iter().find_map(|sep| head.strip_suffix(*sep)) {
                project = prefix.trim();
                break;
            }
        }
        if let Some(tail) = title.strip_prefix(label) {
            if let Some(suffix) = SEPARATORS.iter().find_map(|sep| tail.strip_prefix(*sep)) {
                project = suffix.trim();
                break;
            }
        }
    }

    if is_neutral_window_title(project) {
        ""
    } else {
        project
    }
}

/// 判断剥离后缀后的标题是否为无项目意义的空白/欢迎/中性标题。
pub fn is_neutral_window_title(title_lower: &str) -> bool {
    matches!(
        title_lower.trim(),
        "" | "welcome"
            | "欢迎"
            | "欢迎使用"
            | "untitled"
            | "无标题"
            | "new window"
            | "新建窗口"
            | "get started"
            | "开始"
    )
}

/// 判断项目名是否作为独立词元出现在标题中，防止把 `river` 误匹配到 `river-old` 或 `driver`。
pub fn title_matches_project(stripped_title_lower: &str, project_lower: &str) -> bool {
    if stripped_title_lower.is_empty() || project_lower.is_empty() {
        return false;
    }
    let is_token_part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    stripped_title_lower
        .match_indices(project_lower)
        .any(|(start, matched)| {
            !stripped_title_lower[..start]
                .chars()
                .next_back()
                .is_some_and(is_token_part)
                && !stripped_title_lower[start + matched.len()..]
                    .chars()
                    .next()
                    .is_some_and(is_token_part)
        })
}

/// 按 `focusPidAt` 创建时间护栏验证进程祖先链（最多 [`MAX_ANCESTOR_HOPS`] 层）。
///
/// 拒绝规则：
/// - `observed_at == 0`：缺少有效观测时刻，返回空链；
/// - 进程不在 `parent_of` 快照中或无法读取创建时间：立即中止；
/// - 进程创建时间 `> latest`（首跳晚于 `focusPidAt`，或父进程晚于子进程，说明 PID 已复用）：立即中止；
/// - 出现环路或达到 12 层上限：立即中止。
pub fn verified_ancestor_chain(
    start_pid: u32,
    observed_at: u64,
    parent_of: &HashMap<u32, u32>,
    created_at_ms: impl Fn(u32) -> Option<u64>,
) -> Vec<u32> {
    if start_pid == 0 || observed_at == 0 {
        return Vec::new();
    }
    let mut chain = Vec::with_capacity(MAX_ANCESTOR_HOPS);
    let mut current = start_pid;
    let mut latest = observed_at;

    for _ in 0..MAX_ANCESTOR_HOPS {
        if current == 0 || chain.contains(&current) {
            break;
        }
        let Some(&parent) = parent_of.get(&current) else {
            break;
        };
        let Some(created) = created_at_ms(current) else {
            break;
        };
        // PID 可能已被系统回收复用：目标不能晚于观测时刻，父进程也不能晚于子进程。
        if created > latest {
            break;
        }
        chain.push(current);
        latest = created;
        current = parent;
    }
    chain
}

/// 在白名单可见窗口候选中按优先级挑选唯一目标，多个同等最高分返回 [`WindowPick::Ambiguous`]。
pub(crate) fn pick_best_window(
    candidates: &[WindowCandidate],
    ancestor_pids: &[u32],
    req: &HostFocusRequest,
    self_pid: u32,
    registry: &HostRegistry,
) -> WindowPick {
    let project = normalized_project_token(req.project_name.as_deref());
    let parsed_app = req.app.as_deref().and_then(FocusHintApp::parse);
    let spec: WindowFocusSpec = registry.focus_spec_for(&req.host, parsed_app);

    let mut highest_score = 0usize;
    let mut best_index: Option<usize> = None;
    let mut best_via = FocusMethod::ProjectTitle;
    let mut tie_count = 0usize;

    for (idx, cand) in candidates.iter().enumerate() {
        let exe = cand.exe_lower.as_str();
        if cand.pid == self_pid
            || cand.title.trim().is_empty()
            || !spec.allowed_exes.iter().any(|allowed| allowed == exe)
        {
            continue;
        }

        let title_lower = cand.title.to_ascii_lowercase();
        let stripped = strip_app_title_suffix(registry, exe, &title_lower);
        let title_hit = project
            .as_deref()
            .is_some_and(|p| title_matches_project(stripped, p));
        let is_primary = spec.preferred_exes.iter().any(|pref| pref == exe);

        let (score, via) =
            if let Some(depth) = ancestor_pids.iter().position(|&pid| pid == cand.pid) {
                (
                    1000usize.saturating_sub(depth * 10)
                        + usize::from(title_hit) * 5
                        + usize::from(is_primary),
                    FocusMethod::PidAncestor,
                )
            } else if title_hit {
                (500 + usize::from(is_primary), FocusMethod::ProjectTitle)
            } else {
                continue;
            };

        if score > highest_score {
            highest_score = score;
            best_index = Some(idx);
            best_via = via;
            tie_count = 1;
        } else if score == highest_score {
            tie_count += 1;
            best_index = None;
        }
    }

    match (tie_count, best_index) {
        (0, _) => WindowPick::NotFound,
        (1, Some(index)) => WindowPick::Unique {
            index,
            via: best_via,
        },
        (count, _) => WindowPick::Ambiguous { count },
    }
}

/// 查询当前 Windows 设备是否安装了官方 Codex 包族并支持 `codex://threads/<uuid>` 协议。
pub fn can_open_codex_thread() -> bool {
    can_open_codex_thread_with_registry(&HostRegistry::builtin())
}

/// 使用指定 `HostRegistry` 查询官方 Codex 线程协议是否可用。
pub fn can_open_codex_thread_with_registry(registry: &HostRegistry) -> bool {
    #[cfg(windows)]
    {
        let Some(pkg) = registry
            .get("codex")
            .and_then(|s| s.window_focus.protocol_package_family.as_deref())
        else {
            return false;
        };
        let Some(probe) =
            codex_thread_uri_with_registry(registry, "00000000-0000-4000-8000-000000000000")
        else {
            return false;
        };
        native::supports_codex_uri(&probe, pkg).unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        let _ = registry;
        false
    }
}

/// 通过官方 Codex 包族校验后安全打开 `codex://threads/<uuid>` 会话。
pub fn open_codex_thread(session_id: &str) -> FocusOutcome {
    open_codex_thread_with_registry(&HostRegistry::builtin(), session_id)
}

/// 使用指定 `HostRegistry` 校验并打开 Codex 官方线程 URI。
pub fn open_codex_thread_with_registry(registry: &HostRegistry, session_id: &str) -> FocusOutcome {
    let Some(uri) = codex_thread_uri_with_registry(registry, session_id) else {
        return FocusOutcome::InvalidRequest;
    };
    #[cfg(windows)]
    {
        let Some(pkg) = registry
            .get("codex")
            .and_then(|s| s.window_focus.protocol_package_family.as_deref())
        else {
            return FocusOutcome::ProtocolUnavailable;
        };
        native::launch_codex_uri(&uri, pkg)
    }
    #[cfg(not(windows))]
    {
        let _ = uri;
        FocusOutcome::Unsupported
    }
}

/// 使用内置 `HostRegistry` 执行只读 L1 宿主窗口聚焦。
pub fn focus_host_window(req: &HostFocusRequest) -> FocusOutcome {
    focus_host_window_with_registry(&HostRegistry::builtin(), req)
}

/// 使用指定 `HostRegistry` 执行只读 L1 宿主窗口聚焦。
pub fn focus_host_window_with_registry(
    registry: &HostRegistry,
    req: &HostFocusRequest,
) -> FocusOutcome {
    if !validate_focus_request(registry, req) {
        return FocusOutcome::InvalidRequest;
    }
    #[cfg(windows)]
    {
        native::focus_host(registry, req)
    }
    #[cfg(not(windows))]
    {
        FocusOutcome::Unsupported
    }
}

#[cfg(windows)]
mod native {
    use super::{
        pick_best_window, verified_ancestor_chain, FocusMethod, FocusOutcome, HostFocusRequest,
        WindowCandidate, WindowPick,
    };
    use crate::ComGuard;
    use maneki_core::host_registry::HostRegistry;
    use maneki_core::observation::FocusHintApp;
    use std::collections::HashMap;
    use windows::core::{BOOL, HSTRING, PWSTR};
    use windows::Foundation::Uri;
    use windows::System::{
        LaunchQuerySupportStatus, LaunchQuerySupportType, Launcher, LauncherOptions,
    };
    use windows::Win32::Foundation::{CloseHandle, FILETIME, HWND, LPARAM, RECT};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::System::Threading::{
        AttachThreadInput, GetCurrentThreadId, GetProcessTimes, OpenProcess,
        QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        BringWindowToTop, EnumWindows, GetForegroundWindow, GetWindowLongW, GetWindowRect,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow,
        ShowWindow, GWL_EXSTYLE, SW_RESTORE, WS_EX_TOOLWINDOW,
    };

    /// 查询官方包族是否声明支持指定 `codex://` URI（只读，不启动宿主）。
    pub(super) fn supports_codex_uri(
        uri_str: &str,
        package_family: &str,
    ) -> windows::core::Result<bool> {
        let _com = ComGuard::init_mta().map_err(|_| windows::core::Error::from_thread())?;
        let uri = Uri::CreateUri(&HSTRING::from(uri_str))?;
        let status = Launcher::QueryUriSupportWithPackageFamilyNameAsync(
            &uri,
            LaunchQuerySupportType::Uri,
            &HSTRING::from(package_family),
        )?
        .join()?;
        Ok(status == LaunchQuerySupportStatus::Available)
    }

    /// 先验证官方 Codex 包族支持，再使用 `LauncherOptions.SetTargetApplicationPackageFamilyName`
    /// 将 URI 严格定向交接给官方 Codex 包族（比裸 `ShellExecuteW` 更安全，彻底杜绝协议劫持）。
    pub(super) fn launch_codex_uri(uri_str: &str, package_family: &str) -> FocusOutcome {
        let Ok(_com) = ComGuard::init_mta() else {
            return FocusOutcome::ProtocolUnavailable;
        };
        let Ok(uri) = Uri::CreateUri(&HSTRING::from(uri_str)) else {
            return FocusOutcome::InvalidRequest;
        };
        let supported = Launcher::QueryUriSupportWithPackageFamilyNameAsync(
            &uri,
            LaunchQuerySupportType::Uri,
            &HSTRING::from(package_family),
        )
        .and_then(|op| op.join())
        .map(|s| s == LaunchQuerySupportStatus::Available)
        .unwrap_or(false);
        if !supported {
            return FocusOutcome::ProtocolUnavailable;
        }
        let Ok(options) = LauncherOptions::new() else {
            return FocusOutcome::ActivationFailed;
        };
        if options
            .SetTargetApplicationPackageFamilyName(&HSTRING::from(package_family))
            .is_err()
        {
            return FocusOutcome::ActivationFailed;
        }
        match Launcher::LaunchUriWithOptionsAsync(&uri, &options).and_then(|op| op.join()) {
            Ok(true) => FocusOutcome::Focused {
                via: FocusMethod::CodexProtocol,
            },
            _ => FocusOutcome::ActivationFailed,
        }
    }

    /// 读取目标进程创建时间（UTC 毫秒，用于防止 PID 复用导致误切窗）。
    pub(super) fn process_created_at_ms(pid: u32) -> Option<u64> {
        if pid == 0 {
            return None;
        }
        // SAFETY: 以最小只读权限 `PROCESS_QUERY_LIMITED_INFORMATION` 打开进程并在函数内关闭句柄。
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut created = FILETIME::default();
            let mut exited = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            let res = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
            let _ = CloseHandle(handle);
            res.ok()?;
            // FILETIME 为自 1601-01-01 起的 100ns 计数；减去 1601→1970 毫秒偏移对齐 Unix UTC 毫秒。
            let ticks =
                (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
            (ticks / 10_000).checked_sub(11_644_473_600_000)
        }
    }

    fn collect_ancestor_pids(start_pid: u32, observed_at: u64) -> Vec<u32> {
        let mut parent_of = HashMap::new();
        // SAFETY: 仅枚举本机进程快照读取 PID / PPID 映射，随后立即关闭快照句柄。
        unsafe {
            let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
                return Vec::new();
            };
            let mut entry = PROCESSENTRY32W {
                dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
                ..Default::default()
            };
            if Process32FirstW(snap, &mut entry).is_ok() {
                loop {
                    parent_of.insert(entry.th32ProcessID, entry.th32ParentProcessID);
                    if Process32NextW(snap, &mut entry).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        verified_ancestor_chain(start_pid, observed_at, &parent_of, process_created_at_ms)
    }

    fn process_exe_lower(pid: u32, cache: &mut HashMap<u32, String>) -> String {
        if let Some(existing) = cache.get(&pid) {
            return existing.clone();
        }
        // SAFETY: 只读查询进程可执行文件名，不留存完整路径，不对外泄露路径。
        let name = unsafe {
            let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                cache.insert(pid, String::new());
                return String::new();
            };
            let mut buf = [0u16; 512];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                handle,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(handle);
            if ok && len > 0 {
                let full = String::from_utf16_lossy(&buf[..len as usize]);
                full.rsplit(['\\', '/'])
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase()
            } else {
                String::new()
            }
        };
        cache.insert(pid, name.clone());
        name
    }

    fn window_title(hwnd: HWND) -> Option<String> {
        let mut buf = [0u16; 257];
        // SAFETY: 写入本栈固定大小 UTF-16 缓冲，返回复制字符数不含 NUL。
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        (copied > 0).then(|| String::from_utf16_lossy(&buf[..copied as usize]))
    }

    struct EnumState<'a> {
        allowed: &'a [String],
        windows: Vec<(HWND, WindowCandidate)>,
        exe_cache: HashMap<u32, String>,
    }

    unsafe extern "system" fn enum_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }
        let mut rect = RECT::default();
        if !IsIconic(hwnd).as_bool()
            && GetWindowRect(hwnd, &mut rect).is_ok()
            && (rect.right - rect.left < 80 || rect.bottom - rect.top < 40)
        {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 {
            return BOOL(1);
        }
        // SAFETY: `lparam` 指向 `focus_host` 栈上活着的 `EnumState`，同步回调期间独占访问。
        let state = &mut *(lparam.0 as *mut EnumState<'_>);
        let exe_lower = process_exe_lower(pid, &mut state.exe_cache);
        if !state.allowed.iter().any(|allowed| allowed == &exe_lower) {
            return BOOL(1);
        }
        let Some(title) = window_title(hwnd) else {
            return BOOL(1);
        };
        state.windows.push((
            hwnd,
            WindowCandidate {
                pid,
                exe_lower,
                title,
            },
        ));
        BOOL(1)
    }

    fn activate_window(hwnd: HWND) -> bool {
        // SAFETY: 仅恢复最小化窗口并尝试切至前台；临时附加线程输入队列后严格成对解除，绝不注入输入。
        unsafe {
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let fg = GetForegroundWindow();
            let cur_tid = GetCurrentThreadId();
            let fg_tid = if !fg.0.is_null() {
                GetWindowThreadProcessId(fg, None)
            } else {
                0
            };
            let target_tid = GetWindowThreadProcessId(hwnd, None);
            let attached_fg = fg_tid != 0
                && fg_tid != cur_tid
                && AttachThreadInput(cur_tid, fg_tid, true).as_bool();
            let attached_target = target_tid != 0
                && target_tid != cur_tid
                && target_tid != fg_tid
                && AttachThreadInput(cur_tid, target_tid, true).as_bool();

            let _ = BringWindowToTop(hwnd);
            let focused = SetForegroundWindow(hwnd).as_bool();

            if attached_target {
                let _ = AttachThreadInput(cur_tid, target_tid, false);
            }
            if attached_fg {
                let _ = AttachThreadInput(cur_tid, fg_tid, false);
            }
            focused || GetForegroundWindow() == hwnd
        }
    }

    pub(super) fn focus_host(registry: &HostRegistry, req: &HostFocusRequest) -> FocusOutcome {
        // 缺少 `focusPidAt` 时绝不信任 `pid`（强制时间护栏）。
        let ancestors = req
            .pid
            .zip(req.focus_pid_at)
            .filter(|&(_, stamp)| stamp > 0)
            .map(|(pid, stamp)| collect_ancestor_pids(pid, stamp))
            .unwrap_or_default();

        let parsed_app = req.app.as_deref().and_then(FocusHintApp::parse);
        let spec = registry.focus_spec_for(&req.host, parsed_app);
        let mut state = EnumState {
            allowed: &spec.allowed_exes,
            windows: Vec::new(),
            exe_cache: HashMap::new(),
        };

        // SAFETY: `EnumWindows` 同步调用 `enum_window_proc`，`state` 在调用返回前始终有效。
        unsafe {
            let _ = EnumWindows(
                Some(enum_window_proc),
                LPARAM(std::ptr::from_mut(&mut state) as isize),
            );
        }

        let candidates: Vec<WindowCandidate> =
            state.windows.iter().map(|(_, cand)| cand.clone()).collect();
        let (index, via) =
            match pick_best_window(&candidates, &ancestors, req, std::process::id(), registry) {
                WindowPick::Unique { index, via } => (index, via),
                WindowPick::Ambiguous { count } => return FocusOutcome::Ambiguous { count },
                WindowPick::NotFound => return FocusOutcome::NotFound,
            };

        let (hwnd, candidate) = &state.windows[index];
        // TOCTOU 复核：激活前确认窗口仍属于原进程、可见且标题未变。
        let mut current_pid = 0u32;
        // SAFETY: 只读查询窗口所属 PID 与可见性。
        unsafe { GetWindowThreadProcessId(*hwnd, Some(&mut current_pid)) };
        let still_matches = current_pid == candidate.pid
            && unsafe { IsWindowVisible(*hwnd) }.as_bool()
            && window_title(*hwnd).as_deref() == Some(candidate.title.as_str());

        if !still_matches {
            return FocusOutcome::ActivationFailed;
        }
        if activate_window(*hwnd) {
            FocusOutcome::Focused { via }
        } else {
            FocusOutcome::ActivationFailed
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cand(pid: u32, exe: &str, title: &str) -> WindowCandidate {
        WindowCandidate {
            pid,
            exe_lower: exe.to_string(),
            title: title.to_string(),
        }
    }

    #[test]
    fn codex_uuid_validation_accepts_only_canonical_rfc_uuids() {
        let id = "019DEABC-0000-7000-ABCD-000000000000";
        assert_eq!(
            codex_thread_uri(id).as_deref(),
            Some("codex://threads/019deabc-0000-7000-abcd-000000000000")
        );
        for invalid in [
            "new",
            "wake",
            "019deabc00007000abcd000000000000",
            "019deabc-0000-7000-0bcd-000000000000",
            "019deabc-0000-9000-abcd-000000000000",
            "019deabc-0000-z000-abcd-000000000000",
            &format!("{id}?prompt=x"),
            &format!("{id}\n"),
            &format!("/{id}"),
        ] {
            assert!(
                codex_thread_uri(invalid).is_none(),
                "should reject {invalid}"
            );
        }
    }

    #[test]
    fn focus_pid_at_guard_rejects_missing_timestamp_reused_pid_and_newer_parent() {
        let parents = HashMap::from([(11, 22), (22, 33), (33, 0)]);

        // 缺少或零时刻直接拒绝
        assert!(verified_ancestor_chain(11, 0, &parents, |_| Some(10)).is_empty());
        // 目标进程晚于 focusPidAt（进程重建/PID 复用）
        assert!(verified_ancestor_chain(11, 9, &parents, |_| Some(10)).is_empty());
        // 无法读取创建时间
        assert!(verified_ancestor_chain(11, 10, &parents, |_| None).is_empty());
        // 父进程 22 晚于子进程 11 创建 -> 在 11 处截断，绝不采信 22/33
        assert_eq!(
            verified_ancestor_chain(11, 10, &parents, |p| Some(if p == 11 { 9 } else { 10 })),
            vec![11]
        );
        // 正常时间单调链
        assert_eq!(
            verified_ancestor_chain(11, 10, &parents, |p| Some(match p {
                11 => 10,
                22 => 8,
                33 => 5,
                _ => 1,
            })),
            vec![11, 22, 33]
        );
        // 环路保护
        let cyclic = HashMap::from([(1, 2), (2, 1)]);
        assert_eq!(
            verified_ancestor_chain(1, 100, &cyclic, |_| Some(50)),
            vec![1, 2]
        );
        // 12 层跳数上限保护
        let mut deep = HashMap::new();
        for pid in 1u32..=20 {
            deep.insert(pid, pid + 1);
        }
        deep.insert(21, 0);
        let chain = verified_ancestor_chain(1, 100, &deep, |_| Some(50));
        assert_eq!(chain.len(), MAX_ANCESTOR_HOPS);
    }

    #[cfg(windows)]
    #[test]
    fn reads_real_current_process_birth_time() {
        let birth = native::process_created_at_ms(std::process::id());
        assert!(birth.is_some_and(|ms| ms > 1_500_000_000_000));
    }

    #[test]
    fn strips_app_suffixes_rejects_neutral_titles_and_preserves_real_project_names() {
        let reg = HostRegistry::builtin();

        for (exe, project, title) in [
            ("code.exe", "code", "Welcome - Visual Studio Code"),
            ("code.exe", "welcome", "Welcome - Visual Studio Code"),
            (
                "code - insiders.exe",
                "studio",
                "other - Visual Studio Code - Insiders",
            ),
            (
                "code.exe",
                "code",
                "README.md — unrelated — Visual Studio Code [Administrator]",
            ),
            ("cursor.exe", "Cursor", "other-repo - Cursor"),
            ("windsurf.exe", "windsurf", "Windsurf"),
            ("codex.exe", "codex", "Codex"),
            ("codex.exe", "codex", "Codex - other"),
            ("code.exe", "code", "Visual Studio Code — other"),
            (
                "windowsterminal.exe",
                "powershell",
                "管理员: Windows PowerShell",
            ),
            ("pwsh.exe", "powershell", "Administrator: PowerShell"),
            ("dsh-desktop.exe", "dsh", "other | dsh"),
            ("windowsterminal.exe", "terminal", "Windows Terminal"),
            ("pwsh.exe", "powershell", "PowerShell"),
            ("code.exe", "untitled", "Untitled - Visual Studio Code"),
            ("code.exe", "无标题", "无标题 - Visual Studio Code"),
        ] {
            let req = HostFocusRequest {
                host: "claude-code".into(),
                project_name: Some(project.into()),
                pid: None,
                focus_pid_at: None,
                app: None,
            };
            let windows = vec![cand(101, exe, title)];
            assert_eq!(
                pick_best_window(&windows, &[], &req, 999, &reg),
                WindowPick::NotFound,
                "neutral/suffix-only title should not match: {exe} / {title}"
            );
            // 通过经验证的 PID 祖先链仍可命中
            assert_eq!(
                pick_best_window(&windows, &[101], &req, 999, &reg),
                WindowPick::Unique {
                    index: 0,
                    via: FocusMethod::PidAncestor,
                }
            );
        }

        // 真实目录名恰叫 code / cursor / codex / terminal 时必须保留匹配
        for (exe, project, title) in [
            ("code.exe", "code", "src.ts - code - Visual Studio Code"),
            ("cursor.exe", "cursor", "cursor - Cursor"),
            ("cursor.exe", "River", "Cursor — River"),
            ("codex.exe", "codex", r"D:\work\codex - Codex"),
            (
                "windowsterminal.exe",
                "terminal",
                r"C:\work\terminal - PowerShell",
            ),
        ] {
            let req = HostFocusRequest {
                host: "claude-code".into(),
                project_name: Some(project.into()),
                pid: None,
                focus_pid_at: None,
                app: None,
            };
            let windows = vec![cand(101, exe, title)];
            assert_eq!(
                pick_best_window(&windows, &[], &req, 999, &reg),
                WindowPick::Unique {
                    index: 0,
                    via: FocusMethod::ProjectTitle,
                },
                "real project name should match: {exe} / {title}"
            );
        }
    }

    #[test]
    fn returns_explicit_ambiguous_count_when_multiple_equal_candidates_exist() {
        let reg = HostRegistry::builtin();
        let req = HostFocusRequest {
            host: "cursor".into(),
            project_name: Some("river".into()),
            pid: Some(22),
            focus_pid_at: Some(1_760_000_000_000),
            app: Some("cursor".into()),
        };
        let two_equal = vec![
            cand(22, "cursor.exe", "main.ts - river - Cursor"),
            cand(22, "cursor.exe", "app.ts - river - Cursor"),
        ];
        assert_eq!(
            pick_best_window(&two_equal, &[22], &req, 999, &reg),
            WindowPick::Ambiguous { count: 2 }
        );
        assert_eq!(
            pick_best_window(&two_equal, &[], &req, 999, &reg),
            WindowPick::Ambiguous { count: 2 }
        );

        let three_equal = vec![
            cand(22, "cursor.exe", "a.ts - river - Cursor"),
            cand(23, "cursor.exe", "b.ts - river - Cursor"),
            cand(24, "cursor.exe", "c.ts - river - Cursor"),
        ];
        assert_eq!(
            pick_best_window(&three_equal, &[], &req, 999, &reg),
            WindowPick::Ambiguous { count: 3 }
        );

        // 完整词元匹配消除 river-old 误伤，唯一命中 river
        let partial = vec![
            cand(23, "cursor.exe", "river-old - Cursor"),
            cand(24, "cursor.exe", "river - Cursor"),
        ];
        assert_eq!(
            pick_best_window(&partial, &[], &req, 999, &reg),
            WindowPick::Unique {
                index: 1,
                via: FocusMethod::ProjectTitle,
            }
        );
    }

    #[test]
    fn validates_focus_request_against_host_registry() {
        let reg = HostRegistry::builtin();
        let valid = HostFocusRequest {
            host: "cursor".into(),
            project_name: Some("项".repeat(80)),
            pid: Some(42),
            focus_pid_at: Some(1_760_000_000_000),
            app: Some("cursor".into()),
        };
        assert!(validate_focus_request(&reg, &valid));

        assert!(!validate_focus_request(
            &reg,
            &HostFocusRequest {
                host: "evil".into(),
                ..valid.clone()
            }
        ));
        assert!(!validate_focus_request(
            &reg,
            &HostFocusRequest {
                project_name: Some("a/b".into()),
                ..valid.clone()
            }
        ));
        assert!(!validate_focus_request(
            &reg,
            &HostFocusRequest {
                project_name: Some("a".repeat(81)),
                ..valid.clone()
            }
        ));
        assert!(!validate_focus_request(
            &reg,
            &HostFocusRequest {
                pid: Some(0),
                ..valid.clone()
            }
        ));
        assert!(!validate_focus_request(
            &reg,
            &HostFocusRequest {
                app: Some("chrome".into()),
                ..valid
            }
        ));
    }

    #[test]
    fn public_entry_points_reject_invalid_inputs_and_missing_focus_pid_at() {
        assert_eq!(
            focus_host_window(&HostFocusRequest {
                host: "unknown-host".into(),
                project_name: None,
                pid: None,
                focus_pid_at: None,
                app: None,
            }),
            FocusOutcome::InvalidRequest
        );

        assert_eq!(
            open_codex_thread("not-a-uuid"),
            FocusOutcome::InvalidRequest
        );

        // 缺少 focusPidAt 且无项目名时不得信任 PID，也不能误选任意窗口
        let outcome = focus_host_window(&HostFocusRequest {
            host: "custom".into(),
            project_name: None,
            pid: Some(std::process::id()),
            focus_pid_at: None,
            app: None,
        });
        assert_eq!(outcome, FocusOutcome::NotFound);

        // 只读查询官方 Codex 包族支持，不启动宿主也不应 panic
        let _codex_available = can_open_codex_thread();
    }
}
