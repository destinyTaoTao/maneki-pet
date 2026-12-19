// Codex 协议直达与全宿主 L1 切窗聚焦：只读枚举本机已有窗口并切至前台，不启动进程或注入输入。

#[derive(Debug, Clone, serde::Deserialize)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct WindowCandidate {
    pid: u32,
    exe_lower: String,
    title: String,
}

// 只允许已有线程的规范 UUID，避免打开新会话、预填提示或触发其他协议路由。
fn thread_uri(id: &str) -> Option<String> {
    let bytes = id.as_bytes();
    if bytes.len() != 36
        || !matches!(bytes[14], b'1'..=b'8')
        || !matches!(bytes[19].to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b')
        || !bytes.iter().enumerate().all(|(index, byte)| match index {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
    {
        return None;
    }
    Some(format!("codex://threads/{}", id.to_ascii_lowercase()))
}

const VALID_HOSTS: &[&str] = &[
    "codex",
    "claude-code",
    "gemini-cli",
    "copilot-cli",
    "cursor",
    "opencode",
    "dsh",
    "zcode",
    "orca",
    "custom",
];

const VALID_APPS: &[&str] = &[
    "windows-terminal",
    "vscode",
    "cursor",
    "windsurf",
    "codex",
    "dsh",
    "terminal",
];

const TERMINAL_EXES: &[&str] = &[
    "windowsterminal.exe",
    "pwsh.exe",
    "powershell.exe",
    "cmd.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
    "mintty.exe",
    "conemu64.exe",
    "hyper.exe",
    "tabby.exe",
];

const IDE_AND_TERMINAL_EXES: &[&str] = &[
    "windowsterminal.exe",
    "code.exe",
    "code - insiders.exe",
    "cursor.exe",
    "windsurf.exe",
    "codex.exe",
    "dsh.exe",
    "dsh-desktop.exe",
    "deepseek-harness.exe",
    "pwsh.exe",
    "powershell.exe",
    "cmd.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
    "mintty.exe",
    "conemu64.exe",
    "hyper.exe",
    "tabby.exe",
];

fn validate_focus_request(req: &HostFocusRequest) -> Result<(), &'static str> {
    if !VALID_HOSTS.contains(&req.host.as_str()) {
        return Err("invalid_focus_request");
    }
    if let Some(app) = req.app.as_deref() {
        if !VALID_APPS.contains(&app) {
            return Err("invalid_focus_request");
        }
    }
    if let Some(pid) = req.pid {
        if pid == 0 {
            return Err("invalid_focus_request");
        }
    }
    if let Some(project) = req.project_name.as_deref() {
        if project.encode_utf16().count() > 80
            || project
                .chars()
                .any(|c| c.is_control() || c == '\\' || c == '/')
        {
            return Err("invalid_focus_request");
        }
    }
    Ok(())
}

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

fn preferred_exes(
    host: &str,
    app: Option<&str>,
) -> (&'static [&'static str], &'static [&'static str]) {
    match app.unwrap_or(host) {
        "cursor" => (&["cursor.exe"], &["cursor.exe"]),
        "vscode" => (
            &["code.exe", "code - insiders.exe"],
            &["code.exe", "code - insiders.exe"],
        ),
        "windsurf" => (&["windsurf.exe"], &["windsurf.exe"]),
        "windows-terminal" => (&["windowsterminal.exe"], TERMINAL_EXES),
        "codex" => (
            &["codex.exe"],
            &["codex.exe", "windowsterminal.exe", "code.exe", "cursor.exe"],
        ),
        "dsh" => (
            &["dsh.exe", "dsh-desktop.exe", "deepseek-harness.exe"],
            &[
                "dsh.exe",
                "dsh-desktop.exe",
                "deepseek-harness.exe",
                "windowsterminal.exe",
            ],
        ),
        "terminal" => (TERMINAL_EXES, IDE_AND_TERMINAL_EXES),
        _ => (TERMINAL_EXES, IDE_AND_TERMINAL_EXES),
    }
}

