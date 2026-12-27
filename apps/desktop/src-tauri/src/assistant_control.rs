use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) fn config_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    {
        return std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .map(|p| p.join(if crate::native_shell::trial() {"com.manekipet.desktop.trial"}else{"com.manekipet.desktop"}).join("runtime"))
            .ok_or("invalid_config".into());
    }
    #[cfg(not(windows))]
    {
        Err("unsupported_platform".into())
    }
}

fn executable() -> Result<PathBuf, String> {
    std::env::current_exe().map_err(|_| "not_installed".into())
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum WatchdogHost {
    Codex,
    ClaudeCode,
    GeminiCli,
    CopilotCli,
    Cursor,
    Opencode,
}

impl WatchdogHost {
    fn as_str(&self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::GeminiCli => "gemini-cli",
            Self::CopilotCli => "copilot-cli",
            Self::Cursor => "cursor",
            Self::Opencode => "opencode",
        }
    }
}

#[tauri::command]
pub(crate) async fn setup_watchdog(host: WatchdogHost) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        installed_cli(&["setup", host.as_str()], "watchdog_setup_failed").map(|_| ())
    })
    .await
    .map_err(|_| "watchdog_setup_failed".to_string())?
}

#[tauri::command]
pub(crate) async fn watchdog_status(host: WatchdogHost) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let output = installed_cli(&["setup", host.as_str(), "--check", "--json"], "watchdog_status_failed")?;
        serde_json::from_str(&output).map_err(|_| "watchdog_status_failed".to_string())
    })
    .await
    .map_err(|_| "watchdog_status_failed".to_string())?
}

#[tauri::command]
pub(crate) async fn uninstall_watchdog(host: WatchdogHost) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        installed_cli(&["setup", host.as_str(), "--uninstall"], "watchdog_uninstall_failed").map(|_| ())
    })
    .await
    .map_err(|_| "watchdog_uninstall_failed".to_string())?
}

#[tauri::command]
pub(crate) async fn bot_mcp_config(name: String) -> Result<String, String> {
    let bytes = name.as_bytes();
    let is_alphanumeric = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    if bytes.is_empty()
        || bytes.len() > 48
        || !is_alphanumeric(bytes[0])
        || !bytes
            .iter()
            .copied()
            .all(|byte| is_alphanumeric(byte) || matches!(byte, b'_' | b'-'))
    {
        return Err("bot_name_invalid".into());
    }
    tauri::async_runtime::spawn_blocking(move || {
        installed_cli(
            &["pair", &name, "--preset", "bot", "--mcp-config", "--unique-name"],
            "bot_pair_failed",
        )
    })
    .await
    .map_err(|_| "bot_pair_failed".to_string())?
}

fn installed_cli(args: &[&str], failure: &str) -> Result<String, String> {
    let config = config_dir()?;
    let exe = executable()?;
    let directory = exe.parent().ok_or("not_installed")?;
    let sidecar = directory.join("maneki-runtime.exe");
    let bundle = directory.join("resources/maneki-cli-bundle.mjs");
    if !sidecar.is_file() || !bundle.is_file() {
        return Err("not_installed".into());
    }
    let mut command = Command::new(sidecar);
    command
        .arg(bundle)
        .args(args)
        .env("MANEKI_CONFIG_DIR", config)
        .env("MANEKI_RUNTIME_PORT", super::runtime_port().to_string())
        .env_remove("NODE_OPTIONS")
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(super::CREATE_NO_WINDOW);
    }
    let output = command.output().map_err(|_| failure.to_string())?;
    if !output.status.success() || output.stdout.len() > 16_384 {
        return Err(failure.into());
    }
    String::from_utf8(output.stdout).map_err(|_| failure.into())
}

fn helper(action: &str, client: &str) -> Result<serde_json::Value, String> {
    let exe = executable()?;
    let directory = exe.parent().ok_or("not_installed")?;
    let sidecar = directory.join("maneki-runtime.exe");
    let bundle = directory.join("resources/maneki-runtime-bundle.js");
    if !sidecar.is_file() || !bundle.is_file() {
        return Err("not_installed".into());
    }
    let mut command = Command::new(sidecar);
    command
        .arg(bundle)
        .arg("--config-dir")
        .arg(config_dir()?)
        .arg("--port")
        .arg(super::runtime_port().to_string())
        .arg("--assistant-manager")
        .arg(action)
        .arg("--client")
        .arg(client)
        .env_remove("NODE_OPTIONS")
        .env_remove("NODE_PATH")
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(super::CREATE_NO_WINDOW);
    }
    let output = command.output().map_err(|_| "runtime_unavailable")?;
    if output.stdout.len() > 16_384 {
        return Err("protocol_mismatch".into());
    }
    let value: serde_json::Value =
        serde_json::from_slice(&output.stdout).map_err(|_| "protocol_mismatch")?;
    if !output.status.success() {
        return Err(value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("invalid_config")
            .to_string());
    }
    Ok(value)
}

