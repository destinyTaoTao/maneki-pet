//! Runtime 生命周期拉起、自动配对、优雅停机与纯 Rust Alpha.8 零 WebView2 偏好迁移。
//!
//! 关键不变量：
//! - `maneki-runtime.exe` 始终保持独立进程生命周期（关闭桌宠窗口不停止后台调度，托盘「退出助理」经同连接
//!   HMAC 鉴权调用 `POST /v1/shutdown` 后才停服）；
//! - 首次运行通过 `root-token` 自动配对 `desktop-client.json`（`desktop,assistant` scope），升级时完整复用既有凭证；
//! - 首次升级遇到缺失 `native-preferences.json` 但存在 `EBWebView` LevelDB 时，使用 `maneki_storage::legacy_migrate`
//!   纯 Rust 只读提取偏好并抑制初次引导（彻底消除隐藏 WebView2 进程）。

use std::fs;
use std::path::{Path, PathBuf};
#[cfg(not(windows))]
use std::process::{Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use maneki_cli::admin::{
    ensure_client_credential, open_verified_admin_client, request_graceful_shutdown,
};
use maneki_protocol::{
    format_loopback_base_url, InstallationRecord, LoopbackTransportConfig, PairedClientCredential,
    RootTokenFile, SyncAdminClient, SyncAdminTransport, VerifiedHealth,
};
use maneki_storage::{
    migrate_legacy_webview_preferences, pref_keys, NativePreferences, NativePreferencesStore,
    RunMode,
};

use crate::cli::DesktopPaths;
use crate::{DesktopError, DesktopResult};

/// 桌面主程序拉起 `maneki-runtime.exe` 后等待 `/v1/health` 就绪的最长时长（5 秒）。
pub const RUNTIME_READY_TIMEOUT: Duration = Duration::from_secs(5);

/// 桌面主程序配对凭证文件名与 scope 集（兼顾 `desktop` 面板/设置/额度与 `assistant` 轻陪伴租约）。
pub const DESKTOP_CLIENT_FILE_ID: &str = "desktop-client";
pub const DESKTOP_CLIENT_NAME: &str = "maneki-desktop";
pub const DESKTOP_CLIENT_SCOPES: &str = "desktop,assistant";

/// `installation.json` 登记触发时机。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationMode {
    /// 桌面常规启动：仅带同目录 `uninstall.exe` 的正式安装可修复登记；无卸载器的预览版仅缺失时补齐。
    Startup,
    /// 安装器显式 `--assistant register`：始终原子更新登记。
    Installer,
}

/// 纯 Rust Alpha.8 迁移结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Alpha8MigrationOutcome {
    pub migrated: bool,
    pub preferences: NativePreferences,
    pub inherited_connections: usize,
    /// 供桌面展示的 6 秒温和欢迎回气泡文案（如 `"已升级至 v3 · 已继承原有偏好与 2 个连接"`）。
    pub welcome_back_message: Option<String>,
}

