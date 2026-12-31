//! `maneki-cli` 端到端集成测试套件：
//! 覆盖全部 6 个 `HookParser`、零 Tokio 同步 Hook 与丢弃诊断、声明式 `setup` 安装/迁移/卸载、
//! `doctor`、`test-ping`、`diagnostics`、管理子命令、alpha.10 兼容分发层与 `rmcp` MCP stdio 桥。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;

use maneki_cli::claude_usage::{
    execute_claude_usage_with_io, parse_claude_usage, run_setup_claude_usage_command,
};
use maneki_cli::doctor::DoctorReport;
use maneki_cli::env::CliEnv;
use maneki_cli::hooks::{
    execute_hook_with_io, execute_opencode_event_with_io, ClaudeCodeHookParser, CodexHookParser,
    CopilotCliHookParser, CursorHookParser, GeminiCliHookParser, HookParser, OpenCodeEventParser,
    CODEX_MCP_TOOL_NAME, HOOK_MAX_BYTES,
};
use maneki_cli::legacy_shim::{
    match_legacy_runtime_bundle_args, try_dispatch_legacy_runtime_bundle,
};
use maneki_cli::mcp::{tools_for_credential, validate_codex_hook_call, ManekiMcpServer};
use maneki_cli::run_cli_with_io;
use maneki_cli::setup::{
    classify_grouped_hook_command, detect_managed_opencode_plugin_version, opencode_plugin_legacy,
    opencode_plugin_v3, write_setup_file, HostSetupCheckReport, ManagedMatchKind,
};
use maneki_core::{
    AuditCategory, AuditEvent, AuditKind, ObservationEventKind, ObservationHost, ObservationPhase,
};
use maneki_protocol::{
    client_identity_proof_from_token, runtime_identity_proof, AsyncLoopbackTransport,
    AsyncManekiClient, ClientInfo, DiagnosticsResponse, InstallationRecord, LoopbackTransportConfig,
    ObservationsDiagnostics, PairedClientCredential, PairedClientsDiagnostics, RootToken,
    RootTokenFile, RuntimeMode, SqliteDiagnostics, HEADER_FOCUS_HINT, V3_CAPABILITIES,
};
use maneki_storage::{HookDiagnosticsStore, HookDropReason, SqliteStore};
use rmcp::ServiceExt;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Test Helpers & Ephemeral Single-Socket HMAC Mock Runtime Server
// ---------------------------------------------------------------------------

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("maneki-cli-test-{tag}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[derive(Debug, Clone)]
struct CapturedRequest {
    path: String,
    body: Value,
}

struct MockRuntimeState {
    instance_id: String,
    root_token: String,
    clients: BTreeMap<String, (String, String, Vec<String>)>, // token -> (client_id, name, scopes)
    captured: Vec<CapturedRequest>,
    declare_focus_hint: bool,
    reject_test_ping_status: Option<u16>,
    shutdown_called: bool,
}

struct EphemeralMockRuntime {
    port: u16,
    instance_id: String,
    root_token: String,
    state: Arc<Mutex<MockRuntimeState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl EphemeralMockRuntime {
    fn start(config_dir: &Path) -> Self {
        fs::create_dir_all(config_dir).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let instance_id = "rt-AbCdEf012345".to_string();
        let root = RootToken::new("RRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRRR").unwrap();
        RootTokenFile::write_atomic(&config_dir.join("root-token"), &root).unwrap();

        let state = Arc::new(Mutex::new(MockRuntimeState {
            instance_id: instance_id.clone(),
            root_token: root.as_str().to_string(),
            clients: BTreeMap::new(),
            captured: Vec::new(),
            declare_focus_hint: true,
            reject_test_ping_status: None,
            shutdown_called: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let srv_state = Arc::clone(&state);
        let srv_stop = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !srv_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        handle_mock_conn(stream, port, &srv_state, &srv_stop);
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            instance_id,
            root_token: root.as_str().to_string(),
            state,
            stop,
            handle: Some(handle),
        }
    }

    fn register_client(
        &self,
        config_dir: &Path,
        name: &str,
        scopes: &[&str],
    ) -> (PairedClientCredential, PathBuf) {
        let client_id = format!("client-{}", &Uuid::new_v4().simple().to_string()[..12]);
        let token = format!("tok_{}", Uuid::new_v4().simple());
        let scopes_vec: Vec<String> = scopes.iter().map(|s| (*s).to_string()).collect();
        self.state.lock().unwrap().clients.insert(
            token.clone(),
            (client_id.clone(), name.to_string(), scopes_vec.clone()),
        );
        let cred = PairedClientCredential {
            instance_id: self.instance_id.clone(),
            client_id,
            name: Some(name.to_string()),
            scopes: scopes_vec,
            token,
            base_url: Some(format!("http://127.0.0.1:{}", self.port)),
        };
        let path = config_dir.join("clients").join(format!("{name}.json"));
        cred.write_atomic(&path).unwrap();
        (cred, path)
    }

    fn captured(&self) -> Vec<CapturedRequest> {
        self.state.lock().unwrap().captured.clone()
    }
}

impl Drop for EphemeralMockRuntime {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct RawHttpReq {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

fn read_http_req(reader: &mut BufReader<TcpStream>) -> Option<RawHttpReq> {
    let mut first = String::new();
    if reader.read_line(&mut first).ok()? == 0 {
        return None;
    }
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).ok()? == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    if len > 0 {
        reader.read_exact(&mut body).ok()?;
    }
    Some(RawHttpReq {
        method,
        path,
        headers,
        body,
    })
}

fn write_http_json(
    stream: &mut TcpStream,
    status: u16,
    headers: &[(&str, &str)],
    body: &str,
    keep_alive: bool,
) {
    let mut resp = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {}\r\n",
        body.len(),
        if keep_alive { "keep-alive" } else { "close" }
    );
    for (k, v) in headers {
        resp.push_str(&format!("{k}: {v}\r\n"));
    }
    resp.push_str("\r\n");
    resp.push_str(body);
    let _ = stream.write_all(resp.as_bytes());
    let _ = stream.flush();
}

fn handle_mock_conn(
    stream: TcpStream,
    port: u16,
    state: &Arc<Mutex<MockRuntimeState>>,
    stop: &Arc<AtomicBool>,
) {
    let mut reader = BufReader::new(stream);
    for _ in 0..4 {
        let Some(RawHttpReq {
            method,
            path,
            headers,
            body,
        }) = read_http_req(&mut reader)
        else {
            break;
        };
        let keep_alive = headers
            .get("connection")
            .is_some_and(|v| v.eq_ignore_ascii_case("keep-alive"));

        if method == "GET" && path == "/v1/health" {
            let st = state.lock().unwrap();
            let challenge = headers.get("x-maneki-challenge").cloned().unwrap_or_default();
            let mut resp_obj = json!({
                "status": "ok",
                "version": "0.3.0-alpha.1",
                "protocolVersion": 2,
                "instanceId": st.instance_id,
                "boundPort": port,
                "capabilities": V3_CAPABILITIES,
            });
            if let Some(cid) = headers.get("x-maneki-client-id") {
                if let Some((tok, _)) = st.clients.iter().find(|(_, (id, _, _))| id == cid) {
                    let proof =
                        client_identity_proof_from_token(tok, cid, &challenge, &st.instance_id, port);
                    resp_obj["clientProof"] = Value::String(proof);
                }
            } else if !challenge.is_empty() {
                let proof = runtime_identity_proof(
                    &st.root_token,
                    &challenge,
                    2,
                    &st.instance_id,
                    port,
                );
                resp_obj["identityProof"] = Value::String(proof);
            }
            let extra = if st.declare_focus_hint {
                vec![(HEADER_FOCUS_HINT, "1")]
            } else {
                vec![]
            };
            write_http_json(reader.get_mut(), 200, &extra, &resp_obj.to_string(), keep_alive);
            if !keep_alive {
                break;
            }
            continue;
        }

        let auth = headers.get("authorization").cloned();
        let bearer = auth
            .as_deref()
            .and_then(|v| v.strip_prefix("Bearer "))
            .unwrap_or("")
            .to_string();
        let body_json: Value = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&body).unwrap_or(Value::Null)
        };

        let mut st = state.lock().unwrap();
        st.captured.push(CapturedRequest {
            path: path.clone(),
            body: body_json.clone(),
        });

        let (status, resp_body) = match (method.as_str(), path.as_str()) {
            ("POST", "/v1/pair") if bearer == st.root_token => {
                let name = body_json["name"].as_str().unwrap_or("client").to_string();
                let unique = body_json["uniqueName"].as_bool().unwrap_or(false);
                if unique && st.clients.values().any(|(_, n, _)| n == &name) {
                    (409, json!({ "error": "client_name_conflict" }).to_string())
                } else {
                    let scopes: Vec<String> = body_json["scopes"]
                        .as_str()
                        .unwrap_or("")
                        .split(',')
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .collect();
                    let client_id = format!("client-{}", &Uuid::new_v4().simple().to_string()[..12]);
                    let tok = format!("tok_{}", Uuid::new_v4().simple());
                    st.clients
                        .insert(tok.clone(), (client_id.clone(), name.clone(), scopes.clone()));
                    (
                        200,
                        json!({
                            "clientId": client_id,
                            "name": name,
                            "scopes": scopes,
                            "token": tok,
                        })
                        .to_string(),
                    )
                }
            }
            ("GET", "/v1/identity") => {
                if let Some((cid, name, scopes)) = st.clients.get(&bearer) {
                    (
                        200,
                        json!({ "clientId": cid, "name": name, "scopes": scopes }).to_string(),
                    )
                } else {
                    (401, json!({ "error": "unauthorized" }).to_string())
                }
            }
            ("POST", "/v1/clients/revoke") if bearer == st.root_token => {
                let target_name = body_json["name"].as_str().map(ToString::to_string);
                let target_id = body_json["clientId"].as_str().map(ToString::to_string);
                let found_key = st
                    .clients
                    .iter()
                    .find(|(_, (cid, name, _))| {
                        target_id.as_deref() == Some(cid.as_str())
                            || target_name.as_deref() == Some(name.as_str())
                    })
                    .map(|(k, _)| k.clone());
                if let Some(k) = found_key {
                    let (cid, name, _) = st.clients.remove(&k).unwrap();
                    (200, json!({ "revoked": cid, "name": name }).to_string())
                } else {
                    (404, json!({ "error": "not_found" }).to_string())
                }
            }
            ("POST", "/v1/observations/event") => {
                if body_json.get("testPing") == Some(&Value::Bool(true)) {
                    if let Some(code) = st.reject_test_ping_status {
                        let err_name = if code == 429 {
                            "test_ping_rate_limited"
                        } else {
                            "observation_report_invalid"
                        };
                        (code, json!({ "error": err_name }).to_string())
                    } else {
                        (
                            202,
                            json!({
                                "accepted": true,
                                "testPing": true,
                                "receivedAt": 1_767_088_800_000_i64
                            })
                            .to_string(),
                        )
                    }
                } else {
                    (
                        202,
                        json!({
                            "accepted": true,
                            "session": {
                                "sessionId": body_json["sessionId"],
                                "projectName": body_json["projectName"],
                                "projectParent": body_json["projectParent"],
                                "phase": body_json["phase"],
                                "sequence": 1,
                                "observedAt": body_json["observedAt"],
                                "host": body_json["host"],
                                "summary": body_json["summary"]
                            }
                        })
                        .to_string(),
                    )
                }
            }
            ("POST", "/v1/usage/claude-code/report") => (202, json!({ "ok": true }).to_string()),
            ("GET", "/v1/expressions/state") => (200, json!({ "state": "idle" }).to_string()),
            ("POST", "/v1/expressions/state") => {
                (200, json!({ "state": body_json["state"] }).to_string())
            }
            ("POST", "/v1/expressions/say") => (
                202,
                json!({ "accepted": true, "ttlMs": body_json.get("ttlMs").and_then(Value::as_u64).unwrap_or(5000) }).to_string(),
            ),
            ("POST", "/v1/expressions/play") => (
                202,
                json!({ "accepted": true, "action": body_json["action"] }).to_string(),
            ),
            ("GET", "/v1/briefing") => (
                200,
                json!({
                    "date": "2026-12-30",
                    "timeZone": "Asia/Shanghai",
                    "todos": [],
                    "moreTodos": false,
                    "waiting": [],
                    "activeCount": 1,
                    "partialSessions": false,
                    "onlineSources": 1,
                    "offlineSources": 0
                })
                .to_string(),
            ),
            ("POST", "/v1/reminders") => (
                200,
                json!({
                    "requestId": body_json["requestId"],
                    "reminderId": "019d9000-0000-7000-8000-000000000010",
                    "remindAt": 1_767_089_000_000_i64
                })
                .to_string(),
            ),
            ("GET", "/v1/reminders/pending") => (200, json!({ "reminders": [] }).to_string()),
            ("POST", "/v1/recurring-reminders/weekly") => (
                200,
                json!({ "seriesId": "019d9000-0000-7000-8000-000000000020", "version": 1 }).to_string(),
            ),
            ("GET", p) if p.ends_with("/reschedule/targets") => {
                (200, json!({ "reminders": [] }).to_string())
            }
            ("GET", "/v1/assistant/diagnostics") => {
                let diag = DiagnosticsResponse {
                    schema_version: 1,
                    version: "0.3.0-alpha.1".to_string(),
                    protocol_version: 2,
                    capabilities: V3_CAPABILITIES.iter().map(|s| (*s).to_string()).collect(),
                    mode: RuntimeMode::Standard,
                    bound_port: port,
                    uptime_seconds: 42,
                    memory_private_bytes: 9_000_000,
                    sqlite: SqliteDiagnostics {
                        schema_version: 6,
                        healthy: true,
                    },
                    ws_clients: 0,
                    paired_clients: PairedClientsDiagnostics {
                        active_count: st.clients.len(),
                        revoked_count: 0,
                        items: vec![ClientInfo {
                            client_id: "client-0123456789ab".to_string(),
                            name: "codex-watchdog".to_string(),
                            scopes: vec!["observe".to_string()],
                            created_at: "2026-12-30T00:00:00Z".to_string(),
                            revoked_at: None,
                            last_seen_at: None,
                        }],
                    },
                    observations: ObservationsDiagnostics {
                        online_sources: 1,
                        offline_sources: 0,
                        active_sessions: 1,
                        waiting_sessions: 0,
                    },
                    hook_drops: BTreeMap::new(),
                };
                (200, serde_json::to_string(&diag).unwrap())
            }
            ("GET", p) if p.starts_with("/v1/assistant/audit") => {
                let entry = AuditEvent {
                    id: "evt-1".to_string(),
                    occurred_at: 1_767_088_800_000,
                    category: AuditCategory::Auth,
                    kind: AuditKind::ClientPaired,
                    subject: r"Bearer LEAK_ME at C:\Users\alice\secret.json".to_string(),
                    host: Some("codex".to_string()),
                    phase: None,
                    reason: None,
                    latency_ms: Some(7),
                    detail: Some(json!({ "token": "SHOULD_VANISH", "scopeCount": 1 })),
                };
                (200, json!({ "entries": [entry] }).to_string())
            }
            ("POST", "/v1/shutdown") if bearer == st.root_token => {
                st.shutdown_called = true;
                stop.store(true, Ordering::SeqCst);
                (200, json!({ "stopping": true }).to_string())
            }
            _ => (404, json!({ "error": "not_found" }).to_string()),
        };
        drop(st);
        write_http_json(reader.get_mut(), status, &[], &resp_body, false);
        break;
    }
}

fn run_cli_capture(args: &[&str], env: &CliEnv) -> (i32, String, String) {
    let owned: Vec<String> = args.iter().map(|s| (*s).to_string()).collect();
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_cli_with_io(&owned, env, &mut out, &mut err);
    (
        code,
        String::from_utf8_lossy(&out).into_owned(),
        String::from_utf8_lossy(&err).into_owned(),
    )
}

fn sample_exe_path(dir: &Path) -> PathBuf {
    let exe_name = if cfg!(windows) { "maneki.exe" } else { "maneki" };
    let path = dir.join(exe_name);
    if !path.exists() {
        fs::write(&path, b"stub").unwrap();
    }
    path
}

// ===========================================================================
// 1. All 6 HookParser Implementations
// ===========================================================================

#[test]
fn all_six_hook_parsers_match_v2_event_mapping_and_security_rules() {
    let now = 1_767_088_800_000_i64;

    // --- 1. Claude Code ---
    let cc = ClaudeCodeHookParser;
    let map = |v: Value| cc.parse(v.as_object().unwrap(), now, None);

    assert_eq!(
        map(json!({"hook_event_name":"UserPromptSubmit","session_id":"s1","cwd":"C:/dev/app"}))
            .unwrap()
            .event
            .phase,
        ObservationPhase::Thinking
    );
    assert_eq!(
        map(json!({"hook_event_name":"PreToolUse","session_id":"s1","tool_name":"AskUserQuestion"}))
            .unwrap()
            .event
            .phase,
        ObservationPhase::WaitingInput
    );
    assert_eq!(
        map(json!({"hook_event_name":"PreToolUse","session_id":"s1","tool_name":"Bash"}))
            .unwrap()
            .event
            .phase,
        ObservationPhase::Working
    );
    let perm = map(json!({"hook_event_name":"PermissionRequest","session_id":"s1","tool_name":"Edit","cwd":"C:/dev/app"})).unwrap();
    assert_eq!(perm.event.phase, ObservationPhase::WaitingInput);
    assert_eq!(perm.event.summary.as_deref(), Some("等待确认 Edit"));

    let batch = map(json!({"hook_event_name":"PostToolBatch","session_id":"b1","cwd":"C:/p/proj","tool_calls":[{"tool_response":"SECRET"}]})).unwrap();
    assert_eq!(batch.event.phase, ObservationPhase::Working);
    assert!(!format!("{batch:?}").contains("SECRET"));

    // Notification: only permission/elicitation dialogs
    for ignored in [json!("idle_prompt"), json!("auth_success"), Value::Null, json!(["permission_prompt"])] {
        assert!(map(json!({"hook_event_name":"Notification","session_id":"s1","notification_type":ignored,"message":"SECRET"})).is_none());
    }
    for valid in ["permission_prompt", "elicitation_dialog", "elicitation_url_dialog"] {
        let n = map(json!({"hook_event_name":"Notification","session_id":"s1","notification_type":valid,"message":"SECRET"})).unwrap();
        assert_eq!(n.event.phase, ObservationPhase::WaitingInput);
        assert!(!format!("{n:?}").contains("SECRET"));
    }

    assert_eq!(
        map(json!({"hook_event_name":"Stop","session_id":"s1"}))
            .unwrap()
            .event
            .phase,
        ObservationPhase::Completed
    );
    assert_eq!(
        map(json!({"hook_event_name":"StopFailure","session_id":"s1","error_details":"SECRET"}))
            .unwrap()
            .event
            .phase,
        ObservationPhase::Failed
    );
    let cc_end = map(json!({"hook_event_name":"SessionEnd","session_id":"s1"})).unwrap();
    assert_eq!(cc_end.event.phase, ObservationPhase::Cancelled);
    assert_eq!(cc_end.event.event_kind, Some(ObservationEventKind::SessionEnded));

    // --- 2. Codex ---
    let cx = CodexHookParser;
    let map_cx = |v: Value| cx.parse(v.as_object().unwrap(), now, Some("C:/fallback/proj"));

    // bypassPermissions MUST be ignored
    assert!(map_cx(json!({"hook_event_name":"PermissionRequest","session_id":"cx-1","permission_mode":"bypassPermissions","tool_name":"Bash"})).is_none());
    assert_eq!(
        map_cx(json!({"hook_event_name":"PermissionRequest","session_id":"cx-1","permission_mode":"default","tool_name":"Bash"}))
            .unwrap()
            .event
            .phase,
        ObservationPhase::WaitingInput
    );
    assert_eq!(
        map_cx(json!({"hook_event_name":"PreToolUse","session_id":"cx-1","tool_name":"request_user_input"}))
            .unwrap()
            .event
            .phase,
        ObservationPhase::WaitingInput
    );
    assert_eq!(
        map_cx(json!({"hook_event_name":"Interrupt","session_id":"cx-1"}))
            .unwrap()
            .event
            .phase,
        ObservationPhase::Cancelled
    );
    let cx_end = map_cx(json!({"hook_event_name":"SessionEnd","session_id":"cx-1"})).unwrap();
    assert_eq!(cx_end.event.event_kind, Some(ObservationEventKind::SessionEnded));
    // Rejects invalid/missing session_id & Claude-only events
    assert!(map_cx(json!({"hook_event_name":"Stop","session_id":"bad/id"})).is_none());
    assert!(map_cx(json!({"hook_event_name":"StopFailure","session_id":"cx-1"})).is_none());
    assert!(map_cx(json!({"hook_event_name":"PostToolBatch","session_id":"cx-1"})).is_none());
    // Legacy notify JSON
    let notify = map_cx(json!({"type":"agent-turn-complete","thread-id":"thr-42","cwd":"C:/work/backend","last-assistant-message":"SECRET"})).unwrap();
    assert_eq!(notify.event.session_id, "thr-42");
    assert_eq!(notify.event.project_name, "backend");
    assert_eq!(notify.event.phase, ObservationPhase::Completed);
    assert!(!format!("{notify:?}").contains("SECRET"));

    // --- 3. Gemini CLI ---
    let gm = GeminiCliHookParser;
    assert!(gm.requires_empty_json_stdout());
    let map_gm = |v: Value| gm.parse(v.as_object().unwrap(), now, None);
    assert_eq!(map_gm(json!({"hook_event_name":"BeforeAgent","session_id":"g1","cwd":"C:/p/app"})).unwrap().event.phase, ObservationPhase::Thinking);
    assert_eq!(map_gm(json!({"hook_event_name":"Notification","session_id":"g1","notification_type":"ToolPermission"})).unwrap().event.phase, ObservationPhase::WaitingInput);
    assert!(map_gm(json!({"hook_event_name":"Notification","session_id":"g1","notification_type":"other"})).is_none());
    assert_eq!(map_gm(json!({"hook_event_name":"AfterTool","session_id":"g1"})).unwrap().event.phase, ObservationPhase::Working);
    assert_eq!(map_gm(json!({"hook_event_name":"AfterAgent","session_id":"g1"})).unwrap().event.phase, ObservationPhase::Completed);
    let gm_end = map_gm(json!({"hook_event_name":"SessionEnd","session_id":"g1"})).unwrap();
    assert_eq!(gm_end.event.event_kind, Some(ObservationEventKind::SessionEnded));

    // --- 4. GitHub Copilot CLI ---
    let cp = CopilotCliHookParser;
    let map_cp = |v: Value| cp.parse(v.as_object().unwrap(), now, None);
    let ts = "2025-12-29T10:00:00.000Z";
    assert_eq!(map_cp(json!({"hook_event_name":"UserPromptSubmit","session_id":"cp1","timestamp":ts,"cwd":"C:/dev/repo"})).unwrap().event.phase, ObservationPhase::Thinking);
    assert_eq!(map_cp(json!({"hook_event_name":"PostToolUse","session_id":"cp1","timestamp":ts})).unwrap().event.phase, ObservationPhase::Working);
    assert_eq!(map_cp(json!({"hook_event_name":"Stop","session_id":"cp1","timestamp":ts})).unwrap().event.phase, ObservationPhase::Completed);
    assert_eq!(map_cp(json!({"hook_event_name":"SessionEnd","session_id":"cp1","timestamp":ts,"reason":"complete"})).unwrap().event.phase, ObservationPhase::Completed);
    assert_eq!(map_cp(json!({"hook_event_name":"SessionEnd","session_id":"cp1","timestamp":ts,"reason":"timeout"})).unwrap().event.phase, ObservationPhase::Failed);
    let cp_abort = map_cp(json!({"hook_event_name":"SessionEnd","session_id":"cp1","timestamp":ts,"reason":"user_exit"})).unwrap();
    assert_eq!(cp_abort.event.phase, ObservationPhase::Cancelled);
    assert_eq!(cp_abort.event.event_kind, Some(ObservationEventKind::SessionEnded));
    // Subagents & future timestamps skipped
    assert!(map_cp(json!({"hook_event_name":"PostToolUse","session_id":"cp1","timestamp":ts,"agent_id":"sub"})).is_none());
    assert!(map_cp(json!({"hook_event_name":"PostToolUse","session_id":"cp1","timestamp":"2099-01-01T00:00:00Z"})).is_none());

    // --- 5. Cursor ---
    let cur = CursorHookParser;
    assert!(cur.requires_empty_json_stdout());
    let map_cur = |v: Value| cur.parse(v.as_object().unwrap(), now, None);
    let c1 = map_cur(json!({"hook_event_name":"postToolUse","conversation_id":"chat-1","workspace_roots":["/c:/work/repo"]})).unwrap();
    assert_eq!(c1.event.phase, ObservationPhase::Working);
    assert_eq!(c1.event.project_name, "repo");
    assert_eq!(c1.cwd.as_deref(), Some("c:/work/repo"));
    let c2 = map_cur(json!({"hook_event_name":"stop","conversation_id":"chat-1","status":"aborted","workspace_roots":["/a","/b"]})).unwrap();
    assert_eq!(c2.event.phase, ObservationPhase::Cancelled);
    assert_eq!(c2.event.project_name, "Cursor 工作区");
    assert!(c2.cwd.is_none());
    assert_eq!(map_cur(json!({"hook_event_name":"stop","conversation_id":"chat-1","status":"error"})).unwrap().event.phase, ObservationPhase::Failed);
    assert!(map_cur(json!({"hook_event_name":"stop","conversation_id":"chat-1","status":"completed","subagent_id":"s"})).is_none());

    // --- 6. OpenCode 2 ---
    let oc = OpenCodeEventParser;
    let map_oc = |v: Value| oc.parse(v.as_object().unwrap(), now, None);
    let oc_ev = map_oc(json!({"sessionId":"ses_abc1","projectName":"maneki","projectParent":"dev","phase":"working","observedAt":now - 100})).unwrap();
    assert_eq!(oc_ev.event.host, ObservationHost::Opencode);
    assert_eq!(oc_ev.event.project_parent.as_deref(), Some("dev"));
    assert!(!oc_ev.include_focus_hint);
    assert!(map_oc(json!({"sessionId":"bad_prefix","projectName":"maneki","phase":"working","observedAt":now})).is_none());
    assert!(map_oc(json!({"sessionId":"ses_abc1","projectName":"maneki","projectParent":"..","phase":"working","observedAt":now})).is_none());
}

// ===========================================================================
// 2. Fast Sync Hook Execution, Oversized Drop Diagnostics & `{}` Stdout
// ===========================================================================

#[test]
fn hook_fast_path_handles_oversized_invalid_missing_cred_and_live_hmac_report() {
    let tmp = TempDirGuard::new("hook-fast");
    let config_dir = tmp.path().join("runtime");
    let exe = sample_exe_path(tmp.path());
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let (_, cred_path) = runtime.register_client(&config_dir, "cursor-watchdog", &["observe"]);

    let env = CliEnv::for_test(tmp.path().to_path_buf(), config_dir.clone(), exe)
        .with_var("WT_SESSION", "wt-guid")
        .with_ppid(Some(4242));

    // 1. Live hook report over single-socket HMAC (Cursor outputs `{}\n`)
    let payload = json!({
        "hook_event_name": "postToolUse",
        "conversation_id": "conv-1",
        "workspace_roots": ["/c:/dev/my-app"]
    })
    .to_string();
    let mut stdin = Cursor::new(payload.into_bytes());
    let mut stdout = Vec::new();
    let code = execute_hook_with_io(
        ObservationHost::Cursor,
        &["--token-file".into(), cred_path.to_string_lossy().into_owned()],
        &env,
        Some(&mut stdin),
        &mut stdout,
    );
    assert_eq!(code, 0);
    assert_eq!(String::from_utf8(stdout).unwrap(), "{}\n");

    let captured = runtime.captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].path, "/v1/observations/event");
    assert_eq!(captured[0].body["host"], "cursor");
    assert_eq!(captured[0].body["projectName"], "my-app");
    assert_eq!(captured[0].body["projectParent"], "dev");
    assert_eq!(captured[0].body["focusHint"]["pid"], 4242);

    // 2. Oversized > 1 MiB input -> silent exit 0 + `{}` stdout + zero-byte `input_too_large` drop marker
    let big = format!(
        "{}{}",
        r#"{"hook_event_name":"postToolUse","conversation_id":"big","workspace_roots":["/c:/a/b"]}"#,
        " ".repeat(HOOK_MAX_BYTES)
    );
    assert!(big.len() > HOOK_MAX_BYTES);
    let mut big_stdin = Cursor::new(big.into_bytes());
    let mut big_stdout = Vec::new();
    let code = execute_hook_with_io(
        ObservationHost::Cursor,
        &["--token-file".into(), cred_path.to_string_lossy().into_owned()],
        &env,
        Some(&mut big_stdin),
        &mut big_stdout,
    );
    assert_eq!(code, 0);
    assert_eq!(String::from_utf8(big_stdout).unwrap(), "{}\n");
    assert_eq!(runtime.captured().len(), 1, "oversized hook must NOT send HTTP");

    let diag = HookDiagnosticsStore::new(&config_dir);
    let drop = diag.latest_drop(ObservationHost::Cursor).unwrap().unwrap();
    assert_eq!(drop.reason, HookDropReason::InputTooLarge);
    let marker_file = config_dir
        .join("hook-diagnostics")
        .join("cursor")
        .join("input_too_large");
    assert_eq!(fs::metadata(marker_file).unwrap().len(), 0);

    // 3. Missing credential -> silent exit 0 + Gemini still outputs `{}`
    let mut gm_stdin = Cursor::new(b"{}".to_vec());
    let mut gm_stdout = Vec::new();
    let code = execute_hook_with_io(
        ObservationHost::GeminiCli,
        &[],
        &env,
        Some(&mut gm_stdin),
        &mut gm_stdout,
    );
    assert_eq!(code, 0);
    assert_eq!(String::from_utf8(gm_stdout).unwrap(), "{}\n");
    assert_eq!(
        diag.latest_drop(ObservationHost::GeminiCli)
            .unwrap()
            .unwrap()
            .reason,
        HookDropReason::MissingCredential
    );

    // 4. OpenCode event command (silent sync)
    let (_, oc_cred_path) = runtime.register_client(&config_dir, "opencode-watchdog", &["observe"]);
    let oc_body = json!({
        "sessionId": "ses_oc_1",
        "projectName": "demo",
        "projectParent": "workspace",
        "phase": "thinking",
        "observedAt": env.now_utc_ms() - 10
    })
    .to_string();
    let mut oc_stdin = Cursor::new(oc_body.into_bytes());
    let oc_code = execute_opencode_event_with_io(
        &[
            oc_cred_path.to_string_lossy().into_owned(),
            runtime.port.to_string(),
        ],
        &env,
        Some(&mut oc_stdin),
    );
    assert_eq!(oc_code, 0);
    assert_eq!(runtime.captured().len(), 2);
    assert_eq!(runtime.captured()[1].body["host"], "opencode");
    assert!(runtime.captured()[1].body.get("focusHint").is_none());
}