pub(super) enum Registration {
    Startup,
    Installer,
}

pub(super) fn register_installation(mode: Registration) -> Result<(), String> {
    let exe = executable()?;
    let config = config_dir()?;
    let parent = config.parent().ok_or("invalid_config")?;
    register_at(parent, &exe, mode)
}

fn register_at(parent: &Path, exe: &Path, mode: Registration) -> Result<(), String> {
    let directory = exe.parent().ok_or("not_installed")?;
    if !directory.join("maneki-runtime.exe").is_file()
        || !directory
            .join("resources/maneki-runtime-bundle.js")
            .is_file()
    {
        return Err("not_installed".into());
    }
    let destination = parent.join("installation.json");
    let replace =
        matches!(mode, Registration::Installer) || directory.join("uninstall.exe").is_file();
    if !replace && destination.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(parent).map_err(|_| "invalid_config")?;
    let pending = parent.join(format!("installation.{}.pending", std::process::id()));
    let data = serde_json::json!({"schemaVersion": 1, "protocolVersion": 1, "executable": exe});
    let mut file = std::fs::File::create_new(&pending).map_err(|_| "invalid_config")?;
    let written = file.write_all(data.to_string().as_bytes());
    drop(file);
    let result = written.and_then(|()| {
        if replace {
            return std::fs::rename(&pending, &destination);
        }
        // 预览版首次启动只发布完整文件。若安装器已抢先登记，不能用 rename 覆盖它。
        match std::fs::hard_link(&pending, &destination) {
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
            result => result,
        }
    });
    let _ = std::fs::remove_file(pending);
    result.map_err(|_| "invalid_config".to_string())
}

fn unregister_at(path: &std::path::Path, exe: &std::path::Path) -> Result<bool, String> {
    if !path.exists() {
        return Ok(false);
    }
    let raw = std::fs::read(path).map_err(|_| "invalid_config")?;
    let value: serde_json::Value = serde_json::from_slice(&raw).map_err(|_| "invalid_config")?;
    let registered = value
        .get("executable")
        .and_then(|v| v.as_str())
        .map(PathBuf::from);
    if registered.as_deref() != Some(exe) {
        return Ok(false);
    }
    std::fs::remove_file(path).map_err(|_| "invalid_config")?;
    Ok(true)
}

fn unregister_installation() -> Result<bool, String> {
    let config = config_dir()?;
    unregister_at(
        &config
            .parent()
            .ok_or("invalid_config")?
            .join("installation.json"),
        &executable()?,
    )
}

fn launch_view(flag: &str) -> Result<(), String> {
    let mut command = Command::new(executable()?);
    command
        .arg(flag)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(super::CREATE_NO_WINDOW);
    }
    command.spawn().map_err(|_| "runtime_unavailable")?;
    Ok(())
}

#[cfg(windows)]
fn message(text: &str, confirm: bool) -> bool {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            hwnd: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }
    let text: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let title: Vec<u16> = "小招 · Maneki".encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            title.as_ptr(),
            if confirm { 0x0000_0124 } else { 0 },
        ) == 6
    }
}

#[cfg(not(windows))]
fn message(_text: &str, _confirm: bool) -> bool {
    false
}

fn confirm_exit() -> bool {
    message(super::ui_text::QUIT_CONFIRM, true)
}

fn authorized_action(
    action: &str,
    client: &str,
    confirm: impl FnOnce(&str) -> bool,
    manage: impl FnOnce() -> Result<serde_json::Value, String>,
) -> Result<serde_json::Value, String> {
    let prompt = match action {
        "pair" => Some(super::ui_text::pair_confirm(client)),
        "quit" => Some(super::ui_text::QUIT_CONFIRM.to_string()),
        _ => None,
    };
    if prompt.is_some_and(|text| !confirm(&text)) {
        return Err("user_denied".into());
    }
    manage()
}

pub fn quit_from_tray(app: tauri::AppHandle) {
    std::thread::spawn(move || {
        if !confirm_exit() {
            return;
        }
        match helper("quit", "desktop") {
            Ok(_) => app.exit(0),
            Err(code) => {
                message(super::ui_text::runtime_error(&code), false);
            }
        }
    });
}

