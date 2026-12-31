//! 管理与 Agent 常规子命令（全部同步零 Tokio）：
//! `pair` / `revoke` / `state` / `say` / `play` / `briefing` / `remind` / `reminders` / `graceful-stop`。

use std::io::Write;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use maneki_core::{
    is_canonical_uuid, is_valid_client_name, AgentReminderInput, ClientPreset, ClientScope,
    PetState, EXTERNAL_SCOPES,
};
use maneki_protocol::{
    format_loopback_base_url, ExpressionPlayRequest, ExpressionSayRequest, ExpressionStateRequest,
    LoopbackTransportConfig, ProtocolError, RootTokenFile, SyncAdminClient, SyncAdminTransport,
    SyncLoopbackTransport, SyncManekiClient, DEFAULT_MAX_RESPONSE_BYTES,
};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::admin::{ensure_client_credential, revoke_named_client};
use crate::env::{is_absolute_path_str, parse_port_str, CliEnv};

// ---------------------------------------------------------------------------
// `maneki pair`
// ---------------------------------------------------------------------------

pub fn run_pair_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut preset_str: Option<String> = None;
    let mut scopes_str: Option<String> = None;
    let mut config_dir_override: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut mcp_config = false;
    let mut unique_name = false;
    let mut positionals: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--preset" => {
                let Some(v) = args.get(i + 1) else {
                    return pair_usage(stderr);
                };
                preset_str = Some(v.clone());
                i += 2;
            }
            "--scopes" => {
                let Some(v) = args.get(i + 1) else {
                    return pair_usage(stderr);
                };
                scopes_str = Some(v.clone());
                i += 2;
            }
            "--config-dir" => {
                let Some(v) = args.get(i + 1) else {
                    return pair_usage(stderr);
                };
                config_dir_override = Some(PathBuf::from(v));
                i += 2;
            }
            "--port" => {
                let Some(v) = args.get(i + 1) else {
                    return pair_usage(stderr);
                };
                let Some(p) = parse_port_str(v) else {
                    return pair_usage(stderr);
                };
                port_override = Some(p);
                i += 2;
            }
            "--mcp-config" => {
                mcp_config = true;
                i += 1;
            }
            "--unique-name" => {
                unique_name = true;
                i += 1;
            }
            s if s.starts_with('-') => return pair_usage(stderr),
            other => {
                positionals.push(other.to_string());
                i += 1;
            }
        }
    }

    if positionals.len() != 1 {
        return pair_usage(stderr);
    }
    let name = &positionals[0];
    let config_dir = config_dir_override.unwrap_or_else(|| env.default_config_dir());
    let port = port_override.unwrap_or_else(|| env.default_port());

    if !is_valid_client_name(name)
        || !is_absolute_path_str(&config_dir.to_string_lossy(), env.is_windows())
    {
        return pair_usage(stderr);
    }

    let requested_scopes: Vec<String> = if let Some(raw_scopes) = scopes_str {
        let mut deduped = Vec::new();
        for part in raw_scopes.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let Some(parsed) = ClientScope::parse(part) else {
                return invalid_scope_err(stderr);
            };
            if !parsed.is_external() {
                return invalid_scope_err(stderr);
            }
            let s = parsed.as_str().to_string();
            if !deduped.contains(&s) {
                deduped.push(s);
            }
        }
        if deduped.is_empty() {
            return invalid_scope_err(stderr);
        }
        deduped
    } else {
        let preset_name = preset_str.as_deref().unwrap_or("bot");
        let Some(preset) = ClientPreset::parse(preset_name) else {
            let _ = writeln!(stderr, "无效 preset，可选：watchdog|bot|full");
            return 2;
        };
        preset
            .scopes()
            .iter()
            .map(|s| s.as_str().to_string())
            .collect()
    };

    let file_id = format!("clients/{name}");
    let scopes_csv = requested_scopes.join(",");
    let (saved, token_file) = match ensure_client_credential(
        &config_dir,
        port,
        &file_id,
        name,
        &scopes_csv,
        true,
        unique_name,
    ) {
        Ok(res) => res,
        Err(err) => {
            let _ = writeln!(stderr, "配对失败（{}）", err.code());
            return 1;
        }
    };

    if mcp_config {
        let scopes_match = saved.scopes.len() == requested_scopes.len()
            && requested_scopes
                .iter()
                .all(|req| saved.scopes.iter().any(|s| s == req));
        if !scopes_match {
            let _ = writeln!(
                stderr,
                "已有同名凭证的权限与本次请求不符，请为此宿主使用独立名称"
            );
            return 1;
        }
        // `--mcp-config` 仅输出原生可执行文件与 `MANEKI_TOKEN_FILE` 路径，绝不输出明文 token。
        let exe = env.cli_executable().to_string_lossy().into_owned();
        let cfg = json!({
            "command": exe,
            "args": ["mcp"],
            "env": {
                "MANEKI_TOKEN_FILE": token_file.to_string_lossy()
            }
        });
        if let Ok(text) = serde_json::to_string_pretty(&cfg) {
            let _ = writeln!(stdout, "{text}");
        }
        return 0;
    }

    // 常规 `pair` 输出同样绝不打印明文 token。
    let out = json!({
        "clientId": saved.client_id,
        "name": saved.name.as_deref().unwrap_or(name),
        "scopes": saved.scopes,
        "tokenFile": token_file.to_string_lossy(),
        "baseUrl": saved.base_url.unwrap_or_else(|| format!("http://127.0.0.1:{port}")),
    });
    if let Ok(text) = serde_json::to_string_pretty(&out) {
        let _ = writeln!(stdout, "{text}");
    }
    0
}

