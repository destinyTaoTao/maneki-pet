//! 轻量级单线程 `tokio` 回环客户端桥（HTTP + 断线重连 WS + 进程内直调 `maneki-cli`）。
//!
//! 关键架构特征：
//! - 单个专用 `current_thread` Tokio 工作线程拥有 `AsyncManekiClient`、`AsyncAdminClient`
//!   与指数退避重连的 `WsEventClient`（每次重连重新申请一次性 `/v1/ws-ticket`）；
//! - 宿主检测、Hook 配置、测试招手与 Bot MCP 配置全部**进程内直接调用 `maneki-cli` / `maneki-platform-win`**，
//!   绝不拉起 `node.exe` 或外部子进程 CLI；
//! - 向 Win32 UI 线程经 `std::sync::mpsc` 投递 [`BackendEvent`] 并立即 `PostMessageW(WM_APP_BACKEND)` 唤醒。

use std::path::PathBuf;
use std::sync::mpsc as std_mpsc;
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use maneki_cli::setup::{inspect_host, HostDoctorInspection};
use maneki_core::routine::{RoutineFrequency, RoutineView};
use maneki_core::{
    CompanionAcquireRequest, CompanionCharacter, CompanionDisplayState, CompanionLease,
    CompanionSayRequest, CompanionSayResponse, HostRegistry, ObservationHost, UsageProviderId,
    UsageRegion, USAGE_PROVIDERS,
};
use maneki_platform_win::{
    detect_watchdog_hosts, focus_host_window, open_codex_thread, FocusMethod, FocusOutcome,
    HostDetectionMap, HostFocusRequest,
};
use maneki_protocol::{
    format_loopback_base_url, AssistantSessionsViewResponse, AssistantSnapshotResponse,
    AsyncAdminClient, AsyncAdminTransport, AsyncLoopbackTransport, AsyncManekiClient,
    AuditFilterKind as ProtoAuditFilter, AuditListQuery, ClientInfo, ClientListResponse,
    DiagnosticsResponse, HttpMethod, LoopbackTransportConfig, ObservationAckRequest,
    ObservationDismissRequest, PairedClientCredential, RevokeRequest, RootTokenFile, TypedWsEvent,
    UsageConfigUpdateRequest, UsageProvidersResponse, DEFAULT_MAX_RESPONSE_BYTES,
};
use maneki_render::widgets::AuditFilterKind;
use serde_json::{json, Value};
use tokio::sync::mpsc as tokio_mpsc;

use crate::cli::DesktopPaths;
use crate::runtime_launcher::shutdown_runtime_gracefully;
use crate::state::CachedUsageReading;

/// UI 线程发往后台桥的指令。
#[derive(Debug, Clone)]
pub enum UiCommand {
    FetchFullSnapshot,
    FetchSessionsSnapshot,
    AckObservation {
        selection_id: String,
        client_id: String,
        source_id: String,
        host: ObservationHost,
        session_id: String,
        sequence: u64,
    },
    DismissObservation {
        selection_id: Option<String>,
        client_id: String,
        source_id: String,
        host: ObservationHost,
        session_id: String,
        sequence: u64,
    },
    RetryReminder {
        reminder_id: String,
        version: u64,
    },
    SetDnd(bool),
    RequestCompanionSay {
        character: CompanionCharacter,
    },
    SnoozeCompanion2h,
    FetchRoutine,
    UpdateRoutine {
        version: u64,
        frequency: Option<RoutineFrequency>,
        hourly: Option<bool>,
        break_minutes: Option<u16>,
    },
    FetchUsageOverview {
        force_refresh: bool,
    },
    PollClaudeUsageCache,
    SaveAndTestUsageApiKey {
        provider: UsageProviderId,
        api_key: String,
        region: Option<UsageRegion>,
        target_balance: Option<Option<f64>>,
    },
    CopyClaudeStatuslineCommand,
    RefreshConnections,
    InstallWatchdogHost {
        host_id: String,
    },
    UninstallWatchdogHost {
        host_id: String,
    },
    RunTestPing {
        host_id: String,
        from_welcome: bool,
    },
    GenerateBotMcpConfig {
        name: String,
        preset: String,
    },
    RefreshDiagnostics {
        filter: AuditFilterKind,
    },
    RevokeClient {
        client_id: String,
    },
    ExecuteHostFocus {
        selection_id: String,
        session_id: String,
        request: HostFocusRequest,
    },
    ShutdownRuntimeAndQuit,
    StopBridge,
}