/// 查找与当前可执行文件同目录的 `maneki-runtime(.exe)`。
pub fn locate_runtime_binary(current_exe: &Path) -> Option<PathBuf> {
    let dir = current_exe.parent()?;
    let name = if cfg!(windows) {
        "maneki-runtime.exe"
    } else {
        "maneki-runtime"
    };
    let sibling = dir.join(name);
    if sibling.is_file() {
        return Some(sibling);
    }
    // 兼容 `cargo test` 目标目录位于 `target/debug/deps/` 的场景
    if dir
        .file_name()
        .and_then(|s| s.to_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("deps"))
    {
        if let Some(parent) = dir.parent() {
            let candidate = parent.join(name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// 检测本机回环 Runtime 是否已运行且通过同连接 `root-token` HMAC 证明。
pub fn probe_verified_runtime(paths: &DesktopPaths) -> Option<VerifiedHealth> {
    let (_, verified) = open_verified_admin_client(&paths.runtime_dir, paths.port).ok()?;
    Some(verified)
}

/// 确保共享本机回环 `maneki-runtime` 正在运行：
/// 1. 若已在运行且通过同连接 HMAC 校验，直接复用；
/// 2. 否则以 `CREATE_NO_WINDOW | DETACHED_PROCESS` 拉起同目录 `maneki-runtime.exe` 并等待最多 5 秒。
pub fn ensure_runtime_running(
    paths: &DesktopPaths,
    current_exe: &Path,
    timeout: Duration,
) -> DesktopResult<VerifiedHealth> {
    if let Some(verified) = probe_verified_runtime(paths) {
        return Ok(verified);
    }

    fs::create_dir_all(&paths.runtime_dir)?;
    let runtime_bin = locate_runtime_binary(current_exe).ok_or_else(|| {
        DesktopError::Runtime(
            "sibling maneki-runtime executable not found alongside maneki-desktop".into(),
        )
    })?;

    spawn_detached_runtime(&runtime_bin, paths)?;
    wait_for_runtime_ready(paths, timeout)
}

/// 以**零句柄继承**（Windows `CreateProcessW(..., bInheritHandles = FALSE)`）拉起独立子进程。
///
/// 关键修复：Rust `std::process::Command` 在设置 `Stdio::null()` 时内部会向 `CreateProcessW`
/// 传 `bInheritHandles = TRUE`，从而意外把父进程（如 `dsh-plugin` `execFile` 或测试框架）的
/// 重定向 `stdout/stderr` 管道写端句柄继承给后台常驻的 `maneki-runtime.exe`，导致调用方
/// `ReadToEnd()` 永久阻塞直至超时。显式关闭句柄继承可彻底杜绝此问题。
pub fn spawn_detached_no_inherit(
    exe: &Path,
    args: &[String],
    detached_console: bool,
) -> DesktopResult<()> {
    #[cfg(windows)]
    {
        use windows::core::{PCWSTR, PWSTR};
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{
            CreateProcessW, CREATE_NO_WINDOW, DETACHED_PROCESS, PROCESS_CREATION_FLAGS,
            PROCESS_INFORMATION, STARTUPINFOW,
        };

        let app_wide: Vec<u16> = exe
            .as_os_str()
            .to_string_lossy()
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let cmdline = build_win32_command_line(exe, args);
        let mut cmd_wide: Vec<u16> = cmdline.encode_utf16().chain(std::iter::once(0)).collect();

        let startup = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            ..Default::default()
        };
        let mut proc_info = PROCESS_INFORMATION::default();
        let flags = if detached_console {
            CREATE_NO_WINDOW | DETACHED_PROCESS
        } else {
            CREATE_NO_WINDOW
        };

        // SAFETY: `app_wide` 为 NUL 结尾 UTF-16，`cmd_wide` 为可写 NUL 结尾 UTF-16 缓冲区，
        // `bInheritHandles = false` 确保子进程不继承任何管道或锁句柄。
        let res = unsafe {
            CreateProcessW(
                PCWSTR::from_raw(app_wide.as_ptr()),
                Some(PWSTR::from_raw(cmd_wide.as_mut_ptr())),
                None,
                None,
                false,
                PROCESS_CREATION_FLAGS(flags.0),
                None,
                PCWSTR::null(),
                &startup,
                &mut proc_info,
            )
        };
        if let Err(err) = res {
            return Err(DesktopError::Runtime(format!(
                "CreateProcessW failed for {}: {err}",
                exe.display()
            )));
        }
        unsafe {
            let _ = CloseHandle(proc_info.hThread);
            let _ = CloseHandle(proc_info.hProcess);
        }
        Ok(())
    }

    #[cfg(not(windows))]
    {
        let _ = detached_console;
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd.spawn()
            .map_err(|e| DesktopError::Runtime(format!("failed to spawn {}: {e}", exe.display())))?;
        Ok(())
    }
}

/// 按 Windows CRT / `CommandLineToArgvW` 规则构造安全转义的命令行字符串。
pub fn build_win32_command_line(exe: &Path, args: &[String]) -> String {
    let mut out = quote_win32_arg(&exe.to_string_lossy(), true);
    for arg in args {
        out.push(' ');
        out.push_str(&quote_win32_arg(arg, false));
    }
    out
}

fn quote_win32_arg(arg: &str, force_quote: bool) -> String {
    let needs_quote = force_quote
        || arg.is_empty()
        || arg.chars().any(|c| matches!(c, ' ' | '\t' | '\n' | '\r' | '"'));
    if !needs_quote {
        return arg.to_string();
    }
    let mut s = String::with_capacity(arg.len() + 2);
    s.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        if ch == '\\' {
            backslashes += 1;
        } else if ch == '"' {
            for _ in 0..(backslashes * 2 + 1) {
                s.push('\\');
            }
            s.push('"');
            backslashes = 0;
        } else {
            for _ in 0..backslashes {
                s.push('\\');
            }
            backslashes = 0;
            s.push(ch);
        }
    }
    for _ in 0..(backslashes * 2) {
        s.push('\\');
    }
    s.push('"');
    s
}

/// 独立进程方式启动 `maneki-runtime.exe`（无窗口、脱离桌面进程组且绝不继承管道句柄）。
pub fn spawn_detached_runtime(runtime_bin: &Path, paths: &DesktopPaths) -> DesktopResult<()> {
    let mut args = vec![
        "--config-dir".to_string(),
        paths.runtime_dir.to_string_lossy().into_owned(),
        "--port".to_string(),
        paths.port.to_string(),
    ];
    match paths.mode {
        RunMode::Trial => args.push("--trial".to_string()),
        RunMode::Portable => args.push("--portable".to_string()),
        RunMode::Standard => {}
    }
    spawn_detached_no_inherit(runtime_bin, &args, true)
}

/// 轮询等待本机回环 Runtime 写出 `root-token` 并通过 `/v1/health` HMAC 校验。
pub fn wait_for_runtime_ready(
    paths: &DesktopPaths,
    timeout: Duration,
) -> DesktopResult<VerifiedHealth> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(verified) = probe_verified_runtime(paths) {
            return Ok(verified);
        }
        if Instant::now() >= deadline {
            return Err(DesktopError::Runtime(format!(
                "maneki-runtime on 127.0.0.1:{} did not become ready within {} ms",
                paths.port,
                timeout.as_millis()
            )));
        }
        thread::sleep(Duration::from_millis(80));
    }
}

