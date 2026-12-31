//! Axum 0.8 本机回环 HTTP/WS 路由与安全中间件（Host/Origin/Bearer/Scope/No-Store）。
//!
//! 关键红线：
//! - 严禁免鉴权调试路由；仅 `/v1/health` 与 `/v1/events`（首帧一次性票据）开放未携带 Bearer 的入口；
//! - 严格校验 `Host: 127.0.0.1:<bound_port>` 与 `Origin` 白名单；
//! - 全部敏感只读接口统一附带 `Cache-Control: no-store`。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::{to_bytes, Body};
use axum::extract::{Path, Request, State, WebSocketUpgrade};
use axum::http::header::{
    ACCESS_CONTROL_ALLOW_HEADERS, ACCESS_CONTROL_ALLOW_METHODS, ACCESS_CONTROL_ALLOW_ORIGIN,
    AUTHORIZATION, CACHE_CONTROL, CONNECTION, HOST, ORIGIN, VARY,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use maneki_core::{
    can_desktop_revoke, is_canonical_uuid, is_valid_client_name, local_parts, sanitize_plain_text,
    utc_day_key, AuditCategory, AuditKind, AuditSink, ClientScope, Clock,
    CompanionAckRequest, CompanionAcquireRequest, CompanionReleaseRequest, CompanionRenewRequest,
    CompanionSayRequest, NotificationQuotaWindow, SessionObservationEventInput,
    SessionSnapshotInput, UsageProviderId, WorkBriefing, CLAUDE_CODE_USAGE_CLIENT,
    MAX_BRIEFING_ITEMS,
};
use maneki_protocol::{
    check_host_header, check_origin_header, client_identity_proof, generate_client_id,
    generate_token, hash_token, is_valid_challenge, is_valid_client_id, parse_bearer_header,
    runtime_identity_proof, AuditFilterKind, AuditListResponse, ClientInfo, ClientListResponse,
    DndState, DndUpdateRequest, ExpressionPlayRequest, ExpressionPlayResponse,
    ExpressionSayRequest, ExpressionSayResponse, ExpressionStateRequest, ExpressionStateResponse,
    HealthResponse, IdentityResponse, ObservationAckRequest, ObservationAckResponse,
    ObservationDismissRequest, ObservationDismissResponse, ObservationSessionsReceipt, PairRequest,
    PairResponse, RevokeRequest, RevokeResponse, RootToken, ShutdownResponse,
    UsageConfigResponse, UsageConfigUpdateRequest, UsageProvidersResponse,
    HEADER_CHALLENGE, HEADER_CLIENT_ID, HEADER_FOCUS_HINT, HEADER_PROJECT_PARENT,
    HEADER_WAIT_START, MAX_AUDIT_LIST_LIMIT, PROTOCOL_VERSION, V3_CAPABILITIES,
    WS_EVENT_DND_CHANGED, WS_EVENT_EXPRESSION_PLAY, WS_EVENT_EXPRESSION_SAY,
};
use maneki_storage::{
    ClientRecord, HookDiagnosticsStore, RunMode, RuntimeConfig, SqliteStore,
    UsageProviderConfigPatch,
};
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};

use crate::assistant::AssistantService;
use crate::auth::{AuthedClient, TicketIdentity, TicketIssuer};
use crate::clock::format_utc_millis;
use crate::companion::CompanionService;
use crate::diagnostics::{build_diagnostics_response, ClientActivityTracker, DualAuditSink};
use crate::error::ApiError;
use crate::events::EventFeed;
use crate::expressions::ExpressionStateFeed;
use crate::observations::SessionObservations;
use crate::reminders::{
    cancel_agent_reminder, create_agent_reminder, list_agent_reminders, reschedule_agent_reminder,
    RecurringKind, RecurringManager, ReminderScheduler,
};
use crate::routine::DailyRoutineService;
use crate::usage::UsageManager;
use crate::ws::{WsHub, MAX_WS_FRAME_BYTES};

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_OBSERVATION_EVENT_BYTES: usize = 16 * 1024;
const MAX_OBSERVATION_DISPOSITION_BYTES: usize = 2 * 1024;
const MAX_EXPRESSION_SAY_BYTES: usize = 4 * 1024;
const MAX_EXPRESSION_PLAY_BYTES: usize = 2 * 1024;
const MAX_REMINDER_BODY_BYTES: usize = 8 * 1024;
const MAX_COMPANION_BODY_BYTES: usize = 8 * 1024;
const MAX_USAGE_CONFIG_BYTES: usize = 4 * 1024;
const MAX_CLAUDE_USAGE_REPORT_BYTES: usize = 1024;
const MAX_ROUTINE_BODY_BYTES: usize = 1024;

/// 共享运行时内部状态（注入到全部 Axum 处理器与中间件）。
pub struct RuntimeInner {
    pub bound_port: u16,
    pub expected_host: String,
    pub origin_allowlist: Vec<String>,
    pub instance_id: String,
    pub version: String,
    pub mode: RunMode,
    pub started_mono_ms: u64,
    pub root_token: RootToken,
    pub config: RuntimeConfig,
    pub stopping: AtomicBool,
    pub store: Arc<Mutex<SqliteStore>>,
    pub clock: Arc<dyn Clock>,
    pub feed: Arc<EventFeed>,
    pub tickets: Arc<TicketIssuer>,
    pub ws: Arc<WsHub>,
    pub expressions: Arc<ExpressionStateFeed>,
    pub observations: Arc<SessionObservations>,
    pub assistant: Arc<AssistantService>,
    pub companion: Arc<CompanionService>,
    pub routine: Arc<DailyRoutineService>,
    pub scheduler: Arc<ReminderScheduler>,
    pub usage: Arc<UsageManager>,
    pub audit: Arc<DualAuditSink>,
    pub activity: Arc<ClientActivityTracker>,
    pub hook_diagnostics: HookDiagnosticsStore,
    pub notification_budget: Arc<Mutex<NotificationQuotaWindow>>,
    pub shutdown_tx: tokio::sync::watch::Sender<bool>,
}

impl RuntimeInner {
    pub fn get_dnd(&self) -> bool {
        self.store
            .lock()
            .ok()
            .and_then(|s| s.get_dnd().ok())
            .unwrap_or(false)
    }

    pub fn set_dnd(&self, enabled: bool) -> Result<(), ApiError> {
        let store = self.store.lock().expect("sqlite mutex poisoned");
        store.set_dnd(enabled)?;
        Ok(())
    }

    pub fn authenticate(&self, headers: &HeaderMap) -> Result<AuthedClient, ApiError> {
        let raw_auth = headers.get(AUTHORIZATION).and_then(|v| v.to_str().ok());
        let token = parse_bearer_header(raw_auth).map_err(ApiError::unauthorized)?;
        let token_hash = hash_token(token);
        let record = {
            let store = self.store.lock().expect("sqlite mutex poisoned");
            store.find_client_by_token_hash(&token_hash)?
        };
        let Some(rec) = record else {
            return Err(ApiError::unauthorized("invalid or revoked token"));
        };
        if !rec.is_active() {
            return Err(ApiError::unauthorized("invalid or revoked token"));
        }
        self.activity.touch(&rec.client_id, self.clock.wall_utc_ms());
        Ok(AuthedClient::from_record(&rec))
    }

    pub fn is_client_active(&self, client_id: &str) -> bool {
        self.store
            .lock()
            .ok()
            .and_then(|s| s.find_client(client_id).ok().flatten())
            .is_some_and(|r| r.is_active())
    }
}