/// 后台桥回传给 UI 线程的事件。
#[derive(Debug, Clone)]
pub enum BackendEvent {
    ConnectionState {
        runtime_connected: bool,
        ws_connected: bool,
    },
    FullSnapshot(AssistantSnapshotResponse),
    SessionsSnapshot(AssistantSessionsViewResponse),
    WsEvent(TypedWsEvent),
    RoutineLoaded(RoutineView),
    UsageConfigsLoaded(Vec<maneki_core::UsageProviderConfigSummary>),
    UsageReadingLoaded {
        provider: UsageProviderId,
        reading: CachedUsageReading,
    },
    UsageApiKeyTestResult {
        provider: UsageProviderId,
        result: Result<CachedUsageReading, (u16, String)>,
    },
    ClaudeStatuslineCommand(Result<String, String>),
    ConnectionsRefreshed {
        detection: HostDetectionMap,
        inspections: Vec<(String, HostDoctorInspection)>,
    },
    HostSetupFinished {
        host_id: String,
        ok: bool,
        message: Option<String>,
    },
    TestPingResult {
        host_id: String,
        from_welcome: bool,
        result: Result<u64, String>,
    },
    BotMcpGenerated(Result<String, String>),
    DiagnosticsLoaded {
        diagnostics: DiagnosticsResponse,
        clients: Vec<ClientInfo>,
        audit_entries: Vec<maneki_core::AuditEvent>,
    },
    FocusOutcome {
        selection_id: String,
        outcome: FocusOutcome,
    },
    CompanionSayReply(String),
    RuntimeShutdownComplete(bool),
}

/// 桌面与本机 Runtime 的常驻异步通信桥句柄（`Drop` 时优雅退出工作线程）。
pub struct RuntimeBridge {
    cmd_tx: tokio_mpsc::UnboundedSender<UiCommand>,
    evt_rx: std_mpsc::Receiver<BackendEvent>,
    worker: Option<JoinHandle<()>>,
}

impl RuntimeBridge {
    /// 启动单线程 `tokio` 异步桥并开始连接 `/v1/events` WebSocket 流。
    pub fn start(
        paths: DesktopPaths,
        credential: PairedClientCredential,
        current_exe: PathBuf,
        wake_hwnd: Option<isize>,
        wake_msg: u32,
    ) -> Self {
        let (cmd_tx, cmd_rx) = tokio_mpsc::unbounded_channel();
        let (evt_tx, evt_rx) = std_mpsc::channel();

        let worker = thread::Builder::new()
            .name("maneki-desktop-bridge".to_string())
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build();
                let Ok(rt) = rt else {
                    return;
                };
                rt.block_on(run_bridge_loop(
                    paths,
                    credential,
                    current_exe,
                    cmd_rx,
                    evt_tx,
                    wake_hwnd,
                    wake_msg,
                ));
            })
            .ok();

        Self {
            cmd_tx,
            evt_rx,
            worker,
        }
    }

    pub fn send(&self, cmd: UiCommand) {
        let _ = self.cmd_tx.send(cmd);
    }

    pub fn try_recv(&self) -> Option<BackendEvent> {
        self.evt_rx.try_recv().ok()
    }

    pub fn stop(&mut self) {
        let _ = self.cmd_tx.send(UiCommand::StopBridge);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RuntimeBridge {
    fn drop(&mut self) {
        self.stop();
    }
}

fn emit_event(
    tx: &std_mpsc::Sender<BackendEvent>,
    wake_hwnd: Option<isize>,
    wake_msg: u32,
    event: BackendEvent,
) {
    let _ = tx.send(event);
    #[cfg(windows)]
    if let Some(raw) = wake_hwnd {
        if raw != 0 && wake_msg != 0 {
            unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                    Some(windows::Win32::Foundation::HWND(
                        raw as *mut std::ffi::c_void,
                    )),
                    wake_msg,
                    windows::Win32::Foundation::WPARAM(0),
                    windows::Win32::Foundation::LPARAM(0),
                );
            }
        }
    }
    #[cfg(not(windows))]
    let _ = (wake_hwnd, wake_msg);
}

#[derive(Debug, Default)]
struct CompanionLeaseState {
    display_instance_id: String,
    connection_id: Option<String>,
    runtime_epoch: Option<String>,
    lease_id: Option<String>,
    request_seq: u64,
    activity_seq: u64,
}

