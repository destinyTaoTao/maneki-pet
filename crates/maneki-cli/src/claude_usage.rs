//! Claude Code 终端 `statusLine` 订阅额度上报（`maneki claude-usage`）与配置管理（`maneki setup-claude-usage`）。
//!
//! - `maneki claude-usage`：零 Tokio 同步快速路径，800 ms 硬超时，静默降级退出 0；
//! - `maneki setup-claude-usage [--wrap] [--print-command] [--uninstall]`：完整对标 v2，
//!   输出原生 `maneki.exe claude-usage` 入口，并兼容识别与无损卸载旧版 Node/PowerShell 托管入口。

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use base64::Engine;
use maneki_core::{AgentUsageWindow, CLAUDE_CODE_USAGE_CLIENT};
use maneki_protocol::{
    format_loopback_base_url, ClaudeUsageReportRequest, ClaudeUsageReportResponse,
    LoopbackTransportConfig, SyncLoopbackTransport, SyncManekiClient,
};
use serde_json::{Map, Value};

use crate::admin::ensure_client_credential;
use crate::env::{
    is_absolute_path_str, parse_port_str, read_bounded_reader, read_bounded_stdin, BoundedRead,
    CliEnv, ExitWatchdogGuard,
};
use crate::setup::{read_setup_file, write_setup_file};

/// `maneki claude-usage` 同步上报超时（800 ms，与 v2 一致）。
pub const CLAUDE_USAGE_TIMEOUT_MS: u64 = 800;
/// `maneki claude-usage` 最大 stdin 字节数（与 v2 `claude-usage.ts` 一致，覆盖完整 statusLine JSON）。
pub const CLAUDE_USAGE_MAX_BYTES: usize = 1024 * 1024;
const MAX_RESET_SECONDS: i64 = 8_640_000_000_000;

const OWNER_HEADER: &str = "# Maneki Claude Code usage v1\n";
const WRAPPER_START: &str = "tee -p >(\n";
const WRAPPER_MIDDLE: &str = " >/dev/null 2>&1\n) | (\n";
const WRAPPER_END: &str = "\n)";
const REPORTER_MARKER: &str = " --maneki-managed";
const POWERSHELL_PREFIX: &str = "powershell.exe -NoProfile -NonInteractive -EncodedCommand ";

/// 从 Claude Code statusLine JSON 中仅提取 `five_hour`（300m）与 `seven_day`（10080m）订阅窗口。
pub fn parse_claude_usage(input: &Value) -> Vec<AgentUsageWindow> {
    let Some(limits) = input
        .as_object()
        .and_then(|o| o.get("rate_limits"))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };

    let mut windows = Vec::new();
    for (key, duration_minutes) in [("five_hour", 300_u64), ("seven_day", 10_080_u64)] {
        let Some(window) = limits.get(key).and_then(Value::as_object) else {
            continue;
        };
        let Some(used_percent) = window.get("used_percentage").and_then(Value::as_f64) else {
            continue;
        };
        if !used_percent.is_finite() || !(0.0..=100.0).contains(&used_percent) {
            continue;
        }
        let resets_at = window
            .get("resets_at")
            .and_then(exact_positive_reset_seconds)
            .map(|sec| sec * 1000);
        windows.push(AgentUsageWindow {
            duration_minutes: Some(duration_minutes),
            used_percent,
            resets_at,
            label: None,
            value_text: None,
            detail: None,
        });
    }
    windows
}

fn exact_positive_reset_seconds(val: &Value) -> Option<i64> {
    if let Some(i) = val.as_i64() {
        return (i > 0 && i <= MAX_RESET_SECONDS).then_some(i);
    }
    if let Some(u) = val.as_u64() {
        let i = i64::try_from(u).ok()?;
        return (i > 0 && i <= MAX_RESET_SECONDS).then_some(i);
    }
    if let Some(f) = val.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && f > 0.0 && f <= MAX_RESET_SECONDS as f64 {
            return Some(f as i64);
        }
    }
    None
}

/// `maneki claude-usage [--token-file <path>] [--port <n>] [--maneki-managed]`
pub fn run_claude_usage_command(args: &[String], env: &CliEnv) -> i32 {
    let _watchdog = ExitWatchdogGuard::arm(Duration::from_millis(CLAUDE_USAGE_TIMEOUT_MS), false);
    execute_claude_usage_with_io(args, env, None)
}

