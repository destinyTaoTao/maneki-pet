//! `maneki-runtime` 端到端集成测试：
//! 覆盖安全门禁、同 socket HMAC（Sync + Async 客户端）、多 Agent 守夜与 `testPing`、
//! 外部表达、单次与重复提醒调度、轻陪伴租约与台词、日常与天气、多平台额度 LKG、
//! 双写脱敏审计与诊断以及 WebSocket 实时事件流与撤销断连。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use maneki_core::{
    AgentUsageReason, AgentUsageStatus, AgentUsageWindow, Clock, CompanionAckRequest,
    CompanionAckResult, CompanionAcquireRequest, CompanionCharacter, CompanionDisplayState,
    CompanionReleaseRequest, CompanionRenewRequest, CompanionSayRequest, CompanionStatus,
    FakeClock, FocusHintApp, FreshnessState, NotificationOutcome, NotificationPayload,
    ObservationEventKind, ObservationHost, ObservationPhase, PetState, SessionFocusHint,
    SessionObservationEventInput, SessionSnapshotInput, SessionSnapshotRowInput, SystemNotifier,
    UsageProviderId, UsageRegion, CLAUDE_CODE_USAGE_CLIENT,
};
use maneki_protocol::{
    AsyncAdminClient, AsyncAdminTransport, AsyncLoopbackTransport, AsyncManekiClient,
    AuditFilterKind, AuditListQuery, DiagnosticsResponse, ExpressionPlayRequest,
    ExpressionSayRequest, ExpressionStateRequest, HttpMethod, LoopbackTransportConfig,
    ObservationAckRequest, ObservationDismissRequest, PairRequest, PairedClientCredential,
    RevokeRequest, SyncAdminClient, SyncAdminTransport, SyncLoopbackTransport, SyncManekiClient,
    TypedWsEvent, UsageConfigResponse, UsageConfigUpdateRequest, UsageProvidersResponse,
    WsEventClient, HEADER_FOCUS_HINT, HEADER_PROJECT_PARENT, HEADER_WAIT_START,
};
use maneki_runtime::usage::{ProviderFetchResult, UsageFetchFuture, UsageProvider, UsageResponseView};
use maneki_runtime::weather::{BoxWeatherFuture, WeatherFetcher};
use maneki_runtime::{
    detect_legacy_bundle_invocation, start_runtime, RuntimeOptions, StartedRuntime,
};
use maneki_storage::{HookDiagnosticsStore, HookDropReason, StoredUsageProviderConfig};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::watch;
use uuid::Uuid;

// ---------------------------------------------------------------------------
// Test Doubles & Helpers
// ---------------------------------------------------------------------------

struct TempDirGuard(PathBuf);

impl TempDirGuard {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("maneki-rt-test-{tag}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[derive(Default)]
struct RecordingNotifier {
    delivered: Mutex<Vec<NotificationPayload>>,
}

impl RecordingNotifier {
    fn take_all(&self) -> Vec<NotificationPayload> {
        let mut guard = self.delivered.lock().unwrap();
        std::mem::take(&mut *guard)
    }

    fn count(&self) -> usize {
        self.delivered.lock().unwrap().len()
    }
}

impl SystemNotifier for RecordingNotifier {
    fn notify(&self, payload: &NotificationPayload) -> NotificationOutcome {
        self.delivered.lock().unwrap().push(payload.clone());
        NotificationOutcome::accepted()
    }
}

struct MockUsageProvider {
    id: UsageProviderId,
    calls: AtomicUsize,
    responses: Mutex<Vec<ProviderFetchResult>>,
}

impl MockUsageProvider {
    fn new(id: UsageProviderId, responses: Vec<ProviderFetchResult>) -> Self {
        Self {
            id,
            calls: AtomicUsize::new(0),
            responses: Mutex::new(responses),
        }
    }

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
}

impl UsageProvider for MockUsageProvider {
    fn id(&self) -> UsageProviderId {
        self.id
    }

    fn fetch<'a>(
        &'a self,
        _config: Option<&'a StoredUsageProviderConfig>,
        _cancel: watch::Receiver<bool>,
    ) -> UsageFetchFuture<'a> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let next = {
            let mut list = self.responses.lock().unwrap();
            if list.len() > 1 {
                list.remove(0)
            } else {
                list.first().cloned().unwrap_or_default()
            }
        };
        Box::pin(async move { next })
    }
}

struct MockWeatherFetcher;

impl WeatherFetcher for MockWeatherFetcher {
    fn get_json<'a>(&'a self, url: &'a str) -> BoxWeatherFuture<'a> {
        let is_search = url.contains("geocoding-api.open-meteo.com");
        Box::pin(async move {
            if is_search {
                Ok(json!({
                    "results": [
                        {
                            "id": 1816670,
                            "name": "北京",
                            "admin1": "北京市",
                            "country": "中国",
                            "latitude": 39.9042,
                            "longitude": 116.4074
                        }
                    ]
                }))
            } else {
                Ok(json!({
                    "timezone": "Asia/Shanghai",
                    "daily": {
                        "time": ["2026-12-30"],
                        "temperature_2m_min": [-4.5],
                        "temperature_2m_max": [5.5],
                        "weather_code": [1],
                        "precipitation_probability_max": [10.0]
                    }
                }))
            }
        })
    }
}

/// 2026-12-30T08:00:00.000Z (Asia/Shanghai 16:00:00)
const BASE_WALL_MS: i64 = 1_798_617_600_000;

async fn spawn_test_runtime(
    dir: &TempDirGuard,
    clock: Arc<FakeClock>,
    notifier: Arc<RecordingNotifier>,
    usage_overrides: HashMap<UsageProviderId, Arc<dyn UsageProvider>>,
) -> StartedRuntime {
    let mut opts = RuntimeOptions::new(dir.path());
    opts.port = 0;
    opts.default_time_zone = Some("Asia/Shanghai".to_string());
    opts.clock = Some(clock);
    opts.notifier = Some(notifier);
    opts.weather_fetcher = Some(Arc::new(MockWeatherFetcher));
    opts.usage_provider_overrides = usage_overrides;
    opts.ws_auth_timeout = Duration::from_secs(2);
    start_runtime(opts).await.expect("start test runtime")
}

fn admin_client(rt: &StartedRuntime) -> AsyncAdminClient {
    let transport = AsyncAdminTransport::new(
        rt.root_token.clone(),
        &rt.base_url(),
        Some(rt.instance_id.clone()),
        LoopbackTransportConfig::default(),
    )
    .unwrap();
    AsyncAdminClient::new(transport)
}

async fn pair_client(
    rt: &StartedRuntime,
    name: &str,
    scopes: &str,
) -> (PairedClientCredential, AsyncManekiClient) {
    let admin = admin_client(rt);
    let paired = admin
        .pair(&PairRequest {
            name: name.to_string(),
            scopes: scopes.to_string(),
            unique_name: None,
        })
        .await
        .expect("pair client");
    let cred = PairedClientCredential {
        instance_id: rt.instance_id.clone(),
        client_id: paired.client_id,
        name: Some(paired.name),
        scopes: paired.scopes,
        token: paired.token,
        base_url: Some(rt.base_url()),
    };
    let transport =
        AsyncLoopbackTransport::new(cred.clone(), None, LoopbackTransportConfig::default())
            .unwrap();
    (cred, AsyncManekiClient::new(transport))
}

async fn send_raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    stream.write_all(raw_request.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.unwrap();
    let full = String::from_utf8_lossy(&buf).into_owned();
    let (head, body) = full.split_once("\r\n\r\n").unwrap_or((&full, ""));
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    (status, head.to_string(), body.to_string())
}

// ---------------------------------------------------------------------------
// 1. Security Gates, Same-Socket HMAC (Sync + Async), Pair & Revoke Boundaries
// ---------------------------------------------------------------------------