fn pair_usage(stderr: &mut dyn Write) -> i32 {
    let _ = writeln!(
        stderr,
        "用法：maneki pair <name> [--preset watchdog|bot|full | --scopes observe,express,briefing,remind] [--config-dir <dir>] [--port <n>] [--mcp-config] [--unique-name]"
    );
    2
}

fn invalid_scope_err(stderr: &mut dyn Write) -> i32 {
    let list: Vec<&str> = EXTERNAL_SCOPES.iter().map(|s| s.as_str()).collect();
    let _ = writeln!(stderr, "无效 scope，可选：{}", list.join(","));
    2
}

// ---------------------------------------------------------------------------
// `maneki revoke`
// ---------------------------------------------------------------------------

pub fn run_revoke_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut config_dir_override: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut positionals: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config-dir" => {
                let Some(v) = args.get(i + 1) else {
                    return revoke_usage(stderr);
                };
                config_dir_override = Some(PathBuf::from(v));
                i += 2;
            }
            "--port" => {
                let Some(v) = args.get(i + 1) else {
                    return revoke_usage(stderr);
                };
                let Some(p) = parse_port_str(v) else {
                    return revoke_usage(stderr);
                };
                port_override = Some(p);
                i += 2;
            }
            s if s.starts_with('-') => return revoke_usage(stderr),
            other => {
                positionals.push(other.to_string());
                i += 1;
            }
        }
    }

    if positionals.len() != 1 {
        return revoke_usage(stderr);
    }
    let target = &positionals[0];
    let config_dir = config_dir_override.unwrap_or_else(|| env.default_config_dir());
    let port = port_override.unwrap_or_else(|| env.default_port());

    if target.is_empty() || !is_absolute_path_str(&config_dir.to_string_lossy(), env.is_windows()) {
        return revoke_usage(stderr);
    }

    match revoke_named_client(&config_dir, port, target) {
        Ok(res) => {
            if let Ok(text) = serde_json::to_string(&res) {
                let _ = writeln!(stdout, "{text}");
            }
            0
        }
        Err(err) => {
            let _ = writeln!(stderr, "撤销失败（{}）", err.code());
            1
        }
    }
}