// ===========================================================================
// 3. Declarative Setup: Install, Check, Idempotency, Legacy Alpha.10 Migration & Uninstall
// ===========================================================================

#[test]
fn setup_install_idempotent_legacy_migration_and_uninstall_across_all_six_hosts() {
    let tmp = TempDirGuard::new("setup-all");
    let home = tmp.path().join("home");
    let config_dir = tmp.path().join("runtime");
    fs::create_dir_all(&home).unwrap();
    let exe = sample_exe_path(tmp.path());
    let runtime = EphemeralMockRuntime::start(&config_dir);

    let env = CliEnv::for_test(home.clone(), config_dir.clone(), exe.clone())
        .with_var("MANEKI_RUNTIME_PORT", runtime.port.to_string());

    let expected_totals = [
        ("codex", 7usize, "command"),
        ("claude-code", 8, "command"),
        ("gemini-cli", 5, "command"),
        ("copilot-cli", 4, "command"),
        ("cursor", 2, "command"),
        ("opencode", 1, "plugin"),
    ];

    for (host, total, expected_mode) in expected_totals {
        // 1. Initially unconfigured
        let (code, out, err) = run_cli_capture(&["setup", host, "--check", "--json"], &env);
        assert_eq!(code, 0, "check failed for {host}: {err}");
        let report: HostSetupCheckReport = serde_json::from_str(&out).unwrap();
        assert!(!report.configured);
        assert_eq!(report.installed_events, 0);
        assert_eq!(report.total_events, total);
        assert_eq!(report.mode, None);

        // 2. Install
        let (code, _out, err) = run_cli_capture(&["setup", host], &env);
        assert_eq!(code, 0, "install failed for {host}: {err}");

        // 3. Check reports configured
        let (code, out, _) = run_cli_capture(&["setup", host, "--check", "--json"], &env);
        assert_eq!(code, 0);
        let report: HostSetupCheckReport = serde_json::from_str(&out).unwrap();
        assert!(report.configured, "expected configured for {host}: {out}");
        assert_eq!(report.installed_events, total);
        assert_eq!(report.mode.as_deref(), Some(expected_mode));
        assert_eq!(report.stale_managed, None);

        // 4. Idempotent re-run produces no extra backup
        let (code, out2, err2) = run_cli_capture(&["setup", host], &env);
        assert_eq!(code, 0, "idempotent setup failed for {host}: {err2}");
        assert!(!out2.contains("备份："), "idempotent re-run must not write backup for {host}");

        // 5. Uninstall leaves host clean while keeping paired credential
        let (code, _, err) = run_cli_capture(&["setup", host, "--uninstall"], &env);
        assert_eq!(code, 0, "uninstall failed for {host}: {err}");
        let (code, out, _) = run_cli_capture(&["setup", host, "--check", "--json"], &env);
        assert_eq!(code, 0);
        let after: HostSetupCheckReport = serde_json::from_str(&out).unwrap();
        assert!(!after.configured);
        assert_eq!(after.installed_events, 0);
        assert!(config_dir.join("clients").join(format!("{host}-watchdog.json")).exists());
    }
}