#[tokio::test]
async fn security_gates_hmac_proofs_and_revocation_boundaries() {
    let dir = TempDirGuard::new("security");
    let clock = Arc::new(FakeClock::new(BASE_WALL_MS, 1_000));
    let notifier = Arc::new(RecordingNotifier::default());
    let rt = spawn_test_runtime(&dir, clock, notifier, HashMap::new()).await;

    // 1.1 Host mismatch / missing Host -> 403
    let (st, _, _) = send_raw_http(
        rt.port,
        &format!("GET /v1/health HTTP/1.1\r\nHost: localhost:{}\r\nConnection: close\r\n\r\n", rt.port),
    )
    .await;
    assert_eq!(st, 403);

    // 1.2 Disallowed Origin -> 403
    let (st, _, _) = send_raw_http(
        rt.port,
        &format!(
            "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: https://evil.example\r\nConnection: close\r\n\r\n",
            rt.port
        ),
    )
    .await;
    assert_eq!(st, 403);

    // 1.3 Allowed Origin (`tauri://localhost`) & Cache-Control: no-store on /v1/health
    let (st, head, _) = send_raw_http(
        rt.port,
        &format!(
            "GET /v1/health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: tauri://localhost\r\nConnection: close\r\n\r\n",
            rt.port
        ),
    )
    .await;
    assert_eq!(st, 200);
    assert!(head.to_ascii_lowercase().contains("cache-control: no-store"));
    assert!(head
        .to_ascii_lowercase()
        .contains("access-control-allow-origin: tauri://localhost"));

    // 1.4 Unauthenticated protected endpoint -> 401
    let (st, _, _) = send_raw_http(
        rt.port,
        &format!(
            "GET /v1/identity HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            rt.port
        ),
    )
    .await;
    assert_eq!(st, 401);

    // 1.5 Same-socket HMAC Admin verification (Async + Sync clients!)
    let admin = admin_client(&rt);
    let verified = admin.verify_health().await.unwrap();
    assert_eq!(verified.health.protocol_version, 2);
    assert_eq!(verified.health.bound_port, Some(rt.port));
    assert!(verified.health.has_capability("test-ping"));
    assert!(verified.health.has_capability("audit"));
    assert!(verified.health.has_capability("diagnostics"));

    let sync_root = rt.root_token.clone();
    let sync_url = rt.base_url();
    let sync_inst = rt.instance_id.clone();
    let sync_admin_ok = tokio::task::spawn_blocking(move || {
        let sync_transport = SyncAdminTransport::new(
            sync_root,
            &sync_url,
            Some(sync_inst),
            LoopbackTransportConfig::default(),
        )
        .unwrap();
        let sync_admin = SyncAdminClient::new(sync_transport);
        let h = sync_admin.verify_health().unwrap();
        assert_eq!(h.health.protocol_version, 2);
        sync_admin.list_clients().unwrap().clients.len()
    })
    .await
    .unwrap();
    assert_eq!(sync_admin_ok, 0);

    // 1.6 Pair with uniqueName conflict -> 409
    let (obs_cred, obs_client) = pair_client(&rt, "codex-watchdog", "observe").await;
    let dup = admin
        .pair(&PairRequest {
            name: "codex-watchdog".to_string(),
            scopes: "observe".to_string(),
            unique_name: Some(true),
        })
        .await;
    assert!(dup.is_err());

    // 1.7 Same-socket HMAC Client verification (SyncManekiClient + X-Maneki-Focus-Hint: 1)
    let sync_cred = obs_cred.clone();
    let sync_ident = tokio::task::spawn_blocking(move || {
        let t = SyncLoopbackTransport::new(sync_cred, None, LoopbackTransportConfig::default())
            .unwrap();
        let vh = t.verify_health().unwrap();
        assert!(vh.supports_focus_hint());
        assert_eq!(
            vh.headers.get(&HEADER_FOCUS_HINT.to_ascii_lowercase()).map(String::as_str),
            Some("1")
        );
        let c = SyncManekiClient::new(t);
        c.identity().unwrap()
    })
    .await
    .unwrap();
    assert_eq!(sync_ident.client_id, obs_cred.client_id);

    // 1.8 Wrong-scope 403 checks
    let briefing_err = obs_client.get_briefing().await.unwrap_err();
    assert!(format!("{briefing_err}").contains("403"));
    let audit_err = obs_client.get_audit(&AuditListQuery::default()).await.unwrap_err();
    assert!(format!("{audit_err}").contains("403"));
    let diag_err = obs_client.get_diagnostics().await.unwrap_err();
    assert!(format!("{diag_err}").contains("403"));

    // 1.9 Desktop cannot revoke root (409) or another desktop client (403), CAN revoke external client
    let (_desk_cred, desk_client) = pair_client(&rt, "desktop-main", "desktop,assistant").await;
    let (desk2_cred, _desk2) = pair_client(&rt, "desktop-other", "desktop").await;

    let rev_root = desk_client
        .transport()
        .exchange(
            HttpMethod::Post,
            "/v1/clients/revoke",
            Some(serde_json::to_vec(&RevokeRequest::by_client_id("root")).unwrap()),
            0,
        )
        .await
        .unwrap();
    assert_eq!(rev_root.status, 409);

    let rev_desk2 = desk_client
        .transport()
        .exchange(
            HttpMethod::Post,
            &format!("/v1/clients/{}/revoke", desk2_cred.client_id),
            None,
            0,
        )
        .await
        .unwrap();
    assert_eq!(rev_desk2.status, 403);

    let rev_ext = desk_client
        .transport()
        .exchange(
            HttpMethod::Post,
            &format!("/v1/clients/{}/revoke", obs_cred.client_id),
            None,
            0,
        )
        .await
        .unwrap();
    assert_eq!(rev_ext.status, 200);

    // Revoked client token is immediately rejected with 401
    let revoked_resp = obs_client.identity().await;
    assert!(revoked_resp.is_err());

    rt.stop().await.unwrap();
}

// ---------------------------------------------------------------------------
// 2. Observations: focusHint Stripping, testPing + 6/min 429, ack 409, dsh Headers & view=sessions
// ---------------------------------------------------------------------------