/// 复用既有或自动配对 `desktop-client.json`（保留升级前凭证，缺失或撤销后仅在必要时重建）。
pub fn ensure_desktop_credential(
    paths: &DesktopPaths,
) -> DesktopResult<(PairedClientCredential, PathBuf)> {
    match ensure_client_credential(
        &paths.runtime_dir,
        paths.port,
        DESKTOP_CLIENT_FILE_ID,
        DESKTOP_CLIENT_NAME,
        DESKTOP_CLIENT_SCOPES,
        true,
        false,
    ) {
        Ok(res) => Ok(res),
        Err(
            maneki_cli::admin::AdminCredentialError::CredentialRejected
            | maneki_cli::admin::AdminCredentialError::InvalidConfig,
        ) => {
            // 仅当原桌面凭证已被撤销或对应旧 instanceId 时清理并重新配对（不触碰其他客户端）
            let desktop_file = paths.desktop_client_file();
            if desktop_file.is_file() {
                let _ = fs::remove_file(&desktop_file);
            }
            ensure_client_credential(
                &paths.runtime_dir,
                paths.port,
                DESKTOP_CLIENT_FILE_ID,
                DESKTOP_CLIENT_NAME,
                DESKTOP_CLIENT_SCOPES,
                true,
                false,
            )
            .map_err(|e| DesktopError::Runtime(format!("desktop pairing failed: {}", e.code())))
        }
        Err(e) => Err(DesktopError::Runtime(format!(
            "desktop pairing failed: {}",
            e.code()
        ))),
    }
}

/// 经同连接管理员 HMAC 证明触发 `POST /v1/shutdown`（仅由托盘「退出助理」或 `--assistant quit` 调用）。
pub fn shutdown_runtime_gracefully(paths: &DesktopPaths, wait_timeout: Duration) -> DesktopResult<bool> {
    let root_path = paths.root_token_file();
    if !root_path.exists() {
        return Ok(true);
    }
    match request_graceful_shutdown(&paths.runtime_dir, paths.port) {
        Ok(resp) if resp.stopping => {
            let deadline = Instant::now() + wait_timeout;
            while Instant::now() < deadline {
                if probe_verified_runtime(paths).is_none() {
                    return Ok(true);
                }
                thread::sleep(Duration::from_millis(60));
            }
            Ok(false)
        }
        Ok(_) => Ok(false),
        Err(maneki_cli::admin::AdminCredentialError::RuntimeUnavailable) => Ok(true),
        Err(err) => Err(DesktopError::Runtime(err.code().to_string())),
    }
}

/// 检查本机 Runtime 健康状态，细粒度区分 `Ready` / `Stopped` / `IdentityMismatch` / `Busy`。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeHealthProbe {
    Ready(VerifiedHealth),
    Stopped,
    IdentityMismatch,
    Unavailable,
}