// 只去掉宿主标题段，项目段里真正叫 code、cursor 的目录仍可定位。
fn project_title<'a>(exe: &str, title: &'a str) -> &'a str {
    let names: &[&str] = match exe {
        "code.exe" | "code - insiders.exe" => &[
            "visual studio code - insiders",
            "visual studio code insiders",
            "visual studio code",
            "vs code",
        ],
        "cursor.exe" => &["cursor"],
        "windsurf.exe" => &["windsurf"],
        "codex.exe" => &["codex"],
        "dsh.exe" | "dsh-desktop.exe" | "deepseek-harness.exe" => &[
            "deepseek harness desktop",
            "deepseek harness",
            "dsh desktop",
            "dsh",
        ],
        _ => &[
            "windows terminal",
            "windows powershell",
            "powershell",
            "command prompt",
            "命令提示符",
            "终端",
            "wezterm",
            "conemu",
        ],
    };
    const SEPARATORS: [&str; 5] = [" - ", " — ", " – ", " | ", " · "];
    let title = title.trim();
    let title = ["administrator: ", "管理员: ", "管理员："]
        .iter()
        .find_map(|prefix| title.strip_prefix(*prefix))
        .unwrap_or(title)
        .trim_start();
    let title = title
        .strip_suffix(" [administrator]")
        .or_else(|| title.strip_suffix(" [管理员]"))
        .unwrap_or(title);
    let stem = exe.strip_suffix(".exe").unwrap_or(exe);
    let mut project = title;
    for label in names.iter().copied().chain([stem, exe]) {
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
    match project {
        "welcome" | "欢迎" | "欢迎使用" | "untitled" | "无标题" | "new window" | "新建窗口" => {
            ""
        }
        _ => project,
    }
}

// 目录名必须独立出现，避免把 river 和 river-old、driver 视为同一个项目。
fn title_matches(title: &str, project: &str) -> bool {
    let part = |c: char| c.is_alphanumeric() || matches!(c, '_' | '-' | '.');
    title.match_indices(project).any(|(start, matched)| {
        !title[..start].chars().next_back().is_some_and(part)
            && !title[start + matched.len()..]
                .chars()
                .next()
                .is_some_and(part)
    })
}

// PID 只是观察线索。多个同分候选时回看板，不能让 Z 序替用户选择工作区。
fn pick_best_window(
    candidates: &[WindowCandidate],
    ancestor_pids: &[u32],
    req: &HostFocusRequest,
    self_pid: u32,
) -> Option<usize> {
    let project = normalized_project_token(req.project_name.as_deref());
    let (primary, allowed) = preferred_exes(&req.host, req.app.as_deref());
    let mut best = None;
    let mut highest = 0;
    for (idx, cand) in candidates.iter().enumerate() {
        let exe = cand.exe_lower.as_str();
        if cand.pid == self_pid || cand.title.trim().is_empty() || !allowed.contains(&exe) {
            continue;
        }
        let title = cand.title.to_ascii_lowercase();
        let title_hit = project
            .as_deref()
            .is_some_and(|p| title_matches(project_title(exe, &title), p));
        let is_primary = primary.contains(&exe);
        let score = if let Some(depth) = ancestor_pids.iter().position(|&pid| pid == cand.pid) {
            1000 - depth * 10 + usize::from(title_hit) * 5 + usize::from(is_primary)
        } else if title_hit {
            500 + usize::from(is_primary)
        } else {
            continue;
        };
        if score > highest {
            highest = score;
            best = Some(idx);
        } else if score == highest {
            best = None;
        }
    }
    best
}

#[cfg(windows)]
mod native {
    use super::{pick_best_window, preferred_exes, HostFocusRequest, WindowCandidate};
    use std::collections::HashMap;
    use windows::core::{Result, BOOL, HSTRING, PWSTR};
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

    const CODEX_PACKAGE: &str = "OpenAI.Codex_2p2nqsd0c76g0";
    const MAX_ANCESTOR_HOPS: usize = 12;

    pub async fn supports(uri: &Uri) -> Result<bool> {
        let status = Launcher::QueryUriSupportWithPackageFamilyNameAsync(
            uri,
            LaunchQuerySupportType::Uri,
            &HSTRING::from(CODEX_PACKAGE),
        )?
        .await?;
        Ok(status == LaunchQuerySupportStatus::Available)
    }

    pub async fn open(address: &str) -> Result<bool> {
        let uri = Uri::CreateUri(&HSTRING::from(address))?;
        if !supports(&uri).await? {
            return Ok(false);
        }
        let options = LauncherOptions::new()?;
        options.SetTargetApplicationPackageFamilyName(&HSTRING::from(CODEX_PACKAGE))?;
        Launcher::LaunchUriWithOptionsAsync(&uri, &options)?.await
    }

