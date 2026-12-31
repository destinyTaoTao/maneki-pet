//! 运行环境抽象、路径解析、有界 stdin 读取、父进程 PID 采集与 Hook 硬截止守卫。
//!
//! 设计原则：
//! - 全部路径、环境变量与时钟均通过 [`CliEnv`] 注入，支持多线程并行测试且零全局状态竞争；
//! - Hook 快速路径完全零 Tokio，仅使用标准库与 Win32 标准文档化 API。

use std::collections::BTreeMap;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, SecondsFormat, Utc};
use maneki_protocol::{DEFAULT_RUNTIME_PORT, format_loopback_base_url, parse_loopback_base_url};
use maneki_storage::{DataPaths, STANDARD_APP_DIR_NAME};

/// CLI 依赖的只读运行环境快照（默认由当前进程采集，测试中可自由构造隔离实例）。
#[derive(Debug, Clone)]
pub struct CliEnv {
    vars: BTreeMap<String, String>,
    current_exe: PathBuf,
    current_dir: PathBuf,
    home_dir: Option<PathBuf>,
    ppid_override: Option<Option<u32>>,
    is_windows: bool,
    now_ms_override: Option<i64>,
}

impl CliEnv {
    /// 从当前操作系统进程环境采集 [`CliEnv`]。
    pub fn from_process() -> Self {
        let vars: BTreeMap<String, String> = std::env::vars().collect();
        let current_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("maneki"));
        let current_dir = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let home_dir = resolve_home_dir(&vars, cfg!(windows));
        Self {
            vars,
            current_exe,
            current_dir,
            home_dir,
            ppid_override: None,
            is_windows: cfg!(windows),
            now_ms_override: None,
        }
    }

    /// 构造完全隔离的测试环境（不继承宿主机任何 `MANEKI_*` 或宿主配置变量）。
    pub fn for_test(home_dir: PathBuf, config_dir: PathBuf, exe_path: PathBuf) -> Self {
        let mut vars = BTreeMap::new();
        vars.insert(
            "MANEKI_CONFIG_DIR".to_string(),
            config_dir.to_string_lossy().into_owned(),
        );
        vars.insert(
            "HOME".to_string(),
            home_dir.to_string_lossy().into_owned(),
        );
        vars.insert(
            "USERPROFILE".to_string(),
            home_dir.to_string_lossy().into_owned(),
        );
        if cfg!(windows) {
            if let Ok(sys_root) = std::env::var("SystemRoot") {
                vars.insert("SystemRoot".to_string(), sys_root);
            }
        }
        Self {
            vars,
            current_exe: exe_path,
            current_dir: home_dir.clone(),
            home_dir: Some(home_dir),
            ppid_override: Some(None),
            is_windows: cfg!(windows),
            now_ms_override: None,
        }
    }

    pub fn with_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.vars.insert(key.into(), value.into());
        self
    }

    pub fn without_var(mut self, key: &str) -> Self {
        self.vars.remove(key);
        self
    }

    pub fn with_current_dir(mut self, dir: PathBuf) -> Self {
        self.current_dir = dir;
        self
    }

    pub fn with_ppid(mut self, ppid: Option<u32>) -> Self {
        self.ppid_override = Some(ppid);
        self
    }

    pub fn with_now_ms(mut self, now_ms: i64) -> Self {
        self.now_ms_override = Some(now_ms);
        self
    }

    pub fn with_is_windows(mut self, is_windows: bool) -> Self {
        self.is_windows = is_windows;
        self
    }

    /// 读取环境变量（Windows 下执行大小写不敏感查找，与系统语义一致）。
    pub fn var(&self, name: &str) -> Option<&str> {
        if let Some(v) = self.vars.get(name) {
            return Some(v.as_str());
        }
        if self.is_windows {
            return self
                .vars
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.as_str());
        }
        None
    }

    /// 读取非空环境变量。
    pub fn non_empty_var(&self, name: &str) -> Option<&str> {
        self.var(name).filter(|v| !v.is_empty())
    }

    pub fn is_windows(&self) -> bool {
        self.is_windows
    }

    pub fn current_exe(&self) -> &Path {
        &self.current_exe
    }

    /// 返回当前 CLI 可执行文件绝对路径（若存在同目录 `maneki.exe` 且当前为 `maneki-runtime.exe`，优先指向 `maneki.exe`）。
    pub fn cli_executable(&self) -> PathBuf {
        if let Some(file_name) = self.current_exe.file_name().and_then(|s| s.to_str()) {
            if file_name.eq_ignore_ascii_case("maneki-runtime.exe")
                || file_name.eq_ignore_ascii_case("maneki-runtime")
            {
                if let Some(parent) = self.current_exe.parent() {
                    let sibling = parent.join(if self.is_windows { "maneki.exe" } else { "maneki" });
                    if sibling.is_file() {
                        return sibling;
                    }
                }
            }
        }
        self.current_exe.clone()
    }

    pub fn current_dir(&self) -> &Path {
        &self.current_dir
    }

    pub fn home_dir(&self) -> Option<&Path> {
        self.home_dir.as_deref()
    }

    /// 当前 UTC 毫秒时间戳（可由测试固定）。
    pub fn now_utc_ms(&self) -> i64 {
        self.now_ms_override.unwrap_or_else(now_utc_ms)
    }

    /// 懒查询父进程 PID（仅 Hook/Report 需要 `focusHint` 时触发，零子进程开销）。
    pub fn parent_pid(&self) -> Option<u32> {
        match self.ppid_override {
            Some(override_pid) => override_pid,
            None => current_parent_pid(),
        }
    }

    /// 解析默认 Runtime 配置目录（100% 保持 v2 alpha.10 与便携模式兼容）：
    /// 1. `MANEKI_CONFIG_DIR` 环境变量；
    /// 2. 可执行文件同目录存在 `maneki.portable` -> `<exe_dir>/data`；
    /// 3. Windows -> `%APPDATA%\com.manekipet.desktop\runtime`；
    /// 4. 非 Windows -> `$HOME/.maneki-pet/runtime`。
    pub fn default_config_dir(&self) -> PathBuf {
        if let Some(explicit) = self.non_empty_var("MANEKI_CONFIG_DIR") {
            return PathBuf::from(explicit);
        }
        if let Some(exe_dir) = self.current_exe.parent() {
            if DataPaths::has_portable_marker(exe_dir) {
                return exe_dir.join("data");
            }
        }
        if self.is_windows {
            if let Some(appdata) = self.non_empty_var("APPDATA") {
                return PathBuf::from(appdata)
                    .join(STANDARD_APP_DIR_NAME)
                    .join("runtime");
            }
            if let Some(home) = self.home_dir() {
                return home
                    .join("AppData")
                    .join("Roaming")
                    .join(STANDARD_APP_DIR_NAME)
                    .join("runtime");
            }
        }
        self.home_dir()
            .map(|h| h.join(".maneki-pet").join("runtime"))
            .unwrap_or_else(|| PathBuf::from(".maneki-pet").join("runtime"))
    }

    /// 解析 `installation.json` 候选路径（优先 `%APPDATA%\com.manekipet.desktop\installation.json`）。
    pub fn installation_json_path(&self, config_dir: &Path) -> PathBuf {
        let ends_with_runtime = config_dir
            .file_name()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.eq_ignore_ascii_case("runtime"));
        if ends_with_runtime {
            if let Some(parent) = config_dir.parent() {
                return parent.join("installation.json");
            }
        }
        config_dir.join("installation.json")
    }

    /// 解析默认回环端口（`MANEKI_RUNTIME_PORT`，默认 `18100`）。
    pub fn default_port(&self) -> u16 {
        if let Some(raw) = self.non_empty_var("MANEKI_RUNTIME_PORT") {
            if let Some(port) = parse_port_str(raw) {
                return port;
            }
        }
        DEFAULT_RUNTIME_PORT
    }

    /// 解析 `MANEKI_RUNTIME_URL` 覆盖地址（若未设置返回 `None`）。
    pub fn runtime_url_override(&self) -> Option<&str> {
        self.non_empty_var("MANEKI_RUNTIME_URL")
    }

    /// 解析有效回环基础 URL（优先显式端口 -> `MANEKI_RUNTIME_URL` -> 默认端口）。
    pub fn resolve_base_url(&self, explicit_port: Option<u16>) -> Result<String, String> {
        if let Some(port) = explicit_port {
            return format_loopback_base_url(port).map_err(|e| e.to_string());
        }
        if let Some(url) = self.runtime_url_override() {
            parse_loopback_base_url(url).map_err(|e| e.to_string())?;
            return Ok(url.to_string());
        }
        format_loopback_base_url(self.default_port()).map_err(|e| e.to_string())
    }
}