/// 可注入 stdin 的 `claude-usage` 同步执行体（零 Tokio，静默退出 0）。
pub fn execute_claude_usage_with_io(
    args: &[String],
    env: &CliEnv,
    stdin_override: Option<&mut dyn Read>,
) -> i32 {
    let _ = (|| -> Option<()> {
        let mut token_file: Option<String> = None;
        let mut port_override: Option<u16> = None;
        let mut i = 0;
        while i < args.len() {
            match args[i].as_str() {
                "--token-file" => {
                    token_file = Some(args.get(i + 1)?.clone());
                    i += 2;
                }
                "--port" => {
                    port_override = Some(parse_port_str(args.get(i + 1)?)?);
                    i += 2;
                }
                "--maneki-managed" => {
                    i += 1;
                }
                _ => return None,
            }
        }
        let token_path = token_file.or_else(|| {
            env.non_empty_var("MANEKI_TOKEN_FILE")
                .map(ToString::to_string)
        })?;
        let read_res = match stdin_override {
            Some(reader) => read_bounded_reader(reader, CLAUDE_USAGE_MAX_BYTES),
            None => read_bounded_stdin(CLAUDE_USAGE_MAX_BYTES),
        };
        let raw = match read_res {
            Ok(BoundedRead::Text(s)) if !s.is_empty() => s,
            _ => return None,
        };
        let parsed: Value = serde_json::from_str(&raw).ok()?;
        let windows = parse_claude_usage(&parsed);
        if windows.is_empty() {
            return None;
        }
        let base_url = match port_override {
            Some(port) => Some(format_loopback_base_url(port).ok()?),
            None => env.runtime_url_override().map(ToString::to_string),
        };
        let config = LoopbackTransportConfig {
            timeout: Duration::from_millis(CLAUDE_USAGE_TIMEOUT_MS),
            max_response_bytes: 4096,
        };
        let transport =
            SyncLoopbackTransport::from_token_file(Path::new(&token_path), base_url.as_deref(), config)
                .ok()?;
        let client = SyncManekiClient::new(transport);
        let _: Result<ClaudeUsageReportResponse, _> = client.post_json(
            "/v1/usage/claude-code/report",
            &ClaudeUsageReportRequest { windows },
            &[200, 202],
        );
        Some(())
    })();
    0
}

// ---------------------------------------------------------------------------
// `maneki setup-claude-usage [--wrap] [--print-command] [--uninstall]`
// ---------------------------------------------------------------------------

pub fn run_setup_claude_usage_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    match execute_setup_claude_usage(args, env, stdout) {
        Ok(()) => 0,
        Err(msg) => {
            let _ = writeln!(stderr, "{msg}");
            1
        }
    }
}