    pub async fn available() -> Result<bool> {
        // Windows 仅查询包族是否处理该协议，不打开链接，也不读取会话。
        let probe = Uri::CreateUri(&HSTRING::from(
            "codex://threads/00000000-0000-4000-8000-000000000000",
        ))?;
        supports(&probe).await
    }

    fn created_at_ms(pid: u32) -> Option<u64> {
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut created = FILETIME::default();
            let mut exited = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            let times = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
            let _ = CloseHandle(handle);
            times.ok()?;
            // FILETIME 从 1601 年起按 100ns 计。和 Node 的 Date.now() 对齐到毫秒。
            let ticks = u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime);
            (ticks / 10_000).checked_sub(11_644_473_600_000)
        }
    }

    fn verified_chain(
        start_pid: u32,
        observed_at: u64,
        parent_of: &HashMap<u32, u32>,
        created: impl Fn(u32) -> Option<u64>,
    ) -> Vec<u32> {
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
            let Some(start) = created(current) else {
                break;
            };
            // 进程号可能已复用。进程不能晚于事件，父进程也不能晚于子进程。
            if start > latest {
                break;
            }
            chain.push(current);
            latest = start;
            current = parent;
        }
        chain
    }

    #[test]
    fn verifies_real_process_birth_and_stops_on_reused_or_unreadable_ancestors() {
        let pid = std::process::id();
        assert!(created_at_ms(pid).is_some_and(|stamp| stamp > 0));
        let parents = HashMap::from([(11, 22), (22, 33), (33, 0)]);
        assert!(verified_chain(11, 9, &parents, |_| Some(10)).is_empty());
        assert!(verified_chain(11, 10, &parents, |_| None).is_empty());
        assert_eq!(
            verified_chain(11, 10, &parents, |p| Some(if p == 11 { 9 } else { 10 })),
            vec![11]
        );
        assert_eq!(
            verified_chain(11, 10, &parents, |_| Some(10)),
            vec![11, 22, 33]
        );
        assert!(verified_chain(44, 10, &parents, |_| Some(10)).is_empty());
    }

    fn collect_ancestor_pids(start_pid: u32, observed_at: u64) -> Vec<u32> {
        let mut parent_of: HashMap<u32, u32> = HashMap::new();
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

        verified_chain(start_pid, observed_at, &parent_of, created_at_ms)
    }

    fn process_exe_lower(pid: u32, cache: &mut HashMap<u32, String>) -> String {
        if let Some(existing) = cache.get(&pid) {
            return existing.clone();
        }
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

    struct EnumState {
        allowed: &'static [&'static str],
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
        let state = &mut *(lparam.0 as *mut EnumState);
        let exe_lower = process_exe_lower(pid, &mut state.exe_cache);
        if !state.allowed.contains(&exe_lower.as_str()) {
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

    fn window_title(hwnd: HWND) -> Option<String> {
        let mut buf = [0u16; 257];
        let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
        (copied > 0).then(|| String::from_utf16_lossy(&buf[..copied as usize]))
    }

    fn activate_window(hwnd: HWND) -> bool {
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

    pub fn focus_host(req: &HostFocusRequest) -> bool {
        let ancestors = req
            .pid
            .zip(req.focus_pid_at)
            .map(|(pid, stamp)| collect_ancestor_pids(pid, stamp))
            .unwrap_or_default();
        let mut state = EnumState {
            allowed: preferred_exes(&req.host, req.app.as_deref()).1,
            windows: Vec::new(),
            exe_cache: HashMap::new(),
        };
        unsafe {
            let _ = EnumWindows(
                Some(enum_window_proc),
                LPARAM((&mut state as *mut EnumState) as isize),
            );
        }
        let candidates: Vec<WindowCandidate> =
            state.windows.iter().map(|(_, cand)| cand.clone()).collect();
        let Some(index) = pick_best_window(&candidates, &ancestors, req, std::process::id()) else {
            return false;
        };
        let (hwnd, candidate) = &state.windows[index];
        let mut current_pid = 0;
        unsafe { GetWindowThreadProcessId(*hwnd, Some(&mut current_pid)) };
        current_pid == candidate.pid
            && unsafe { IsWindowVisible(*hwnd) }.as_bool()
            && window_title(*hwnd).as_deref() == Some(candidate.title.as_str())
            && activate_window(*hwnd)
    }
}

#[tauri::command]
pub async fn can_return_to_codex() -> bool {
    #[cfg(windows)]
    {
        native::available().await.unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[tauri::command]
pub async fn return_to_codex(session_id: String) -> Result<(), &'static str> {
    let uri = thread_uri(&session_id).ok_or("invalid_session_id")?;
    #[cfg(windows)]
    if native::open(&uri).await.map_err(|_| "host_open_failed")? {
        return Ok(());
    }
    #[cfg(not(windows))]
    let _ = uri;
    Err("host_unavailable")
}

#[tauri::command]
pub fn can_focus_host_window() -> bool {
    cfg!(windows)
}

#[tauri::command]
pub async fn focus_host_window(request: HostFocusRequest) -> Result<bool, &'static str> {
    validate_focus_request(&request)?;
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(move || native::focus_host(&request))
            .await
            .map_err(|_| "host_focus_failed")
    }
    #[cfg(not(windows))]
    {
        let _ = request;
        Ok(false)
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
    fn constructs_only_existing_thread_links() {
        let id = "019DEABC-0000-7000-ABCD-000000000000";
        assert_eq!(
            thread_uri(id).as_deref(),
            Some("codex://threads/019deabc-0000-7000-abcd-000000000000")
        );
        for invalid in [
            "new",
            "wake",
            "019deabc00007000abcd000000000000",
            "019deabc-0000-7000-0bcd-000000000000",
            "019deabc-0000-z000-abcd-000000000000",
            &format!("{id}?prompt=x"),
            &format!("{id}\n"),
            &format!("/{id}"),
        ] {
            assert!(thread_uri(invalid).is_none());
        }
    }

    #[test]
    fn prefers_closest_ancestor_pid_over_other_same_project_windows() {
        let windows = vec![
            cand(100, "windowsterminal.exe", "maneki-pet - PowerShell"),
            cand(200, "windowsterminal.exe", "PowerShell"),
            cand(300, "code.exe", "maneki-pet - Visual Studio Code"),
        ];
        let req = HostFocusRequest {
            host: "claude-code".into(),
            project_name: Some("maneki-pet".into()),
            pid: Some(250),
            focus_pid_at: None,
            app: Some("windows-terminal".into()),
        };
        // 250 -> 200 为实际父终端进程，即使窗口标题未含项目名也应优先精确命中 200。
        assert_eq!(
            pick_best_window(&windows, &[250, 200, 1], &req, 999),
            Some(1)
        );
    }

    #[test]
    fn matches_whitelisted_ide_window_by_project_title_when_pid_is_detached() {
        let windows = vec![
            cand(10, "msedge.exe", "maneki-pet - GitHub"),
            cand(20, "cursor.exe", "other-repo - Cursor"),
            cand(30, "cursor.exe", "maneki-pet - Cursor"),
        ];
        let req = HostFocusRequest {
            host: "cursor".into(),
            project_name: Some("maneki-pet".into()),
            pid: Some(888),
            focus_pid_at: None,
            app: Some("cursor".into()),
        };
        // 忽略无关浏览器标题，准确选中匹配项目名的 Cursor 窗口。
        assert_eq!(pick_best_window(&windows, &[888], &req, 999), Some(2));
    }

    #[test]
    fn title_lookup_ignores_app_names_and_neutral_pages_but_keeps_real_projects() {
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
                pick_best_window(&windows, &[], &req, 999),
                None,
                "{exe}: {title}"
            );
            // 源自经验证的进程链时，仍能返回没有项目标题的窗口。
            assert_eq!(pick_best_window(&windows, &[101], &req, 999), Some(0));
        }
        for (exe, project, title) in [
            ("code.exe", "code", "src.ts - code - Visual Studio Code"),
            ("cursor.exe", "cursor", "cursor - Cursor"),
            ("cursor.exe", "River", "Cursor — River"),
            ("codex.exe", "codex", "D:\\work\\codex - Codex"),
            (
                "windowsterminal.exe",
                "terminal",
                "C:\\work\\terminal - PowerShell",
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
                pick_best_window(&windows, &[], &req, 999),
                Some(0),
                "{title}"
            );
        }
    }

    #[test]
    fn neutral_window_must_not_beat_board_without_pid_or_project_match() {
        let windows = vec![
            cand(999, "code.exe", "maneki-pet - self"),
            cand(11, "chrome.exe", "maneki-pet - docs"),
            cand(22, "code.exe", "Welcome - Visual Studio Code"),
        ];
        let req = HostFocusRequest {
            host: "claude-code".into(),
            project_name: Some("maneki-pet".into()),
            pid: None,
            focus_pid_at: None,
            app: Some("vscode".into()),
        };
        assert_eq!(pick_best_window(&windows, &[], &req, 999), None);
        assert_eq!(pick_best_window(&windows, &[22], &req, 999), Some(2));

        let unrelated = vec![cand(11, "chrome.exe", "maneki-pet - docs")];
        assert_eq!(pick_best_window(&unrelated, &[], &req, 999), None);
    }

    #[test]
    fn never_targets_unrelated_ancestors_or_reused_pids() {
        let req = HostFocusRequest {
            host: "claude-code".into(),
            project_name: Some("river".into()),
            pid: Some(15),
            focus_pid_at: None,
            app: Some("vscode".into()),
        };
        let windows = vec![
            cand(15, "explorer.exe", "river"),
            cand(16, "msedge.exe", "river"),
            cand(17, "code.exe", "river - Visual Studio Code"),
        ];
        assert_eq!(pick_best_window(&windows, &[15, 16], &req, 999), Some(2));
        assert_eq!(pick_best_window(&windows[..2], &[15, 16], &req, 999), None);
    }

    #[test]
    fn ambiguous_workspaces_fall_back_to_board_instead_of_z_order() {
        let req = HostFocusRequest {
            host: "cursor".into(),
            project_name: Some("river".into()),
            pid: Some(22),
            focus_pid_at: None,
            app: Some("cursor".into()),
        };
        let windows = vec![
            cand(22, "cursor.exe", "main.ts - river - Cursor"),
            cand(22, "cursor.exe", "app.ts - river - Cursor"),
        ];
        assert_eq!(pick_best_window(&windows, &[22], &req, 999), None);
        assert_eq!(pick_best_window(&windows, &[], &req, 999), None);
        let partial = vec![
            cand(23, "cursor.exe", "river-old - Cursor"),
            cand(24, "cursor.exe", "river - Cursor"),
        ];
        assert_eq!(pick_best_window(&partial, &[], &req, 999), Some(1));
    }

    #[test]
    fn unlocated_shell_cannot_claim_an_arbitrary_terminal() {
        let req = HostFocusRequest {
            host: "custom".into(),
            project_name: None,
            pid: None,
            focus_pid_at: None,
            app: None,
        };
        let windows = vec![cand(23, "windowsterminal.exe", "PowerShell")];
        assert_eq!(pick_best_window(&windows, &[], &req, 999), None);
    }

    #[test]
    fn accepts_eighty_utf16_units_in_a_project_name() {
        let req = HostFocusRequest {
            host: "cursor".into(),
            project_name: Some("项".repeat(80)),
            pid: None,
            focus_pid_at: None,
            app: None,
        };
        assert!(validate_focus_request(&req).is_ok());
        assert!(validate_focus_request(&HostFocusRequest {
            project_name: Some("a".repeat(81)),
            ..req
        })
        .is_err());
    }

    #[test]
    fn rejects_invalid_focus_requests() {
        let bad_host = HostFocusRequest {
            host: "evil".into(),
            project_name: None,
            pid: None,
            focus_pid_at: None,
            app: None,
        };
        assert!(validate_focus_request(&bad_host).is_err());

        let bad_project = HostFocusRequest {
            host: "codex".into(),
            project_name: Some("a/b".into()),
            pid: Some(12),
            focus_pid_at: None,
            app: Some("vscode".into()),
        };
        assert!(validate_focus_request(&bad_project).is_err());

        let bad_pid = HostFocusRequest {
            host: "codex".into(),
            project_name: Some("maneki-pet".into()),
            pid: Some(0),
            focus_pid_at: None,
            app: None,
        };
        assert!(validate_focus_request(&bad_pid).is_err());
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要安装官方 Windows Codex；只查询协议，不启动宿主"]
    fn installed_codex_accepts_thread_protocol() {
        assert!(tauri::async_runtime::block_on(can_return_to_codex()));
    }
}