fn resolve_home_dir(vars: &BTreeMap<String, String>, is_windows: bool) -> Option<PathBuf> {
    if is_windows {
        vars.iter()
            .find(|(k, v)| k.eq_ignore_ascii_case("USERPROFILE") && !v.is_empty())
            .or_else(|| {
                vars.iter()
                    .find(|(k, v)| k.eq_ignore_ascii_case("HOME") && !v.is_empty())
            })
            .map(|(_, v)| PathBuf::from(v))
    } else {
        vars.get("HOME")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    }
}

/// 严格解析端口字符串（拒绝前导 0 与越界值）。
pub fn parse_port_str(raw: &str) -> Option<u16> {
    if raw.is_empty()
        || raw.len() > 5
        || raw.starts_with('0')
        || !raw.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let port: u16 = raw.parse().ok()?;
    (port >= 1).then_some(port)
}

/// 当前 UTC 毫秒时间戳。
pub fn now_utc_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 当前 UTC RFC3339 毫秒时间戳。
pub fn now_rfc3339() -> String {
    DateTime::<Utc>::from(SystemTime::now()).to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// 跨平台判断字符串路径是否为绝对路径（兼容 Windows 盘符/UNC 与 POSIX `/`）。
pub fn is_absolute_path_str(path: &str, is_windows: bool) -> bool {
    if path.is_empty() {
        return false;
    }
    if is_windows {
        is_windows_absolute_path(path)
    } else {
        path.starts_with('/')
    }
}

/// 判断路径是否为 Windows 绝对路径（盘符 `C:\` / `C:/` 或 UNC `\\server\share`）。
pub fn is_windows_absolute_path(path: &str) -> bool {
    let b = path.as_bytes();
    if b.len() >= 3
        && b[0].is_ascii_alphabetic()
        && b[1] == b':'
        && (b[2] == b'\\' || b[2] == b'/')
    {
        return true;
    }
    b.len() >= 2 && (b[0] == b'\\' || b[0] == b'/') && (b[1] == b'\\' || b[1] == b'/')
}

/// 获取当前进程的父进程 PID（进程级缓存，零子进程开销）。
pub fn current_parent_pid() -> Option<u32> {
    static CACHED: OnceLock<Option<u32>> = OnceLock::new();
    *CACHED.get_or_init(query_parent_pid_os)
}

#[cfg(unix)]
fn query_parent_pid_os() -> Option<u32> {
    let ppid = std::os::unix::process::parent_id();
    (ppid >= 1).then_some(ppid)
}

#[cfg(windows)]
fn query_parent_pid_os() -> Option<u32> {
    use std::mem::size_of;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };

    let current_pid = std::process::id();
    // SAFETY: 使用标准文档化 Win32 ToolHelp 快照只读枚举本机进程表，结束后立即关闭句柄。
    let snapshot = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }.ok()?;
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };

    let mut found = None;
    // SAFETY: `entry.dwSize` 已正确初始化，句柄在本次调用期间有效。
    if unsafe { Process32FirstW(snapshot, &mut entry) }.is_ok() {
        loop {
            if entry.th32ProcessID == current_pid {
                if entry.th32ParentProcessID >= 1 {
                    found = Some(entry.th32ParentProcessID);
                }
                break;
            }
            // SAFETY: 同上。
            if unsafe { Process32NextW(snapshot, &mut entry) }.is_err() {
                break;
            }
        }
    }
    // SAFETY: `snapshot` 由 `CreateToolhelp32Snapshot` 返回且仅关闭一次。
    let _ = unsafe { CloseHandle(snapshot) };
    found
}