fn is_runtime_lock_held(paths: &DesktopPaths) -> bool {
    let lock_path = paths.runtime_lock_file();
    if !lock_path.exists() {
        return false;
    }
    match maneki_storage::InstanceLock::acquire(&lock_path) {
        Ok(lock) => {
            let _ = lock.release();
            false
        }
        Err(_) => true,
    }
}

pub fn probe_runtime_detailed(paths: &DesktopPaths) -> RuntimeHealthProbe {
    let root_path = paths.root_token_file();
    if !root_path.exists() {
        return if is_runtime_lock_held(paths) {
            RuntimeHealthProbe::Unavailable
        } else {
            RuntimeHealthProbe::Stopped
        };
    }
    let Ok(root) = RootTokenFile::read(&root_path) else {
        return RuntimeHealthProbe::Unavailable;
    };
    let Ok(base_url) = format_loopback_base_url(paths.port) else {
        return RuntimeHealthProbe::Unavailable;
    };
    // Windows 对未监听的回环端口执行 TCP SYN 重传需 ~2s 才返回 WSAECONNREFUSED；
    // 当 runtime.lock 未被持有时使用 300ms 快速探针：若存在冲突监听会 <10ms 立即建连并返回
    // IdentityMismatch/Unavailable，否则迅速确认 Stopped。
    let lock_held = is_runtime_lock_held(paths);
    let mut cfg = LoopbackTransportConfig::for_hook();
    if !lock_held {
        cfg.timeout = Duration::from_millis(300);
    }
    let Ok(transport) = SyncAdminTransport::new(root, &base_url, None, cfg) else {
        return RuntimeHealthProbe::Unavailable;
    };
    let client = SyncAdminClient::new(transport);
    match client.verify_health() {
        Ok(v) => RuntimeHealthProbe::Ready(v),
        Err(maneki_protocol::ProtocolError::IdentityVerificationFailed(_)) => {
            RuntimeHealthProbe::IdentityMismatch
        }
        Err(maneki_protocol::ProtocolError::Timeout) => {
            if is_runtime_lock_held(paths) {
                RuntimeHealthProbe::Unavailable
            } else {
                RuntimeHealthProbe::Stopped
            }
        }
        Err(maneki_protocol::ProtocolError::Io(ref io_err))
            if io_err.kind() == std::io::ErrorKind::ConnectionRefused =>
        {
            if is_runtime_lock_held(paths) {
                RuntimeHealthProbe::Unavailable
            } else {
                RuntimeHealthProbe::Stopped
            }
        }
        Err(_) => RuntimeHealthProbe::Unavailable,
    }
}

/// 登记 `installation.json` v1（严格遵守 v3 纯 Rust 规则：须同目录存在 `maneki-runtime.exe`，
/// 无卸载器的预览版仅缺失时创建、绝不抢占正式安装入口；试用与便携模式启动期跳过）。
pub fn register_installation_at(
    installation_json: &Path,
    exe_path: &Path,
    mode: RegistrationMode,
) -> Result<(), &'static str> {
    let exe_dir = exe_path.parent().ok_or("not_installed")?;
    let runtime_name = if cfg!(windows) {
        "maneki-runtime.exe"
    } else {
        "maneki-runtime"
    };
    if !exe_dir.join(runtime_name).is_file() {
        return Err("not_installed");
    }
    let record = InstallationRecord::new(exe_path.to_string_lossy().into_owned())
        .map_err(|_| "invalid_config")?;
    let replace =
        matches!(mode, RegistrationMode::Installer) || exe_dir.join("uninstall.exe").is_file();
    if replace {
        record
            .write_atomic(installation_json)
            .map_err(|_| "invalid_config")?;
    } else {
        let _ = record
            .write_if_absent(installation_json)
            .map_err(|_| "invalid_config")?;
    }
    Ok(())
}

/// 仅当 `installation.json` 的 `executable` 匹配当前可执行文件时移除登记。
pub fn unregister_installation_at(
    installation_json: &Path,
    exe_path: &Path,
) -> Result<bool, &'static str> {
    InstallationRecord::unregister_if_matches(installation_json, exe_path)
        .map_err(|_| "invalid_config")
}