async fn run_bridge_loop(
    paths: DesktopPaths,
    credential: PairedClientCredential,
    current_exe: PathBuf,
    mut cmd_rx: tokio_mpsc::UnboundedReceiver<UiCommand>,
    evt_tx: std_mpsc::Sender<BackendEvent>,
    wake_hwnd: Option<isize>,
    wake_msg: u32,
) {
    let base_url = match format_loopback_base_url(paths.port) {
        Ok(u) => u,
        Err(_) => return,
    };
    let transport = match AsyncLoopbackTransport::new(
        credential,
        Some(&base_url),
        LoopbackTransportConfig {
            timeout: Duration::from_secs(15),
            max_response_bytes: 512 * 1024,
        },
    ) {
        Ok(t) => t,
        Err(_) => return,
    };
    let client = AsyncManekiClient::new(transport);

    let admin_client = RootTokenFile::read(&paths.root_token_file())
        .ok()
        .and_then(|root| {
            AsyncAdminTransport::new(root, &base_url, None, LoopbackTransportConfig::default()).ok()
        })
        .map(AsyncAdminClient::new);

    let companion_state = Arc::new(tokio::sync::Mutex::new(CompanionLeaseState {
        display_instance_id: format!("desktop-{}", uuid::Uuid::new_v4().hyphenated()),
        ..Default::default()
    }));

    let (ws_stop_tx, mut ws_stop_rx) = tokio::sync::watch::channel(false);

    // 后台 WS 重连循环任务（在同一 current_thread 运行时并发协作，不额外开线程）
    let ws_client = client.clone();
    let ws_tx = evt_tx.clone();
    let ws_companion = companion_state.clone();
    let ws_task = tokio::spawn(async move {
        let mut backoff_ms: u64 = 500;
        loop {
            if *ws_stop_rx.borrow() {
                break;
            }
            match ws_client.connect_events(None).await {
                Ok(mut ws) => {
                    backoff_ms = 500;
                    {
                        let mut guard = ws_companion.lock().await;
                        guard.connection_id = Some(ws.connection_id().to_string());
                        guard.runtime_epoch = Some(ws.runtime_epoch().to_string());
                        guard.lease_id = None;
                    }
                    emit_event(
                        &ws_tx,
                        wake_hwnd,
                        wake_msg,
                        BackendEvent::ConnectionState {
                            runtime_connected: true,
                            ws_connected: true,
                        },
                    );
                    // 刚连上立即刷新一次常规配置
                    if let Ok(routine) = ws_client
                        .get_json::<RoutineView>("/v1/assistant/routine", DEFAULT_MAX_RESPONSE_BYTES)
                        .await
                    {
                        emit_event(
                            &ws_tx,
                            wake_hwnd,
                            wake_msg,
                            BackendEvent::RoutineLoaded(routine),
                        );
                    }
                    loop {
                        tokio::select! {
                            _ = ws_stop_rx.changed() => {
                                if *ws_stop_rx.borrow() {
                                    let _ = ws.close().await;
                                    return;
                                }
                            }
                            frame = ws.next_event() => {
                                match frame {
                                    Ok(Some(raw_evt)) => {
                                        if let Ok(typed) = raw_evt.parse_typed() {
                                            emit_event(&ws_tx, wake_hwnd, wake_msg, BackendEvent::WsEvent(typed));
                                        }
                                    }
                                    Ok(None) | Err(_) => break,
                                }
                            }
                        }
                    }
                    {
                        let mut guard = ws_companion.lock().await;
                        guard.connection_id = None;
                        guard.lease_id = None;
                    }
                    emit_event(
                        &ws_tx,
                        wake_hwnd,
                        wake_msg,
                        BackendEvent::ConnectionState {
                            runtime_connected: false,
                            ws_connected: false,
                        },
                    );
                }
                Err(_) => {
                    emit_event(
                        &ws_tx,
                        wake_hwnd,
                        wake_msg,
                        BackendEvent::ConnectionState {
                            runtime_connected: false,
                            ws_connected: false,
                        },
                    );
                }
            }
            let sleep_dur = Duration::from_millis(backoff_ms);
            backoff_ms = (backoff_ms * 2).min(8_000);
            tokio::select! {
                _ = ws_stop_rx.changed() => {
                    if *ws_stop_rx.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(sleep_dur) => {}
            }
        }
    });

    while let Some(cmd) = cmd_rx.recv().await {
        match cmd {
            UiCommand::StopBridge => break,
            UiCommand::ShutdownRuntimeAndQuit => {
                let _ = ws_stop_tx.send(true);
                let ok = if let Some(ref admin) = admin_client {
                    admin.shutdown().await.is_ok()
                } else {
                    shutdown_runtime_gracefully(&paths, Duration::from_secs(5)).unwrap_or(false)
                };
                emit_event(
                    &evt_tx,
                    wake_hwnd,
                    wake_msg,
                    BackendEvent::RuntimeShutdownComplete(ok),
                );
                break;
            }
            other => {
                let c = client.clone();
                let p = paths.clone();
                let exe = current_exe.clone();
                let tx = evt_tx.clone();
                let cs = companion_state.clone();
                tokio::spawn(async move {
                    handle_single_command(other, c, p, exe, cs, tx, wake_hwnd, wake_msg).await;
                });
            }
        }
    }

    let _ = ws_stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_task).await;
}