/// 组装完整 Axum 0.8 路由器与顶层安全中间件。
pub fn build_router(state: Arc<RuntimeInner>) -> Router {
    Router::new()
        // Health, Identity, Limits, DND, Pairing, Clients, WS, Shutdown
        .route("/v1/health", get(handle_health))
        .route("/v1/identity", get(handle_identity))
        .route("/v1/limits", get(handle_limits))
        .route("/v1/dnd", get(handle_get_dnd).post(handle_set_dnd))
        .route("/v1/pair", post(handle_pair))
        .route("/v1/clients", get(handle_list_clients))
        .route("/v1/clients/revoke", post(handle_revoke_body))
        .route("/v1/clients/{clientId}/revoke", post(handle_revoke_path))
        .route("/v1/ws-ticket", post(handle_ws_ticket))
        .route("/v1/events", get(handle_ws_upgrade))
        .route("/v1/shutdown", post(handle_shutdown))
        // Observations & Briefing
        .route("/v1/observations/event", post(handle_observation_event))
        .route(
            "/v1/observations/sessions",
            post(handle_observation_sessions),
        )
        .route("/v1/observations/ack", post(handle_observation_ack))
        .route("/v1/observations/dismiss", post(handle_observation_dismiss))
        .route("/v1/briefing", get(handle_briefing))
        // Expressions
        .route(
            "/v1/expressions/state",
            get(handle_get_expression_state).post(handle_set_expression_state),
        )
        .route("/v1/expressions/say", post(handle_expression_say))
        .route("/v1/expressions/play", post(handle_expression_play))
        // Single-shot Agent Reminders
        .route("/v1/reminders/pending", get(handle_list_agent_reminders))
        .route("/v1/reminders", post(handle_create_agent_reminder))
        .route("/v1/reminders/cancel", post(handle_cancel_agent_reminder))
        .route(
            "/v1/reminders/reschedule",
            post(handle_reschedule_agent_reminder),
        )
        // Recurring Reminders (daily / weekdays / weekly)
        .route(
            "/v1/recurring-reminders",
            get(handle_list_daily).post(handle_create_daily),
        )
        .route(
            "/v1/recurring-reminders/cancel",
            post(handle_cancel_daily),
        )
        .route(
            "/v1/recurring-reminders/reschedule",
            post(handle_reschedule_daily),
        )
        .route(
            "/v1/recurring-reminders/reschedule/targets",
            get(handle_targets_daily),
        )
        .route(
            "/v1/recurring-reminders/weekdays",
            get(handle_list_weekday).post(handle_create_weekday),
        )
        .route(
            "/v1/recurring-reminders/weekdays/cancel",
            post(handle_cancel_weekday),
        )
        .route(
            "/v1/recurring-reminders/weekdays/reschedule",
            post(handle_reschedule_weekday),
        )
        .route(
            "/v1/recurring-reminders/weekdays/reschedule/targets",
            get(handle_targets_weekday),
        )
        .route(
            "/v1/recurring-reminders/weekly",
            get(handle_list_weekly).post(handle_create_weekly),
        )
        .route(
            "/v1/recurring-reminders/weekly/cancel",
            post(handle_cancel_weekly),
        )
        .route(
            "/v1/recurring-reminders/weekly/reschedule",
            post(handle_reschedule_weekly),
        )
        .route(
            "/v1/recurring-reminders/weekly/reschedule/targets",
            get(handle_targets_weekly),
        )
        // Admin Recurring Reminders
        .route("/v1/admin/recurring-reminders", post(handle_admin_list_daily))
        .route(
            "/v1/admin/recurring-reminders/cancel",
            post(handle_admin_cancel_daily),
        )
        .route(
            "/v1/admin/recurring-reminders/weekdays",
            post(handle_admin_list_weekday),
        )
        .route(
            "/v1/admin/recurring-reminders/weekdays/cancel",
            post(handle_admin_cancel_weekday),
        )
        .route(
            "/v1/admin/recurring-reminders/weekly",
            post(handle_admin_list_weekly),
        )
        .route(
            "/v1/admin/recurring-reminders/weekly/cancel",
            post(handle_admin_cancel_weekly),
        )
        // Assistant Routes
        .route("/v1/assistant/snapshot", get(handle_assistant_snapshot))
        .route("/v1/assistant/history", get(handle_assistant_history))
        .route(
            "/v1/assistant/settings",
            get(handle_assistant_get_settings).put(handle_assistant_put_settings),
        )
        .route("/v1/assistant/chat", post(handle_assistant_chat))
        .route(
            "/v1/assistant/chat/{requestId}",
            get(handle_assistant_chat_status),
        )
        .route("/v1/assistant/mutations", post(handle_assistant_mutations))
        .route(
            "/v1/assistant/clear/preview",
            post(handle_assistant_clear_preview),
        )
        .route("/v1/assistant/clear", post(handle_assistant_clear))
        // Companion Routes
        .route(
            "/v1/assistant/companion/status",
            get(handle_companion_status),
        )
        .route(
            "/v1/assistant/companion/display/acquire",
            post(handle_companion_acquire),
        )
        .route(
            "/v1/assistant/companion/display/renew",
            post(handle_companion_renew),
        )
        .route(
            "/v1/assistant/companion/display/release",
            post(handle_companion_release),
        )
        .route("/v1/assistant/companion/say", post(handle_companion_say))
        .route("/v1/assistant/companion/ack", post(handle_companion_ack))
        // Routine & Weather Routes
        .route(
            "/v1/assistant/routine",
            get(handle_routine_get).put(handle_routine_put),
        )
        .route(
            "/v1/assistant/weather/search",
            post(handle_weather_search),
        )
        .route(
            "/v1/assistant/weather/refresh",
            post(handle_weather_refresh),
        )
        // v3 Audit & Diagnostics Routes
        .route("/v1/assistant/audit", get(handle_audit_list))
        .route("/v1/assistant/diagnostics", get(handle_diagnostics))
        // Usage Routes
        .route("/v1/usage/providers", get(handle_usage_providers))
        .route(
            "/v1/usage/claude-code/report",
            post(handle_claude_usage_report),
        )
        .route(
            "/v1/usage/{provider}/config",
            put(handle_usage_put_config).delete(handle_usage_delete_config),
        )
        .route("/v1/usage/{provider}", get(handle_usage_get))
        .route("/v1/usage/{provider}/refresh", post(handle_usage_refresh))
        .fallback(handle_not_found)
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            security_middleware,
        ))
        .with_state(state)
}

// ---------------------------------------------------------------------------
// Security & Cache-Control Middleware
// ---------------------------------------------------------------------------