#[test]
fn setup_migrates_legacy_alpha10_hooks_and_preserves_third_party_entries() {
    let tmp = TempDirGuard::new("setup-legacy");
    let home = tmp.path().join("home");
    let config_dir = tmp.path().join("runtime");
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).unwrap();
    let exe = sample_exe_path(tmp.path());
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let sys_root = if cfg!(windows) {
        std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".to_string())
    } else {
        r"C:\Windows".to_string()
    };

    let env = CliEnv::for_test(home.clone(), config_dir.clone(), exe.clone())
        .with_var("SystemRoot", &sys_root)
        .with_var("MANEKI_RUNTIME_PORT", runtime.port.to_string());

    // 预置旧版 alpha.10 cmd.exe + maneki-runtime.exe + 宽泛 PreToolUse + 第三方用户 Hook
    let legacy_cmd = format!(
        r#"{sys_root}\System32\cmd.exe /d /c call "C:/Apps/Maneki/maneki-runtime.exe" "C:/Apps/Maneki/resources/maneki-cli-bundle.mjs" hook codex --token-file "D:/Data/clients/codex-watchdog.json" --maneki-managed"#
    );
    let legacy_node = r#"node "C:/old/cli.js" hook codex --token-file "C:/old/token.json" --maneki-managed"#;
    let user_hook = json!({ "type": "command", "command": "echo keep-me" });
    let user_extra_flag = json!({
        "type": "command",
        "command": format!(r#"{legacy_node} --extra"#)
    });
    let hooks_path = codex_dir.join("hooks.json");
    let initial = json!({
        "hooks": {
            "PreToolUse": [{ "hooks": [{ "type": "command", "command": legacy_node }, user_hook] }],
            "Stop": [{ "hooks": [{ "type": "command", "command": legacy_cmd }, user_extra_flag] }]
        }
    });
    let initial_str = serde_json::to_string_pretty(&initial).unwrap();
    fs::write(&hooks_path, &initial_str).unwrap();

    // 1. 识别旧版 PreToolUse 与旧版命令
    assert_eq!(
        classify_grouped_hook_command("codex", &legacy_cmd, None, &exe, &env),
        Some(ManagedMatchKind::LegacyNode)
    );
    assert_eq!(
        classify_grouped_hook_command("codex", &format!("{legacy_node} --extra"), None, &exe, &env),
        None
    );

    let (code, check_out, _) = run_cli_capture(&["setup", "codex", "--check", "--json"], &env);
    assert_eq!(code, 0);
    let check_report: HostSetupCheckReport = serde_json::from_str(&check_out).unwrap();
    assert!(!check_report.configured);
    assert!(check_report.legacy_pre_tool_use);
    assert_eq!(check_report.installed_events, 1); // Stop matched, PreToolUse flagged legacy

    // 2. 执行 setup codex 原位迁移为原生 maneki.exe，生成备份并保留第三方条目
    let (code, install_out, err) = run_cli_capture(&["setup", "codex"], &env);
    assert_eq!(code, 0, "setup codex failed: {err}");
    assert!(install_out.contains("备份："));

    let updated: Value = serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
    // 第三方 PreToolUse 保留在独立组，Maneki PreToolUse 收窄了 matcher
    let pre_groups = updated["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(pre_groups.len(), 2);
    assert_eq!(pre_groups[0]["hooks"][0], user_hook);
    assert_eq!(
        pre_groups[1]["matcher"].as_str(),
        Some("^(request_user_input|AskUserQuestion)$")
    );
    // Stop 中的 legacy cmd 已被替换为原生命令且保留 user_extra_flag
    let stop_handlers = updated["hooks"]["Stop"][0]["hooks"].as_array().unwrap();
    assert_eq!(stop_handlers.len(), 2);
    let migrated_cmd = stop_handlers[0]["command"].as_str().unwrap();
    assert!(!migrated_cmd.contains("maneki-cli-bundle.mjs"));
    assert!(migrated_cmd.contains("hook codex --token-file"));
    assert_eq!(stop_handlers[1], user_extra_flag);

    // 3. 切换 Codex MCP 模式与切回 command 模式
    let (code, _, err) =
        run_cli_capture(&["setup", "codex", "--post-tool-use", "mcp"], &env);
    assert_eq!(code, 0, "mcp mode failed: {err}");
    let (_, mcp_check, _) = run_cli_capture(&["setup", "codex", "--check", "--json"], &env);
    let mcp_rep: HostSetupCheckReport = serde_json::from_str(&mcp_check).unwrap();
    assert!(mcp_rep.configured);
    assert_eq!(mcp_rep.mode.as_deref(), Some("mcp"));

    // 4. Uninstall 移除所有 Maneki 条目并完整保留两个第三方条目
    let (code, _, err) = run_cli_capture(&["setup", "codex", "--uninstall"], &env);
    assert_eq!(code, 0, "uninstall failed: {err}");
    let final_cfg: Value = serde_json::from_str(&fs::read_to_string(&hooks_path).unwrap()).unwrap();
    assert_eq!(final_cfg["hooks"]["PreToolUse"][0]["hooks"][0], user_hook);
    assert_eq!(final_cfg["hooks"]["Stop"][0]["hooks"][0], user_extra_flag);
    assert!(final_cfg["hooks"].get("Interrupt").is_none());

    // 5. 损坏的宿主 JSON 在 `--check --json` 下必须输出固定安全提示，绝不泄漏配置正文
    fs::write(&hooks_path, "{PRIVATE_SECRET_HOST_DATA}").unwrap();
    let (code, out, err) = run_cli_capture(&["setup", "codex", "--check", "--json"], &env);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert_eq!(err.trim(), "无法读取宿主 Hook 配置或诊断。");
    assert!(!err.contains("PRIVATE_SECRET"));
}

#[test]
fn claude_batch_mode_and_opencode_v1_byte_exact_migration_work() {
    // 1. 验证 OpenCode v1 模板 SHA-256 与 v2 测试锁定的字节摘要完全一致
    let v1 = opencode_plugin_legacy("node", "cli", "token", 1234, 1);
    let hash = hex::encode(Sha256::digest(v1.as_bytes()));
    assert_eq!(
        hash,
        "9891a9ab14fbc27927465ac672dcfcce43466d3fedfd8df9b6e4af7d4db31f3e"
    );

    let tmp = TempDirGuard::new("batch-opencode");
    let home = tmp.path().join("home");
    let config_dir = tmp.path().join("runtime");
    fs::create_dir_all(&home).unwrap();
    let exe = sample_exe_path(tmp.path());
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let env = CliEnv::for_test(home.clone(), config_dir.clone(), exe.clone())
        .with_var("MANEKI_RUNTIME_PORT", runtime.port.to_string());

    // 2. OpenCode v1 -> staleManaged -> backup upgrade to v3 -> refuse user edit -> uninstall
    let plugin_dir = home.join(".config").join("opencode").join("plugins");
    fs::create_dir_all(&plugin_dir).unwrap();
    let plugin_path = plugin_dir.join("maneki-watchdog.js");
    let tok_path = config_dir.join("clients").join("opencode-watchdog.json");
    let legacy_v1 = opencode_plugin_legacy(
        &exe.to_string_lossy(),
        &exe.to_string_lossy(),
        &tok_path.to_string_lossy(),
        runtime.port,
        1,
    );
    assert_eq!(detect_managed_opencode_plugin_version(legacy_v1.as_bytes()), Some(1));
    fs::write(&plugin_path, &legacy_v1).unwrap();

    let (code, check_out, _) = run_cli_capture(&["setup", "opencode", "--check", "--json"], &env);
    assert_eq!(code, 0);
    let rep: HostSetupCheckReport = serde_json::from_str(&check_out).unwrap();
    assert!(!rep.configured);
    assert_eq!(rep.stale_managed, Some(true));
    assert_eq!(rep.mode.as_deref(), Some("plugin"));

    let (code, _, err) = run_cli_capture(&["setup", "opencode"], &env);
    assert_eq!(code, 0, "opencode upgrade failed: {err}");
    let upgraded = fs::read_to_string(&plugin_path).unwrap();
    assert_eq!(
        upgraded,
        opencode_plugin_v3(
            &exe.to_string_lossy(),
            &tok_path.to_string_lossy(),
            runtime.port
        )
    );
    assert_eq!(detect_managed_opencode_plugin_version(upgraded.as_bytes()), Some(3));
    // 插件绝不包含明文 token
    let saved_cred = PairedClientCredential::read_from_file(&tok_path).unwrap();
    assert!(!upgraded.contains(&saved_cred.token));

    // 用户手工改动插件后拒绝覆写或卸载
    let user_modified = format!("{upgraded}\n// USER_SECRET\n");
    fs::write(&plugin_path, &user_modified).unwrap();
    let (code, out, err) = run_cli_capture(&["setup", "opencode", "--check", "--json"], &env);
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert!(!err.contains("USER_SECRET"));

    // 3. Claude Code PostToolBatch 切换与回切
    let (code, _, err) = run_cli_capture(
        &["setup", "claude-code", "--post-tool-use", "batch"],
        &env,
    );
    assert_eq!(code, 0, "claude batch failed: {err}");
    let (_, batch_json, _) = run_cli_capture(&["setup", "claude-code", "--check", "--json"], &env);
    let batch_rep: HostSetupCheckReport = serde_json::from_str(&batch_json).unwrap();
    assert!(batch_rep.configured);
    assert_eq!(batch_rep.installed_events, 8);
    assert_eq!(batch_rep.post_tool_event.as_deref(), Some("PostToolBatch"));

    let (code, _, _) = run_cli_capture(
        &["setup", "claude-code", "--post-tool-use", "command"],
        &env,
    );
    assert_eq!(code, 0);
    let (_, cmd_json, _) = run_cli_capture(&["setup", "claude-code", "--check", "--json"], &env);
    let cmd_rep: HostSetupCheckReport = serde_json::from_str(&cmd_json).unwrap();
    assert!(cmd_rep.configured);
    assert_eq!(cmd_rep.post_tool_event, None);

    // 4. 并发冲突检测
    let conflict_file = tmp.path().join("conflict.json");
    fs::write(&conflict_file, "other").unwrap();
    let err = write_setup_file(&conflict_file, Some(b"original"), "next").unwrap_err();
    assert!(err.contains("配置已被其他程序更新"));
    assert_eq!(fs::read_to_string(&conflict_file).unwrap(), "other");
}

// ===========================================================================
// 4. Doctor, Test-Ping, Diagnostics & Claude Usage
// ===========================================================================

#[test]
fn doctor_test_ping_and_diagnostics_verify_closed_loop_without_leaking_secrets() {
    let tmp = TempDirGuard::new("doctor-ping");
    let home = tmp.path().join("home");
    let config_dir = tmp.path().join("runtime");
    fs::create_dir_all(&home).unwrap();
    let exe = sample_exe_path(tmp.path());
    let runtime = EphemeralMockRuntime::start(&config_dir);

    // 初始化合法 SQLite v6 数据库与合法 installation.json
    let _db = SqliteStore::open(config_dir.join("runtime.db")).unwrap();
    let desktop_exe = tmp.path().join("maneki-desktop.exe");
    fs::write(&desktop_exe, b"stub").unwrap();
    let install_rec = InstallationRecord::new(desktop_exe.to_string_lossy().into_owned()).unwrap();
    install_rec
        .write_atomic(&tmp.path().join("installation.json"))
        .unwrap();

    let env = CliEnv::for_test(home.clone(), config_dir.clone(), exe.clone())
        .with_var("MANEKI_RUNTIME_PORT", runtime.port.to_string());

    // 接入 codex 宿主
    let (code, _, err) = run_cli_capture(&["setup", "codex"], &env);
    assert_eq!(code, 0, "setup codex failed: {err}");

    // 1. `maneki doctor --host codex --json` 全部健康（退出 0，绝不含任何 token）
    let (code, doc_out, doc_err) = run_cli_capture(&["doctor", "--host", "codex", "--json"], &env);
    assert_eq!(code, 0, "doctor failed: {doc_out}\n{doc_err}");
    let doc: DoctorReport = serde_json::from_str(&doc_out).unwrap();
    assert!(doc.healthy);
    assert!(doc.runtime.hmac_verified);
    assert!(doc.runtime.protocol_compatible);
    assert!(doc.sqlite.healthy);
    assert_eq!(doc.sqlite.schema_version, Some(6));
    assert_eq!(doc.hosts.len(), 1);
    assert!(doc.hosts[0].credential.readable);
    assert_eq!(doc.hosts[0].credential.instance_matches_runtime, Some(true));
    assert!(!doc_out.contains(&runtime.root_token));

    // 2. `maneki test-ping --host codex` 成功测量延迟并验证 testPing: true + HMAC
    let (code, ping_out, ping_err) = run_cli_capture(&["test-ping", "--host", "codex"], &env);
    assert_eq!(code, 0, "test-ping failed: {ping_err}");
    assert!(ping_out.contains("✓ 本机通道正常（延迟 "));
    let ping_req = runtime
        .captured()
        .into_iter()
        .find(|r| r.path == "/v1/observations/event")
        .unwrap();
    assert_eq!(ping_req.body["testPing"], true);
    assert!(ping_req.body["sessionId"]
        .as_str()
        .unwrap()
        .starts_with("maneki-ping-"));
    assert_eq!(ping_req.body["host"], "codex");

    // 3. 旧版 Runtime 返回 400 -> `runtime_upgrade_required` 且绝不重试发送脏会话
    runtime.state.lock().unwrap().reject_test_ping_status = Some(400);
    let before_count = runtime.captured().len();
    let (code, _, err) = run_cli_capture(&["test-ping", "--host", "codex"], &env);
    assert_eq!(code, 1);
    assert!(err.contains("runtime_upgrade_required"));
    assert_eq!(runtime.captured().len(), before_count + 1);

    // 4. 限流 429 -> 返回限流提示
    runtime.state.lock().unwrap().reject_test_ping_status = Some(429);
    let (code, _, err) = run_cli_capture(&["test-ping", "--host", "codex"], &env);
    assert_eq!(code, 1);
    assert!(err.contains("test_ping_rate_limited"));

    // 5. `maneki diagnostics --output <file>` 导出脱敏 `maneki-diagnostics-v1`
    let diag_file = tmp.path().join("diag-export.json");
    let (code, _, err) = run_cli_capture(
        &[
            "diagnostics",
            "--output",
            &diag_file.to_string_lossy(),
        ],
        &env,
    );
    assert_eq!(code, 0, "diagnostics failed: {err}");
    let exported = fs::read_to_string(&diag_file).unwrap();
    assert!(exported.contains("\"schema\": \"maneki-diagnostics-v1\""));
    assert!(!exported.contains("LEAK_ME"));
    assert!(!exported.contains("SHOULD_VANISH"));
    assert!(!exported.contains("alice"));

    // 6. 模拟未配置的 host -> `doctor --host cursor --json` 返回退出码 1 与中文修复提示
    let (code, unconf_out, _) = run_cli_capture(&["doctor", "--host", "cursor", "--json"], &env);
    assert_eq!(code, 1);
    let unconf: DoctorReport = serde_json::from_str(&unconf_out).unwrap();
    assert!(!unconf.healthy);
    assert!(unconf.issues.iter().any(|i| i.code == "host_not_configured"));
}

#[test]
fn claude_usage_parsing_reporting_and_setup_work() {
    let status = json!({
        "session_name": "PRIVATE",
        "rate_limits": {
            "five_hour": { "used_percentage": 92.5, "resets_at": 1_800_000_000_i64 },
            "seven_day": { "used_percentage": 100.0 },
            "spend_limit": { "used_percentage": 50.0 }
        }
    });
    let windows = parse_claude_usage(&status);
    assert_eq!(windows.len(), 2);
    assert_eq!(windows[0].duration_minutes, Some(300));
    assert_eq!(windows[0].resets_at, Some(1_800_000_000_000));
    assert_eq!(windows[1].duration_minutes, Some(10_080));
    assert_eq!(windows[1].resets_at, None);

    let tmp = TempDirGuard::new("claude-usage");
    let config_dir = tmp.path().join("runtime");
    let home = tmp.path().join("home");
    fs::create_dir_all(&home).unwrap();
    let exe = sample_exe_path(tmp.path());
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let (_, cred_path) = runtime.register_client(&config_dir, "claude-code-usage", &["observe"]);
    let env = CliEnv::for_test(home, config_dir, exe)
        .with_var("MANEKI_RUNTIME_PORT", runtime.port.to_string());

    let mut stdin = Cursor::new(status.to_string().into_bytes());
    let code = execute_claude_usage_with_io(
        &[
            "--token-file".into(),
            cred_path.to_string_lossy().into_owned(),
            "--port".into(),
            runtime.port.to_string(),
        ],
        &env,
        Some(&mut stdin),
    );
    assert_eq!(code, 0);
    let req = runtime
        .captured()
        .into_iter()
        .find(|r| r.path == "/v1/usage/claude-code/report")
        .unwrap();
    assert_eq!(req.body["windows"].as_array().unwrap().len(), 2);

    // setup-claude-usage --print-command
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_setup_claude_usage_command(&["--print-command".into()], &env, &mut out, &mut err);
    assert_eq!(code, 0, "print-command failed: {}", String::from_utf8_lossy(&err));
    let printed = String::from_utf8(out).unwrap();
    assert!(printed.contains("claude-usage") || printed.contains("powershell.exe"));
}

// ===========================================================================
// 5. Management Subcommands & Legacy Alpha.10 Compat Shim
// ===========================================================================

#[test]
fn pair_revoke_agent_commands_and_graceful_stop_work() {
    let tmp = TempDirGuard::new("commands");
    let home = tmp.path().join("home");
    let config_dir = tmp.path().join("runtime");
    fs::create_dir_all(&home).unwrap();
    let exe = sample_exe_path(tmp.path());
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let env = CliEnv::for_test(home, config_dir.clone(), exe.clone())
        .with_var("MANEKI_RUNTIME_PORT", runtime.port.to_string());

    // 1. Pair bot with --mcp-config (must NEVER print raw token)
    let (code, mcp_out, err) = run_cli_capture(
        &[
            "pair",
            "orca-bot",
            "--preset",
            "bot",
            "--mcp-config",
            "--unique-name",
        ],
        &env,
    );
    assert_eq!(code, 0, "pair failed: {err}");
    let mcp_cfg: Value = serde_json::from_str(&mcp_out).unwrap();
    assert_eq!(mcp_cfg["args"], json!(["mcp"]));
    let token_file = mcp_cfg["env"]["MANEKI_TOKEN_FILE"].as_str().unwrap().to_string();
    let saved_cred = PairedClientCredential::read_from_file(Path::new(&token_file)).unwrap();
    assert!(!mcp_out.contains(&saved_cred.token), "pair --mcp-config must NEVER print raw token!");

    // 2. Scope mismatch on same name -> exit 1
    let (code, _, err) = run_cli_capture(
        &["pair", "orca-bot", "--preset", "watchdog", "--mcp-config"],
        &env,
    );
    assert_eq!(code, 1);
    assert!(err.contains("权限与本次请求不符"));

    // 3. Agent commands (`state`, `say`, `play`, `briefing`, `remind`, `reminders`)
    let bot_env = env.clone().with_var("MANEKI_TOKEN_FILE", &token_file);
    let (code, out, _) = run_cli_capture(&["state", "set", "working"], &bot_env);
    assert_eq!(code, 0);
    assert!(out.contains("\"working\""));

    let (code, out, _) = run_cli_capture(&["say", "测试气泡", "--ttl", "4000"], &bot_env);
    assert_eq!(code, 0);
    assert!(out.contains("\"accepted\":true"));

    let (code, out, _) = run_cli_capture(&["play", "wave"], &bot_env);
    assert_eq!(code, 0);
    assert!(out.contains("\"wave\""));

    let (code, out, _) = run_cli_capture(&["briefing"], &bot_env);
    assert_eq!(code, 0);
    assert!(out.contains("\"onlineSources\": 1"));

    let (code, out, _) = run_cli_capture(
        &["remind", "--after-seconds", "60", "--message", "喝水"],
        &bot_env,
    );
    assert_eq!(code, 0);
    assert!(out.contains("reminderId"));

    let (code, out, _) = run_cli_capture(&["reminders"], &bot_env);
    assert_eq!(code, 0);
    assert!(out.contains("\"reminders\""));

    // 4. Revoke
    let (code, out, _) = run_cli_capture(&["revoke", "orca-bot"], &env);
    assert_eq!(code, 0);
    assert!(out.contains("\"orca-bot\""));

    // 5. Graceful stop triggers authenticated /v1/shutdown
    let (code, out, err) = run_cli_capture(&["graceful-stop", "--timeout-ms", "2000"], &env);
    assert_eq!(code, 0, "graceful-stop failed: {err}");
    assert!(out.contains("\"stopping\":true"));
    assert!(runtime.state.lock().unwrap().shutdown_called);
}

#[test]
fn legacy_runtime_bundle_shim_matches_only_allowed_subcommands_without_mjs_file() {
    let os = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();

    // Valid alpha.10 legacy invocations (even though the .mjs file does NOT exist on disk)
    for sub in ["hook", "opencode-event", "claude-usage", "mcp"] {
        let argv = os(&[
            r"C:\Apps\Maneki\maneki-runtime.exe",
            r"C:\Apps\Maneki\resources\maneki-cli-bundle.mjs",
            sub,
            "--extra",
        ]);
        let matched = match_legacy_runtime_bundle_args(&argv).unwrap();
        assert_eq!(matched[0], OsString::from(sub));
        assert_eq!(matched.len(), 2);
    }

    // Rejects non-bundle scripts, path traversal, and non-whitelisted subcommands
    for rejected in [
        os(&["maneki-runtime.exe", "--port", "18100"]),
        os(&[
            "maneki-runtime.exe",
            r"C:\Apps\Maneki\resources\maneki-runtime-bundle.js",
            "hook",
        ]),
        os(&[
            "maneki-runtime.exe",
            r"C:\Apps\..\evil\maneki-cli-bundle.mjs",
            "hook",
        ]),
        os(&[
            "maneki-runtime.exe",
            r"C:\Apps\Maneki\resources\maneki-cli-bundle.mjs",
            "setup",
        ]),
        os(&[
            "maneki-runtime.exe",
            r"C:\Apps\Maneki\resources\maneki-cli-bundle.mjs",
            "pair",
        ]),
    ] {
        assert!(
            match_legacy_runtime_bundle_args(&rejected).is_none(),
            "expected None for {rejected:?}"
        );
    }

    // Live dispatch with invalid hook host exits 2 cleanly without needing .mjs
    let argv = os(&[
        r"C:\NonExistent\maneki-runtime.exe",
        r"C:\NonExistent\resources\maneki-cli-bundle.mjs",
        "hook",
        "unknown-host",
    ]);
    assert_eq!(try_dispatch_legacy_runtime_bundle(&argv), Some(2));
}

// ===========================================================================
// 6. Native `rmcp` MCP Bridge: Dynamic Scope Filtering, Codex Hook Meta Guard & Wire Round-Trip
// ===========================================================================

#[test]
fn mcp_dynamic_scope_filtering_and_codex_hook_meta_validation() {
    let make_cred = |name: &str, scopes: &[&str]| PairedClientCredential {
        instance_id: "rt-AbCdEf012345".to_string(),
        client_id: "client-0123456789ab".to_string(),
        name: Some(name.to_string()),
        scopes: scopes.iter().map(|s| (*s).to_string()).collect(),
        token: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
        base_url: Some("http://127.0.0.1:18100".to_string()),
    };

    // 1. watchdog (`observe`) -> ONLY `maneki_report_session`
    let watch_tools: Vec<String> = tools_for_credential(&make_cred("w", &["observe"]), false)
        .into_iter()
        .map(|t| t.name.into_owned())
        .collect();
    assert_eq!(watch_tools, vec!["maneki_report_session"]);

    // 2. bot (`express`, `briefing`, `remind`) -> 12 tools, NO `maneki_report_session`
    let bot_tools: Vec<String> =
        tools_for_credential(&make_cred("b", &["express", "briefing", "remind"]), false)
            .into_iter()
            .map(|t| t.name.into_owned())
            .collect();
    assert_eq!(bot_tools.len(), 12);
    assert!(!bot_tools.contains(&"maneki_report_session".to_string()));
    assert!(bot_tools.contains(&"maneki_set_state".to_string()));
    assert!(bot_tools.contains(&"maneki_get_briefing".to_string()));
    assert!(bot_tools.contains(&"maneki_remind_recurring".to_string()));

    // 3. full -> all 13 tools
    let full_tools: Vec<String> = tools_for_credential(
        &make_cred("f", &["observe", "express", "briefing", "remind"]),
        false,
    )
    .into_iter()
    .map(|t| t.name.into_owned())
    .collect();
    assert_eq!(full_tools.len(), 13);

    // 4. `--codex-hook` exposes `maneki_codex_tool_finished` ONLY for `codex-watchdog` with single `observe` scope
    let cx_tools: Vec<String> =
        tools_for_credential(&make_cred("codex-watchdog", &["observe"]), true)
            .into_iter()
            .map(|t| t.name.into_owned())
            .collect();
    assert_eq!(cx_tools, vec![CODEX_MCP_TOOL_NAME]);
    assert!(tools_for_credential(&make_cred("other", &["observe"]), true).is_empty());
    assert!(tools_for_credential(&make_cred("codex-watchdog", &["observe", "express"]), true).is_empty());

    // 5. Strict `--codex-hook` `_meta` and argument validation
    let valid_args = json!({
        "sessionId": "cx-1",
        "cwd": "C:/src/codex",
        "toolName": "request_user_input",
        "managedBy": "maneki"
    })
    .as_object()
    .unwrap()
    .clone();
    let valid_meta = json!({
        "threadId": "019d9000-0000-7000-8000-000000000001"
    })
    .as_object()
    .unwrap()
    .clone();

    assert!(validate_codex_hook_call(&valid_args, Some(&valid_meta)).is_ok());

    // Rejects missing _meta, invalid UUID, and model call tags (`sessionId` / `callId`)
    assert!(validate_codex_hook_call(&valid_args, None).is_err());
    let bad_uuid = json!({"threadId": "not-a-uuid"}).as_object().unwrap().clone();
    assert!(validate_codex_hook_call(&valid_args, Some(&bad_uuid)).is_err());

    let mut with_session = valid_meta.clone();
    with_session.insert("sessionId".into(), json!("model-sess"));
    assert!(validate_codex_hook_call(&valid_args, Some(&with_session)).is_err());

    let mut with_call = valid_meta.clone();
    with_call.insert("callId".into(), json!("tool-call-1"));
    assert!(validate_codex_hook_call(&valid_args, Some(&with_call)).is_err());

    // Rejects extra arguments (e.g. `tool_response`)
    let mut extra_args = valid_args.clone();
    extra_args.insert("tool_response".into(), json!("secret"));
    assert!(validate_codex_hook_call(&extra_args, Some(&valid_meta)).is_err());
}

#[tokio::test]
async fn rmcp_stdio_wire_protocol_round_trip_for_bot_and_codex_hook() {
    let tmp = TempDirGuard::new("rmcp-wire");
    let config_dir = tmp.path().join("runtime");
    let runtime = EphemeralMockRuntime::start(&config_dir);

    // 1. Test `codex-watchdog` in `--codex-hook` mode over real JSON-RPC 2.0 stream
    let (cx_cred, _) = runtime.register_client(&config_dir, "codex-watchdog", &["observe"]);
    let transport =
        AsyncLoopbackTransport::new(cx_cred, None, LoopbackTransportConfig::default()).unwrap();
    let server = ManekiMcpServer::new(AsyncManekiClient::new(transport), true);

    let (client_io, server_io) = tokio::io::duplex(64 * 1024);
    let (srv_read, srv_write) = tokio::io::split(server_io);
    let server_task = tokio::spawn(async move {
        let running = server.serve((srv_read, srv_write)).await.unwrap();
        let _ = running.waiting().await;
    });

    let (cli_read, mut cli_write) = tokio::io::split(client_io);
    let mut lines = tokio::io::BufReader::new(cli_read).lines();

    // Initialize handshake (MCP 2025-03-26)
    let init_req = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-03-26",
            "capabilities": {},
            "clientInfo": { "name": "test-codex", "version": "1.0.0" }
        }
    });
    cli_write
        .write_all(format!("{init_req}\n").as_bytes())
        .await
        .unwrap();
    cli_write.flush().await.unwrap();
    let init_resp: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(init_resp["id"], 1);
    assert_eq!(init_resp["result"]["serverInfo"]["name"], "maneki");

    // Send notifications/initialized
    let notif = json!({ "jsonrpc": "2.0", "method": "notifications/initialized" });
    cli_write
        .write_all(format!("{notif}\n").as_bytes())
        .await
        .unwrap();

    // tools/list
    let list_req = json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {} });
    cli_write
        .write_all(format!("{list_req}\n").as_bytes())
        .await
        .unwrap();
    cli_write.flush().await.unwrap();
    let list_resp: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    let tools = list_resp["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0]["name"], CODEX_MCP_TOOL_NAME);

    // tools/call WITHOUT _meta -> rejected as tool error (`isError: true`)
    let bad_call = json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": CODEX_MCP_TOOL_NAME,
            "arguments": {
                "sessionId": "cx-wire-1",
                "cwd": "C:/src/codex",
                "toolName": "Bash",
                "managedBy": "maneki"
            }
        }
    });
    cli_write
        .write_all(format!("{bad_call}\n").as_bytes())
        .await
        .unwrap();
    cli_write.flush().await.unwrap();
    let bad_resp: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(bad_resp["result"]["isError"], true);

    // tools/call WITH valid `_meta.threadId` -> forwards via single-socket HMAC and returns `{}`
    let good_call = json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": CODEX_MCP_TOOL_NAME,
            "arguments": {
                "sessionId": "cx-wire-1",
                "cwd": "C:/src/codex",
                "toolName": "Bash",
                "managedBy": "maneki"
            },
            "_meta": {
                "threadId": "019d9000-0000-7000-8000-000000000001"
            }
        }
    });
    cli_write
        .write_all(format!("{good_call}\n").as_bytes())
        .await
        .unwrap();
    cli_write.flush().await.unwrap();
    let good_resp: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(good_resp["result"]["isError"], false);
    assert_eq!(good_resp["result"]["content"][0]["text"], "{}");

    // Verify the Runtime received the HMAC-authenticated PostToolUse observation with projectParent!
    let obs = runtime
        .captured()
        .into_iter()
        .find(|r| r.path == "/v1/observations/event")
        .unwrap();
    assert_eq!(obs.body["sessionId"], "cx-wire-1");
    assert_eq!(obs.body["phase"], "working");
    assert_eq!(obs.body["projectName"], "codex");
    assert_eq!(obs.body["projectParent"], "src");

    drop(cli_write);
    drop(lines);
    let _ = server_task.await;
}