#[allow(clippy::too_many_arguments)]
async fn handle_single_command(
    cmd: UiCommand,
    client: AsyncManekiClient,
    paths: DesktopPaths,
    current_exe: PathBuf,
    companion_state: Arc<tokio::sync::Mutex<CompanionLeaseState>>,
    tx: std_mpsc::Sender<BackendEvent>,
    wake_hwnd: Option<isize>,
    wake_msg: u32,
) {
    match cmd {
        UiCommand::FetchFullSnapshot => {
            if let Ok(snap) = client.get_assistant_snapshot().await {
                emit_event(&tx, wake_hwnd, wake_msg, BackendEvent::FullSnapshot(snap));
            }
            if let Ok(routine) = client
                .get_json::<RoutineView>("/v1/assistant/routine", DEFAULT_MAX_RESPONSE_BYTES)
                .await
            {
                emit_event(&tx, wake_hwnd, wake_msg, BackendEvent::RoutineLoaded(routine));
            }
        }
        UiCommand::FetchSessionsSnapshot => {
            if let Ok(snap) = client.get_assistant_sessions().await {
                emit_event(
                    &tx,
                    wake_hwnd,
                    wake_msg,
                    BackendEvent::SessionsSnapshot(snap),
                );
            }
        }
        UiCommand::AckObservation {
            selection_id,
            client_id,
            source_id,
            host,
            session_id,
            sequence,
        } => {
            let _ = client
                .ack_observation(&ObservationAckRequest {
                    selection_id,
                    client_id,
                    source_id,
                    session_id,
                    host,
                    sequence,
                })
                .await;
            if let Ok(snap) = client.get_assistant_sessions().await {
                emit_event(
                    &tx,
                    wake_hwnd,
                    wake_msg,
                    BackendEvent::SessionsSnapshot(snap),
                );
            }
        }
        UiCommand::DismissObservation {
            selection_id,
            client_id,
            source_id,
            host,
            session_id,
            sequence,
        } => {
            let _ = client
                .dismiss_observation(&ObservationDismissRequest {
                    selection_id,
                    client_id,
                    source_id,
                    session_id,
                    host,
                    sequence,
                })
                .await;
            if let Ok(snap) = client.get_assistant_sessions().await {
                emit_event(
                    &tx,
                    wake_hwnd,
                    wake_msg,
                    BackendEvent::SessionsSnapshot(snap),
                );
            }
        }
        UiCommand::RetryReminder {
            reminder_id,
            version,
        } => {
            let body = json!({
                "requestId": uuid::Uuid::new_v4().hyphenated().to_string(),
                "action": "reminder.retry",
                "id": reminder_id,
                "version": version,
            });
            let _: Result<Value, _> = client
                .post_json("/v1/assistant/mutations", &body, &[200])
                .await;
            if let Ok(snap) = client.get_assistant_snapshot().await {
                emit_event(&tx, wake_hwnd, wake_msg, BackendEvent::FullSnapshot(snap));
            }
        }
        UiCommand::SetDnd(enabled) => {
            let _ = client.set_dnd(enabled).await;
        }
        UiCommand::RequestCompanionSay { character } => {
            let (conn_id, epoch, display_id, existing_lease, activity_seq, request_seq) = {
                let mut guard = companion_state.lock().await;
                guard.activity_seq = guard.activity_seq.saturating_add(1);
                guard.request_seq = guard.request_seq.saturating_add(1);
                (
                    guard.connection_id.clone(),
                    guard.runtime_epoch.clone(),
                    guard.display_instance_id.clone(),
                    guard.lease_id.clone(),
                    guard.activity_seq,
                    guard.request_seq,
                )
            };
            let (Some(connection_id), Some(runtime_epoch)) = (conn_id, epoch) else {
                return;
            };
            let lease_id = if let Some(lid) = existing_lease {
                lid
            } else {
                let acquire = CompanionAcquireRequest {
                    protocol_version: 1,
                    runtime_epoch: runtime_epoch.clone(),
                    connection_id,
                    display_instance_id: display_id,
                    state: CompanionDisplayState {
                        visible: true,
                        busy_reasons: Vec::new(),
                        activity_seq,
                        character: Some(character),
                    },
                };
                match client
                    .post_json::<_, CompanionLease>(
                        "/v1/assistant/companion/display/acquire",
                        &acquire,
                        &[200],
                    )
                    .await
                {
                    Ok(lease) => {
                        let mut guard = companion_state.lock().await;
                        guard.lease_id = Some(lease.lease_id.clone());
                        lease.lease_id
                    }
                    Err(_) => return,
                }
            };
            let req = CompanionSayRequest {
                protocol_version: 1,
                runtime_epoch,
                lease_id,
                request_id: uuid::Uuid::new_v4().hyphenated().to_string(),
                request_seq,
            };
            if let Ok(resp) = client
                .post_json::<_, CompanionSayResponse>(
                    "/v1/assistant/companion/say",
                    &req,
                    &[200],
                )
                .await
            {
                emit_event(
                    &tx,
                    wake_hwnd,
                    wake_msg,
                    BackendEvent::CompanionSayReply(resp.utterance.text),
                );
            } else {
                // 租约可能过期，清空缓存供下次点击重新申请
                let mut guard = companion_state.lock().await;
                guard.lease_id = None;
            }
        }
        UiCommand::SnoozeCompanion2h => {
            let body = json!({
                "requestId": uuid::Uuid::new_v4().hyphenated().to_string(),
                "action": "companion.snooze",
            });
            let _: Result<Value, _> = client
                .post_json("/v1/assistant/mutations", &body, &[200])
                .await;
        }
        UiCommand::FetchRoutine => {
            if let Ok(routine) = client
                .get_json::<RoutineView>("/v1/assistant/routine", DEFAULT_MAX_RESPONSE_BYTES)
                .await
            {
                emit_event(&tx, wake_hwnd, wake_msg, BackendEvent::RoutineLoaded(routine));
            }
        }
        UiCommand::UpdateRoutine {
            version,
            frequency,
            hourly,
            break_minutes,
        } => {
            let mut map = serde_json::Map::new();
            map.insert("version".into(), json!(version));
            if let Some(f) = frequency {
                map.insert("frequency".into(), json!(f));
            }
            if let Some(h) = hourly {
                map.insert("hourly".into(), json!(h));
            }
            if let Some(b) = break_minutes {
                map.insert("breakMinutes".into(), json!(b));
            }
            if let Ok(bytes) = serde_json::to_vec(&Value::Object(map)) {
                if let Ok(resp) = client
                    .transport()
                    .exchange(
                        HttpMethod::Put,
                        "/v1/assistant/routine",
                        Some(bytes),
                        DEFAULT_MAX_RESPONSE_BYTES,
                    )
                    .await
                {
                    if resp.status == 200 {
                        if let Ok(updated) = serde_json::from_slice::<RoutineView>(&resp.body) {
                            emit_event(
                                &tx,
                                wake_hwnd,
                                wake_msg,
                                BackendEvent::RoutineLoaded(updated),
                            );
                        }
                    }
                }
            }
        }
        UiCommand::FetchUsageOverview { force_refresh } => {
            if let Ok(cfgs) = client
                .get_json::<UsageProvidersResponse>("/v1/usage/providers", DEFAULT_MAX_RESPONSE_BYTES)
                .await
            {
                let configured_apis: Vec<UsageProviderId> = cfgs
                    .providers
                    .iter()
                    .filter(|c| c.configured)
                    .map(|c| c.provider)
                    .collect();
                emit_event(
                    &tx,
                    wake_hwnd,
                    wake_msg,
                    BackendEvent::UsageConfigsLoaded(cfgs.providers),
                );
                for &provider in USAGE_PROVIDERS {
                    if provider.is_api_provider() && !configured_apis.contains(&provider) {
                        continue;
                    }
                    let path = if force_refresh && provider != UsageProviderId::ClaudeCode {
                        format!("/v1/usage/{}/refresh", provider.as_str())
                    } else {
                        format!("/v1/usage/{}", provider.as_str())
                    };
                    let method = if force_refresh && provider != UsageProviderId::ClaudeCode {
                        HttpMethod::Post
                    } else {
                        HttpMethod::Get
                    };
                    if let Ok(resp) = client
                        .transport()
                        .exchange(method, &path, None, DEFAULT_MAX_RESPONSE_BYTES)
                        .await
                    {
                        if resp.status == 200 {
                            if let Ok(reading) =
                                serde_json::from_slice::<CachedUsageReading>(&resp.body)
                            {
                                emit_event(
                                    &tx,
                                    wake_hwnd,
                                    wake_msg,
                                    BackendEvent::UsageReadingLoaded { provider, reading },
                                );
                            }
                        }
                    }
                }
            }
        }
        UiCommand::PollClaudeUsageCache => {
            if let Ok(reading) = client
                .get_json::<CachedUsageReading>("/v1/usage/claude-code", DEFAULT_MAX_RESPONSE_BYTES)
                .await
            {
                emit_event(
                    &tx,
                    wake_hwnd,
                    wake_msg,
                    BackendEvent::UsageReadingLoaded {
                        provider: UsageProviderId::ClaudeCode,
                        reading,
                    },
                );
            }
        }
        UiCommand::SaveAndTestUsageApiKey {
            provider,
            api_key,
            region,
            target_balance,
        } => {
            let req = UsageConfigUpdateRequest {
                api_key: Some(api_key),
                region,
                target_balance,
            };
            let put_path = format!("/v1/usage/{}/config", provider.as_str());
            let put_res = match serde_json::to_vec(&req) {
                Ok(bytes) => {
                    client
                        .transport()
                        .exchange(HttpMethod::Put, &put_path, Some(bytes), DEFAULT_MAX_RESPONSE_BYTES)
                        .await
                }
                Err(e) => Err(maneki_protocol::ProtocolError::Json(e)),
            };
            match put_res {
                Ok(resp) if resp.status == 200 => {
                    // 立即拉取更新配置摘要 + 执行真实刷新探测
                    if let Ok(cfgs) = client
                        .get_json::<UsageProvidersResponse>(
                            "/v1/usage/providers",
                            DEFAULT_MAX_RESPONSE_BYTES,
                        )
                        .await
                    {
                        emit_event(
                            &tx,
                            wake_hwnd,
                            wake_msg,
                            BackendEvent::UsageConfigsLoaded(cfgs.providers),
                        );
                    }
                    let refresh_path = format!("/v1/usage/{}/refresh", provider.as_str());
                    match client
                        .transport()
                        .exchange(HttpMethod::Post, &refresh_path, None, DEFAULT_MAX_RESPONSE_BYTES)
                        .await
                    {
                        Ok(r) if r.status == 200 => {
                            let parsed = serde_json::from_slice::<CachedUsageReading>(&r.body)
                                .map_err(|_| (500u16, "malformed_usage_response".to_string()));
                            emit_event(
                                &tx,
                                wake_hwnd,
                                wake_msg,
                                BackendEvent::UsageApiKeyTestResult {
                                    provider,
                                    result: parsed,
                                },
                            );
                        }
                        Ok(r) => {
                            let code = extract_error_code(&r.body);
                            emit_event(
                                &tx,
                                wake_hwnd,
                                wake_msg,
                                BackendEvent::UsageApiKeyTestResult {
                                    provider,
                                    result: Err((r.status, code)),
                                },
                            );
                        }
                        Err(e) => {
                            emit_event(
                                &tx,
                                wake_hwnd,
                                wake_msg,
                                BackendEvent::UsageApiKeyTestResult {
                                    provider,
                                    result: Err((0, e.to_string())),
                                },
                            );
                        }
                    }
                }
                Ok(resp) => {
                    let code = extract_error_code(&resp.body);
                    emit_event(
                        &tx,
                        wake_hwnd,
                        wake_msg,
                        BackendEvent::UsageApiKeyTestResult {
                            provider,
                            result: Err((resp.status, code)),
                        },
                    );
                }
                Err(e) => {
                    emit_event(
                        &tx,
                        wake_hwnd,
                        wake_msg,
                        BackendEvent::UsageApiKeyTestResult {
                            provider,
                            result: Err((0, e.to_string())),
                        },
                    );
                }
            }
        }
        UiCommand::CopyClaudeStatuslineCommand => {
            let env = paths.to_cli_env(Some(&current_exe));
            let res = run_blocking(move || {
                let mut out = Vec::new();
                let mut err = Vec::new();
                let args = vec![
                    "setup-claude-usage".to_string(),
                    "--print-command".to_string(),
                    "--config-dir".to_string(),
                    paths.runtime_dir.to_string_lossy().into_owned(),
                    "--port".to_string(),
                    paths.port.to_string(),
                ];
                let code = maneki_cli::run_cli_with_io(&args, &env, &mut out, &mut err);
                if code == 0 {
                    Ok(String::from_utf8_lossy(&out).trim().to_string())
                } else {
                    Err(String::from_utf8_lossy(&err).trim().to_string())
                }
            })
            .await;
            emit_event(
                &tx,
                wake_hwnd,
                wake_msg,
                BackendEvent::ClaudeStatuslineCommand(res),
            );
        }
        UiCommand::RefreshConnections => {
            let env = paths.to_cli_env(Some(&current_exe));
            let rt_dir = paths.runtime_dir.clone();
            let port = paths.port;
            let (detection, inspections) = run_blocking(move || {
                let detection = detect_watchdog_hosts();
                let registry = HostRegistry::builtin();
                let mut inspections = Vec::new();
                for spec in registry.watchdog_hosts() {
                    if let Ok(insp) = inspect_host(spec, &env, &rt_dir, port) {
                        inspections.push((spec.id.clone(), insp));
                    }
                }
                (detection, inspections)
            })
            .await;
            emit_event(
                &tx,
                wake_hwnd,
                wake_msg,
                BackendEvent::ConnectionsRefreshed {
                    detection,
                    inspections,
                },
            );
        }
        UiCommand::InstallWatchdogHost { host_id } => {
            let env = paths.to_cli_env(Some(&current_exe));
            let host_clone = host_id.clone();
            let (ok, message) = run_blocking(move || {
                let mut out = Vec::new();
                let mut err = Vec::new();
                let args = vec![
                    "setup".to_string(),
                    host_clone,
                    "--config-dir".to_string(),
                    paths.runtime_dir.to_string_lossy().into_owned(),
                    "--port".to_string(),
                    paths.port.to_string(),
                ];
                let code = maneki_cli::run_cli_with_io(&args, &env, &mut out, &mut err);
                if code == 0 {
                    (true, None)
                } else {
                    (
                        false,
                        Some(String::from_utf8_lossy(&err).trim().to_string()),
                    )
                }
            })
            .await;
            emit_event(
                &tx,
                wake_hwnd,
                wake_msg,
                BackendEvent::HostSetupFinished {
                    host_id,
                    ok,
                    message,
                },
            );
        }
        UiCommand::UninstallWatchdogHost { host_id } => {
            let env = paths.to_cli_env(Some(&current_exe));
            let host_clone = host_id.clone();
            let (ok, message) = run_blocking(move || {
                let mut out = Vec::new();
                let mut err = Vec::new();
                let args = vec![
                    "setup".to_string(),
                    host_clone,
                    "--uninstall".to_string(),
                    "--config-dir".to_string(),
                    paths.runtime_dir.to_string_lossy().into_owned(),
                    "--port".to_string(),
                    paths.port.to_string(),
                ];
                let code = maneki_cli::run_cli_with_io(&args, &env, &mut out, &mut err);
                if code == 0 {
                    (true, None)
                } else {
                    (
                        false,
                        Some(String::from_utf8_lossy(&err).trim().to_string()),
                    )
                }
            })
            .await;
            emit_event(
                &tx,
                wake_hwnd,
                wake_msg,
                BackendEvent::HostSetupFinished {
                    host_id,
                    ok,
                    message,
                },
            );
        }
        UiCommand::RunTestPing {
            host_id,
            from_welcome,
        } => {
            let env = paths.to_cli_env(Some(&current_exe));
            let host_clone = host_id.clone();
            let res = run_blocking(move || {
                let mut out = Vec::new();
                let mut err = Vec::new();
                let args = vec![
                    "test-ping".to_string(),
                    "--host".to_string(),
                    host_clone,
                    "--config-dir".to_string(),
                    paths.runtime_dir.to_string_lossy().into_owned(),
                    "--port".to_string(),
                    paths.port.to_string(),
                    "--json".to_string(),
                ];
                let start = Instant::now();
                let code = maneki_cli::run_cli_with_io(&args, &env, &mut out, &mut err);
                if code == 0 {
                    let latency = serde_json::from_slice::<maneki_cli::test_ping::TestPingResult>(&out)
                        .map(|r| r.latency_ms)
                        .unwrap_or_else(|_| start.elapsed().as_millis() as u64);
                    Ok(latency)
                } else {
                    let msg = String::from_utf8_lossy(&err).trim().to_string();
                    Err(if msg.is_empty() {
                        "test_ping_failed".to_string()
                    } else {
                        msg
                    })
                }
            })
            .await;
            emit_event(
                &tx,
                wake_hwnd,
                wake_msg,
                BackendEvent::TestPingResult {
                    host_id,
                    from_welcome,
                    result: res,
                },
            );
        }
        UiCommand::GenerateBotMcpConfig { name, preset } => {
            let env = paths.to_cli_env(Some(&current_exe));
            let res = run_blocking(move || {
                let mut out = Vec::new();
                let mut err = Vec::new();
                let args = vec![
                    "pair".to_string(),
                    name,
                    "--preset".to_string(),
                    preset,
                    "--mcp-config".to_string(),
                    "--unique-name".to_string(),
                    "--config-dir".to_string(),
                    paths.runtime_dir.to_string_lossy().into_owned(),
                    "--port".to_string(),
                    paths.port.to_string(),
                ];
                let code = maneki_cli::run_cli_with_io(&args, &env, &mut out, &mut err);
                if code == 0 {
                    Ok(String::from_utf8_lossy(&out).trim().to_string())
                } else {
                    Err(String::from_utf8_lossy(&err).trim().to_string())
                }
            })
            .await;
            emit_event(
                &tx,
                wake_hwnd,
                wake_msg,
                BackendEvent::BotMcpGenerated(res),
            );
        }
        UiCommand::RefreshDiagnostics { filter } => {
            let proto_filter = match filter {
                AuditFilterKind::All => ProtoAuditFilter::All,
                AuditFilterKind::Session => ProtoAuditFilter::Session,
                AuditFilterKind::DropOrAlert => ProtoAuditFilter::Drop,
                AuditFilterKind::Reminder => ProtoAuditFilter::Reminder,
            };
            let diag = client.get_diagnostics().await;
            let clients = client
                .get_json::<ClientListResponse>("/v1/clients", DEFAULT_MAX_RESPONSE_BYTES)
                .await
                .map(|r| r.clients)
                .unwrap_or_default();
            let audit = client
                .get_audit(&AuditListQuery {
                    limit: Some(50),
                    kind: Some(proto_filter),
                })
                .await
                .map(|r| r.entries)
                .unwrap_or_default();
            if let Ok(diagnostics) = diag {
                emit_event(
                    &tx,
                    wake_hwnd,
                    wake_msg,
                    BackendEvent::DiagnosticsLoaded {
                        diagnostics,
                        clients,
                        audit_entries: audit,
                    },
                );
            }
        }
        UiCommand::RevokeClient { client_id } => {
            let _: Result<Value, _> = client
                .post_json(
                    "/v1/clients/revoke",
                    &RevokeRequest::by_client_id(client_id),
                    &[200],
                )
                .await;
            let diag = client.get_diagnostics().await;
            let clients = client
                .get_json::<ClientListResponse>("/v1/clients", DEFAULT_MAX_RESPONSE_BYTES)
                .await
                .map(|r| r.clients)
                .unwrap_or_default();
            let audit = client
                .get_audit(&AuditListQuery {
                    limit: Some(50),
                    kind: Some(ProtoAuditFilter::All),
                })
                .await
                .map(|r| r.entries)
                .unwrap_or_default();
            if let Ok(diagnostics) = diag {
                emit_event(
                    &tx,
                    wake_hwnd,
                    wake_msg,
                    BackendEvent::DiagnosticsLoaded {
                        diagnostics,
                        clients,
                        audit_entries: audit,
                    },
                );
            }
        }
        UiCommand::ExecuteHostFocus {
            selection_id,
            session_id,
            request,
        } => {
            let outcome = run_blocking(move || {
                // Codex 规范 UUID 优先走官方包族协议直达，不可用时无缝回退 L1 切窗
                if request.host == "codex" && maneki_core::is_codex_thread_uuid(&session_id) {
                    let proto_res = open_codex_thread(&session_id);
                    if matches!(
                        proto_res,
                        FocusOutcome::Focused {
                            via: FocusMethod::CodexProtocol
                        }
                    ) {
                        return proto_res;
                    }
                }
                focus_host_window(&request)
            })
            .await;
            emit_event(
                &tx,
                wake_hwnd,
                wake_msg,
                BackendEvent::FocusOutcome {
                    selection_id,
                    outcome,
                },
            );
        }
        UiCommand::ShutdownRuntimeAndQuit | UiCommand::StopBridge => {}
    }
}

/// 在独立短命 OS 线程上运行同步阻塞逻辑，避免阻塞单线程 Tokio 运行时的 WS 心跳与接收。
async fn run_blocking<T, F>(f: F) -> T
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let (tx, rx) = tokio::sync::oneshot::channel();
    let _ = thread::Builder::new()
        .name("maneki-desktop-io".to_string())
        .spawn(move || {
            let res = f();
            let _ = tx.send(res);
        });
    rx.await.expect("blocking helper thread exited unexpectedly")
}

fn extract_error_code(body: &[u8]) -> String {
    serde_json::from_slice::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(ToString::to_string))
        .unwrap_or_else(|| "request_failed".to_string())
}