async fn security_middleware(
    State(state): State<Arc<RuntimeInner>>,
    req: Request,
    next: Next,
) -> Response {
    if state.stopping.load(Ordering::Acquire) {
        let mut resp = ApiError::service_unavailable("runtime_stopping").into_response();
        resp.headers_mut()
            .insert(CONNECTION, HeaderValue::from_static("close"));
        return resp;
    }

    let host_header = req.headers().get(HOST).and_then(|v| v.to_str().ok());
    if let Err(reason) = check_host_header(host_header, &state.expected_host) {
        return ApiError::forbidden(reason).into_response();
    }

    let origin_header = req
        .headers()
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    if let Err(reason) = check_origin_header(origin_header.as_deref(), &state.origin_allowlist) {
        return ApiError::forbidden(reason).into_response();
    }

    let path = req.uri().path().to_string();
    let needs_no_store = path_requires_no_store(&path);

    if req.method() == Method::OPTIONS {
        let mut resp = StatusCode::NO_CONTENT.into_response();
        apply_cors_headers(resp.headers_mut(), origin_header.as_deref());
        return resp;
    }

    let mut resp = next.run(req).await;
    apply_cors_headers(resp.headers_mut(), origin_header.as_deref());
    if needs_no_store {
        resp.headers_mut()
            .insert(CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    resp
}

fn path_requires_no_store(path: &str) -> bool {
    path == "/v1/health"
        || path == "/v1/identity"
        || path == "/v1/briefing"
        || path.starts_with("/v1/usage/")
        || path == "/v1/reminders"
        || path.starts_with("/v1/reminders/")
        || path == "/v1/recurring-reminders"
        || path.starts_with("/v1/recurring-reminders/")
        || path == "/v1/admin/recurring-reminders"
        || path.starts_with("/v1/admin/recurring-reminders/")
        || path.starts_with("/v1/assistant/")
}

fn apply_cors_headers(headers: &mut HeaderMap, origin: Option<&str>) {
    if let Some(orig) = origin {
        if let Ok(val) = HeaderValue::from_str(orig) {
            headers.insert(ACCESS_CONTROL_ALLOW_ORIGIN, val);
            headers.insert(VARY, HeaderValue::from_static("Origin"));
            headers.insert(
                ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Authorization, Content-Type"),
            );
            headers.insert(
                ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("GET, POST, PUT, DELETE, OPTIONS"),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Bounded JSON Body Readers
// ---------------------------------------------------------------------------

async fn read_json_value(
    state: &RuntimeInner,
    body: Body,
    max_bytes: usize,
) -> Result<Value, ApiError> {
    let bytes = to_bytes(body, max_bytes)
        .await
        .map_err(|_| ApiError::payload_too_large("body too large"))?;
    if state.stopping.load(Ordering::Acquire) {
        return Err(ApiError::service_unavailable("runtime_stopping"));
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| ApiError::bad_request("invalid JSON body"))?;
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    let parsed: Value =
        serde_json::from_str(text).map_err(|_| ApiError::bad_request("invalid JSON body"))?;
    if !parsed.is_object() {
        return Err(ApiError::bad_request("body must be a JSON object"));
    }
    Ok(parsed)
}

async fn read_json_object(
    state: &RuntimeInner,
    body: Body,
    max_bytes: usize,
) -> Result<Map<String, Value>, ApiError> {
    match read_json_value(state, body, max_bytes).await? {
        Value::Object(map) => Ok(map),
        _ => Err(ApiError::bad_request("body must be a JSON object")),
    }
}

async fn read_json_typed<T: DeserializeOwned>(
    state: &RuntimeInner,
    body: Body,
    max_bytes: usize,
    invalid_code: &'static str,
) -> Result<T, ApiError> {
    let val = read_json_value(state, body, max_bytes).await?;
    serde_json::from_value(val).map_err(|_| ApiError::bad_request(invalid_code))
}

// ---------------------------------------------------------------------------
// Health, Identity, Limits, DND, Pairing, Clients, WS & Shutdown
// ---------------------------------------------------------------------------

async fn handle_health(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let challenge = match headers.get(HEADER_CHALLENGE) {
        None => None,
        Some(v) => {
            let s = v
                .to_str()
                .map_err(|_| ApiError::bad_request("invalid challenge"))?;
            if !is_valid_challenge(s) {
                return Err(ApiError::bad_request("invalid challenge"));
            }
            Some(s)
        }
    };
    let client_id = match headers.get(HEADER_CLIENT_ID) {
        None => None,
        Some(v) => {
            let s = v
                .to_str()
                .map_err(|_| ApiError::bad_request("invalid client id"))?;
            if !is_valid_client_id(s) {
                return Err(ApiError::bad_request("invalid client id"));
            }
            Some(s)
        }
    };

    let mut client_proof = None;
    if let (Some(cid), Some(chal)) = (client_id, challenge) {
        let record = {
            let store = state.store.lock().expect("sqlite mutex poisoned");
            store.find_client(cid)?
        };
        if let Some(rec) = record {
            if rec.is_active() {
                client_proof = client_identity_proof(
                    &rec.token_hash,
                    &rec.client_id,
                    chal,
                    &state.instance_id,
                    state.bound_port,
                )
                .ok();
            }
        }
    }

    let identity_proof = match (challenge, client_id) {
        (Some(chal), None) => Some(runtime_identity_proof(
            state.root_token.as_str(),
            chal,
            PROTOCOL_VERSION,
            &state.instance_id,
            state.bound_port,
        )),
        _ => None,
    };

    let has_client_proof = client_proof.is_some();
    let payload = HealthResponse {
        status: "ok".to_string(),
        version: state.version.clone(),
        protocol_version: PROTOCOL_VERSION,
        instance_id: state.instance_id.clone(),
        identity_proof,
        client_proof,
        bound_port: Some(state.bound_port),
        capabilities: Some(V3_CAPABILITIES.iter().map(|s| (*s).to_string()).collect()),
    };
    let mut resp = (StatusCode::OK, Json(payload)).into_response();
    if has_client_proof {
        resp.headers_mut().insert(
            HeaderName::from_static("x-maneki-focus-hint"),
            HeaderValue::from_static("1"),
        );
    }
    let _ = HEADER_FOCUS_HINT;
    Ok(resp)
}

async fn handle_identity(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<IdentityResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    Ok(Json(IdentityResponse {
        client_id: client.client_id,
        name: client.name,
        scopes: client.scopes,
    }))
}

async fn handle_limits(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let _client = state.authenticate(&headers)?;
    let now_ms = state.clock.wall_utc_ms();
    let day_key = utc_day_key(now_ms);
    let used = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        store.quota_total(&day_key)?
    };
    let used_this_hour = state
        .notification_budget
        .lock()
        .map(|mut b| b.used_in_window(now_ms))
        .unwrap_or(0);
    let proactive_limit = state.config.limits.proactive_daily_token_limit;
    let interactive = state
        .config
        .limits
        .interactive_daily_token_limit
        .map(|lim| {
            json!({
                "limit": lim,
                "used": used,
                "remaining": lim.saturating_sub(used),
            })
        });
    Ok(Json(json!({
        "dayKey": day_key,
        "proactive": {
            "limit": proactive_limit,
            "used": used,
            "remaining": proactive_limit.saturating_sub(used),
        },
        "interactive": interactive,
        "meteringHealthy": true,
        "notifications": {
            "maxPerHour": state.config.limits.max_notifications_per_hour,
            "usedThisHour": used_this_hour,
        }
    })))
}

async fn handle_get_dnd(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<DndState>, ApiError> {
    let _client = state.authenticate(&headers)?;
    Ok(Json(DndState::new(state.get_dnd())))
}

async fn handle_set_dnd(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<DndState>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Settings,
        ClientScope::Desktop,
        ClientScope::Admin,
    ]) {
        return Err(ApiError::forbidden("changing dnd requires settings scope"));
    }
    let parsed: DndUpdateRequest = read_json_typed(
        &state,
        body,
        MAX_BODY_BYTES,
        "boolean enabled or dnd required",
    )
    .await?;
    let Some(enabled) = parsed.enabled.or(parsed.dnd) else {
        return Err(ApiError::bad_request("boolean enabled or dnd required"));
    };

    state.set_dnd(enabled)?;
    let now_ms = state.clock.wall_utc_ms();
    state.audit.record_event(
        now_ms,
        AuditCategory::System,
        AuditKind::DndChanged,
        &client.client_id,
        None,
        None,
        None,
        None,
        Some(&json!({ "enabled": enabled, "dnd": enabled })),
    );
    let dnd_state = DndState::new(enabled);
    state.feed.publish(
        WS_EVENT_DND_CHANGED,
        serde_json::to_value(dnd_state).unwrap_or_else(|_| json!({})),
    );
    state.companion.policy_changed();
    if !enabled {
        state.scheduler.wake();
    }
    Ok(Json(dnd_state))
}

async fn handle_pair(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<PairResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Admin) {
        return Err(ApiError::forbidden("pairing requires admin scope"));
    }
    let req: PairRequest =
        read_json_typed(&state, body, MAX_BODY_BYTES, "invalid pair request").await?;
    if !is_valid_client_name(&req.name) {
        return Err(ApiError::bad_request("invalid client name"));
    }
    if req.scopes.len() > 200 {
        return Err(ApiError::bad_request("invalid or disallowed scopes"));
    }
    let mut scopes = Vec::new();
    for raw_scope in req.scopes.split(',') {
        let trimmed = raw_scope.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some(parsed) = ClientScope::parse(trimmed) else {
            return Err(ApiError::bad_request("invalid or disallowed scopes"));
        };
        if parsed == ClientScope::Admin {
            return Err(ApiError::bad_request("invalid or disallowed scopes"));
        }
        if !scopes.iter().any(|s| s == trimmed) {
            scopes.push(trimmed.to_string());
        }
    }
    if scopes.is_empty() {
        return Err(ApiError::bad_request("invalid or disallowed scopes"));
    }

    let token = generate_token();
    let client_id = generate_client_id();
    let now_ms = state.clock.wall_utc_ms();
    let record = ClientRecord {
        client_id: client_id.clone(),
        name: req.name.clone(),
        token_hash: hash_token(&token),
        scopes: scopes.clone(),
        created_at: format_utc_millis(now_ms),
        revoked_at: None,
    };

    {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        if req.unique_name == Some(true) {
            store.create_client_unique_name(&record)?;
        } else {
            store.create_client(&record)?;
        }
    }

    state.audit.record_event(
        now_ms,
        AuditCategory::Auth,
        AuditKind::ClientPaired,
        &client_id,
        None,
        None,
        None,
        None,
        Some(&json!({ "name": req.name, "scopes": scopes })),
    );

    Ok(Json(PairResponse {
        client_id,
        name: req.name,
        scopes,
        token,
    }))
}

async fn handle_list_clients(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<ClientListResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Admin,
        ClientScope::Desktop,
        ClientScope::Assistant,
    ]) {
        return Err(ApiError::forbidden(
            "listing clients requires desktop or admin scope",
        ));
    }
    let records = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        store.list_clients(false)?
    };
    let clients = records
        .into_iter()
        .filter(|r| !r.is_root())
        .map(|r| ClientInfo {
            last_seen_at: state.activity.get(&r.client_id),
            client_id: r.client_id,
            name: r.name,
            scopes: r.scopes,
            created_at: r.created_at,
            revoked_at: r.revoked_at,
        })
        .collect();
    Ok(Json(ClientListResponse { clients }))
}

