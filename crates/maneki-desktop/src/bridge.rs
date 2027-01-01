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
use std::thread::{self, JoinHandle};
use std::time::Duration;

use maneki_cli::setup::{inspect_host, HostDoctorInspection};
use maneki_core::routine::{RoutineFrequency, RoutineView};
use maneki_core::{
    CompanionCharacter, CompanionDisplayState, CompanionPreferences, CompanionUtterance,
    HostRegistry, ObservationHost, UsageProviderId, UsageRegion, USAGE_PROVIDERS,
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
use tokio::sync::{mpsc as tokio_mpsc, watch};

use crate::cli::DesktopPaths;
use crate::runtime_launcher::shutdown_runtime_gracefully;
use crate::state::CachedUsageReading;

mod companion;
mod snapshots;
use snapshots::Requests;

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
    CompanionDisplay(CompanionDisplayState),
    CompanionAck {
        utterance_id: String,
        displayed: bool,
    },
    SetMurmurEnabled(bool),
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
    CompanionUtterance(CompanionUtterance),
    CompanionPreferences(CompanionPreferences),
    CompanionNotice(&'static str),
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

    // 最新显示状态跨连接保留。请求、候选与回执只在当前 WS 连接的队列内有效。
    let (display_tx, display_rx) = watch::channel(CompanionDisplayState {
        visible: false,
        busy_reasons: Vec::new(),
        activity_seq: 0,
        character: None,
    });
    let (session_tx, session_rx) = watch::channel(None);
    let (refresh_tx, refresh_rx) = watch::channel(Requests::default());
    let ws_refresh = refresh_tx.clone();
    let (ws_stop_tx, mut ws_stop_rx) = watch::channel(false);

    // 连续切换勿扰时串行提交最新选择，防止慢请求反向覆盖。勿扰不依赖展示租约。
    let (dnd_tx, mut dnd_rx) = watch::channel(false);
    let dnd_client = client.clone();
    let dnd_events = evt_tx.clone();
    tokio::spawn(async move {
        let emit = |event| emit_event(&dnd_events, wake_hwnd, wake_msg, event);
        let timeout = Duration::from_secs(3);
        while dnd_rx.changed().await.is_ok() {
            let enabled = *dnd_rx.borrow_and_update();
            if let Ok(Ok(_)) = tokio::time::timeout(timeout, dnd_client.set_dnd(enabled)).await {
                continue;
            }
            let notice = match tokio::time::timeout(timeout, dnd_client.get_dnd()).await {
                Ok(Ok(current)) => {
                    emit(BackendEvent::WsEvent(TypedWsEvent::DndChanged(current)));
                    "勿扰设置未确认，已同步当前状态"
                }
                _ => "暂时无法确认勿扰状态，重连后将自动同步",
            };
            emit(BackendEvent::CompanionNotice(notice));
        }
    });

    // 后台 WS 重连循环任务（在同一 current_thread 运行时并发协作，不额外开线程）
    let ws_client = client.clone();
    let ws_tx = evt_tx.clone();
    let ws_task = tokio::spawn(async move {
        let mut backoff_ms: u64 = 500;
        loop {
            if *ws_stop_rx.borrow() {
                break;
            }
            match ws_client.connect_events(None).await {
                Ok(mut ws) => {
                    backoff_ms = 500;
                    let (input_tx, input_rx) = tokio_mpsc::channel(32);
                    let _ = session_tx.send(Some(input_tx.clone()));
                    let emit = |event| emit_event(&ws_tx, wake_hwnd, wake_msg, event);
                    let mut session = Box::pin(companion::serve(
                        &ws_client, ws.runtime_epoch().to_owned(), ws.connection_id().to_owned(),
                        display_rx.clone(), input_rx, emit,
                    ));
                    emit_event(
                        &ws_tx,
                        wake_hwnd,
                        wake_msg,
                        BackendEvent::ConnectionState {
                            runtime_connected: true,
                            ws_connected: true,
                        },
                    );
                    // 陪伴请求与日常配置读取均不阻塞 WS 的提醒和待答事件。
                    let mut routine = Box::pin(snapshots::routines(&ws_client, refresh_rx.clone(), emit));
                    let mut initial_state = Some(Box::pin(ws_client.get_state()));
                    let mut state_synced = false;
                    let mut snapshots = Box::pin(snapshots::serve(&ws_client, refresh_rx.clone(), emit));
                    loop {
                        tokio::select! {
                            // 既有 15 秒表达租约可能在连接前就已生效。实时事件优先于迟到的 GET。
                            result = async { initial_state.as_mut().expect("initial state pending").await },
                                if initial_state.is_some() => {
                                initial_state = None;
                                let state = match result {
                                    Ok(value) => value,
                                    // 缺少读取表达权限的旧身份仍可接收提醒，不标记为已同步。
                                    Err(error) if error.http_status() == Some(403) => continue,
                                    Err(_) => break,
                                };
                                state_synced = true;
                                emit(BackendEvent::WsEvent(TypedWsEvent::ExpressionState(
                                    maneki_protocol::ExpressionStatePayload { state },
                                )));
                            }
                            _ = &mut snapshots, if state_synced => break,
                            _ = &mut routine => break,
                            // 租约终止后同一 WS 无法重新申请，必须重连。
                            _ = &mut session => break,
                            _ = ws_stop_rx.changed() => {
                                if *ws_stop_rx.borrow() {
                                    let _ = ws.close().await;
                                    return;
                                }
                            }
                            frame = ws.next_event() => {
                                match frame {
                                    Ok(Some(raw_evt)) => {
                                        if let Some(input) = companion::Input::from_ws(&raw_evt) {
                                            if input_tx.try_send(input).is_err() {
                                                break;
                                            }
                                        } else if let Ok(typed) = raw_evt.parse_typed() {
                                            if matches!(typed, TypedWsEvent::ExpressionState(_)) {
                                                // 立即丢弃可能仍占用 HTTP 连接的初始读取。
                                                initial_state = None;
                                                state_synced = true;
                                            }
                                            Requests::invalidate(&ws_refresh, &typed);
                                            emit(BackendEvent::WsEvent(typed));
                                        }
                                    }
                                    Ok(None) | Err(_) => break,
                                }
                            }
                        }
                    }
                    let _ = session_tx.send(None);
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
            UiCommand::FetchFullSnapshot => refresh_tx.send_modify(Requests::full),
            UiCommand::FetchSessionsSnapshot => refresh_tx.send_modify(Requests::sessions),
            UiCommand::SetDnd(enabled) => {
                let _ = dnd_tx.send(enabled);
            }
            UiCommand::CompanionDisplay(display) => {
                let _ = display_tx.send(display);
            }
            UiCommand::CompanionAck { .. }
            | UiCommand::RequestCompanionSay { .. }
            | UiCommand::SetMurmurEnabled(_)
            | UiCommand::SnoozeCompanion2h => {
                let notify = !matches!(cmd, UiCommand::CompanionAck { .. });
                let sent = session_rx.borrow().as_ref().is_some_and(|input| {
                    input.try_send(companion::Input::Ui(cmd)).is_ok()
                });
                if !sent && notify {
                    emit_event(&evt_tx, wake_hwnd, wake_msg, BackendEvent::CompanionNotice(
                        "暂时连不上小招，请稍后再试",
                    ));
                }
            }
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
                let refresh = refresh_tx.clone();
                let after = match other {
                    UiCommand::AckObservation { .. } | UiCommand::DismissObservation { .. } =>
                        Some(Requests::sessions as fn(&mut Requests)),
                    UiCommand::RetryReminder { .. } => Some(Requests::full as fn(&mut Requests)),
                    _ => None,
                };
                let c = client.clone();
                let p = paths.clone();
                let exe = current_exe.clone();
                let tx = evt_tx.clone();
                tokio::spawn(async move {
                    handle_single_command(other, c, p, exe, tx, wake_hwnd, wake_msg).await;
                    if let Some(request) = after {
                        refresh.send_modify(request);
                    }
                });
            }
        }
    }

    let _ = ws_stop_tx.send(true);
    let _ = tokio::time::timeout(Duration::from_secs(1), ws_task).await;
}

async fn handle_single_command(
    cmd: UiCommand,
    client: AsyncManekiClient,
    paths: DesktopPaths,
    current_exe: PathBuf,
    tx: std_mpsc::Sender<BackendEvent>,
    wake_hwnd: Option<isize>,
    wake_msg: u32,
) {
    match cmd {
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
            let path = "/v1/assistant/routine";
            let body = Value::Object(map).to_string().into_bytes();
            let saved = client
                .transport()
                .exchange(HttpMethod::Put, path, Some(body), DEFAULT_MAX_RESPONSE_BYTES)
                .await
                .ok()
                .filter(|resp| resp.status == 200)
                .and_then(|resp| serde_json::from_slice::<RoutineView>(&resp.body).ok());
            if let Some(updated) = saved {
                emit_event(&tx, wake_hwnd, wake_msg, BackendEvent::RoutineLoaded(updated));
            } else {
                // 乐观锁冲突时仅回读，避免用过期值覆盖其他客户端的设置。
                if let Ok(view) = client.get_json(path, DEFAULT_MAX_RESPONSE_BYTES).await {
                    emit_event(&tx, wake_hwnd, wake_msg, BackendEvent::RoutineLoaded(view));
                }
                emit_event(
                    &tx, wake_hwnd, wake_msg,
                    BackendEvent::CompanionNotice("陪伴设置未保存，请稍后再试"),
                );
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
                    host_clone.clone(),
                    "--config-dir".to_string(),
                    paths.runtime_dir.to_string_lossy().into_owned(),
                    "--port".to_string(),
                    paths.port.to_string(),
                    "--json".to_string(),
                ];
                let code = maneki_cli::run_cli_with_io(&args, &env, &mut out, &mut err);
                if code == 0 {
                    serde_json::from_slice::<maneki_cli::test_ping::TestPingResult>(&out)
                        .ok()
                        .filter(|r| r.ok && r.host == host_clone)
                        .map(|r| r.latency_ms)
                        .ok_or_else(|| "测试招手回执无效".to_string())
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
        UiCommand::ShutdownRuntimeAndQuit
        | UiCommand::FetchFullSnapshot
        | UiCommand::FetchSessionsSnapshot
        | UiCommand::StopBridge
        | UiCommand::SetDnd(_)
        | UiCommand::CompanionDisplay(_)
        | UiCommand::RequestCompanionSay { .. }
        | UiCommand::CompanionAck { .. }
        | UiCommand::SetMurmurEnabled(_)
        | UiCommand::SnoozeCompanion2h => {}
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
