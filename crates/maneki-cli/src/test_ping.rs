//! 零 Tokio 同步端到端通道验证命令：`maneki test-ping --host <id> [--token-file <path>]`。
//!
//! 见 `docs/architecture.md §10.5`：
//! - 读取宿主真实 `clients/<host>-watchdog.json`（`observe` 权限）凭证；
//! - 在单条回环连接上完成 `/v1/health` HMAC-SHA256 挑战校验 -> `POST /v1/observations/event`（携带 `testPing: true`）；
//! - 精确测量单次往返耗时（ms），绝不写入活动会话表、不携带路径或正文；
//! - 旧版 Runtime 拒绝 `testPing`（HTTP 400）时明确返回 `runtime_upgrade_required` 且不降级发送脏会话。

use std::io::Write;
use std::path::PathBuf;
use std::time::Instant;

use maneki_core::{
    ObservationHost, ObservationPhase, SessionObservationEventInput, TEST_PING_PREFIX,
};
use maneki_protocol::{
    format_loopback_base_url, LoopbackTransportConfig, ProtocolError, SyncLoopbackTransport,
    SyncManekiClient,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::env::{parse_port_str, CliEnv};

/// `maneki test-ping --json` 结构化结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestPingResult {
    pub ok: bool,
    pub host: String,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub received_at: Option<i64>,
}

/// `maneki test-ping --host <id> [--token-file <path>] [--config-dir <dir>] [--port <n>] [--json]`
pub fn run_test_ping_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut host_str: Option<String> = None;
    let mut token_file: Option<PathBuf> = None;
    let mut config_dir_override: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut json_output = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--host" => {
                let Some(v) = args.get(i + 1) else {
                    return test_ping_usage(stderr);
                };
                host_str = Some(v.clone());
                i += 2;
            }
            "--token-file" => {
                let Some(v) = args.get(i + 1) else {
                    return test_ping_usage(stderr);
                };
                token_file = Some(PathBuf::from(v));
                i += 2;
            }
            "--config-dir" => {
                let Some(v) = args.get(i + 1) else {
                    return test_ping_usage(stderr);
                };
                config_dir_override = Some(PathBuf::from(v));
                i += 2;
            }
            "--port" => {
                let Some(v) = args.get(i + 1) else {
                    return test_ping_usage(stderr);
                };
                let Some(port) = parse_port_str(v) else {
                    return test_ping_usage(stderr);
                };
                port_override = Some(port);
                i += 2;
            }
            "--json" => {
                json_output = true;
                i += 1;
            }
            _ => return test_ping_usage(stderr),
        }
    }

    let Some(host) = host_str.as_deref().and_then(ObservationHost::parse) else {
        return test_ping_usage(stderr);
    };

    let config_dir = config_dir_override.unwrap_or_else(|| env.default_config_dir());
    let cred_path = token_file.unwrap_or_else(|| {
        config_dir
            .join("clients")
            .join(format!("{}-watchdog.json", host.as_str()))
    });

    let base_url_override = match port_override {
        Some(port) => match format_loopback_base_url(port) {
            Ok(url) => Some(url),
            Err(err) => {
                let _ = writeln!(stderr, "{err}");
                return 1;
            }
        },
        None => env.runtime_url_override().map(ToString::to_string),
    };

    let transport = match SyncLoopbackTransport::from_token_file(
        &cred_path,
        base_url_override.as_deref(),
        LoopbackTransportConfig::for_hook(),
    ) {
        Ok(t) => t,
        Err(err) => {
            let _ = writeln!(
                stderr,
                "读取 {} 守夜凭证失败（请先运行 maneki setup {}）：{err}",
                host.as_str(),
                host.as_str()
            );
            return 1;
        }
    };

    let event = SessionObservationEventInput {
        event_kind: None,
        host,
        source_id: None,
        profile_id: None,
        session_id: format!("{TEST_PING_PREFIX}{}", Uuid::new_v4().hyphenated()),
        project_name: "Maneki".to_string(),
        project_parent: None,
        phase: ObservationPhase::Working,
        summary: None,
        observed_at: Some(env.now_utc_ms()),
        focus_hint: None,
        test_ping: Some(true),
    };

    let client = SyncManekiClient::new(transport);
    let start = Instant::now();
    match client.report_observation_event(&event) {
        Ok(receipt) if receipt.accepted => {
            let latency_ms = start.elapsed().as_millis() as u64;
            if json_output {
                let res = TestPingResult {
                    ok: true,
                    host: host.as_str().to_string(),
                    latency_ms,
                    received_at: receipt.received_at,
                };
                if let Ok(encoded) = serde_json::to_string(&res) {
                    let _ = writeln!(stdout, "{encoded}");
                }
            } else {
                let _ = writeln!(stdout, "✓ 本机通道正常（延迟 {latency_ms} ms）");
            }
            0
        }
        Ok(_) => {
            let _ = writeln!(stderr, "测试招手未被接受（test_ping_rejected）");
            1
        }
        Err(ProtocolError::RuntimeUpgradeRequired) => {
            let _ = writeln!(
                stderr,
                "当前 Runtime 版本过旧，不支持测试招手（runtime_upgrade_required）"
            );
            1
        }
        Err(ProtocolError::ApiError { status: 429, code }) => {
            let _ = writeln!(stderr, "测试招手过于频繁，请稍后再试（{code}）");
            1
        }
        Err(err) => {
            let _ = writeln!(stderr, "测试招手失败：{err}");
            1
        }
    }
}

fn test_ping_usage(stderr: &mut dyn Write) -> i32 {
    let _ = writeln!(
        stderr,
        "用法：maneki test-ping --host <codex|claude-code|gemini-cli|copilot-cli|cursor|opencode> [--token-file <path>] [--config-dir <dir>] [--port <n>] [--json]"
    );
    2
}