async fn handle_revoke_body(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<RevokeResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Admin, ClientScope::Desktop]) {
        return Err(ApiError::forbidden(
            "revoking clients requires admin or desktop scope",
        ));
    }
    let req: RevokeRequest =
        read_json_typed(&state, body, MAX_BODY_BYTES, "clientId or name required").await?;
    execute_revoke(&state, &client, req)
}

async fn handle_revoke_path(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    Path(client_id): Path<String>,
) -> Result<Json<RevokeResponse>, ApiError> {
    if !is_valid_client_id(&client_id) {
        return Err(ApiError::not_found("not_found"));
    }
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Admin, ClientScope::Desktop]) {
        return Err(ApiError::forbidden(
            "revoking clients requires admin or desktop scope",
        ));
    }
    execute_revoke(&state, &client, RevokeRequest::by_client_id(client_id))
}

fn execute_revoke(
    state: &RuntimeInner,
    actor: &AuthedClient,
    req: RevokeRequest,
) -> Result<Json<RevokeResponse>, ApiError> {
    if req.client_id.is_none() && req.name.is_none() {
        return Err(ApiError::bad_request("clientId or name required"));
    }
    let now_ms = state.clock.wall_utc_ms();

    let (target, newly_revoked) = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        let target = if let Some(ref cid) = req.client_id {
            store.find_client(cid)?
        } else if let Some(ref name) = req.name {
            match store.find_active_client_by_name(name)? {
                Some(c) => Some(c),
                None => store.find_latest_client_by_name(name)?,
            }
        } else {
            None
        };
        let Some(target) = target else {
            return Err(ApiError::not_found("unknown client"));
        };
        if target.is_root() || target.scopes.iter().any(|s| s == "admin") {
            return Err(ApiError::conflict("cannot revoke root identity"));
        }
        if !actor.has_scope(ClientScope::Admin) {
            let parsed_scopes = target.parsed_scopes();
            if parsed_scopes.len() != target.scopes.len()
                || !can_desktop_revoke(target.is_root(), &parsed_scopes)
            {
                return Err(ApiError::forbidden("desktop can only revoke external clients"));
            }
        }
        let was_active = target.is_active();
        if was_active {
            let now_iso = format_utc_millis(now_ms);
            store.revoke_client(&target.client_id, &now_iso)?;
        }
        (target, was_active)
    };

    if newly_revoked {
        state.audit.record_event(
            now_ms,
            AuditCategory::Auth,
            AuditKind::ClientRevoked,
            &target.client_id,
            None,
            None,
            None,
            None,
            Some(&json!({ "name": target.name, "by": actor.client_id })),
        );
    }

    // 吊销所有运行时会话资源（保留已安排的持久化提醒！）
    state.tickets.revoke_client(&target.client_id);
    state.ws.revoke_client(&target.client_id);
    state.expressions.revoke_client(&target.client_id);
    state.observations.revoke_client(&target.client_id);
    state.companion.revoke_client(&target.client_id);
    state.routine.revoke_client(&target.client_id);
    state.usage.revoke_client(&target.client_id);
    state.activity.remove(&target.client_id);

    Ok(Json(RevokeResponse {
        revoked: target.client_id,
        name: target.name,
    }))
}

async fn handle_ws_ticket(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<maneki_protocol::WsTicketResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Express,
        ClientScope::Desktop,
        ClientScope::Assistant,
    ]) {
        return Err(ApiError::forbidden(
            "ws ticket requires desktop, assistant, or express scope",
        ));
    }
    let origin = headers
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let issued = state.tickets.issue(
        TicketIdentity {
            client_id: client.client_id,
            origin,
            scopes: client.scopes,
        },
        state.clock.wall_utc_ms(),
    );
    Ok(Json(issued))
}

async fn handle_ws_upgrade(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    ws_upgrade: WebSocketUpgrade,
) -> Result<Response, ApiError> {
    let Some(permit) = state.ws.try_reserve_socket() else {
        return Err(ApiError::service_unavailable("ws_connection_limit"));
    };
    let origin = headers
        .get(ORIGIN)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    let hub = Arc::clone(&state.ws);
    Ok(ws_upgrade
        .max_frame_size(MAX_WS_FRAME_BYTES)
        .max_message_size(MAX_WS_FRAME_BYTES)
        .on_upgrade(move |socket| hub.handle_socket(socket, origin, permit)))
}

async fn handle_shutdown(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<ShutdownResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Admin) {
        return Err(ApiError::forbidden("shutdown requires admin scope"));
    }
    state.audit.record_event(
        state.clock.wall_utc_ms(),
        AuditCategory::System,
        AuditKind::RuntimeShutdownRequested,
        &client.client_id,
        None,
        None,
        None,
        None,
        None,
    );
    let tx = state.shutdown_tx.clone();
    tokio::spawn(async move {
        tokio::task::yield_now().await;
        let _ = tx.send(true);
    });
    Ok(Json(ShutdownResponse { stopping: true }))
}

// ---------------------------------------------------------------------------
// Observations & Briefing
// ---------------------------------------------------------------------------

async fn handle_observation_event(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<maneki_protocol::ObservationEventReceipt>), ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Observe,
        ClientScope::Desktop,
        ClientScope::Admin,
    ]) {
        return Err(ApiError::forbidden("observe scope required"));
    }
    let input: SessionObservationEventInput = read_json_typed(
        &state,
        body,
        MAX_OBSERVATION_EVENT_BYTES,
        "observation_report_invalid",
    )
    .await?;
    let receipt = state.observations.report_event(&client.client_id, input)?;
    Ok((StatusCode::ACCEPTED, Json(receipt)))
}

async fn handle_observation_sessions(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Observe,
        ClientScope::Desktop,
        ClientScope::Admin,
    ]) {
        return Err(ApiError::forbidden("observe scope required"));
    }
    let input: SessionSnapshotInput = read_json_typed(
        &state,
        body,
        MAX_BODY_BYTES,
        "observation_report_invalid",
    )
    .await?;
    state
        .observations
        .report_snapshot(&client.client_id, input)?;

    let mut resp = (
        StatusCode::ACCEPTED,
        Json(ObservationSessionsReceipt { accepted: true }),
    )
        .into_response();
    resp.headers_mut().insert(
        HeaderName::from_static("x-maneki-project-parent"),
        HeaderValue::from_static("1"),
    );
    resp.headers_mut().insert(
        HeaderName::from_static("x-maneki-focus-hint"),
        HeaderValue::from_static("1"),
    );
    resp.headers_mut().insert(
        HeaderName::from_static("x-maneki-wait-start"),
        HeaderValue::from_static("1"),
    );
    let _ = (HEADER_PROJECT_PARENT, HEADER_WAIT_START);
    Ok(resp)
}