fn revoke_usage(stderr: &mut dyn Write) -> i32 {
    let _ = writeln!(
        stderr,
        "用法：maneki revoke <name|clientId> [--config-dir <dir>] [--port <n>]"
    );
    2
}

// ---------------------------------------------------------------------------
// `maneki state get | set <state> [--source-id <uuid>]`
// ---------------------------------------------------------------------------

pub fn run_state_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(sub) = args.first().map(String::as_str) else {
        return state_usage(stderr);
    };
    let mut source_id: Option<String> = None;
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--source-id" => {
                let Some(v) = args.get(i + 1) else {
                    return state_usage(stderr);
                };
                source_id = Some(v.clone());
                i += 2;
            }
            s if s.starts_with('-') => return state_usage(stderr),
            other => {
                positionals.push(other.to_string());
                i += 1;
            }
        }
    }

    let resolved_source_id = match source_id {
        Some(id) => {
            if !is_canonical_uuid(&id) {
                let _ = writeln!(stderr, "sourceId 必须为小写 UUID");
                return 2;
            }
            id
        }
        None => Uuid::new_v4().hyphenated().to_string(),
    };

    let client = match build_sync_cli_client(env) {
        Ok(c) => c,
        Err(msg) => {
            let _ = writeln!(stderr, "{msg}");
            return 1;
        }
    };

    match sub {
        "get" => match client.get_state() {
            Ok(state) => {
                let _ = writeln!(stdout, "{}", json!({ "state": state }));
                0
            }
            Err(err) => {
                let _ = writeln!(stderr, "{err}");
                1
            }
        },
        "set" => {
            let Some(state) = positionals
                .first()
                .and_then(|s| PetState::parse(s))
                .filter(|s| s.is_expression_state())
            else {
                return state_usage(stderr);
            };
            let req = ExpressionStateRequest {
                source_id: resolved_source_id,
                state,
            };
            match client.set_state(&req) {
                Ok(next) => {
                    let _ = writeln!(stdout, "{}", json!({ "state": next }));
                    0
                }
                Err(err) => {
                    let _ = writeln!(stderr, "{err}");
                    1
                }
            }
        }
        _ => state_usage(stderr),
    }
}

fn state_usage(stderr: &mut dyn Write) -> i32 {
    let _ = writeln!(
        stderr,
        "用法：maneki state get | set <idle|thinking|working|waiting_input|celebrating|error> [--source-id <uuid>]"
    );
    2
}

// ---------------------------------------------------------------------------
// `maneki say <text> [--ttl <ms>]`
// ---------------------------------------------------------------------------

pub fn run_say_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut ttl_ms: Option<u32> = None;
    let mut words: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--ttl" => {
                let Some(v) = args.get(i + 1) else {
                    return say_usage(stderr);
                };
                let Ok(n) = v.parse::<u32>() else {
                    return say_usage(stderr);
                };
                ttl_ms = Some(n);
                i += 2;
            }
            s if s.starts_with('-') => return say_usage(stderr),
            other => {
                words.push(other.to_string());
                i += 1;
            }
        }
    }
    let text = words.join(" ").trim().to_string();
    if text.is_empty() {
        return say_usage(stderr);
    }

    let client = match build_sync_cli_client(env) {
        Ok(c) => c,
        Err(msg) => {
            let _ = writeln!(stderr, "{msg}");
            return 1;
        }
    };
    match client.say(&ExpressionSayRequest { text, ttl_ms }) {
        Ok(res) => {
            if let Ok(encoded) = serde_json::to_string(&res) {
                let _ = writeln!(stdout, "{encoded}");
            }
            0
        }
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            1
        }
    }
}

fn say_usage(stderr: &mut dyn Write) -> i32 {
    let _ = writeln!(stderr, "用法：maneki say <text> [--ttl <ms>]");
    2
}

// ---------------------------------------------------------------------------
// `maneki play <action>`
// ---------------------------------------------------------------------------