/// 原生管理在创建 WebView 前执行，插件只获得独立 express 凭证。
pub fn dispatch_cli() -> bool {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) != Some("--assistant") {
        return false;
    }
    let result = (|| -> Result<serde_json::Value, String> {
        let action = args.get(1).ok_or("invalid_config")?.as_str();
        let client = if args.len() == 4 && args[2] == "--client" {
            args[3].as_str()
        } else if args.len() == 2 {
            "web"
        } else {
            return Err("invalid_config".into());
        };
        if client.is_empty()
            || client.len() > 64
            || !client
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
        {
            return Err("invalid_config".into());
        }
        if action == "register" {
            register_installation(Registration::Installer)?;
            return Ok(serde_json::json!({"registered": true}));
        }
        if action == "unregister" {
            super::autostart::set_autostart(false).map_err(|_| "autostart_cleanup_failed".to_string())?;
            return Ok(serde_json::json!({"unregistered": unregister_installation()?}));
        }
        if !["connect", "pair", "status", "show", "assistant", "quit"].contains(&action) {
            return Err("invalid_config".into());
        }
        let result = authorized_action(
            action,
            client,
            |text| message(text, true),
            || helper(action, client),
        )?;
        if action == "show" {
            launch_view("--show")?;
        }
        if action == "quit" {
            launch_view("--close-view")?;
        }
        if action == "assistant" {
            launch_view("--assistant-view")?;
        }
        Ok(result)
    })();
    let (value, code) = match result {
        Ok(value) => (value, 0),
        Err(error) => (serde_json::json!({"error": error}), 1),
    };
    println!("{}", value);
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn watchdog_commands_only_accept_known_host_ids() {
        for name in ["codex", "claude-code", "gemini-cli", "copilot-cli", "cursor", "opencode"] {
            let host: WatchdogHost = serde_json::from_value(serde_json::json!(name)).unwrap();
            assert_eq!(host.as_str(), name);
        }
        assert!(serde_json::from_str::<WatchdogHost>(r#""copilot-cli --uninstall""#).is_err());
    }

    #[test]
    fn preview_cannot_take_over_the_registered_installer() {
        let root = std::env::temp_dir().join(format!("maneki-entry-{}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let entry = root.join("installation.json");
        let preview = root.join("preview.exe");
        let installed = root.join("installed.exe");
        let read = || {
            let value: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&entry).unwrap()).unwrap();
            assert_eq!(value["schemaVersion"], 1);
            assert_eq!(value["protocolVersion"], 1);
            PathBuf::from(value["executable"].as_str().unwrap())
        };
        assert!(register_at(&root, &preview, Registration::Startup).is_err());
        assert!(!entry.exists());
        std::fs::create_dir(root.join("resources")).unwrap();
        let runtime = root.join("maneki-runtime.exe");
        let bundle = root.join("resources/maneki-runtime-bundle.js");
        let uninstaller = root.join("uninstall.exe");
        std::fs::write(&runtime, []).unwrap();
        std::fs::write(&bundle, []).unwrap();
        register_at(&root, &preview, Registration::Startup).unwrap();
        assert_eq!(read(), preview);
        register_at(&root, &installed, Registration::Installer).unwrap();
        assert_eq!(read(), installed);
        register_at(&root, &preview, Registration::Startup).unwrap();
        let preserved = read();
        std::fs::write(&uninstaller, []).unwrap();
        std::fs::write(&entry, b"incomplete").unwrap();
        register_at(&root, &installed, Registration::Startup).unwrap();
        assert_eq!(read(), installed);
        for file in [entry, runtime, bundle, uninstaller] {
            std::fs::remove_file(file).unwrap();
        }
        std::fs::remove_dir(root.join("resources")).unwrap();
        std::fs::remove_dir(root).unwrap();
        assert_eq!(preserved, installed);
    }

    #[test]
    fn unregister_only_removes_its_own_installation() {
        let dir = std::env::temp_dir().join(format!("maneki-unregister-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("installation.json");
        let owner = dir.join("owner.exe");
        std::fs::write(&path, serde_json::json!({"executable": owner}).to_string()).unwrap();
        assert!(!unregister_at(&path, &dir.join("other.exe")).unwrap());
        assert!(path.exists());
        assert!(unregister_at(&path, &owner).unwrap());
        assert!(!unregister_at(&path, &owner).unwrap());
        std::fs::remove_dir(&dir).unwrap();
    }

    #[test]
    fn rejecting_pair_or_quit_never_reaches_privileged_helper() {
        for action in ["pair", "quit"] {
            let result = authorized_action(
                action,
                "web",
                |_| false,
                || panic!("denied action reached helper"),
            );
            assert_eq!(result.unwrap_err(), "user_denied");
        }
    }

    #[test]
    fn approval_is_required_once_and_helper_failure_is_preserved() {
        let result = authorized_action(
            "pair",
            "work",
            |text| {
                assert!(text.contains("work"));
                assert!(text.contains("仅授予观察与状态表达权限"));
                true
            },
            || Err("identity_mismatch".into()),
        );
        assert_eq!(result.unwrap_err(), "identity_mismatch");
        let result = authorized_action(
            "status",
            "work",
            |_| panic!("status asked for new privileges"),
            || Ok(serde_json::json!({"state":"stopped"})),
        );
        assert_eq!(result.unwrap()["state"], "stopped");
    }
}