async fn handle_observation_ack(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ObservationAckResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Desktop) {
        return Err(ApiError::forbidden("desktop scope required"));
    }
    let req: ObservationAckRequest = read_json_typed(
        &state,
        body,
        MAX_OBSERVATION_DISPOSITION_BYTES,
        "observation_report_invalid",
    )
    .await?;
    state.observations.acknowledge(&req)?;
    Ok(Json(ObservationAckResponse { acknowledged: true }))
}

async fn handle_observation_dismiss(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<ObservationDismissResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Desktop) {
        return Err(ApiError::forbidden("desktop scope required"));
    }
    let req: ObservationDismissRequest = read_json_typed(
        &state,
        body,
        MAX_OBSERVATION_DISPOSITION_BYTES,
        "observation_report_invalid",
    )
    .await?;
    state.observations.dismiss(&req)?;
    Ok(Json(ObservationDismissResponse { dismissed: true }))
}

async fn handle_briefing(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<WorkBriefing>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Briefing,
        ClientScope::Desktop,
        ClientScope::Assistant,
        ClientScope::Admin,
    ]) {
        return Err(ApiError::forbidden("briefing scope required"));
    }
    let time_zone = state.assistant.current_time_zone()?;
    let now_ms = state.clock.wall_utc_ms();
    let date = local_parts(now_ms, &time_zone)
        .ok_or_else(|| ApiError::service_unavailable("settings_invalid"))?
        .date;
    let (todos, more_todos) = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        store.due_todos(&date, MAX_BRIEFING_ITEMS)?
    };
    let obs = state.observations.briefing();
    Ok(Json(WorkBriefing {
        date,
        time_zone,
        todos,
        more_todos,
        waiting: obs.waiting,
        active_count: obs.active_count,
        online_sources: obs.online_sources,
        offline_sources: obs.offline_sources,
        partial_sessions: obs.partial_sessions,
    }))
}

// ---------------------------------------------------------------------------
// External Expressions (`/v1/expressions/*`)
// ---------------------------------------------------------------------------

async fn handle_get_expression_state(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<ExpressionStateResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Express,
        ClientScope::Desktop,
        ClientScope::Admin,
    ]) {
        return Err(ApiError::forbidden("express scope required"));
    }
    Ok(Json(ExpressionStateResponse {
        state: state.expressions.current(),
    }))
}

async fn handle_set_expression_state(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ExpressionStateResponse>), ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Express,
        ClientScope::Desktop,
        ClientScope::Admin,
    ]) {
        return Err(ApiError::forbidden("express scope required"));
    }
    let req: ExpressionStateRequest =
        read_json_typed(&state, body, MAX_BODY_BYTES, "invalid expression state").await?;
    if !is_canonical_uuid(&req.source_id) {
        return Err(ApiError::bad_request("sourceId must be a UUID"));
    }
    if !state
        .expressions
        .update(&client.client_id, &req.source_id, req.state)
    {
        return Err(ApiError::too_many_requests(
            "expression source limit reached",
        ));
    }
    Ok((
        StatusCode::ACCEPTED,
        Json(ExpressionStateResponse {
            state: state.expressions.current(),
        }),
    ))
}

async fn handle_expression_say(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ExpressionSayResponse>), ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Express,
        ClientScope::Desktop,
        ClientScope::Admin,
    ]) {
        return Err(ApiError::forbidden("express scope required"));
    }
    let req: ExpressionSayRequest =
        read_json_typed(&state, body, MAX_EXPRESSION_SAY_BYTES, "invalid say request").await?;
    if req.text.encode_utf16().count() > 160 {
        return Err(ApiError::bad_request("text exceeds 160 characters"));
    }
    if let Some(ttl) = req.ttl_ms {
        if !(2_000..=15_000).contains(&ttl) {
            return Err(ApiError::bad_request("ttlMs must be between 2000 and 15000"));
        }
    }
    let clean_text = sanitize_plain_text(&req.text, 160);
    if clean_text.is_empty() {
        return Err(ApiError::bad_request("text must not be empty"));
    }
    if !state.expressions.admit_say(&client.client_id) {
        return Err(ApiError::too_many_requests("expression_say_rate_limited"));
    }
    if state.get_dnd() {
        return Ok((
            StatusCode::ACCEPTED,
            Json(ExpressionSayResponse {
                accepted: false,
                suppressed: Some("dnd".to_string()),
                ttl_ms: None,
            }),
        ));
    }
    let ttl_ms = req.ttl_ms.unwrap_or(6_000);
    state.feed.publish(
        WS_EVENT_EXPRESSION_SAY,
        json!({
            "clientId": client.client_id,
            "sourceName": client.name,
            "text": clean_text,
            "ttlMs": ttl_ms,
        }),
    );
    Ok((
        StatusCode::ACCEPTED,
        Json(ExpressionSayResponse {
            accepted: true,
            suppressed: None,
            ttl_ms: Some(ttl_ms),
        }),
    ))
}

async fn handle_expression_play(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<ExpressionPlayResponse>), ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[
        ClientScope::Express,
        ClientScope::Desktop,
        ClientScope::Admin,
    ]) {
        return Err(ApiError::forbidden("express scope required"));
    }
    let req: ExpressionPlayRequest =
        read_json_typed(&state, body, MAX_EXPRESSION_PLAY_BYTES, "invalid action id").await?;
    if !is_valid_client_name(&req.action) {
        return Err(ApiError::bad_request("invalid action id"));
    }
    state.feed.publish(
        WS_EVENT_EXPRESSION_PLAY,
        json!({
            "clientId": client.client_id,
            "action": req.action,
        }),
    );
    Ok((
        StatusCode::ACCEPTED,
        Json(ExpressionPlayResponse {
            accepted: true,
            action: req.action,
        }),
    ))
}

// ---------------------------------------------------------------------------
// Single-shot & Recurring Agent Reminders
// ---------------------------------------------------------------------------

async fn handle_list_agent_reminders(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<crate::reminders::AgentReminderListResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Remind, ClientScope::Admin]) {
        return Err(ApiError::forbidden("remind scope required"));
    }
    let store = state.store.lock().expect("sqlite mutex poisoned");
    Ok(Json(list_agent_reminders(&store, &client.client_id)?))
}

async fn handle_create_agent_reminder(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<maneki_core::AgentReminderReceipt>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Remind, ClientScope::Admin]) {
        return Err(ApiError::forbidden("remind scope required"));
    }
    let raw = read_json_value(&state, body, MAX_REMINDER_BODY_BYTES).await?;
    let tz = state.assistant.current_time_zone()?;
    let (receipt, changed) = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        create_agent_reminder(&store, state.clock.as_ref(), &tz, &client.client_id, &raw)?
    };
    if changed {
        let rev = state
            .store
            .lock()
            .ok()
            .and_then(|s| s.assistant_revision().ok())
            .unwrap_or(0);
        state.feed.publish(
            maneki_protocol::WS_EVENT_ASSISTANT_CHANGED,
            json!({ "revision": rev }),
        );
        state.scheduler.wake();
    }
    Ok(Json(receipt))
}

async fn handle_cancel_agent_reminder(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<crate::reminders::AgentReminderCancelReceipt>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Remind, ClientScope::Admin]) {
        return Err(ApiError::forbidden("remind scope required"));
    }
    let raw = read_json_value(&state, body, MAX_REMINDER_BODY_BYTES).await?;
    let (receipt, changed) = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        cancel_agent_reminder(&store, &client.client_id, &client.client_id, &raw)?
    };
    if changed {
        let rev = state
            .store
            .lock()
            .ok()
            .and_then(|s| s.assistant_revision().ok())
            .unwrap_or(0);
        state.feed.publish(
            maneki_protocol::WS_EVENT_ASSISTANT_CHANGED,
            json!({ "revision": rev }),
        );
        state.scheduler.wake();
    }
    Ok(Json(receipt))
}