pub fn run_play_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some(action) = args.first().filter(|a| !a.is_empty() && !a.starts_with('-')) else {
        let _ = writeln!(stderr, "用法：maneki play <action>");
        return 2;
    };
    let client = match build_sync_cli_client(env) {
        Ok(c) => c,
        Err(msg) => {
            let _ = writeln!(stderr, "{msg}");
            return 1;
        }
    };
    match client.play(&ExpressionPlayRequest {
        action: action.clone(),
    }) {
        Ok(res) => {
            if let Ok(encoded) = serde_json::to_string(&res) {
                let _ = writeln!(stdout, "{encoded}");
            }
            0
        }
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            1
        }
    }
}

// ---------------------------------------------------------------------------
// `maneki briefing`
// ---------------------------------------------------------------------------

pub fn run_briefing_command(
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let client = match build_sync_cli_client(env) {
        Ok(c) => c,
        Err(msg) => {
            let _ = writeln!(stderr, "{msg}");
            return 1;
        }
    };
    match client.get_briefing() {
        Ok(res) => {
            if let Ok(encoded) = serde_json::to_string_pretty(&res) {
                let _ = writeln!(stdout, "{encoded}");
            }
            0
        }
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            1
        }
    }
}

// ---------------------------------------------------------------------------
// `maneki remind` & `maneki reminders`
// ---------------------------------------------------------------------------

pub fn run_remind_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut request_id: Option<String> = None;
    let mut after_seconds: Option<u64> = None;
    let mut message: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--request-id" => {
                let Some(v) = args.get(i + 1) else {
                    return remind_usage(stderr);
                };
                request_id = Some(v.clone());
                i += 2;
            }
            "--after-seconds" => {
                let Some(v) = args.get(i + 1) else {
                    return remind_usage(stderr);
                };
                let Ok(n) = v.parse::<u64>() else {
                    return remind_usage(stderr);
                };
                after_seconds = Some(n);
                i += 2;
            }
            "--message" => {
                let Some(v) = args.get(i + 1) else {
                    return remind_usage(stderr);
                };
                message = Some(v.clone());
                i += 2;
            }
            _ => return remind_usage(stderr),
        }
    }

    let (Some(after_seconds), Some(message)) = (after_seconds, message) else {
        return remind_usage(stderr);
    };
    let req = AgentReminderInput {
        request_id: request_id.unwrap_or_else(|| Uuid::new_v4().hyphenated().to_string()),
        after_seconds,
        message,
    };

    let client = match build_sync_cli_client(env) {
        Ok(c) => c,
        Err(msg) => {
            let _ = writeln!(stderr, "{msg}");
            return 1;
        }
    };
    match client.post_json::<_, Value>("/v1/reminders", &req, &[200, 201, 202]) {
        Ok(res) => {
            if let Ok(encoded) = serde_json::to_string(&res) {
                let _ = writeln!(stdout, "{encoded}");
            }
            0
        }
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            1
        }
    }
}

fn remind_usage(stderr: &mut dyn Write) -> i32 {
    let _ = writeln!(
        stderr,
        "用法：maneki remind --after-seconds <n> --message <text> [--request-id <id>]"
    );
    2
}

pub fn run_reminders_command(
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let client = match build_sync_cli_client(env) {
        Ok(c) => c,
        Err(msg) => {
            let _ = writeln!(stderr, "{msg}");
            return 1;
        }
    };
    match client.get_json::<Value>("/v1/reminders/pending", DEFAULT_MAX_RESPONSE_BYTES) {
        Ok(res) => {
            if let Ok(encoded) = serde_json::to_string_pretty(&res) {
                let _ = writeln!(stdout, "{encoded}");
            }
            0
        }
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            1
        }
    }
}

// ---------------------------------------------------------------------------
// `maneki graceful-stop [--config-dir <dir>] [--port <n>] [--timeout-ms <n>]`
// ---------------------------------------------------------------------------