#[tokio::test]
async fn observations_event_test_ping_ack_conflict_and_dsh_snapshot() {
    let dir = TempDirGuard::new("obs");
    let clock = Arc::new(FakeClock::new(BASE_WALL_MS, 1_000));
    let notifier = Arc::new(RecordingNotifier::default());
    let rt = spawn_test_runtime(&dir, Arc::clone(&clock), notifier, HashMap::new()).await;

    let (obs_cred, obs_client) = pair_client(&rt, "codex-watchdog", "observe").await;
    let (_desk_cred, desk_client) = pair_client(&rt, "desktop-ui", "desktop,assistant,settings").await;

    // Connect desktop WS to observe live events
    let mut ws = desk_client.connect_events(None).await.unwrap();

    // 2.1 Incremental event with focusHint -> stripped from 202 receipt & briefing, present in desktop snapshot
    let session_uuid = "11111111-2222-4333-8444-555555555555";
    let receipt = obs_client
        .report_observation_event(&SessionObservationEventInput {
            event_kind: None,
            host: ObservationHost::Codex,
            source_id: Some("hook-codex".to_string()),
            profile_id: None,
            session_id: session_uuid.to_string(),
            project_name: "maneki-pet".to_string(),
            project_parent: Some("workspace".to_string()),
            phase: ObservationPhase::WaitingInput,
            summary: Some("等待确认测试".to_string()),
            observed_at: Some(BASE_WALL_MS),
            focus_hint: Some(SessionFocusHint {
                pid: Some(4242),
                app: Some(FocusHintApp::Vscode),
            }),
            test_ping: None,
        })
        .await
        .unwrap();
    assert!(receipt.accepted);
    let rec_session = receipt.session.expect("session in receipt");
    assert!(rec_session.focus_hint.is_none(), "focusHint must be stripped from 202 receipt");
    assert!(rec_session.focus_pid_at.is_none(), "focusPidAt must be stripped from 202 receipt");

    // Verify WS receives observations.waiting
    let mut got_waiting_sel_id: Option<String> = None;
    for _ in 0..5 {
        let ev = tokio::time::timeout(Duration::from_secs(2), ws.next_event())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TypedWsEvent::ObservationsWaiting(w) = ev.parse_typed().unwrap() {
            assert_eq!(w.session_id, session_uuid);
            assert_eq!(w.waiting_count, 1);
            got_waiting_sel_id = w.selection_id;
            break;
        }
    }
    let selection_id = got_waiting_sel_id.expect("received observations.waiting with selectionId");

    // Desktop snapshot?view=sessions has focusHint + focusPidAt + selectionId
    let view = desk_client.get_assistant_sessions().await.unwrap();
    let sources = view.observations.unwrap();
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].sessions[0].focus_hint.as_ref().unwrap().pid, Some(4242));
    assert_eq!(sources[0].sessions[0].focus_pid_at, Some(BASE_WALL_MS));
    assert_eq!(
        sources[0].sessions[0].selection_id.as_deref(),
        Some(selection_id.as_str())
    );

    // Invalid ?view=... query params return 400
    for bad_path in [
        "/v1/assistant/snapshot?view=other",
        "/v1/assistant/snapshot?view=sessions&extra=1",
        "/v1/assistant/snapshot?foo=bar",
    ] {
        let resp = desk_client
            .transport()
            .exchange(HttpMethod::Get, bad_path, None, 0)
            .await
            .unwrap();
        assert_eq!(resp.status, 400, "expected 400 for {bad_path}");
    }

    // Briefing has waiting item and ZERO focusHint / focusPidAt / selectionId
    let briefing_resp = desk_client
        .transport()
        .exchange(HttpMethod::Get, "/v1/briefing", None, 0)
        .await
        .unwrap();
    assert_eq!(briefing_resp.status, 200);
    let briefing_str = String::from_utf8(briefing_resp.body).unwrap();
    assert!(!briefing_str.contains("focusHint"));
    assert!(!briefing_str.contains("focusPidAt"));
    assert!(!briefing_str.contains("selectionId"));
    assert!(!briefing_str.contains("4242"));

    // 2.2 Ack with stale/mismatched selectionId -> 409; valid selectionId -> 200 + waiting_cleared
    let bad_ack = desk_client
        .ack_observation(&ObservationAckRequest {
            selection_id: "00000000-0000-4000-8000-000000000000".to_string(),
            client_id: obs_cred.client_id.clone(),
            source_id: "hook-codex".to_string(),
            session_id: session_uuid.to_string(),
            host: ObservationHost::Codex,
            sequence: 1,
        })
        .await;
    assert!(format!("{}", bad_ack.unwrap_err()).contains("409"));

    let good_ack = desk_client
        .ack_observation(&ObservationAckRequest {
            selection_id: selection_id.clone(),
            client_id: obs_cred.client_id.clone(),
            source_id: "hook-codex".to_string(),
            session_id: session_uuid.to_string(),
            host: ObservationHost::Codex,
            sequence: 1,
        })
        .await
        .unwrap();
    assert!(good_ack.acknowledged);

    // 2.3 session_ended preserves completed terminal state
    let _ = obs_client
        .report_observation_event(&SessionObservationEventInput {
            event_kind: None,
            host: ObservationHost::Codex,
            source_id: Some("hook-codex".to_string()),
            profile_id: None,
            session_id: session_uuid.to_string(),
            project_name: "maneki-pet".to_string(),
            project_parent: None,
            phase: ObservationPhase::Completed,
            summary: None,
            observed_at: Some(BASE_WALL_MS + 1_000),
            focus_hint: None,
            test_ping: None,
        })
        .await
        .unwrap();

    let ended = obs_client
        .report_observation_event(&SessionObservationEventInput {
            event_kind: Some(ObservationEventKind::SessionEnded),
            host: ObservationHost::Codex,
            source_id: Some("hook-codex".to_string()),
            profile_id: None,
            session_id: session_uuid.to_string(),
            project_name: "maneki-pet".to_string(),
            project_parent: None,
            phase: ObservationPhase::Cancelled,
            summary: None,
            observed_at: Some(BASE_WALL_MS + 2_000),
            focus_hint: None,
            test_ping: None,
        })
        .await
        .unwrap();
    assert_eq!(ended.session.unwrap().phase, ObservationPhase::Completed);

    // 2.4 v3 testPing: true even during DND -> WS receipt + 6/min 429 limit + zero stale sessions
    desk_client.set_dnd(true).await.unwrap();
    for i in 0..6 {
        let ping_id = format!("maneki-ping-aaaaaaaa-bbbb-4ccc-8ddd-00000000000{i}");
        let ping_res = obs_client
            .report_observation_event(&SessionObservationEventInput {
                event_kind: None,
                host: ObservationHost::Codex,
                source_id: None,
                profile_id: None,
                session_id: ping_id,
                project_name: "maneki-test".to_string(),
                project_parent: None,
                phase: ObservationPhase::WaitingInput,
                summary: None,
                observed_at: Some(BASE_WALL_MS + 3_000),
                focus_hint: None,
                test_ping: Some(true),
            })
            .await
            .unwrap();
        assert_eq!(ping_res.test_ping, Some(true));
        assert!(ping_res.session.is_none());
    }

    // Verify WS delivered observations.test_ping despite DND=true
    let mut saw_test_ping = false;
    for _ in 0..15 {
        let ev = tokio::time::timeout(Duration::from_secs(2), ws.next_event())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TypedWsEvent::ObservationsTestPing(tp) = ev.parse_typed().unwrap() {
            assert_eq!(tp.host, ObservationHost::Codex);
            assert_eq!(tp.client_id, obs_cred.client_id);
            saw_test_ping = true;
            break;
        }
    }
    assert!(saw_test_ping, "must receive observations.test_ping even during DND");

    // 7th testPing in same minute -> 429 test_ping_rate_limited
    let seventh = obs_client
        .report_observation_event(&SessionObservationEventInput {
            event_kind: None,
            host: ObservationHost::Codex,
            source_id: None,
            profile_id: None,
            session_id: "maneki-ping-aaaaaaaa-bbbb-4ccc-8ddd-000000000009".to_string(),
            project_name: "maneki-test".to_string(),
            project_parent: None,
            phase: ObservationPhase::WaitingInput,
            summary: None,
            observed_at: Some(BASE_WALL_MS + 3_500),
            focus_hint: None,
            test_ping: Some(true),
        })
        .await;
    assert!(format!("{}", seventh.unwrap_err()).contains("429"));

    // 2.5 dsh full snapshot headers & dismiss
    let dsh_source = "22222222-3333-4444-8555-666666666666";
    let snap_resp = obs_client
        .transport()
        .exchange(
            HttpMethod::Post,
            "/v1/observations/sessions",
            Some(
                serde_json::to_vec(&SessionSnapshotInput {
                    host: Some(ObservationHost::Dsh),
                    source_id: dsh_source.to_string(),
                    report_sequence: 1,
                    profile_id: "default".to_string(),
                    connected: true,
                    truncated: false,
                    sessions: vec![SessionSnapshotRowInput {
                        session_id: "dsh-s1".to_string(),
                        project_name: "demo".to_string(),
                        project_parent: Some("work".to_string()),
                        phase: ObservationPhase::WaitingInput,
                        sequence: 5,
                        wait_start_sequence: Some(5),
                        observed_at: BASE_WALL_MS + 4_000,
                        summary: Some("confirm deploy".to_string()),
                        focus_hint: Some(SessionFocusHint {
                            pid: Some(7777),
                            app: Some(FocusHintApp::Dsh),
                        }),
                    }],
                })
                .unwrap(),
            ),
            0,
        )
        .await
        .unwrap();
    assert_eq!(snap_resp.status, 202);
    assert_eq!(
        snap_resp
            .header(&HEADER_PROJECT_PARENT.to_ascii_lowercase()),
        Some("1")
    );
    assert_eq!(
        snap_resp.header(&HEADER_FOCUS_HINT.to_ascii_lowercase()),
        Some("1")
    );
    assert_eq!(
        snap_resp.header(&HEADER_WAIT_START.to_ascii_lowercase()),
        Some("1")
    );

    // Dismiss works without selectionId (backward compat)
    let dismissed = desk_client
        .dismiss_observation(&ObservationDismissRequest {
            selection_id: None,
            client_id: obs_cred.client_id.clone(),
            source_id: dsh_source.to_string(),
            session_id: "dsh-s1".to_string(),
            host: ObservationHost::Dsh,
            sequence: 5,
        })
        .await
        .unwrap();
    assert!(dismissed.dismissed);

    rt.stop().await.unwrap();
}