async fn handle_reschedule_agent_reminder(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<crate::reminders::AgentReminderRescheduleReceipt>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Remind, ClientScope::Admin]) {
        return Err(ApiError::forbidden("remind scope required"));
    }
    let raw = read_json_value(&state, body, MAX_REMINDER_BODY_BYTES).await?;
    let (receipt, changed) = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        reschedule_agent_reminder(
            &store,
            state.clock.as_ref(),
            &client.client_id,
            &client.client_id,
            &raw,
        )?
    };
    if changed {
        let rev = state
            .store
            .lock()
            .ok()
            .and_then(|s| s.assistant_revision().ok())
            .unwrap_or(0);
        state.feed.publish(
            maneki_protocol::WS_EVENT_ASSISTANT_CHANGED,
            json!({ "revision": rev }),
        );
        state.scheduler.wake();
    }
    Ok(Json(receipt))
}

async fn recurring_list(
    state: &RuntimeInner,
    headers: &HeaderMap,
    kind: RecurringKind,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(headers)?;
    if !client.has_any_scope(&[ClientScope::Remind, ClientScope::Admin]) {
        return Err(ApiError::forbidden("remind scope required"));
    }
    let store = state.store.lock().expect("sqlite mutex poisoned");
    let reminders = RecurringManager::new(kind).list(&store, state.clock.as_ref(), &client.client_id)?;
    Ok(Json(json!({ "reminders": reminders })))
}

async fn recurring_targets(
    state: &RuntimeInner,
    headers: &HeaderMap,
    kind: RecurringKind,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(headers)?;
    if !client.has_any_scope(&[ClientScope::Remind, ClientScope::Admin]) {
        return Err(ApiError::forbidden("remind scope required"));
    }
    let store = state.store.lock().expect("sqlite mutex poisoned");
    let reminders = RecurringManager::new(kind).list_reschedule_targets(
        &store,
        state.clock.as_ref(),
        &client.client_id,
    )?;
    Ok(Json(json!({ "reminders": reminders })))
}

async fn recurring_create(
    state: &RuntimeInner,
    headers: &HeaderMap,
    body: Body,
    kind: RecurringKind,
) -> Result<Json<crate::reminders::RecurringReminderReceipt>, ApiError> {
    let client = state.authenticate(headers)?;
    if !client.has_any_scope(&[ClientScope::Remind, ClientScope::Admin]) {
        return Err(ApiError::forbidden("remind scope required"));
    }
    let raw = read_json_value(state, body, MAX_REMINDER_BODY_BYTES).await?;
    let tz = state.assistant.current_time_zone()?;
    let receipt = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        RecurringManager::new(kind).create(&store, state.clock.as_ref(), &tz, &client.client_id, &raw)?
    };
    state.scheduler.wake();
    Ok(Json(receipt))
}

async fn recurring_cancel(
    state: &RuntimeInner,
    headers: &HeaderMap,
    body: Body,
    kind: RecurringKind,
) -> Result<Json<crate::reminders::RecurringCancelReceipt>, ApiError> {
    let client = state.authenticate(headers)?;
    if !client.has_any_scope(&[ClientScope::Remind, ClientScope::Admin]) {
        return Err(ApiError::forbidden("remind scope required"));
    }
    let raw = read_json_value(state, body, MAX_REMINDER_BODY_BYTES).await?;
    let receipt = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        RecurringManager::new(kind).cancel(&store, &client.client_id, &raw)?
    };
    state.scheduler.wake();
    Ok(Json(receipt))
}

async fn recurring_reschedule(
    state: &RuntimeInner,
    headers: &HeaderMap,
    body: Body,
    kind: RecurringKind,
) -> Result<Json<crate::reminders::RecurringRescheduleReceipt>, ApiError> {
    let client = state.authenticate(headers)?;
    if !client.has_any_scope(&[ClientScope::Remind, ClientScope::Admin]) {
        return Err(ApiError::forbidden("remind scope required"));
    }
    let raw = read_json_value(state, body, MAX_REMINDER_BODY_BYTES).await?;
    let (receipt, changed) = {
        let store = state.store.lock().expect("sqlite mutex poisoned");
        RecurringManager::new(kind).reschedule(
            &store,
            state.clock.as_ref(),
            &client.client_id,
            &client.client_id,
            &raw,
        )?
    };
    if changed {
        state.scheduler.wake();
    }
    Ok(Json(receipt))
}

async fn admin_recurring_list(
    state: &RuntimeInner,
    headers: &HeaderMap,
    body: Body,
    kind: RecurringKind,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(headers)?;
    if !client.has_scope(ClientScope::Admin) {
        return Err(ApiError::forbidden("admin scope required"));
    }
    let map = read_json_object(state, body, MAX_REMINDER_BODY_BYTES).await?;
    let target_id = resolve_admin_target_client(state, map.get("name"))?;
    let store = state.store.lock().expect("sqlite mutex poisoned");
    let reminders = RecurringManager::new(kind).list(&store, state.clock.as_ref(), &target_id)?;
    Ok(Json(json!({ "reminders": reminders })))
}

async fn admin_recurring_cancel(
    state: &RuntimeInner,
    headers: &HeaderMap,
    body: Body,
    kind: RecurringKind,
) -> Result<Json<crate::reminders::RecurringCancelReceipt>, ApiError> {
    let client = state.authenticate(headers)?;
    if !client.has_scope(ClientScope::Admin) {
        return Err(ApiError::forbidden("admin scope required"));
    }
    let mut map = read_json_object(state, body, MAX_REMINDER_BODY_BYTES).await?;
    let name_val = map.remove("name");
    let target_id = resolve_admin_target_client(state, name_val.as_ref())?;
    let store = state.store.lock().expect("sqlite mutex poisoned");
    let receipt = RecurringManager::new(kind).cancel(&store, &target_id, &Value::Object(map))?;
    state.scheduler.wake();
    Ok(Json(receipt))
}

fn resolve_admin_target_client(
    state: &RuntimeInner,
    name_val: Option<&Value>,
) -> Result<String, ApiError> {
    let name = name_val
        .and_then(Value::as_str)
        .filter(|s| is_valid_client_name(s))
        .ok_or_else(|| ApiError::bad_request("invalid client name"))?;
    let store = state.store.lock().expect("sqlite mutex poisoned");
    let target = match store.find_active_client_by_name(name)? {
        Some(c) => Some(c),
        None => store.find_latest_client_by_name(name)?,
    };
    let Some(t) = target else {
        return Err(ApiError::not_found("unknown client"));
    };
    Ok(t.client_id)
}