#[tokio::test]
async fn rmcp_bot_tool_dispatch_enforces_scopes_and_forwards_calls() {
    let tmp = TempDirGuard::new("rmcp-bot");
    let config_dir = tmp.path().join("runtime");
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let (bot_cred, _) =
        runtime.register_client(&config_dir, "orca-bot", &["express", "briefing", "remind"]);
    let transport =
        AsyncLoopbackTransport::new(bot_cred, None, LoopbackTransportConfig::default()).unwrap();
    let server = ManekiMcpServer::new(AsyncManekiClient::new(transport), false);

    // Unauthorized `observe` tool is rejected
    let denied = server
        .dispatch_tool("maneki_report_session", Some(&Map::new()), None)
        .await;
    assert_eq!(denied.is_error, Some(true));

    // Authorized `maneki_say` succeeds
    let say_args = json!({ "text": "你好小招", "ttlMs": 3000 })
        .as_object()
        .unwrap()
        .clone();
    let say_res = server
        .dispatch_tool("maneki_say", Some(&say_args), None)
        .await;
    assert_eq!(say_res.is_error, Some(false));

    // Authorized `maneki_remind_recurring` (weekly) succeeds
    let rec_args = json!({
        "cadence": "weekly",
        "localTime": "09:00",
        "daysOfWeek": [1, 3, 5],
        "message": "站起来活动"
    })
    .as_object()
    .unwrap()
    .clone();
    let rec_res = server
        .dispatch_tool("maneki_remind_recurring", Some(&rec_args), None)
        .await;
    assert_eq!(rec_res.is_error, Some(false));

    // Authorized `maneki_list_recurring_reminders` without cadence aggregates all 3
    let list_res = server
        .dispatch_tool("maneki_list_recurring_reminders", Some(&Map::new()), None)
        .await;
    assert_eq!(list_res.is_error, Some(false));
    let txt = list_res.content[0].as_text().unwrap().text.as_str();
    let parsed: Value = serde_json::from_str(txt).unwrap();
    assert!(parsed.get("daily").is_some());
    assert!(parsed.get("weekdays").is_some());
    assert!(parsed.get("weekly").is_some());
}