/// 经本机同 socket 管理员鉴权触发 `POST /v1/shutdown` 并等待回环端口释放（供 NSIS 优雅升级使用）。
pub fn run_graceful_stop_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut config_dir_override: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut timeout_ms: u64 = 5_000;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--config-dir" => {
                let Some(v) = args.get(i + 1) else {
                    return graceful_stop_usage(stderr);
                };
                config_dir_override = Some(PathBuf::from(v));
                i += 2;
            }
            "--port" => {
                let Some(v) = args.get(i + 1) else {
                    return graceful_stop_usage(stderr);
                };
                let Some(p) = parse_port_str(v) else {
                    return graceful_stop_usage(stderr);
                };
                port_override = Some(p);
                i += 2;
            }
            "--timeout-ms" => {
                let Some(v) = args.get(i + 1) else {
                    return graceful_stop_usage(stderr);
                };
                let Ok(ms) = v.parse::<u64>() else {
                    return graceful_stop_usage(stderr);
                };
                timeout_ms = ms.min(30_000);
                i += 2;
            }
            _ => return graceful_stop_usage(stderr),
        }
    }

    let config_dir = config_dir_override.unwrap_or_else(|| env.default_config_dir());
    let port = port_override.unwrap_or_else(|| env.default_port());

    let root_path = config_dir.join("root-token");
    if !root_path.exists() {
        let _ = writeln!(
            stdout,
            "{}",
            json!({ "stopping": false, "stopped": true, "alreadyStopped": true })
        );
        return 0;
    }

    let root_token = match RootTokenFile::read(&root_path) {
        Ok(tok) => tok,
        Err(err) => {
            let _ = writeln!(stderr, "优雅停止失败（invalid_root_token）：{err}");
            return 1;
        }
    };
    let base_url = match format_loopback_base_url(port) {
        Ok(u) => u,
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return 1;
        }
    };
    let transport = match SyncAdminTransport::new(
        root_token,
        &base_url,
        None,
        LoopbackTransportConfig::default(),
    ) {
        Ok(t) => t,
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return 1;
        }
    };
    let admin = SyncAdminClient::new(transport);
    match admin.shutdown() {
        Ok(resp) => {
            let stopped = wait_for_port_release(port, Duration::from_millis(timeout_ms));
            let _ = writeln!(
                stdout,
                "{}",
                json!({ "stopping": resp.stopping, "stopped": stopped })
            );
            if stopped { 0 } else { 1 }
        }
        Err(ProtocolError::Io(ref io_err))
            if io_err.kind() == std::io::ErrorKind::ConnectionRefused =>
        {
            let _ = writeln!(
                stdout,
                "{}",
                json!({ "stopping": false, "stopped": true, "alreadyStopped": true })
            );
            0
        }
        Err(err) => {
            let _ = writeln!(stderr, "优雅停止失败：{err}");
            1
        }
    }
}

fn graceful_stop_usage(stderr: &mut dyn Write) -> i32 {
    let _ = writeln!(
        stderr,
        "用法：maneki graceful-stop [--config-dir <dir>] [--port <n>] [--timeout-ms <n>]"
    );
    2
}

fn wait_for_port_release(port: u16, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    loop {
        if TcpStream::connect_timeout(&addr, Duration::from_millis(120)).is_err() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(80));
    }
}

// ---------------------------------------------------------------------------
// Shared Sync CLI Client Builder
// ---------------------------------------------------------------------------

fn build_sync_cli_client(env: &CliEnv) -> Result<SyncManekiClient<SyncLoopbackTransport>, String> {
    let Some(token_file) = env.non_empty_var("MANEKI_TOKEN_FILE") else {
        return Err("缺少环境变量 MANEKI_TOKEN_FILE（请先运行 maneki pair 获取凭证文件）".to_string());
    };
    let transport = SyncLoopbackTransport::from_token_file(
        Path::new(token_file),
        env.runtime_url_override(),
        LoopbackTransportConfig::default(),
    )
    .map_err(|e| e.to_string())?;
    Ok(SyncManekiClient::new(transport))
}