async fn handle_list_daily(State(s): State<Arc<RuntimeInner>>, h: HeaderMap) -> Result<Json<Value>, ApiError> {
    recurring_list(&s, &h, RecurringKind::Daily).await
}
async fn handle_create_daily(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringReminderReceipt>, ApiError> {
    recurring_create(&s, &h, b, RecurringKind::Daily).await
}
async fn handle_cancel_daily(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringCancelReceipt>, ApiError> {
    recurring_cancel(&s, &h, b, RecurringKind::Daily).await
}
async fn handle_reschedule_daily(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringRescheduleReceipt>, ApiError> {
    recurring_reschedule(&s, &h, b, RecurringKind::Daily).await
}
async fn handle_targets_daily(State(s): State<Arc<RuntimeInner>>, h: HeaderMap) -> Result<Json<Value>, ApiError> {
    recurring_targets(&s, &h, RecurringKind::Daily).await
}
async fn handle_list_weekday(State(s): State<Arc<RuntimeInner>>, h: HeaderMap) -> Result<Json<Value>, ApiError> {
    recurring_list(&s, &h, RecurringKind::Weekday).await
}
async fn handle_create_weekday(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringReminderReceipt>, ApiError> {
    recurring_create(&s, &h, b, RecurringKind::Weekday).await
}
async fn handle_cancel_weekday(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringCancelReceipt>, ApiError> {
    recurring_cancel(&s, &h, b, RecurringKind::Weekday).await
}
async fn handle_reschedule_weekday(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringRescheduleReceipt>, ApiError> {
    recurring_reschedule(&s, &h, b, RecurringKind::Weekday).await
}
async fn handle_targets_weekday(State(s): State<Arc<RuntimeInner>>, h: HeaderMap) -> Result<Json<Value>, ApiError> {
    recurring_targets(&s, &h, RecurringKind::Weekday).await
}
async fn handle_list_weekly(State(s): State<Arc<RuntimeInner>>, h: HeaderMap) -> Result<Json<Value>, ApiError> {
    recurring_list(&s, &h, RecurringKind::Weekly).await
}
async fn handle_create_weekly(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringReminderReceipt>, ApiError> {
    recurring_create(&s, &h, b, RecurringKind::Weekly).await
}
async fn handle_cancel_weekly(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringCancelReceipt>, ApiError> {
    recurring_cancel(&s, &h, b, RecurringKind::Weekly).await
}
async fn handle_reschedule_weekly(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringRescheduleReceipt>, ApiError> {
    recurring_reschedule(&s, &h, b, RecurringKind::Weekly).await
}
async fn handle_targets_weekly(State(s): State<Arc<RuntimeInner>>, h: HeaderMap) -> Result<Json<Value>, ApiError> {
    recurring_targets(&s, &h, RecurringKind::Weekly).await
}
async fn handle_admin_list_daily(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<Value>, ApiError> {
    admin_recurring_list(&s, &h, b, RecurringKind::Daily).await
}
async fn handle_admin_cancel_daily(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringCancelReceipt>, ApiError> {
    admin_recurring_cancel(&s, &h, b, RecurringKind::Daily).await
}
async fn handle_admin_list_weekday(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<Value>, ApiError> {
    admin_recurring_list(&s, &h, b, RecurringKind::Weekday).await
}
async fn handle_admin_cancel_weekday(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringCancelReceipt>, ApiError> {
    admin_recurring_cancel(&s, &h, b, RecurringKind::Weekday).await
}
async fn handle_admin_list_weekly(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<Value>, ApiError> {
    admin_recurring_list(&s, &h, b, RecurringKind::Weekly).await
}
async fn handle_admin_cancel_weekly(State(s): State<Arc<RuntimeInner>>, h: HeaderMap, b: Body) -> Result<Json<crate::reminders::RecurringCancelReceipt>, ApiError> {
    admin_recurring_cancel(&s, &h, b, RecurringKind::Weekly).await
}

// ---------------------------------------------------------------------------
// Assistant Routes (`/v1/assistant/*`)
// ---------------------------------------------------------------------------

async fn handle_assistant_snapshot(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Result<Response, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    match uri.query() {
        None | Some("") => {
            let snap = state.assistant.full_snapshot()?;
            Ok((StatusCode::OK, Json(snap)).into_response())
        }
        Some("view=sessions") => {
            let sessions = state.assistant.session_snapshot();
            Ok((StatusCode::OK, Json(sessions)).into_response())
        }
        Some(_) => Err(ApiError::bad_request("snapshot_view_invalid")),
    }
}

async fn handle_assistant_history(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let mut before: Option<i64> = None;
    if let Some(q) = uri.query() {
        for pair in q.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            if k == "before" {
                let parsed = v
                    .parse::<i64>()
                    .map_err(|_| ApiError::bad_request("cursor_invalid"))?;
                before = Some(parsed);
            }
        }
    }
    Ok(Json(state.assistant.history(before)?))
}

async fn handle_assistant_get_settings(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<maneki_protocol::AssistantSettingsView>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    Ok(Json(state.assistant.settings_view()?))
}

async fn handle_assistant_put_settings(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<maneki_protocol::AssistantSettingsView>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    if !client.has_settings_access() {
        return Err(ApiError::forbidden("settings_scope_required"));
    }
    let map = read_json_object(&state, body, MAX_BODY_BYTES).await?;
    Ok(Json(state.assistant.update_settings(&map)?))
}

async fn handle_assistant_chat(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let map = read_json_object(&state, body, MAX_BODY_BYTES).await?;
    Ok(Json(state.assistant.submit_chat(&client.client_id, &map)?))
}

async fn handle_assistant_chat_status(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    Path(request_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    Ok(Json(
        state
            .assistant
            .get_chat_request(&client.client_id, &request_id)?,
    ))
}

async fn handle_assistant_mutations(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let map = read_json_object(&state, body, MAX_BODY_BYTES).await?;
    if map.get("action").and_then(Value::as_str) == Some("companion.snooze")
        && !client.has_settings_access()
    {
        return Err(ApiError::forbidden("settings_scope_required"));
    }
    Ok(Json(
        state.assistant.apply_mutation(&client.client_id, &map)?,
    ))
}

async fn handle_assistant_clear_preview(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let map = read_json_object(&state, body, MAX_BODY_BYTES).await?;
    Ok(Json(
        state.assistant.preview_clear(&client.client_id, &map)?,
    ))
}

async fn handle_assistant_clear(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let map = read_json_object(&state, body, MAX_BODY_BYTES).await?;
    Ok(Json(
        state.assistant.execute_clear(&client.client_id, &map)?,
    ))
}

// ---------------------------------------------------------------------------
// Companion Routes (`/v1/assistant/companion/*`)
// ---------------------------------------------------------------------------

async fn handle_companion_status(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<maneki_core::CompanionStatus>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_assistant_access() {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    Ok(Json(state.companion.status()?))
}

async fn handle_companion_acquire(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<maneki_core::CompanionLease>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Assistant) {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let req: CompanionAcquireRequest = read_json_typed(
        &state,
        body,
        MAX_COMPANION_BODY_BYTES,
        "companion_request_invalid",
    )
    .await?;
    Ok(Json(state.companion.acquire(&client.client_id, &req)?))
}

async fn handle_companion_renew(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<maneki_core::CompanionLease>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Assistant) {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let req: CompanionRenewRequest = read_json_typed(
        &state,
        body,
        MAX_COMPANION_BODY_BYTES,
        "companion_request_invalid",
    )
    .await?;
    Ok(Json(state.companion.renew(&client.client_id, &req)?))
}

async fn handle_companion_release(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Assistant) {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let req: CompanionReleaseRequest = read_json_typed(
        &state,
        body,
        MAX_COMPANION_BODY_BYTES,
        "companion_request_invalid",
    )
    .await?;
    state.companion.release(&client.client_id, &req)?;
    Ok(Json(json!({ "released": true })))
}

async fn handle_companion_say(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<maneki_core::CompanionSayResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Assistant) {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let req: CompanionSayRequest = read_json_typed(
        &state,
        body,
        MAX_COMPANION_BODY_BYTES,
        "companion_request_invalid",
    )
    .await?;
    Ok(Json(state.companion.say(&client.client_id, &req)?))
}

async fn handle_companion_ack(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<Json<Value>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Assistant) {
        return Err(ApiError::forbidden("assistant_scope_required"));
    }
    let req: CompanionAckRequest = read_json_typed(
        &state,
        body,
        MAX_COMPANION_BODY_BYTES,
        "companion_request_invalid",
    )
    .await?;
    state.companion.ack(&client.client_id, &req)?;
    Ok(Json(json!({ "recorded": true })))
}

// ---------------------------------------------------------------------------
// Routine & Weather Routes
// ---------------------------------------------------------------------------

async fn handle_routine_get(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Result<Json<maneki_core::RoutineView>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Desktop, ClientScope::Admin]) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    if uri.query().is_some_and(|q| !q.is_empty()) {
        return Err(ApiError::bad_request("routine_invalid"));
    }
    Ok(Json(state.routine.view()))
}

async fn handle_routine_put(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Body,
) -> Result<Json<maneki_core::RoutineView>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Desktop, ClientScope::Admin]) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    if uri.query().is_some_and(|q| !q.is_empty()) {
        return Err(ApiError::bad_request("routine_invalid"));
    }
    let map = read_json_object(&state, body, MAX_ROUTINE_BODY_BYTES).await?;
    if !state.is_client_active(&client.client_id) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    let updated = state.routine.update(&client.client_id, &map)?;
    Ok(Json(updated))
}

async fn handle_weather_search(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Body,
) -> Result<Json<Vec<maneki_core::WeatherPlace>>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Desktop, ClientScope::Admin]) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    if uri.query().is_some_and(|q| !q.is_empty()) {
        return Err(ApiError::bad_request("routine_invalid"));
    }
    let map = read_json_object(&state, body, MAX_ROUTINE_BODY_BYTES).await?;
    if !state.is_client_active(&client.client_id) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    let cities = state.routine.search(&client.client_id, &map).await?;
    if !state.is_client_active(&client.client_id) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    Ok(Json(cities))
}

async fn handle_weather_refresh(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
    body: Body,
) -> Result<Json<maneki_core::RoutineView>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Desktop, ClientScope::Admin]) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    if uri.query().is_some_and(|q| !q.is_empty()) {
        return Err(ApiError::bad_request("routine_invalid"));
    }
    let map = read_json_object(&state, body, MAX_ROUTINE_BODY_BYTES).await?;
    if !state.is_client_active(&client.client_id) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    let view = state.routine.refresh(&client.client_id, &map).await?;
    if !state.is_client_active(&client.client_id) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    Ok(Json(view))
}

// ---------------------------------------------------------------------------
// v3 Audit & Diagnostics Routes (§10.4)
// ---------------------------------------------------------------------------

async fn handle_audit_list(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    uri: axum::http::Uri,
) -> Result<Json<AuditListResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Desktop, ClientScope::Admin]) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }

    let mut limit: Option<usize> = None;
    let mut kind: Option<AuditFilterKind> = None;
    if let Some(q) = uri.query() {
        for pair in q.split('&').filter(|p| !p.is_empty()) {
            let (k, v) = pair
                .split_once('=')
                .ok_or_else(|| ApiError::bad_request("audit_query_invalid"))?;
            match k {
                "limit" => {
                    if limit.is_some() {
                        return Err(ApiError::bad_request("audit_query_invalid"));
                    }
                    let n = v
                        .parse::<usize>()
                        .map_err(|_| ApiError::bad_request("audit_query_invalid"))?;
                    if n == 0 || n > MAX_AUDIT_LIST_LIMIT {
                        return Err(ApiError::bad_request("audit_query_invalid"));
                    }
                    limit = Some(n);
                }
                "kind" => {
                    if kind.is_some() {
                        return Err(ApiError::bad_request("audit_query_invalid"));
                    }
                    let parsed = match v {
                        "all" => AuditFilterKind::All,
                        "session" => AuditFilterKind::Session,
                        "drop" => AuditFilterKind::Drop,
                        "auth" => AuditFilterKind::Auth,
                        "reminder" => AuditFilterKind::Reminder,
                        "system" => AuditFilterKind::System,
                        _ => return Err(ApiError::bad_request("audit_query_invalid")),
                    };
                    kind = Some(parsed);
                }
                _ => return Err(ApiError::bad_request("audit_query_invalid")),
            }
        }
    }

    let effective_limit = limit.unwrap_or(maneki_protocol::DEFAULT_AUDIT_LIST_LIMIT);
    let category = kind.unwrap_or_default().to_category();
    let entries = state.audit.recent(effective_limit, category);
    Ok(Json(AuditListResponse { entries }))
}