#[cfg(all(not(unix), not(windows)))]
fn query_parent_pid_os() -> Option<u32> {
    None
}

// ---------------------------------------------------------------------------
// Bounded Stdin Reader (Zero Tokio)
// ---------------------------------------------------------------------------

/// 有界读取结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BoundedRead {
    /// 成功读取并去除了首尾空白的 UTF-8 文本。
    Text(String),
    /// 输入字节数超过上限，整条丢弃（绝不解析前缀）。
    TooLarge,
}

/// 从任意同步读取器有界读取最多 `max_bytes` 字节；超过上限返回 `BoundedRead::TooLarge`。
pub fn read_bounded_reader(reader: &mut dyn Read, max_bytes: usize) -> io::Result<BoundedRead> {
    let mut buf = Vec::with_capacity(max_bytes.min(8192));
    let mut chunk = [0u8; 8192];
    loop {
        let n = reader.read(&mut chunk)?;
        if n == 0 {
            break;
        }
        if buf.len().saturating_add(n) > max_bytes {
            return Ok(BoundedRead::TooLarge);
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let text = String::from_utf8(buf)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid UTF-8 input"))?;
    Ok(BoundedRead::Text(text.trim().to_string()))
}

/// 从真实进程标准输入有界读取；若 stdin 为交互终端（TTY）直接返回空串避免阻塞。
pub fn read_bounded_stdin(max_bytes: usize) -> io::Result<BoundedRead> {
    let stdin = io::stdin();
    if stdin.is_terminal() {
        return Ok(BoundedRead::Text(String::new()));
    }
    let mut lock = stdin.lock();
    read_bounded_reader(&mut lock, max_bytes)
}

// ---------------------------------------------------------------------------
// Hard Process Exit Watchdog (for Hook / Claude-Usage CLI fast paths)
// ---------------------------------------------------------------------------

/// Hook / 状态栏短进程的硬截止守卫：
/// 正常结束时立即解除（零额外等待）；若宿主未关闭 stdin 或网络挂起导致超限，
/// 到时自动输出所需 `{}`（如 Gemini/Cursor）并以退出码 0 静默退出，绝不阻塞宿主。
pub struct ExitWatchdogGuard {
    state: Arc<(Mutex<bool>, Condvar)>,
}

impl ExitWatchdogGuard {
    /// 启动同步硬截止守卫线程（仅用于真实 CLI 进程入口，不用于进程内单元测试）。
    pub fn arm(timeout: Duration, emit_empty_json_on_timeout: bool) -> Self {
        let state = Arc::new((Mutex::new(false), Condvar::new()));
        let bg = Arc::clone(&state);
        let _ = std::thread::Builder::new()
            .name("maneki-hook-deadline".to_string())
            .spawn(move || {
                let (lock, cvar) = &*bg;
                let guard = match lock.lock() {
                    Ok(g) => g,
                    Err(poisoned) => poisoned.into_inner(),
                };
                let (done, _) = match cvar.wait_timeout_while(guard, timeout, |finished| !*finished)
                {
                    Ok(res) => res,
                    Err(poisoned) => poisoned.into_inner(),
                };
                if !*done {
                    if emit_empty_json_on_timeout {
                        let _ = io::stdout().write_all(b"{}\n");
                        let _ = io::stdout().flush();
                    }
                    std::process::exit(0);
                }
            });
        Self { state }
    }
}

impl Drop for ExitWatchdogGuard {
    fn drop(&mut self) {
        let (lock, cvar) = &*self.state;
        if let Ok(mut done) = lock.lock() {
            *done = true;
            cvar.notify_all();
        }
    }
}