/// 纯 Rust Alpha.8 零 WebView2 偏好迁移（仅标准模式且 `native-preferences.json` 缺失时触发）。
///
/// 若提供 `legacy_leveldb_override`（测试用）则扫描指定目录；否则自动探测
/// `%LOCALAPPDATA%\com.manekipet.desktop\EBWebView\Default\Local Storage\leveldb`。
pub fn load_or_migrate_preferences(
    paths: &DesktopPaths,
    legacy_leveldb_override: Option<&Path>,
) -> DesktopResult<Alpha8MigrationOutcome> {
    let pref_store = NativePreferencesStore::new(&paths.preferences_dir);
    if let Ok(Some(existing)) = pref_store.load() {
        return Ok(Alpha8MigrationOutcome {
            migrated: false,
            preferences: existing,
            inherited_connections: count_existing_client_credentials(&paths.clients_dir()),
            welcome_back_message: None,
        });
    }

    let leveldb_dir: Option<PathBuf> = match legacy_leveldb_override {
        Some(p) => Some(p.to_path_buf()),
        None if paths.mode == RunMode::Standard => paths.data_paths().legacy_webview_leveldb_dir(),
        None => None,
    };

    if let Some(dir) = leveldb_dir {
        if dir.is_dir() {
            let report = migrate_legacy_webview_preferences(&dir)?;
            if !report.preferences.is_empty() {
                let mut prefs = report.preferences;
                // 从 alpha.8 升级的既有用户不再弹出初次引导卡
                prefs.set(pref_keys::ONBOARDING_COMPLETED, "true");
                let _ = pref_store.save(&prefs);
                let connections = count_existing_client_credentials(&paths.clients_dir());
                let msg = format!(
                    "已升级至 v3 · 已继承原有偏好与 {connections} 个连接"
                );
                return Ok(Alpha8MigrationOutcome {
                    migrated: true,
                    preferences: prefs,
                    inherited_connections: connections,
                    welcome_back_message: Some(msg),
                });
            }
        }
    }

    Ok(Alpha8MigrationOutcome {
        migrated: false,
        preferences: NativePreferences::default(),
        inherited_connections: count_existing_client_credentials(&paths.clients_dir()),
        welcome_back_message: None,
    })
}