async fn handle_diagnostics(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<maneki_protocol::DiagnosticsResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_any_scope(&[ClientScope::Desktop, ClientScope::Admin]) {
        return Err(ApiError::forbidden("desktop_scope_required"));
    }
    let uptime_seconds = state
        .clock
        .monotonic_ms()
        .saturating_sub(state.started_mono_ms)
        / 1000;
    let ws_clients = state.ws.active_count();
    let obs_diag = state.observations.diagnostics();
    let store = state.store.lock().expect("sqlite mutex poisoned");
    let diag = build_diagnostics_response(
        &state.version,
        state.mode,
        state.bound_port,
        uptime_seconds,
        &store,
        ws_clients,
        obs_diag,
        &state.activity,
        &state.hook_diagnostics,
    );
    Ok(Json(diag))
}

// ---------------------------------------------------------------------------
// Usage Routes (`/v1/usage/*`)
// ---------------------------------------------------------------------------

async fn handle_usage_providers(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
) -> Result<Json<UsageProvidersResponse>, ApiError> {
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Desktop) {
        return Err(ApiError::forbidden("desktop scope required"));
    }
    Ok(Json(UsageProvidersResponse {
        providers: state.usage.list_configs(),
    }))
}

async fn handle_usage_put_config(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    Path(raw_provider): Path<String>,
    body: Body,
) -> Result<Json<UsageConfigResponse>, ApiError> {
    let Some(provider) = UsageProviderId::parse(&raw_provider).filter(|p| p.is_api_provider())
    else {
        return Err(ApiError::not_found("not_found"));
    };
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Desktop) {
        return Err(ApiError::forbidden("desktop scope required"));
    }
    let raw_obj = read_json_object(&state, body, MAX_USAGE_CONFIG_BYTES).await?;
    for key in raw_obj.keys() {
        if !matches!(key.as_str(), "apiKey" | "region" | "targetBalance") {
            return Err(ApiError::bad_request("unknown_usage_config_field"));
        }
    }
    let req: UsageConfigUpdateRequest =
        serde_json::from_value(Value::Object(raw_obj))
            .map_err(|_| ApiError::bad_request("invalid_usage_config"))?;
    let patch = UsageProviderConfigPatch {
        api_key: req.api_key,
        region: req.region,
        target_balance: req.target_balance,
    };
    let config = state.usage.update_config(provider, patch)?;
    Ok(Json(UsageConfigResponse { config }))
}

async fn handle_usage_delete_config(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    Path(raw_provider): Path<String>,
) -> Result<Json<UsageConfigResponse>, ApiError> {
    let Some(provider) = UsageProviderId::parse(&raw_provider).filter(|p| p.is_api_provider())
    else {
        return Err(ApiError::not_found("not_found"));
    };
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Desktop) {
        return Err(ApiError::forbidden("desktop scope required"));
    }
    let config = state.usage.delete_config(provider)?;
    Ok(Json(UsageConfigResponse { config }))
}

async fn handle_usage_get(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    Path(raw_provider): Path<String>,
) -> Result<Json<crate::usage::UsageResponseView>, ApiError> {
    let Some(provider) = UsageProviderId::parse(&raw_provider) else {
        return Err(ApiError::not_found("not_found"));
    };
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Desktop) {
        return Err(ApiError::forbidden("desktop scope required"));
    }
    Ok(Json(state.usage.current(provider)))
}

async fn handle_usage_refresh(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    Path(raw_provider): Path<String>,
) -> Result<Json<crate::usage::UsageResponseView>, ApiError> {
    let Some(provider) = UsageProviderId::parse(&raw_provider) else {
        return Err(ApiError::not_found("not_found"));
    };
    if provider == UsageProviderId::ClaudeCode {
        return Err(ApiError::not_found("not_found"));
    }
    let client = state.authenticate(&headers)?;
    if !client.has_scope(ClientScope::Desktop) {
        return Err(ApiError::forbidden("desktop scope required"));
    }
    Ok(Json(state.usage.refresh(provider).await?))
}

async fn handle_claude_usage_report(
    State(state): State<Arc<RuntimeInner>>,
    headers: HeaderMap,
    body: Body,
) -> Result<(StatusCode, Json<maneki_protocol::ClaudeUsageReportResponse>), ApiError> {
    let client = state.authenticate(&headers)?;
    if client.name != CLAUDE_CODE_USAGE_CLIENT || !client.has_scope(ClientScope::Observe) {
        return Err(ApiError::forbidden("Claude Code usage reporter required"));
    }
    let raw = read_json_value(&state, body, MAX_CLAUDE_USAGE_REPORT_BYTES).await?;
    // 等待读取请求体期间，来源可能已被撤销
    if !state.is_client_active(&client.client_id) {
        return Err(ApiError::unauthorized("invalid or revoked token"));
    }
    state.usage.report_claude_usage(&client.client_id, &raw)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(maneki_protocol::ClaudeUsageReportResponse { ok: true }),
    ))
}

async fn handle_not_found() -> ApiError {
    ApiError::not_found("not_found")
}