// ---------------------------------------------------------------------------
// 3. Reminders (Single-Shot, Recurring, Due Delivery via Mock SystemNotifier)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn reminders_crud_recurring_and_due_delivery_with_mock_notifier() {
    let dir = TempDirGuard::new("reminders");
    let clock = Arc::new(FakeClock::new(BASE_WALL_MS, 1_000));
    let notifier = Arc::new(RecordingNotifier::default());
    let rt = spawn_test_runtime(&dir, Arc::clone(&clock), Arc::clone(&notifier), HashMap::new()).await;

    let (bot_cred, bot_client) = pair_client(&rt, "orca-bot", "express,briefing,remind").await;
    let (_desk_cred, desk_client) = pair_client(&rt, "desktop-ui", "desktop,assistant,settings").await;

    // 3.1 Create single-shot reminder + idempotent replay + conflict
    let created: Value = bot_client
        .post_json(
            "/v1/reminders",
            &json!({
                "requestId": "req-rem-1",
                "afterSeconds": 60,
                "message": "喝一口温水"
            }),
            &[200],
        )
        .await
        .unwrap();
    let reminder_id = created["reminderId"].as_str().unwrap().to_string();
    assert_eq!(created["remindAt"].as_i64(), Some(BASE_WALL_MS + 60_000));

    // Exact replay returns identical receipt
    let replay: Value = bot_client
        .post_json(
            "/v1/reminders",
            &json!({
                "requestId": "req-rem-1",
                "afterSeconds": 60,
                "message": "喝一口温水"
            }),
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(replay, created);

    // Same requestId with different payload -> 409
    let conflict = bot_client
        .transport()
        .exchange(
            HttpMethod::Post,
            "/v1/reminders",
            Some(
                serde_json::to_vec(&json!({
                    "requestId": "req-rem-1",
                    "afterSeconds": 120,
                    "message": "不同正文"
                }))
                .unwrap(),
            ),
            0,
        )
        .await
        .unwrap();
    assert_eq!(conflict.status, 409);

    // List pending
    let pending: Value = bot_client.get_json("/v1/reminders/pending", 0).await.unwrap();
    assert_eq!(pending["reminders"].as_array().unwrap().len(), 1);

    // Reschedule to +30s
    let resched: Value = bot_client
        .post_json(
            "/v1/reminders/reschedule",
            &json!({
                "requestId": "req-resched-1",
                "reminderId": reminder_id,
                "version": 1,
                "afterSeconds": 30
            }),
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(resched["version"].as_u64(), Some(2));

    // Create a second reminder and cancel it
    let created2: Value = bot_client
        .post_json(
            "/v1/reminders",
            &json!({
                "requestId": "req-rem-2",
                "afterSeconds": 120,
                "message": "会被取消的提醒"
            }),
            &[200],
        )
        .await
        .unwrap();
    let rem2_id = created2["reminderId"].as_str().unwrap().to_string();
    let cancelled: Value = bot_client
        .post_json(
            "/v1/reminders/cancel",
            &json!({
                "requestId": "req-cancel-2",
                "reminderId": rem2_id,
                "version": 1
            }),
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(cancelled["cancelled"], json!(true));

    // 3.2 Recurring reminder (daily + weekly) CRUD
    let daily: Value = bot_client
        .post_json(
            "/v1/recurring-reminders",
            &json!({
                "requestId": "daily-create-1",
                "localTime": "18:00",
                "message": "下班总结"
            }),
            &[200],
        )
        .await
        .unwrap();
    let daily_id = daily["seriesId"].as_str().unwrap().to_string();

    let weekly: Value = bot_client
        .post_json(
            "/v1/recurring-reminders/weekly",
            &json!({
                "requestId": "weekly-create-1",
                "localTime": "10:00",
                "message": "周会",
                "daysOfWeek": [1, 3, 5]
            }),
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(weekly["daysOfWeek"], json!([1, 3, 5]));

    let targets: Value = bot_client
        .get_json("/v1/recurring-reminders/reschedule/targets", 0)
        .await
        .unwrap();
    assert_eq!(targets["reminders"].as_array().unwrap().len(), 1);
    assert_eq!(targets["reminders"][0]["version"], json!(1));

    let resched_daily: Value = bot_client
        .post_json(
            "/v1/recurring-reminders/reschedule",
            &json!({
                "requestId": "daily-resched-1",
                "seriesId": daily_id,
                "version": 1,
                "localTime": "18:30"
            }),
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(resched_daily["version"], json!(2));

    // Revoking bot preserves its scheduled reminders!
    admin_client(&rt)
        .revoke(&RevokeRequest::by_client_id(&bot_cred.client_id))
        .await
        .unwrap();

    // 3.3 Advance FakeClock past due time -> mock SystemNotifier delivers reminder
    clock.advance_ms(35_000);
    rt.deliver_due_reminders_now().await;

    let delivered = notifier.take_all();
    assert_eq!(delivered.len(), 1);
    assert!(delivered[0].title.contains("小招提醒"));
    assert!(delivered[0].body.contains("喝一口温水"));

    // Snapshot shows reminder accepted with latestDelivery: true
    let snap = desk_client.get_assistant_snapshot().await.unwrap();
    let matched = snap
        .reminders
        .iter()
        .find(|r| r.id == reminder_id)
        .expect("reminder in snapshot");
    assert_eq!(matched.status, maneki_core::ReminderStatus::Accepted);
    assert_eq!(matched.latest_delivery, Some(true));

    assert_eq!(notifier.count(), 0);
    rt.stop().await.unwrap();
}

// ---------------------------------------------------------------------------
// 4. Companion Service (Status, Display Lease, Manual Say, Ack) & Routine/Weather
// ---------------------------------------------------------------------------

#[tokio::test]
async fn stopped_runtime_releases_companion_services_and_database() {
    let dir = TempDirGuard::new("companion-stop");
    let clock = Arc::new(FakeClock::new(BASE_WALL_MS, 1_000));
    let witness = Arc::downgrade(&clock);
    let notifier = Arc::new(RecordingNotifier::default());
    let runtime = spawn_test_runtime(&dir, clock, notifier, HashMap::new()).await;
    runtime.stop().await.unwrap();

    // 未创建桌面客户端。停机后若回调仍互持服务，时钟与 SQLite 句柄都会泄漏。
    assert!(witness.upgrade().is_none(), "停机后服务仍持有注入的时钟");
    std::fs::remove_file(dir.path().join("runtime.db")).expect("释放 SQLite 文件句柄");
}

#[tokio::test]
async fn companion_lease_say_ack_and_routine_weather_flow() {
    let dir = TempDirGuard::new("companion");
    let clock = Arc::new(FakeClock::new(BASE_WALL_MS, 1_000));
    let notifier = Arc::new(RecordingNotifier::default());
    let rt = spawn_test_runtime(&dir, Arc::clone(&clock), notifier, HashMap::new()).await;

    let (_desk_cred, desk_client) = pair_client(&rt, "desktop-ui", "desktop,assistant,settings").await;
    let ws = desk_client.connect_events(None).await.unwrap();

    // 4.1 Companion status advertises protocolVersion=1, characterTemplates=true, starlightTemplates=true
    let status: CompanionStatus = desk_client
        .get_json("/v1/assistant/companion/status", 0)
        .await
        .unwrap();
    assert_eq!(status.protocol_version, 1);
    assert_eq!(status.character_templates, Some(true));
    assert_eq!(status.starlight_templates, Some(true));
    assert_eq!(status.runtime_epoch, ws.runtime_epoch());

    // 4.2 Acquire -> Renew -> Say -> Ack -> Release
    let display_id = Uuid::new_v4().to_string();
    let lease: maneki_core::CompanionLease = desk_client
        .post_json(
            "/v1/assistant/companion/display/acquire",
            &CompanionAcquireRequest {
                protocol_version: 1,
                runtime_epoch: ws.runtime_epoch().to_string(),
                connection_id: ws.connection_id().to_string(),
                display_instance_id: display_id,
                state: CompanionDisplayState {
                    visible: true,
                    busy_reasons: vec![],
                    activity_seq: 1,
                    character: Some(CompanionCharacter::Starlight),
                },
            },
            &[200],
        )
        .await
        .unwrap();

    let renewed: maneki_core::CompanionLease = desk_client
        .post_json(
            "/v1/assistant/companion/display/renew",
            &CompanionRenewRequest {
                protocol_version: 1,
                runtime_epoch: ws.runtime_epoch().to_string(),
                lease_id: lease.lease_id.clone(),
                state_seq: 1,
                state: CompanionDisplayState {
                    visible: true,
                    busy_reasons: vec![],
                    activity_seq: 2,
                    character: Some(CompanionCharacter::Starlight),
                },
            },
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(renewed.state_seq, 1);

    let said: maneki_core::CompanionSayResponse = desk_client
        .post_json(
            "/v1/assistant/companion/say",
            &CompanionSayRequest {
                protocol_version: 1,
                runtime_epoch: ws.runtime_epoch().to_string(),
                lease_id: lease.lease_id.clone(),
                request_id: "say-req-1".to_string(),
                request_seq: 1,
            },
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(said.utterance.character, Some(CompanionCharacter::Starlight));
    assert!(said.utterance.template_id.starts_with("starlight_"));

    let acked: Value = desk_client
        .post_json(
            "/v1/assistant/companion/ack",
            &CompanionAckRequest {
                protocol_version: 1,
                runtime_epoch: ws.runtime_epoch().to_string(),
                lease_id: lease.lease_id.clone(),
                utterance_id: said.utterance.utterance_id.clone(),
                result: CompanionAckResult::Displayed,
            },
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(acked["recorded"], json!(true));

    // Conflicting ack result -> 409
    let conflict_ack = desk_client
        .transport()
        .exchange(
            HttpMethod::Post,
            "/v1/assistant/companion/ack",
            Some(
                serde_json::to_vec(&CompanionAckRequest {
                    protocol_version: 1,
                    runtime_epoch: ws.runtime_epoch().to_string(),
                    lease_id: lease.lease_id.clone(),
                    utterance_id: said.utterance.utterance_id.clone(),
                    result: CompanionAckResult::Discarded,
                })
                .unwrap(),
            ),
            0,
        )
        .await
        .unwrap();
    assert_eq!(conflict_ack.status, 409);

    let released: Value = desk_client
        .post_json(
            "/v1/assistant/companion/display/release",
            &CompanionReleaseRequest {
                protocol_version: 1,
                runtime_epoch: ws.runtime_epoch().to_string(),
                lease_id: lease.lease_id,
            },
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(released["released"], json!(true));

    // 4.3 Routine & Weather (mock fetcher, zero coordinates exposed!)
    let cities: Value = desk_client
        .post_json("/v1/assistant/weather/search", &json!({ "name": "北京" }), &[200])
        .await
        .unwrap();
    assert_eq!(cities.as_array().unwrap().len(), 1);
    assert!(cities[0].get("latitude").is_none());
    assert!(cities[0].get("longitude").is_none());
    let place_id = cities[0]["id"].as_i64().unwrap();

    let put_resp = desk_client
        .transport()
        .exchange(
            HttpMethod::Put,
            "/v1/assistant/routine",
            Some(
                serde_json::to_vec(&json!({
                    "version": 0,
                    "frequency": "normal",
                    "breakMinutes": 45,
                    "placeId": place_id,
                    "morning": true
                }))
                .unwrap(),
            ),
            0,
        )
        .await
        .unwrap();
    assert_eq!(put_resp.status, 200);
    let updated_routine: Value = serde_json::from_slice(&put_resp.body).unwrap();
    assert_eq!(updated_routine["version"], json!(1));
    assert_eq!(updated_routine["place"]["name"], json!("北京"));

    let refreshed: Value = desk_client
        .post_json(
            "/v1/assistant/weather/refresh",
            &json!({ "version": 1 }),
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(refreshed["forecast"]["date"], json!("2026-12-30"));
    assert_eq!(refreshed["forecast"]["high"], json!(5.5));

    rt.stop().await.unwrap();
}

// ---------------------------------------------------------------------------
// 5. Usage Manager (Claude Push + 1024B Cap + Wrong Name, API Config null Clear + LKG)
// ---------------------------------------------------------------------------

#[tokio::test]
async fn usage_claude_push_api_config_null_clear_and_lkg_preservation() {
    let dir = TempDirGuard::new("usage");
    let clock = Arc::new(FakeClock::new(BASE_WALL_MS, 1_000));
    let notifier = Arc::new(RecordingNotifier::default());

    let mock_deepseek = Arc::new(MockUsageProvider::new(
        UsageProviderId::Deepseek,
        vec![
            ProviderFetchResult {
                windows: vec![AgentUsageWindow {
                    duration_minutes: None,
                    used_percent: 40.0,
                    resets_at: None,
                    label: Some("账户余额".to_string()),
                    value_text: Some("¥30.00".to_string()),
                    detail: None,
                }],
                plan: None,
                source_tag: Some("api.deepseek.com".to_string()),
                reason: None,
            },
            ProviderFetchResult {
                windows: vec![],
                plan: None,
                source_tag: None,
                reason: Some(AgentUsageReason::RateLimited),
            },
        ],
    ));
    let mut overrides: HashMap<UsageProviderId, Arc<dyn UsageProvider>> = HashMap::new();
    overrides.insert(UsageProviderId::Deepseek, mock_deepseek.clone());

    let rt = spawn_test_runtime(&dir, Arc::clone(&clock), notifier, overrides).await;
    let (_desk_cred, desk_client) = pair_client(&rt, "desktop-ui", "desktop,assistant").await;
    let (claude_cred, claude_client) = pair_client(&rt, CLAUDE_CODE_USAGE_CLIENT, "observe").await;
    let (_other_cred, other_obs) = pair_client(&rt, "wrong-client", "observe").await;

    // 5.1 Provider list returns all 4 API providers unconfigured, zero network calls
    let providers: UsageProvidersResponse = desk_client
        .get_json("/v1/usage/providers", 0)
        .await
        .unwrap();
    assert_eq!(providers.providers.len(), 4);
    assert!(providers.providers.iter().all(|p| !p.configured));
    assert_eq!(mock_deepseek.call_count(), 0);

    // 5.2 Claude Code push: wrong client name -> 403; >1024B -> 413; valid -> 202 + GET ready
    let wrong_name = other_obs
        .transport()
        .exchange(
            HttpMethod::Post,
            "/v1/usage/claude-code/report",
            Some(
                serde_json::to_vec(&json!({
                    "windows": [{ "durationMinutes": 300, "usedPercent": 15.0, "resetsAt": null }]
                }))
                .unwrap(),
            ),
            0,
        )
        .await
        .unwrap();
    assert_eq!(wrong_name.status, 403);

    let oversized = claude_client
        .transport()
        .exchange(
            HttpMethod::Post,
            "/v1/usage/claude-code/report",
            Some(vec![b' '; 1025]),
            0,
        )
        .await
        .unwrap();
    assert_eq!(oversized.status, 413);

    let pushed = claude_client
        .transport()
        .exchange(
            HttpMethod::Post,
            "/v1/usage/claude-code/report",
            Some(
                serde_json::to_vec(&json!({
                    "windows": [
                        { "durationMinutes": 300, "usedPercent": 22.5, "resetsAt": BASE_WALL_MS + 3_600_000 }
                    ]
                }))
                .unwrap(),
            ),
            0,
        )
        .await
        .unwrap();
    assert_eq!(pushed.status, 202);

    let claude_view: UsageResponseView = desk_client
        .get_json("/v1/usage/claude-code", 0)
        .await
        .unwrap();
    assert_eq!(claude_view.view.status, AgentUsageStatus::Ready);
    assert_eq!(claude_view.freshness, FreshnessState::Fresh);
    assert_eq!(claude_view.view.snapshot.as_ref().unwrap().windows.len(), 1);

    // Revoking claude-code-usage clears its cached snapshot
    admin_client(&rt)
        .revoke(&RevokeRequest::by_client_id(&claude_cred.client_id))
        .await
        .unwrap();
    let cleared_claude: UsageResponseView = desk_client
        .get_json("/v1/usage/claude-code", 0)
        .await
        .unwrap();
    assert_eq!(cleared_claude.view.status, AgentUsageStatus::Idle);
    assert!(cleared_claude.view.snapshot.is_none());

    // 5.3 API config PUT (set key + targetBalance), PUT null clearing targetBalance while preserving key
    let put1 = desk_client
        .transport()
        .exchange(
            HttpMethod::Put,
            "/v1/usage/deepseek/config",
            Some(
                serde_json::to_vec(&UsageConfigUpdateRequest {
                    api_key: Some("sk-deepseek-secret-key-1234567890".to_string()),
                    region: None,
                    target_balance: Some(Some(50.0)),
                })
                .unwrap(),
            ),
            0,
        )
        .await
        .unwrap();
    assert_eq!(put1.status, 200);
    let body1_str = String::from_utf8_lossy(&put1.body);
    assert!(!body1_str.contains("sk-deepseek"), "API key must never echo back");
    let cfg1: UsageConfigResponse = serde_json::from_slice(&put1.body).unwrap();
    assert!(cfg1.config.configured);
    assert_eq!(cfg1.config.target_balance, Some(50.0));

    // Clear targetBalance with explicit JSON null while keeping API key
    let put2 = desk_client
        .transport()
        .exchange(
            HttpMethod::Put,
            "/v1/usage/deepseek/config",
            Some(br#"{"targetBalance":null}"#.to_vec()),
            0,
        )
        .await
        .unwrap();
    assert_eq!(put2.status, 200);
    let cfg2: UsageConfigResponse = serde_json::from_slice(&put2.body).unwrap();
    assert!(cfg2.config.configured);
    assert_eq!(cfg2.config.target_balance, None);

    // 5.4 Refresh -> Ready/Fresh; advance past 30s cooldown & fail -> LKG snapshot PRESERVED!
    let first_read: UsageResponseView = desk_client
        .post_json("/v1/usage/deepseek/refresh", &json!({}), &[200])
        .await
        .unwrap();
    assert_eq!(first_read.view.status, AgentUsageStatus::Ready);
    assert_eq!(first_read.freshness, FreshnessState::Fresh);
    assert_eq!(first_read.view.balance_target_configured, Some(false));
    let lkg_snap = first_read.view.snapshot.clone().unwrap();

    // Within 30s cooldown -> returns cached without invoking provider again
    let _cooldown_read: UsageResponseView = desk_client
        .post_json("/v1/usage/deepseek/refresh", &json!({}), &[200])
        .await
        .unwrap();
    assert_eq!(mock_deepseek.call_count(), 1);

    // After 31s -> provider fails with RateLimited, LKG snapshot MUST be preserved!
    clock.advance_ms(31_000);
    let failed_read: UsageResponseView = desk_client
        .post_json("/v1/usage/deepseek/refresh", &json!({}), &[200])
        .await
        .unwrap();
    assert_eq!(failed_read.view.status, AgentUsageStatus::Unavailable);
    assert_eq!(failed_read.view.reason, Some(AgentUsageReason::RateLimited));
    assert_eq!(failed_read.freshness, FreshnessState::RateLimited);
    assert_eq!(failed_read.view.snapshot, Some(lkg_snap));

    // DELETE config clears secret & LKG snapshot
    let del = desk_client
        .transport()
        .exchange(HttpMethod::Delete, "/v1/usage/deepseek/config", None, 0)
        .await
        .unwrap();
    assert_eq!(del.status, 200);
    let after_del: UsageResponseView = desk_client
        .get_json("/v1/usage/deepseek", 0)
        .await
        .unwrap();
    assert_eq!(after_del.view.status, AgentUsageStatus::Idle);
    assert_eq!(after_del.view.reason, Some(AgentUsageReason::NotConfigured));
    assert!(after_del.view.snapshot.is_none());

    // Region config test for Kimi Code
    let put_kimi = desk_client
        .transport()
        .exchange(
            HttpMethod::Put,
            "/v1/usage/kimi-code/config",
            Some(
                serde_json::to_vec(&UsageConfigUpdateRequest {
                    api_key: Some("sk-kimi-secret-key-9876543210".to_string()),
                    region: Some(UsageRegion::Cn),
                    target_balance: None,
                })
                .unwrap(),
            ),
            0,
        )
        .await
        .unwrap();
    assert_eq!(put_kimi.status, 200);

    rt.stop().await.unwrap();
}

// ---------------------------------------------------------------------------
// 6. Audit, Diagnostics (Zero Secrets/Tokens/Paths), Expressions & WS Revocation Termination
// ---------------------------------------------------------------------------

#[tokio::test]
async fn audit_diagnostics_zero_secrets_expressions_and_ws_revocation() {
    let dir = TempDirGuard::new("audit_ws");
    let clock = Arc::new(FakeClock::new(BASE_WALL_MS, 5_000));
    let notifier = Arc::new(RecordingNotifier::default());

    // Pre-seed a zero-body hook drop marker for codex
    HookDiagnosticsStore::new(dir.path())
        .record_drop(ObservationHost::Codex, HookDropReason::InputTooLarge)
        .unwrap();

    let rt = spawn_test_runtime(&dir, Arc::clone(&clock), notifier, HashMap::new()).await;

    let (desk_cred, desk_client) = pair_client(&rt, "desktop-ui", "desktop,assistant,express").await;
    let (bot_cred, bot_client) = pair_client(&rt, "express-bot", "express,observe").await;

    // Connect two WS clients: desktop + express-bot
    let mut desk_ws = desk_client.connect_events(None).await.unwrap();
    let mut bot_ws = bot_client.connect_events(None).await.unwrap();

    // Test expressions state / say / play
    let src_uuid = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
    let st = bot_client
        .set_state(&ExpressionStateRequest {
            source_id: src_uuid.to_string(),
            state: PetState::Working,
        })
        .await
        .unwrap();
    assert_eq!(st, PetState::Working);

    let say = bot_client
        .say(&ExpressionSayRequest {
            text: "你好小招".to_string(),
            ttl_ms: Some(4_000),
        })
        .await
        .unwrap();
    assert!(say.accepted);

    let play = bot_client
        .play(&ExpressionPlayRequest {
            action: "wave".to_string(),
        })
        .await
        .unwrap();
    assert!(play.accepted);

    // Desktop WS receives expression events
    let mut saw_say = false;
    for _ in 0..8 {
        let ev = tokio::time::timeout(Duration::from_secs(2), desk_ws.next_event())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if let TypedWsEvent::ExpressionSay(p) = ev.parse_typed().unwrap() {
            assert_eq!(p.text, "你好小招");
            saw_say = true;
            break;
        }
    }
    assert!(saw_say);

    // Advance uptime and fetch Audit + Diagnostics
    clock.advance_ms(12_000);
    let diag: DiagnosticsResponse = desk_client.get_diagnostics().await.unwrap();
    assert_eq!(diag.schema_version, 1);
    assert_eq!(diag.protocol_version, 2);
    assert_eq!(diag.bound_port, rt.port);
    assert_eq!(diag.uptime_seconds, 12);
    assert!(diag.sqlite.healthy);
    assert_eq!(diag.sqlite.schema_version, 6);
    assert_eq!(diag.ws_clients, 2);
    assert_eq!(diag.paired_clients.active_count, 2);
    assert_eq!(
        diag.hook_drops
            .get("codex")
            .and_then(|o| o.as_ref())
            .map(|r| r.reason),
        Some(maneki_protocol::HookDropReason::InputTooLarge)
    );

    let audit = desk_client
        .get_audit(&AuditListQuery {
            limit: Some(50),
            kind: Some(AuditFilterKind::All),
        })
        .await
        .unwrap();
    assert!(!audit.entries.is_empty());

    // Strict zero-leak check across serialized diagnostics + audit
    let diag_json = serde_json::to_string(&diag).unwrap();
    let audit_json = serde_json::to_string(&audit).unwrap();
    let config_dir_str = dir.path().to_string_lossy().into_owned();
    for secret in [
        rt.root_token.as_str(),
        desk_cred.token.as_str(),
        bot_cred.token.as_str(),
        config_dir_str.as_str(),
        "你好小招",
    ] {
        assert!(!diag_json.contains(secret), "diagnostics leaked secret");
        assert!(!audit_json.contains(secret), "audit leaked secret");
    }

    // Revoke express-bot -> WS connection is terminated immediately & expression state reverts to idle!
    admin_client(&rt)
        .revoke(&RevokeRequest::by_client_id(&bot_cred.client_id))
        .await
        .unwrap();

    // bot_ws must close cleanly within 2 seconds
    let closed = tokio::time::timeout(Duration::from_secs(2), async {
        while let Ok(Some(_)) = bot_ws.next_event().await {}
    })
    .await;
    assert!(closed.is_ok(), "revoked client WS must be terminated");

    // Expression state reverted from working -> idle after revocation
    assert_eq!(desk_client.get_state().await.unwrap(), PetState::Idle);

    // Verify authenticated /v1/shutdown signals shutdown receiver
    let mut shutdown_rx = rt.shutdown_receiver();
    let shutdown_res = admin_client(&rt).shutdown().await.unwrap();
    assert!(shutdown_res.stopping);
    tokio::time::timeout(Duration::from_secs(2), shutdown_rx.wait_for(|&v| v))
        .await
        .expect("shutdown signal fired")
        .unwrap();

    // Cleanly drop WS & stop runtime
    drop(desk_ws);
    let _ = WsEventClient::connect_with_ticket; // confirm WS client export tested
    rt.stop().await.unwrap();
}

// ---------------------------------------------------------------------------
// 7. §10.2 Legacy Alpha.10 `maneki-cli-bundle.mjs` Compat Shim Detection
// ---------------------------------------------------------------------------

#[test]
fn detects_alpha10_legacy_bundle_invocations() {
    use std::ffi::OsString;

    let args: Vec<OsString> = [
        r"C:\Users\alice\AppData\Local\Maneki\maneki-runtime.exe",
        r"C:\Users\alice\AppData\Local\Maneki\resources\maneki-cli-bundle.mjs",
        "hook",
        "codex",
        "--token-file",
        r"C:\Users\alice\clients\codex-watchdog.json",
    ]
    .into_iter()
    .map(OsString::from)
    .collect();

    let inv = detect_legacy_bundle_invocation(&args).expect("detected legacy bundle");
    assert_eq!(inv.subcommand, "hook");
    assert_eq!(inv.forwarded_args.len(), 4);

    // Normal runtime startup flags must NOT match legacy bundle dispatch
    let normal: Vec<OsString> = ["maneki-runtime.exe", "--config-dir", r"C:\data"]
        .into_iter()
        .map(OsString::from)
        .collect();
    assert!(detect_legacy_bundle_invocation(&normal).is_none());
}

// ---------------------------------------------------------------------------
// 8. Edge Cases: dsh 15s Lease Expiry & Clock-Rollback Guard, UUID Cross-Source Merge,
//    3s testPing Expiry, Quick Commands & Clear, Admin Recurring & Expression Rate Limit
// ---------------------------------------------------------------------------

#[tokio::test]
async fn edge_cases_clock_rollback_uuid_merge_assistant_chat_and_say_rate_limit() {
    let dir = TempDirGuard::new("edge");
    let clock = Arc::new(FakeClock::new(BASE_WALL_MS, 10_000));
    let notifier = Arc::new(RecordingNotifier::default());
    let rt = spawn_test_runtime(&dir, Arc::clone(&clock), notifier, HashMap::new()).await;

    let (_obs_cred, obs_client) = pair_client(&rt, "edge-watchdog", "observe").await;
    let (_desk_cred, desk_client) =
        pair_client(&rt, "edge-desktop", "desktop,assistant,settings,express").await;

    // 8.1 UUID cross-source merge for Codex (two sources, same profileId + UUID -> 1 logical waiting session)
    let shared_uuid = "33333333-4444-4555-8666-777777777777";
    let _ = obs_client
        .report_observation_event(&SessionObservationEventInput {
            event_kind: None,
            host: ObservationHost::Codex,
            source_id: Some("source-a".to_string()),
            profile_id: Some("codex".to_string()),
            session_id: shared_uuid.to_string(),
            project_name: "merged-repo".to_string(),
            project_parent: None,
            phase: ObservationPhase::Working,
            summary: None,
            observed_at: Some(BASE_WALL_MS),
            focus_hint: None,
            test_ping: None,
        })
        .await
        .unwrap();
    let _ = obs_client
        .report_observation_event(&SessionObservationEventInput {
            event_kind: None,
            host: ObservationHost::Codex,
            source_id: Some("source-b".to_string()),
            profile_id: Some("codex".to_string()),
            session_id: shared_uuid.to_string(),
            project_name: "merged-repo".to_string(),
            project_parent: None,
            phase: ObservationPhase::WaitingInput,
            summary: Some("等待合并验证".to_string()),
            observed_at: Some(BASE_WALL_MS + 1_000),
            focus_hint: None,
            test_ping: None,
        })
        .await
        .unwrap();
    let briefing = desk_client.get_briefing().await.unwrap();
    assert_eq!(briefing.waiting.len(), 1);
    assert_eq!(briefing.active_count, 0);

    // 8.2 testPing ephemeral entry auto-clears after 3 seconds
    let _ = obs_client
        .report_observation_event(&SessionObservationEventInput {
            event_kind: None,
            host: ObservationHost::Codex,
            source_id: None,
            profile_id: None,
            session_id: "maneki-ping-99999999-aaaa-4bbb-8ccc-dddddddddddd".to_string(),
            project_name: "ping".to_string(),
            project_parent: None,
            phase: ObservationPhase::WaitingInput,
            summary: None,
            observed_at: Some(BASE_WALL_MS + 1_000),
            focus_hint: None,
            test_ping: Some(true),
        })
        .await
        .unwrap();
    assert_eq!(rt.active_test_ping_count(), 1);
    clock.advance_ms(3_100);
    assert_eq!(rt.active_test_ping_count(), 0);

    // 8.3 dsh clock-rollback guard + 15s snapshot lease expiry clears focusHint/focusPidAt
    let dsh_src = "44444444-5555-4666-8777-888888888888";
    let t_before_rollback = clock.wall_utc_ms();
    let row = SessionSnapshotRowInput {
        session_id: "dsh-clock-s1".to_string(),
        project_name: "rollback-proj".to_string(),
        project_parent: None,
        phase: ObservationPhase::Working,
        sequence: 10,
        wait_start_sequence: None,
        observed_at: t_before_rollback,
        summary: None,
        focus_hint: Some(SessionFocusHint {
            pid: Some(8888),
            app: Some(FocusHintApp::Dsh),
        }),
    };
    let (rec1, _) = obs_client
        .report_observation_sessions(&SessionSnapshotInput {
            host: Some(ObservationHost::Dsh),
            source_id: dsh_src.to_string(),
            report_sequence: 1,
            profile_id: "default".to_string(),
            connected: true,
            truncated: false,
            sessions: vec![row.clone()],
        })
        .await
        .unwrap();
    assert!(rec1.accepted);

    // Roll wall clock back by 2 minutes (>60s skew): unchanged dsh heartbeat must STILL be accepted!
    clock.set_wall_utc_ms(t_before_rollback - 120_000);
    let (rec2, _) = obs_client
        .report_observation_sessions(&SessionSnapshotInput {
            host: Some(ObservationHost::Dsh),
            source_id: dsh_src.to_string(),
            report_sequence: 2,
            profile_id: "default".to_string(),
            connected: true,
            truncated: false,
            sessions: vec![row.clone()],
        })
        .await
        .unwrap();
    assert!(rec2.accepted);

    // A modified row with future observedAt (> now + 60s) must be rejected with 400
    let mut bad_row = row.clone();
    bad_row.sequence = 11;
    let bad_resp = obs_client
        .transport()
        .exchange(
            HttpMethod::Post,
            "/v1/observations/sessions",
            Some(
                serde_json::to_vec(&SessionSnapshotInput {
                    host: Some(ObservationHost::Dsh),
                    source_id: dsh_src.to_string(),
                    report_sequence: 3,
                    profile_id: "default".to_string(),
                    connected: true,
                    truncated: false,
                    sessions: vec![bad_row],
                })
                .unwrap(),
            ),
            0,
        )
        .await
        .unwrap();
    assert_eq!(bad_resp.status, 400);

    // Advance 16s past heartbeat -> dsh source flips offline & clears focusHint/focusPidAt!
    clock.advance_ms(16_000);
    rt.tick_leases_now();
    let sessions_after = desk_client.get_assistant_sessions().await.unwrap();
    let dsh_view = sessions_after
        .observations
        .unwrap()
        .into_iter()
        .find(|s| s.source_id == dsh_src)
        .expect("dsh source retained offline");
    assert!(!dsh_view.connected);
    assert!(dsh_view.sessions[0].focus_hint.is_none());
    assert!(dsh_view.sessions[0].focus_pid_at.is_none());

    // 8.4 Assistant deterministic quick-command chat, mutations & two-step clear
    let chat_res: Value = desk_client
        .post_json(
            "/v1/assistant/chat",
            &json!({
                "requestId": "chat-1",
                "text": "待办：完成集成测试"
            }),
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(chat_res["status"], json!("completed"));
    assert!(chat_res["reply"]["text"]
        .as_str()
        .unwrap()
        .contains("完成集成测试"));

    let chat_status: Value = desk_client
        .get_json("/v1/assistant/chat/chat-1", 0)
        .await
        .unwrap();
    assert_eq!(chat_status["status"], json!("completed"));

    let preview: Value = desk_client
        .post_json("/v1/assistant/clear/preview", &json!({ "scope": "todos" }), &[200])
        .await
        .unwrap();
    assert_eq!(preview["count"], json!(1));
    let cleared: Value = desk_client
        .post_json(
            "/v1/assistant/clear",
            &json!({ "confirmationId": preview["confirmationId"] }),
            &[200],
        )
        .await
        .unwrap();
    assert_eq!(cleared["cleared"], json!("todos"));

    // 8.5 Expression say rate limit (20/min -> 21st returns 429) & DND suppression
    for i in 0..20 {
        let r = desk_client
            .say(&ExpressionSayRequest {
                text: format!("测试气泡 {i}"),
                ttl_ms: Some(3_000),
            })
            .await
            .unwrap();
        assert!(r.accepted);
    }
    let twenty_first = desk_client
        .say(&ExpressionSayRequest {
            text: "超出限额".to_string(),
            ttl_ms: Some(3_000),
        })
        .await;
    assert!(format!("{}", twenty_first.unwrap_err()).contains("429"));

    clock.advance_ms(61_000);
    desk_client.set_dnd(true).await.unwrap();
    let dnd_say = desk_client
        .say(&ExpressionSayRequest {
            text: "勿扰拦截".to_string(),
            ttl_ms: Some(3_000),
        })
        .await
        .unwrap();
    assert!(!dnd_say.accepted);
    assert_eq!(dnd_say.suppressed.as_deref(), Some("dnd"));

    // 8.6 Admin recurring reminder list & cancel
    let (_rem_bot_cred, rem_bot) = pair_client(&rt, "rem-admin-bot", "remind").await;
    let daily: Value = rem_bot
        .post_json(
            "/v1/recurring-reminders",
            &json!({
                "requestId": "adm-daily-1",
                "localTime": "09:00",
                "message": "晨检"
            }),
            &[200],
        )
        .await
        .unwrap();
    let series_id = daily["seriesId"].as_str().unwrap().to_string();

    let admin_transport = AsyncAdminTransport::new(
        rt.root_token.clone(),
        &rt.base_url(),
        Some(rt.instance_id.clone()),
        LoopbackTransportConfig::default(),
    )
    .unwrap();
    let (_, list_resp) = admin_transport
        .exchange_with_bearer(
            HttpMethod::Post,
            "/v1/admin/recurring-reminders",
            Some(serde_json::to_vec(&json!({ "name": "rem-admin-bot" })).unwrap()),
            None,
            0,
        )
        .await
        .unwrap();
    assert_eq!(list_resp.status, 200);
    let list_val: Value = serde_json::from_slice(&list_resp.body).unwrap();
    assert_eq!(list_val["reminders"].as_array().unwrap().len(), 1);

    let (_, cancel_resp) = admin_transport
        .exchange_with_bearer(
            HttpMethod::Post,
            "/v1/admin/recurring-reminders/cancel",
            Some(
                serde_json::to_vec(&json!({
                    "name": "rem-admin-bot",
                    "requestId": "adm-cancel-1",
                    "seriesId": series_id
                }))
                .unwrap(),
            ),
            None,
            0,
        )
        .await
        .unwrap();
    assert_eq!(cancel_resp.status, 200);

    rt.stop().await.unwrap();
}