/// 统计配置目录 `clients/` 下已有的有效 `.json` 外部/守夜客户端凭证数（只读元数据计数）。
pub fn count_existing_client_credentials(clients_dir: &Path) -> usize {
    let Ok(entries) = fs::read_dir(clients_dir) else {
        return 0;
    };
    entries
        .filter_map(Result::ok)
        .filter(|e| {
            e.path()
                .extension()
                .and_then(|s| s.to_str())
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::DesktopCliArgs;
    use uuid::Uuid;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maneki-launch-{tag}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn registration_respects_preview_and_owner_boundaries() {
        let dir = temp_dir("reg");
        let entry = dir.join("installation.json");
        let preview = dir.join("preview.exe");
        let installed = dir.join("maneki-desktop.exe");
        let runtime = dir.join(if cfg!(windows) {
            "maneki-runtime.exe"
        } else {
            "maneki-runtime"
        });

        // 缺少 sibling runtime 时拒绝登记
        assert_eq!(
            register_installation_at(&entry, &preview, RegistrationMode::Startup),
            Err("not_installed")
        );
        assert!(!entry.exists());

        fs::write(&runtime, b"").unwrap();
        register_installation_at(&entry, &preview, RegistrationMode::Startup).unwrap();
        assert_eq!(
            InstallationRecord::read_from_file(&entry).unwrap().executable,
            preview.to_string_lossy()
        );

        // 安装器模式原子覆盖
        register_installation_at(&entry, &installed, RegistrationMode::Installer).unwrap();
        assert_eq!(
            InstallationRecord::read_from_file(&entry).unwrap().executable,
            installed.to_string_lossy()
        );

        // 预览版启动不可抢占既有安装登记
        register_installation_at(&entry, &preview, RegistrationMode::Startup).unwrap();
        assert_eq!(
            InstallationRecord::read_from_file(&entry).unwrap().executable,
            installed.to_string_lossy()
        );

        // 注销只删除匹配自身的登记
        assert!(!unregister_installation_at(&entry, &preview).unwrap());
        assert!(entry.exists());
        assert!(unregister_installation_at(&entry, &installed).unwrap());
        assert!(!entry.exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn alpha8_migration_suppresses_onboarding_and_emits_welcome_back_bubble() {
        let dir = temp_dir("migrate");
        let runtime_dir = dir.join("runtime");
        fs::create_dir_all(runtime_dir.join("clients")).unwrap();
        fs::write(runtime_dir.join("clients/codex-watchdog.json"), b"{}").unwrap();
        fs::write(runtime_dir.join("clients/claude-code-watchdog.json"), b"{}").unwrap();

        // 构造一个最小合法 Chromium LevelDB WAL (.log) 含 maneki.selectedPack = momo-monkey
        let leveldb_dir = dir.join("EBWebView_leveldb");
        fs::create_dir_all(&leveldb_dir).unwrap();
        write_minimal_leveldb_log(
            &leveldb_dir.join("000001.log"),
            "_http://tauri.localhost\x00\x01maneki.selectedPack",
            "\x01momo-monkey",
        );

        let args = DesktopCliArgs {
            config_dir: Some(runtime_dir.clone()),
            ..Default::default()
        };
        let paths = DesktopPaths::resolve(&args, None).unwrap();
        let outcome = load_or_migrate_preferences(&paths, Some(&leveldb_dir)).unwrap();
        assert!(outcome.migrated);
        assert_eq!(outcome.preferences.selected_pack(), "momo-monkey");
        assert_eq!(outcome.preferences.onboarding_completed(), Some(true));
        assert_eq!(outcome.inherited_connections, 2);
        assert_eq!(
            outcome.welcome_back_message.as_deref(),
            Some("已升级至 v3 · 已继承原有偏好与 2 个连接")
        );

        // 二次启动直接读取已落盘的 native-preferences.json，不再重复触发迁移气泡
        let second = load_or_migrate_preferences(&paths, Some(&leveldb_dir)).unwrap();
        assert!(!second.migrated);
        assert!(second.welcome_back_message.is_none());
        assert_eq!(second.preferences.selected_pack(), "momo-monkey");

        let _ = fs::remove_dir_all(&dir);
    }

    fn write_minimal_leveldb_log(path: &Path, key: &str, value: &str) {
        let mut batch = Vec::new();
        batch.extend_from_slice(&1u64.to_le_bytes()); // start_seq
        batch.extend_from_slice(&1u32.to_le_bytes()); // count = 1
        batch.push(1u8); // kTypeValue
        push_varint(&mut batch, key.len() as u64);
        batch.extend_from_slice(key.as_bytes());
        push_varint(&mut batch, value.len() as u64);
        batch.extend_from_slice(value.as_bytes());

        let mut record = Vec::new();
        record.extend_from_slice(&0u32.to_le_bytes()); // crc placeholder (reader validates structure)
        record.extend_from_slice(&(batch.len() as u16).to_le_bytes());
        record.push(1u8); // kFullType
        record.extend_from_slice(&batch);
        fs::write(path, &record).unwrap();
    }

    #[test]
    fn probe_reports_stopped_even_when_root_token_exists_after_shutdown() {
        let dir = temp_dir("probe-stopped");
        let runtime_dir = dir.join("runtime");
        fs::create_dir_all(&runtime_dir).unwrap();
        let root = maneki_protocol::RootToken::generate();
        RootTokenFile::write_atomic(&runtime_dir.join("root-token"), &root).unwrap();
        let args = DesktopCliArgs {
            config_dir: Some(runtime_dir),
            port: Some(19449),
            ..Default::default()
        };
        let paths = DesktopPaths::resolve(&args, None).unwrap();
        assert_eq!(probe_runtime_detailed(&paths), RuntimeHealthProbe::Stopped);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn win32_command_line_escapes_spaces_quotes_and_trailing_backslashes() {
        let cmd = build_win32_command_line(
            Path::new(r"C:\Program Files\Maneki\maneki-runtime.exe"),
            &[
                "--config-dir".to_string(),
                r"C:\Users\Test User\AppData\Roaming\Maneki\".to_string(),
                "--port".to_string(),
                "18100".to_string(),
            ],
        );
        assert_eq!(
            cmd,
            r#""C:\Program Files\Maneki\maneki-runtime.exe" --config-dir "C:\Users\Test User\AppData\Roaming\Maneki\\" --port 18100"#
        );
    }

    fn push_varint(buf: &mut Vec<u8>, mut v: u64) {
        while v >= 0x80 {
            buf.push((v as u8 & 0x7f) | 0x80);
            v >>= 7;
        }
        buf.push(v as u8);
    }
}