fn execute_setup_claude_usage(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let mut uninstall = false;
    let mut print_command = false;
    let mut wrap = false;
    let mut config_dir_override: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--uninstall" => {
                uninstall = true;
                i += 1;
            }
            "--print-command" => {
                print_command = true;
                i += 1;
            }
            "--wrap" => {
                wrap = true;
                i += 1;
            }
            "--config-dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "用法：maneki setup-claude-usage [--uninstall|--print-command|--wrap]".to_string())?;
                config_dir_override = Some(PathBuf::from(val));
                i += 2;
            }
            "--port" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| "用法：maneki setup-claude-usage [--uninstall|--print-command|--wrap]".to_string())?;
                port_override = Some(
                    parse_port_str(val)
                        .ok_or_else(|| "无效端口（需为 1..=65535）".to_string())?,
                );
                i += 2;
            }
            _ => {
                return Err(
                    "用法：maneki setup-claude-usage [--uninstall|--print-command|--wrap]".to_string(),
                );
            }
        }
    }
    if usize::from(uninstall) + usize::from(print_command) + usize::from(wrap) > 1 {
        return Err(
            "用法：maneki setup-claude-usage [--uninstall|--print-command|--wrap]".to_string(),
        );
    }

    let git_bash = find_git_bash(env);
    let use_powershell = env.is_windows() && git_bash.is_none();
    let config_dir = config_dir_override.unwrap_or_else(|| env.default_config_dir());
    let port = port_override.unwrap_or_else(|| env.default_port());

    if print_command {
        let cmd = prepare_reporter_command(env, &config_dir, port, use_powershell)?;
        let _ = writeln!(stdout, "{cmd}");
        return Ok(());
    }

    let settings_path = claude_settings_path(env)?;
    let original = read_setup_file(&settings_path)?;
    let mut settings = match &original {
        Some(bytes) => parse_json_object_bytes(bytes, "Claude Code 设置必须是 JSON 对象")?,
        None => Map::new(),
    };
    let status_line_obj = settings.get("statusLine").and_then(Value::as_object).cloned();
    let current = status_line_obj.as_ref().and_then(|sl| {
        if sl.get("type").and_then(Value::as_str) == Some("command") {
            sl.get("command").and_then(Value::as_str).map(ToString::to_string)
        } else {
            None
        }
    });
    let installed = current.as_deref().and_then(parse_managed_status_line);

    if uninstall {
        let Some(managed_info) = installed else {
            let _ = writeln!(stdout, "当前没有 Maneki 管理的 Claude Code 用量入口。");
            return Ok(());
        };
        match managed_info.original {
            None => {
                settings.remove("statusLine");
            }
            Some(orig_cmd) => {
                let mut sl = status_line_obj.unwrap_or_default();
                sl.insert("command".to_string(), Value::String(orig_cmd));
                settings.insert("statusLine".to_string(), Value::Object(sl));
            }
        }
    } else {
        let has_status_line = settings.contains_key("statusLine");
        if has_status_line && installed.is_none() && !wrap {
            return Err(
                "已保留现有 Claude Code 状态栏。Git Bash 环境可加 --wrap，或用 --print-command 获取上报命令。"
                    .to_string(),
            );
        }
        if has_status_line && current.is_none() {
            return Err("现有状态栏格式不可合并，请用 --print-command 手动接入。".to_string());
        }
        let previous = match installed {
            Some(m) => m.original,
            None => current,
        };
        if previous.is_some() && !supports_wrapper(git_bash.as_deref()) {
            return Err(
                "自动合并需要 Windows Git Bash，请用 --print-command 手动接入。".to_string(),
            );
        }
        let reporter = prepare_reporter_command(env, &config_dir, port, use_powershell)?;
        let command = match previous {
            None => reporter,
            Some(prev) => format!("{WRAPPER_START}{reporter}{WRAPPER_MIDDLE}{prev}{WRAPPER_END}"),
        };
        let mut sl = status_line_obj.unwrap_or_default();
        sl.insert("type".to_string(), Value::String("command".to_string()));
        sl.insert(
            "command".to_string(),
            Value::String(format!("{OWNER_HEADER}{command}")),
        );
        settings.insert("statusLine".to_string(), Value::Object(sl));
    }

    let next = format!(
        "{}\n",
        serde_json::to_string_pretty(&Value::Object(settings))
            .map_err(|_| "无法序列化 Claude Code 配置".to_string())?
    );
    if let Some(backup) = write_setup_file(&settings_path, original.as_deref(), &next)? {
        let _ = writeln!(stdout, "备份：{}", backup.display());
    }
    if uninstall {
        let _ = writeln!(stdout, "已移除 Maneki 的 Claude Code 用量入口。");
    } else {
        let _ = writeln!(stdout, "已接入 Claude Code 终端用量。");
    }
    Ok(())
}

pub(crate) struct ManagedStatusLine {
    pub(crate) original: Option<String>,
}

/// 识别 Maneki 托管的独立状态栏命令或外包层（兼容 v2 Node 与 v3 原生 CLI）。
pub(crate) fn parse_managed_status_line(command: &str) -> Option<ManagedStatusLine> {
    let owned = command.strip_prefix(OWNER_HEADER)?;
    if !owned.starts_with(WRAPPER_START) {
        return is_claude_usage_reporter(owned).then_some(ManagedStatusLine { original: None });
    }
    let after_start = &owned[WRAPPER_START.len()..];
    let marker_pos = after_start.find(WRAPPER_MIDDLE)?;
    let reporter_part = &after_start[..marker_pos];
    if !owned.ends_with(WRAPPER_END) || !is_claude_usage_reporter(reporter_part) {
        return None;
    }
    let orig_start = WRAPPER_START.len() + marker_pos + WRAPPER_MIDDLE.len();
    let orig_end = owned.len() - WRAPPER_END.len();
    Some(ManagedStatusLine {
        original: Some(owned[orig_start..orig_end].to_string()),
    })
}

fn is_claude_usage_reporter(command: &str) -> bool {
    let decoded = if let Some(b64) = command.strip_prefix(POWERSHELL_PREFIX) {
        let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64) else {
            return false;
        };
        if bytes.len() % 2 != 0 {
            return false;
        }
        let u16s: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        match String::from_utf16(&u16s) {
            Ok(s) => s,
            Err(_) => return false,
        }
    } else {
        command.to_string()
    };
    decoded.ends_with(REPORTER_MARKER) && decoded.contains(" claude-usage --token-file ")
}