#[test]
fn direct_json_hosts_detect_and_migrate_legacy_alpha10_hooks_preserving_user_entries() {
    let tmp = TempDirGuard::new("direct-legacy");
    let home = tmp.path().join("home");
    let config_dir = tmp.path().join("runtime");
    fs::create_dir_all(&home).unwrap();
    let exe = sample_exe_path(tmp.path());
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let env = CliEnv::for_test(home.clone(), config_dir.clone(), exe)
        .with_var("MANEKI_RUNTIME_PORT", runtime.port.to_string());

    // 1. Copilot CLI legacy alpha.10 entry
    let copilot_dir = home.join(".copilot").join("hooks");
    fs::create_dir_all(&copilot_dir).unwrap();
    let copilot_file = copilot_dir.join("maneki.json");
    let user_copilot = json!({ "type": "command", "command": "echo keep-copilot" });
    let old_copilot = json!({
        "type": "command",
        "exec": r"C:\Old\maneki-runtime.exe",
        "timeoutSec": 2,
        "args": [
            r"C:\Old\resources\maneki-cli-bundle.mjs",
            "hook",
            "copilot-cli",
            "--token-file",
            r"C:\Old\clients\copilot-cli-watchdog.json",
            "--maneki-managed"
        ]
    });
    fs::write(
        &copilot_file,
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "hooks": {
                "Stop": [user_copilot, old_copilot],
                "PostToolUse": [old_copilot]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    if cfg!(windows) {
        let (code, out, _) =
            run_cli_capture(&["setup", "copilot-cli", "--check", "--json"], &env);
        assert_eq!(code, 0);
        let rep: HostSetupCheckReport = serde_json::from_str(&out).unwrap();
        assert!(!rep.configured);
        assert_eq!(rep.stale_managed, Some(true));
        assert_eq!(rep.installed_events, 0);

        let (code, _, err) = run_cli_capture(&["setup", "copilot-cli"], &env);
        assert_eq!(code, 0, "copilot migrate failed: {err}");
        let (code, out, _) =
            run_cli_capture(&["setup", "copilot-cli", "--check", "--json"], &env);
        assert_eq!(code, 0);
        let after: HostSetupCheckReport = serde_json::from_str(&out).unwrap();
        assert!(after.configured);
        assert_eq!(after.installed_events, 4);
        assert_eq!(after.stale_managed, None);

        let (code, _, _) = run_cli_capture(&["setup", "copilot-cli", "--uninstall"], &env);
        assert_eq!(code, 0);
        let final_cfg: Value =
            serde_json::from_str(&fs::read_to_string(&copilot_file).unwrap()).unwrap();
        assert_eq!(final_cfg["hooks"]["Stop"], json!([user_copilot]));
        assert!(final_cfg["hooks"].get("PostToolUse").is_none());
    }

    // 2. Cursor legacy alpha.10 entry
    let cursor_dir = home.join(".cursor");
    fs::create_dir_all(&cursor_dir).unwrap();
    let cursor_file = cursor_dir.join("hooks.json");
    let user_cursor = json!({ "type": "prompt", "prompt": "keep-user" });
    let old_cursor = json!({
        "type": "command",
        "command": "& 'C:/Old/maneki-runtime.exe' 'C:/Old/resources/maneki-cli-bundle.mjs' hook cursor --token-file 'C:/Old/clients/cursor-watchdog.json' --maneki-managed",
        "timeout": 2,
        "failClosed": false
    });
    fs::write(
        &cursor_file,
        serde_json::to_string_pretty(&json!({
            "version": 1,
            "hooks": {
                "postToolUse": [old_cursor],
                "stop": [user_cursor, old_cursor]
            }
        }))
        .unwrap(),
    )
    .unwrap();

    if cfg!(windows) {
        let (code, out, _) = run_cli_capture(&["setup", "cursor", "--check", "--json"], &env);
        assert_eq!(code, 0);
        let rep: HostSetupCheckReport = serde_json::from_str(&out).unwrap();
        assert!(!rep.configured);
        assert_eq!(rep.stale_managed, Some(true));

        let (code, _, err) = run_cli_capture(&["setup", "cursor"], &env);
        assert_eq!(code, 0, "cursor migrate failed: {err}");
        let (code, out, _) = run_cli_capture(&["setup", "cursor", "--check", "--json"], &env);
        assert_eq!(code, 0);
        let after: HostSetupCheckReport = serde_json::from_str(&out).unwrap();
        assert!(after.configured);
        assert_eq!(after.installed_events, 2);

        let (code, _, _) = run_cli_capture(&["setup", "cursor", "--uninstall"], &env);
        assert_eq!(code, 0);
        let final_cfg: Value =
            serde_json::from_str(&fs::read_to_string(&cursor_file).unwrap()).unwrap();
        assert_eq!(final_cfg["hooks"]["stop"], json!([user_cursor]));
        assert!(final_cfg["hooks"].get("postToolUse").is_none());
    }
}

#[test]
fn doctor_is_strictly_readonly_and_detects_offline_runtime_and_instance_mismatch() {
    let tmp = TempDirGuard::new("doctor-readonly");
    let home = tmp.path().join("home");
    let config_dir = tmp.path().join("runtime");
    fs::create_dir_all(&home).unwrap();
    let exe = sample_exe_path(tmp.path());

    // Empty config_dir: doctor must NOT create runtime dir, runtime.db, or host configs
    let env = CliEnv::for_test(home.clone(), config_dir.clone(), exe.clone())
        .with_var("MANEKI_RUNTIME_PORT", "1");
    let (code, out, _) = run_cli_capture(&["doctor", "--json"], &env);
    assert_eq!(code, 1);
    let rep: DoctorReport = serde_json::from_str(&out).unwrap();
    assert!(!rep.healthy);
    assert!(rep.issues.iter().any(|i| i.code == "root_token_missing"));
    assert!(!config_dir.exists(), "doctor must NEVER create missing config_dir!");

    // Start runtime and write a codex credential with mismatched instanceId
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let env_live = CliEnv::for_test(home, config_dir.clone(), exe)
        .with_var("MANEKI_RUNTIME_PORT", runtime.port.to_string());
    let (code, _, _) = run_cli_capture(&["setup", "codex"], &env_live);
    assert_eq!(code, 0);

    let wrong_cred = PairedClientCredential {
        instance_id: "rt-OtherInst999".to_string(),
        client_id: "client-0123456789ab".to_string(),
        name: Some("codex-watchdog".to_string()),
        scopes: vec!["observe".to_string()],
        token: "ZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ".to_string(),
        base_url: Some(format!("http://127.0.0.1:{}", runtime.port)),
    };
    wrong_cred
        .write_atomic(&config_dir.join("clients").join("codex-watchdog.json"))
        .unwrap();

    let (code, out, _) = run_cli_capture(&["doctor", "--host", "codex", "--json"], &env_live);
    assert_eq!(code, 1);
    let rep: DoctorReport = serde_json::from_str(&out).unwrap();
    assert!(!rep.healthy);
    assert!(rep
        .issues
        .iter()
        .any(|i| i.code == "host_credential_instance_mismatch"));
    assert!(!out.contains("ZZZZZZZ"));
}

#[test]
fn report_command_and_codex_notify_positional_arg_work_synchronously() {
    let tmp = TempDirGuard::new("report-notify");
    let home = tmp.path().join("home");
    let config_dir = tmp.path().join("runtime");
    fs::create_dir_all(&home).unwrap();
    let exe = sample_exe_path(tmp.path());
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let (_, cred_path) = runtime.register_client(&config_dir, "codex-watchdog", &["observe"]);
    let env = CliEnv::for_test(home, config_dir, exe)
        .with_var("MANEKI_TOKEN_FILE", cred_path.to_string_lossy().into_owned());

    // 1. `maneki report`
    let (code, out, err) = run_cli_capture(
        &[
            "report",
            "--host",
            "zcode",
            "--session",
            "z-99",
            "--project",
            "web-app",
            "--phase",
            "waiting_input",
            "--summary",
            "请确认构建",
        ],
        &env,
    );
    assert_eq!(code, 0, "report failed: {err}");
    assert!(out.contains("\"accepted\":true"));

    // 2. `maneki hook codex <notify-json>` positional argument
    let notify_json = json!({
        "type": "agent-turn-complete",
        "thread-id": "notify-pos-1",
        "cwd": "C:/src/notify-proj"
    })
    .to_string();
    let mut stdout = Vec::new();
    let code = execute_hook_with_io(
        ObservationHost::Codex,
        &[
            "--token-file".into(),
            cred_path.to_string_lossy().into_owned(),
            notify_json,
        ],
        &env,
        None,
        &mut stdout,
    );
    assert_eq!(code, 0);
    assert!(stdout.is_empty());

    let events = runtime.captured();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].body["host"], "zcode");
    assert_eq!(events[1].body["sessionId"], "notify-pos-1");
    assert_eq!(events[1].body["projectName"], "notify-proj");
    assert_eq!(events[1].body["projectParent"], "src");
}

#[test]
fn native_maneki_binary_hook_fast_path_executes_cleanly() {
    use std::process::{Command, Stdio};

    let tmp = TempDirGuard::new("bin-hook");
    let config_dir = tmp.path().join("runtime");
    let runtime = EphemeralMockRuntime::start(&config_dir);
    let (_, cred_path) = runtime.register_client(&config_dir, "claude-code-watchdog", &["observe"]);

    let bin = env!("CARGO_BIN_EXE_maneki");
    let payload = json!({
        "hook_event_name": "PostToolUse",
        "session_id": "bin-sess-1",
        "cwd": "C:/dev/maneki-pet",
        "tool_name": "Bash"
    })
    .to_string();

    let mut child = Command::new(bin)
        .args([
            "hook",
            "claude-code",
            "--token-file",
            &cred_path.to_string_lossy(),
        ])
        .env("MANEKI_CONFIG_DIR", &config_dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn maneki binary");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());

    let events = runtime.captured();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].path, "/v1/observations/event");
    assert_eq!(events[0].body["sessionId"], "bin-sess-1");
    assert_eq!(events[0].body["phase"], "working");
    assert_eq!(events[0].body["projectName"], "maneki-pet");
    assert_eq!(events[0].body["projectParent"], "dev");
}