fn prepare_reporter_command(
    env: &CliEnv,
    config_dir: &Path,
    port: u16,
    use_powershell: bool,
) -> Result<String, String> {
    if !is_absolute_path_str(&config_dir.to_string_lossy(), env.is_windows()) {
        return Err("Runtime 配置目录必须使用绝对路径".to_string());
    }
    let file_id = format!("clients/{CLAUDE_CODE_USAGE_CLIENT}");
    let (cred, token_file) = ensure_client_credential(
        config_dir,
        port,
        &file_id,
        CLAUDE_CODE_USAGE_CLIENT,
        "observe",
        true,
        false,
    )
    .map_err(|e| format!("配对失败（{}）", e.code()))?;
    if cred.scopes.len() != 1 || cred.scopes[0] != "observe" {
        return Err("已有 Claude Code 用量凭证的授权与预期不符".to_string());
    }
    Ok(format_native_claude_usage_reporter(
        &env.cli_executable(),
        &token_file,
        port,
        env.is_windows(),
        use_powershell,
    ))
}

/// 生成原生 `maneki(.exe) claude-usage` 上报命令（Git Bash 单引号或 PowerShell UTF-16LE EncodedCommand）。
pub fn format_native_claude_usage_reporter(
    exe: &Path,
    token_file: &Path,
    port: u16,
    is_windows: bool,
    use_powershell: bool,
) -> String {
    let exe_str = exe.to_string_lossy();
    let token_str = token_file.to_string_lossy();
    if use_powershell {
        let script = format!(
            "$ProgressPreference = 'SilentlyContinue'; & {} claude-usage --token-file {} --port {} --maneki-managed",
            powershell_quote(&exe_str),
            powershell_quote(&token_str),
            port
        );
        let utf16le: Vec<u8> = script
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        let encoded = base64::engine::general_purpose::STANDARD.encode(utf16le);
        format!("{POWERSHELL_PREFIX}{encoded}")
    } else {
        format!(
            "{} claude-usage --token-file {} --port {} --maneki-managed",
            bash_quote(&exe_str, is_windows),
            bash_quote(&token_str, is_windows),
            port
        )
    }
}

fn bash_quote(value: &str, is_windows: bool) -> String {
    let normalized = if is_windows {
        value.replace('\\', "/")
    } else {
        value.to_string()
    };
    format!("'{}'", normalized.replace('\'', "'\"'\"'"))
}

fn powershell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn claude_settings_path(env: &CliEnv) -> Result<PathBuf, String> {
    if let Some(dir) = env.non_empty_var("CLAUDE_CONFIG_DIR") {
        return Ok(PathBuf::from(dir).join("settings.json"));
    }
    let home = env
        .home_dir()
        .ok_or_else(|| "无法定位用户主目录".to_string())?;
    Ok(home.join(".claude").join("settings.json"))
}

fn parse_json_object_bytes(bytes: &[u8], err_msg: &str) -> Result<Map<String, Value>, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| err_msg.to_string())?
        .trim_start_matches('\u{FEFF}');
    let val: Value = serde_json::from_str(text).map_err(|_| err_msg.to_string())?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err(err_msg.to_string()),
    }
}

fn find_git_bash(env: &CliEnv) -> Option<PathBuf> {
    if !env.is_windows() {
        return None;
    }
    if let Some(explicit) = env.non_empty_var("CLAUDE_CODE_GIT_BASH_PATH") {
        let p = PathBuf::from(explicit);
        return (is_absolute_path_str(explicit, true) && p.is_file()).then_some(p);
    }
    let candidates = [
        env.non_empty_var("ProgramFiles").map(PathBuf::from),
        env.non_empty_var("ProgramFiles(x86)").map(PathBuf::from),
        env.non_empty_var("LOCALAPPDATA")
            .map(|p| PathBuf::from(p).join("Programs")),
    ];
    for root in candidates.into_iter().flatten() {
        let candidate = root.join("Git").join("bin").join("bash.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn supports_wrapper(git_bash: Option<&Path>) -> bool {
    let Some(bash) = git_bash else {
        return false;
    };
    let mut cmd = Command::new(bash);
    cmd.args([
        "--noprofile",
        "--norc",
        "-c",
        "tee -p >(cat >/dev/null) </dev/null >/dev/null",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.status().is_ok_and(|s| s.success())
}
