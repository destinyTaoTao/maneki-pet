//! Maneki v2 + v3 线协议 DTO（HTTP `/v1/*`、WebSocket `/v1/events`、审计与脱敏诊断导出）。

use std::collections::BTreeMap;
use std::fmt;

use maneki_core::{
    redact_for_audit, redact_json_value, AgentUsageWindow, AppearanceMode, AuditCategory,
    AuditEvent, ClientScope, CompanionPreferences, CompanionReference, ObservationHost,
    ObservedSession, PersonalReminder, PersonalTodo, PetState, SessionObservationSource,
    UsageProviderConfigSummary, UsageRegion,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ProtocolError;

// ---------------------------------------------------------------------------
// Protocol & Header Constants
// ---------------------------------------------------------------------------

/// 协议版本号（保持与 v2 兼容）。
pub const PROTOCOL_VERSION: u32 = 2;

/// 唯一允许绑定的本机回环地址。
pub const DEFAULT_LOOPBACK_HOST: &str = "127.0.0.1";

/// 日用版默认回环端口。
pub const DEFAULT_RUNTIME_PORT: u16 = 18100;

/// 并行试用模式默认回环端口（`--native-trial`）。
pub const TRIAL_RUNTIME_PORT: u16 = 18110;

/// 能力与身份校验请求/响应头名称常量。
pub const HEADER_FOCUS_HINT: &str = "X-Maneki-Focus-Hint";
pub const HEADER_PROJECT_PARENT: &str = "X-Maneki-Project-Parent";
pub const HEADER_WAIT_START: &str = "X-Maneki-Wait-Start";
pub const HEADER_CLIENT_ID: &str = "X-Maneki-Client-Id";
pub const HEADER_CHALLENGE: &str = "X-Maneki-Challenge";

/// v3 `GET /v1/health` 能力协商标识常量（见 `docs/architecture.md §10.2`）。
pub const CAPABILITY_FOCUS_HINT: &str = "focus-hint";
pub const CAPABILITY_WAIT_START: &str = "wait-start";
pub const CAPABILITY_PROJECT_PARENT: &str = "project-parent";
pub const CAPABILITY_AUDIT: &str = "audit";
pub const CAPABILITY_DIAGNOSTICS: &str = "diagnostics";
pub const CAPABILITY_TEST_PING: &str = "test-ping";

/// v3 Runtime 默认声明的能力集合。
pub const V3_CAPABILITIES: &[&str] = &[
    CAPABILITY_FOCUS_HINT,
    CAPABILITY_WAIT_START,
    CAPABILITY_PROJECT_PARENT,
    CAPABILITY_AUDIT,
    CAPABILITY_DIAGNOSTICS,
    CAPABILITY_TEST_PING,
];

/// 脱敏诊断导出文件 schema 标识（`docs/architecture.md §10.4`）。
pub const DIAGNOSTICS_EXPORT_SCHEMA: &str = "maneki-diagnostics-v1";

/// 脱敏诊断导出中最多携带的近期审计条数。
pub const MAX_EXPORT_AUDIT_ENTRIES: usize = 50;

/// `GET /v1/assistant/audit` 默认及最大查询条数。
pub const DEFAULT_AUDIT_LIST_LIMIT: usize = 50;
pub const MAX_AUDIT_LIST_LIMIT: usize = 200;

// ---------------------------------------------------------------------------
// Health, Identity & Errors
// ---------------------------------------------------------------------------

/// `GET /v1/health` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
    pub protocol_version: u32,
    pub instance_id: String,
    /// 管理会话同 socket HMAC 证明（v2 键名 `identityProof`，反序列化兼容 `proof`）。
    #[serde(default, skip_serializing_if = "Option::is_none", alias = "proof")]
    pub identity_proof: Option<String>,
    /// 已配对客户端同 socket HMAC 证明（v2 键名 `clientProof`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_proof: Option<String>,
    /// 可选回环监听端口（用于诊断展示；证明计算仍始终使用客户端实际连接端口）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_port: Option<u16>,
    /// v3 能力协商列表（见 `docs/architecture.md §10.2`）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Vec<String>>,
}

impl HealthResponse {
    /// 判断 `capabilities` 列表中是否包含指定能力。
    pub fn has_capability(&self, capability: &str) -> bool {
        self.capabilities
            .as_ref()
            .is_some_and(|caps| caps.iter().any(|c| c == capability))
    }
}

/// `GET /v1/identity` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityResponse {
    pub client_id: String,
    pub name: String,
    pub scopes: Vec<String>,
}

/// 统一错误 JSON 载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ApiErrorResponse {
    pub error: String,
}

// ---------------------------------------------------------------------------
// Pairing, Client Management, WS Ticket, DND & Shutdown
// ---------------------------------------------------------------------------

/// `POST /v1/pair` 请求（与 v2 `http-api.ts` 一致，`scopes` 为逗号分隔字符串）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairRequest {
    pub name: String,
    pub scopes: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unique_name: Option<bool>,
}

impl PairRequest {
    /// 从 `ClientScope` 列表构造配对请求。
    pub fn from_scopes(
        name: impl Into<String>,
        scopes: &[ClientScope],
        unique_name: Option<bool>,
    ) -> Self {
        let joined = scopes
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join(",");
        Self {
            name: name.into(),
            scopes: joined,
            unique_name,
        }
    }
}

/// `POST /v1/pair` 响应（`Debug` 脱敏 `token`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairResponse {
    pub client_id: String,
    pub name: String,
    pub scopes: Vec<String>,
    pub token: String,
}

impl fmt::Debug for PairResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairResponse")
            .field("client_id", &self.client_id)
            .field("name", &self.name)
            .field("scopes", &self.scopes)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

/// `GET /v1/clients` 与诊断中的脱敏客户端记录（绝不含 `token` 或 `tokenHash`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientInfo {
    pub client_id: String,
    pub name: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub revoked_at: Option<String>,
    /// v3 诊断可选内存态最近活跃时间戳（UTC 毫秒）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen_at: Option<i64>,
}

/// `GET /v1/clients` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientListResponse {
    pub clients: Vec<ClientInfo>,
}

/// `POST /v1/clients/revoke` 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevokeRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl RevokeRequest {
    pub fn by_client_id(client_id: impl Into<String>) -> Self {
        Self {
            client_id: Some(client_id.into()),
            name: None,
        }
    }

    pub fn by_name(name: impl Into<String>) -> Self {
        Self {
            client_id: None,
            name: Some(name.into()),
        }
    }
}

/// `POST /v1/clients/revoke` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevokeResponse {
    pub revoked: String,
    pub name: String,
}

/// `POST /v1/ws-ticket` 响应（`Debug` 脱敏一次性票据）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsTicketResponse {
    pub ticket: String,
    pub expires_at_ms: i64,
}

impl fmt::Debug for WsTicketResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WsTicketResponse")
            .field("ticket", &"[REDACTED]")
            .field("expires_at_ms", &self.expires_at_ms)
            .finish()
    }
}

/// `GET/POST /v1/dnd` 响应与 `dnd.changed` 事件载荷。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DndState {
    pub enabled: bool,
    pub dnd: bool,
}

impl DndState {
    pub const fn new(enabled: bool) -> Self {
        Self {
            enabled,
            dnd: enabled,
        }
    }
}

/// `POST /v1/dnd` 请求体。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DndUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dnd: Option<bool>,
}

impl DndUpdateRequest {
    pub const fn new(enabled: bool) -> Self {
        Self {
            enabled: Some(enabled),
            dnd: Some(enabled),
        }
    }
}

/// `POST /v1/shutdown` 响应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShutdownResponse {
    pub stopping: bool,
}

// ---------------------------------------------------------------------------
// Observations & Assistant Snapshot DTOs
// ---------------------------------------------------------------------------

/// `POST /v1/observations/event` 回执（同时兼容常规事件与 v3 `testPing: true` 回执）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationEventReceipt {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<ObservedSession>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_ping: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received_at: Option<i64>,
}

/// `POST /v1/observations/sessions` 回执。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationSessionsReceipt {
    pub accepted: bool,
}

/// `POST /v1/observations/ack` 请求（强制要求 `selectionId` 防止误确认换轮后的新待答）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObservationAckRequest {
    pub selection_id: String,
    pub client_id: String,
    pub source_id: String,
    pub session_id: String,
    pub host: ObservationHost,
    pub sequence: u64,
}

/// `POST /v1/observations/ack` 响应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationAckResponse {
    pub acknowledged: bool,
}

/// `POST /v1/observations/dismiss` 请求（`selectionId` 可选以兼容旧版调用方）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ObservationDismissRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_id: Option<String>,
    pub client_id: String,
    pub source_id: String,
    pub session_id: String,
    pub host: ObservationHost,
    pub sequence: u64,
}

/// `POST /v1/observations/dismiss` 响应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationDismissResponse {
    pub dismissed: bool,
}

/// 最近一次观察上报元信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationReportMeta {
    pub host: ObservationHost,
    pub received_at: i64,
}

/// 助理消息角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssistantMessageRole {
    User,
    Assistant,
}

/// 助理快照中的消息记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessage {
    pub seq: u64,
    pub role: AssistantMessageRole,
    pub text: String,
    pub created_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_reference: Option<CompanionReference>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion_reference_unavailable: Option<bool>,
}

/// `GET /v1/assistant/settings` 与快照中的设置视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantSettingsView {
    pub schema_version: u32,
    pub version: u64,
    pub time_zone: String,
    pub persona: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion: Option<CompanionPreferences>,
}

/// `GET /v1/assistant/snapshot?view=sessions` 轻量守夜快照响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantSessionsViewResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_report: Option<ObservationReportMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observations: Option<Vec<SessionObservationSource>>,
}

/// `GET /v1/assistant/snapshot` 完整快照响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantSnapshotResponse {
    pub revision: u64,
    pub epoch: u64,
    pub settings: AssistantSettingsView,
    pub todos: Vec<PersonalTodo>,
    pub reminders: Vec<PersonalReminder>,
    pub messages: Vec<AssistantMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observation_report: Option<ObservationReportMeta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observations: Option<Vec<SessionObservationSource>>,
}

// ---------------------------------------------------------------------------
// External Expression DTOs (`/v1/expressions/*`)
// ---------------------------------------------------------------------------

/// `POST /v1/expressions/state` 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpressionStateRequest {
    pub source_id: String,
    pub state: PetState,
}

/// `GET/POST /v1/expressions/state` 响应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionStateResponse {
    pub state: PetState,
}

/// `POST /v1/expressions/say` 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpressionSayRequest {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u32>,
}

/// `POST /v1/expressions/say` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionSayResponse {
    pub accepted: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suppressed: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u32>,
}

/// `POST /v1/expressions/play` 请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExpressionPlayRequest {
    pub action: String,
}

/// `POST /v1/expressions/play` 响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionPlayResponse {
    pub accepted: bool,
    pub action: String,
}

// ---------------------------------------------------------------------------
// Usage DTOs (`/v1/usage/*`)
// ---------------------------------------------------------------------------

/// `GET /v1/usage/providers` 响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageProvidersResponse {
    pub providers: Vec<UsageProviderConfigSummary>,
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

/// `PUT /v1/usage/:provider/config` 请求（`Debug` 脱敏 `api_key`）。
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageConfigUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<UsageRegion>,
    #[serde(
        default,
        deserialize_with = "deserialize_double_option",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_balance: Option<Option<f64>>,
}

impl fmt::Debug for UsageConfigUpdateRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageConfigUpdateRequest")
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("region", &self.region)
            .field("target_balance", &self.target_balance)
            .finish()
    }
}

/// `PUT/DELETE /v1/usage/:provider/config` 响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageConfigResponse {
    pub config: UsageProviderConfigSummary,
}

/// `POST /v1/usage/claude-code/report` 请求。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClaudeUsageReportRequest {
    pub windows: Vec<AgentUsageWindow>,
}

/// `POST /v1/usage/claude-code/report` 响应。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClaudeUsageReportResponse {
    pub ok: bool,
}

// ---------------------------------------------------------------------------
// WebSocket `/v1/events` Messages
// ---------------------------------------------------------------------------

/// 已知 WebSocket 事件 `kind` 常量。
pub const WS_EVENT_OBSERVATIONS_WAITING: &str = "observations.waiting";
pub const WS_EVENT_OBSERVATIONS_WAITING_CLEARED: &str = "observations.waiting_cleared";
pub const WS_EVENT_OBSERVATIONS_TEST_PING: &str = "observations.test_ping";
pub const WS_EVENT_EXPRESSION_STATE: &str = "expression.state";
pub const WS_EVENT_EXPRESSION_SAY: &str = "expression.say";
pub const WS_EVENT_EXPRESSION_PLAY: &str = "expression.play";
pub const WS_EVENT_DND_CHANGED: &str = "dnd.changed";
pub const WS_EVENT_ASSISTANT_CHANGED: &str = "assistant.changed";
pub const WS_EVENT_ASSISTANT_OBSERVATIONS_CHANGED: &str = "assistant.observations_changed";
pub const WS_EVENT_ASSISTANT_COMPANION: &str = "assistant.companion";
pub const WS_EVENT_ASSISTANT_REMINDER: &str = "assistant.reminder";

/// 客户端发往 `/v1/events` 的首帧鉴权消息（`Debug` 脱敏票据）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsClientMessage {
    Auth { ticket: String },
}

impl fmt::Debug for WsClientMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Auth { .. } => f
                .debug_struct("Auth")
                .field("ticket", &"[REDACTED]")
                .finish(),
        }
    }
}

/// Runtime 推送的单条实时事件信封（对应 `events.ts::RuntimeEvent`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WsRuntimeEvent {
    pub event_id: String,
    pub occurred_at: String,
    pub kind: String,
    #[serde(default)]
    pub payload: Value,
}

/// 服务端从 `/v1/events` 推送的消息帧（对应 `ws.ts`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum WsServerMessage {
    Ready {
        #[serde(rename = "connectionId")]
        connection_id: String,
        #[serde(rename = "runtimeEpoch")]
        runtime_epoch: String,
    },
    Event {
        event: WsRuntimeEvent,
    },
}

/// `observations.waiting` 事件载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingObservationPayload {
    pub waiting_id: String,
    pub client_id: String,
    pub source_id: String,
    pub host: ObservationHost,
    pub project_name: String,
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selection_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    pub waiting_count: usize,
}

/// `observations.waiting_cleared` 事件载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitingClearedPayload {
    pub waiting_id: String,
    pub client_id: String,
    pub source_id: String,
    pub host: ObservationHost,
    pub session_id: String,
    pub waiting_count: usize,
}

/// `observations.test_ping` 临时通路验证事件载荷（§10.5）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TestPingPayload {
    pub host: ObservationHost,
    pub client_id: String,
    pub received_at: i64,
}

/// `expression.state` 事件载荷。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionStatePayload {
    pub state: PetState,
}

/// `expression.say` 事件载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionSayPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_name: Option<String>,
    pub text: String,
    pub ttl_ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `expression.play` 事件载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExpressionPlayPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    pub action: String,
}

/// `assistant.changed` 事件载荷。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantChangedPayload {
    pub revision: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routine: Option<bool>,
}

/// 强类型 WebSocket 事件分发视图（未知事件平滑回退 `Unknown`，保持向前兼容）。
#[derive(Debug, Clone, PartialEq)]
pub enum TypedWsEvent {
    ObservationsWaiting(WaitingObservationPayload),
    ObservationsWaitingCleared(WaitingClearedPayload),
    ObservationsTestPing(TestPingPayload),
    ExpressionState(ExpressionStatePayload),
    ExpressionSay(ExpressionSayPayload),
    ExpressionPlay(ExpressionPlayPayload),
    DndChanged(DndState),
    AssistantChanged(AssistantChangedPayload),
    AssistantObservationsChanged,
    Unknown { kind: String, payload: Value },
}

impl WsRuntimeEvent {
    /// 将通用事件信封解析为强类型变体。
    pub fn parse_typed(&self) -> Result<TypedWsEvent, ProtocolError> {
        let typed = match self.kind.as_str() {
            WS_EVENT_OBSERVATIONS_WAITING => {
                TypedWsEvent::ObservationsWaiting(serde_json::from_value(self.payload.clone())?)
            }
            WS_EVENT_OBSERVATIONS_WAITING_CLEARED => TypedWsEvent::ObservationsWaitingCleared(
                serde_json::from_value(self.payload.clone())?,
            ),
            WS_EVENT_OBSERVATIONS_TEST_PING => {
                TypedWsEvent::ObservationsTestPing(serde_json::from_value(self.payload.clone())?)
            }
            WS_EVENT_EXPRESSION_STATE => {
                TypedWsEvent::ExpressionState(serde_json::from_value(self.payload.clone())?)
            }
            WS_EVENT_EXPRESSION_SAY => {
                TypedWsEvent::ExpressionSay(serde_json::from_value(self.payload.clone())?)
            }
            WS_EVENT_EXPRESSION_PLAY => {
                TypedWsEvent::ExpressionPlay(serde_json::from_value(self.payload.clone())?)
            }
            WS_EVENT_DND_CHANGED => {
                TypedWsEvent::DndChanged(serde_json::from_value(self.payload.clone())?)
            }
            WS_EVENT_ASSISTANT_CHANGED => {
                TypedWsEvent::AssistantChanged(serde_json::from_value(self.payload.clone())?)
            }
            WS_EVENT_ASSISTANT_OBSERVATIONS_CHANGED => TypedWsEvent::AssistantObservationsChanged,
            _ => TypedWsEvent::Unknown {
                kind: self.kind.clone(),
                payload: self.payload.clone(),
            },
        };
        Ok(typed)
    }
}

// ---------------------------------------------------------------------------
// v3 Observability, Audit & Privacy-Safe Diagnostics Export (§10.4)
// ---------------------------------------------------------------------------

/// `GET /v1/assistant/audit?kind=...` 分类过滤参数。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditFilterKind {
    #[default]
    All,
    Session,
    Drop,
    Auth,
    Reminder,
    System,
}

impl AuditFilterKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Session => "session",
            Self::Drop => "drop",
            Self::Auth => "auth",
            Self::Reminder => "reminder",
            Self::System => "system",
        }
    }

    pub const fn to_category(self) -> Option<AuditCategory> {
        match self {
            Self::All => None,
            Self::Session => Some(AuditCategory::Session),
            Self::Drop => Some(AuditCategory::Drop),
            Self::Auth => Some(AuditCategory::Auth),
            Self::Reminder => Some(AuditCategory::Reminder),
            Self::System => Some(AuditCategory::System),
        }
    }
}

/// `GET /v1/assistant/audit` 查询参数。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditListQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<AuditFilterKind>,
}

impl AuditListQuery {
    /// 校验查询范围并返回规范化 `(limit, category)`。
    pub fn resolve(&self) -> Result<(usize, Option<AuditCategory>), ProtocolError> {
        let limit = self.limit.unwrap_or(DEFAULT_AUDIT_LIST_LIMIT);
        if limit == 0 || limit > MAX_AUDIT_LIST_LIMIT {
            return Err(ProtocolError::InvalidFile(format!(
                "audit limit must be in 1..={MAX_AUDIT_LIST_LIMIT}, got {limit}"
            )));
        }
        let category = self.kind.unwrap_or_default().to_category();
        Ok((limit, category))
    }

    /// 构造带查询参数的请求路径。
    pub fn to_request_path(&self) -> Result<String, ProtocolError> {
        let (limit, _) = self.resolve()?;
        let kind = self.kind.unwrap_or_default();
        Ok(format!(
            "/v1/assistant/audit?limit={limit}&kind={}",
            kind.as_str()
        ))
    }
}

/// `GET /v1/assistant/audit` 响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditListResponse {
    pub entries: Vec<AuditEvent>,
}

/// Runtime 运行模式枚举（见 `docs/architecture.md §10.4`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuntimeMode {
    Standard,
    Trial,
    Portable,
}

/// SQLite 诊断摘要。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqliteDiagnostics {
    pub schema_version: u32,
    pub healthy: bool,
}

/// 已配对客户端脱敏统计与列表。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedClientsDiagnostics {
    pub active_count: usize,
    pub revoked_count: usize,
    pub items: Vec<ClientInfo>,
}

/// 守夜观察状态统计。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservationsDiagnostics {
    pub online_sources: usize,
    pub offline_sources: usize,
    pub active_sessions: usize,
    pub waiting_sessions: usize,
}

/// Hook 丢弃原因固定枚举（见 `docs/architecture.md §6`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookDropReason {
    InputTooLarge,
    InvalidInput,
    MissingCredential,
    ReportFailed,
}

/// 单个宿主最近一次无正文丢弃记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HookDropRecord {
    /// UTC ISO-8601 时间戳。
    pub at: String,
    pub reason: HookDropReason,
}

/// `GET /v1/assistant/diagnostics` 响应（见 `docs/architecture.md §10.4`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsResponse {
    pub schema_version: u32,
    pub version: String,
    pub protocol_version: u32,
    pub capabilities: Vec<String>,
    pub mode: RuntimeMode,
    pub bound_port: u16,
    pub uptime_seconds: u64,
    pub memory_private_bytes: u64,
    pub sqlite: SqliteDiagnostics,
    pub ws_clients: usize,
    pub paired_clients: PairedClientsDiagnostics,
    pub observations: ObservationsDiagnostics,
    pub hook_drops: BTreeMap<String, Option<HookDropRecord>>,
}

/// 宿主本地探测线索枚举（`detect_watchdog_hosts`，不含任何路径或内容）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostDetectionStatus {
    Command,
    Settings,
    Unknown,
}

/// 桌面只读诊断指标（随脱敏诊断导出一起打包，不含任何路径、凭证或正文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DesktopDiagnosticsMetrics {
    pub hotkey_status: String,
    pub desktop_memory_private_bytes: u64,
    pub process_tree_memory_private_bytes: u64,
    pub dpi_scale_percent: u32,
    pub appearance_mode: AppearanceMode,
    pub selected_pack_id: String,
    pub detected_hosts: BTreeMap<String, HostDetectionStatus>,
}

/// 隐私安全诊断导出包（`schema: "maneki-diagnostics-v1"`，严格零密钥/令牌/路径/正文）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsExportBundle {
    pub schema: String,
    pub exported_at: String,
    pub runtime: DiagnosticsResponse,
    pub recent_audit: Vec<AuditEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop: Option<DesktopDiagnosticsMetrics>,
}

impl DiagnosticsExportBundle {
    /// 构造经强制隐私脱敏与条数截断（≤ 50 条审计）的诊断导出包。
    pub fn new_redacted(
        exported_at: impl Into<String>,
        mut runtime: DiagnosticsResponse,
        recent_audit: Vec<AuditEvent>,
        desktop: Option<DesktopDiagnosticsMetrics>,
    ) -> Self {
        runtime.version = redact_for_audit(&runtime.version);
        for item in &mut runtime.paired_clients.items {
            item.name = redact_for_audit(&item.name);
        }
        let scrubbed_audit: Vec<AuditEvent> = recent_audit
            .into_iter()
            .take(MAX_EXPORT_AUDIT_ENTRIES)
            .map(|e| {
                AuditEvent::new_redacted(
                    e.id,
                    e.occurred_at,
                    e.category,
                    e.kind,
                    &e.subject,
                    e.host.as_deref(),
                    e.phase.as_deref(),
                    e.reason.as_deref(),
                    e.latency_ms,
                    e.detail.as_ref(),
                )
            })
            .collect();
        let scrubbed_desktop = desktop.map(|mut d| {
            d.hotkey_status = redact_for_audit(&d.hotkey_status);
            d.selected_pack_id = redact_for_audit(&d.selected_pack_id);
            d
        });
        Self {
            schema: DIAGNOSTICS_EXPORT_SCHEMA.to_string(),
            exported_at: redact_for_audit(&exported_at.into()),
            runtime,
            recent_audit: scrubbed_audit,
            desktop: scrubbed_desktop,
        }
    }

    /// 序列化为二次递归脱敏的格式化 JSON 字符串（确保任何嵌套字段也不含敏感键、令牌或绝对路径）。
    pub fn to_redacted_json_string(&self) -> Result<String, ProtocolError> {
        let value = serde_json::to_value(self)?;
        let scrubbed = redact_json_value(&value);
        Ok(serde_json::to_string_pretty(&scrubbed)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maneki_core::AuditKind;
    use serde_json::json;

    #[test]
    fn health_response_deserializes_v2_and_v3_shapes() {
        let v2_json = r#"{
            "status": "ok",
            "version": "0.2.0-alpha.10",
            "protocolVersion": 2,
            "instanceId": "rt-AbCdEf012345",
            "clientProof": "975233ddb7708b8fcfbbdc1035b86e5eb965adfe41fbc2b80a7fc077e57592da"
        }"#;
        let parsed: HealthResponse = serde_json::from_str(v2_json).unwrap();
        assert_eq!(parsed.protocol_version, 2);
        assert!(parsed.client_proof.is_some());
        assert!(parsed.identity_proof.is_none());
        assert!(!parsed.has_capability(CAPABILITY_TEST_PING));

        let v3_json = r#"{
            "status": "ok",
            "version": "0.3.0-alpha.1",
            "protocolVersion": 2,
            "instanceId": "rt-AbCdEf012345",
            "identityProof": "da674734824bebd964d45b75593cfb4e4bb3ef8cbe7e086f48a315755c6d3b11",
            "boundPort": 18100,
            "capabilities": ["focus-hint", "audit", "diagnostics", "test-ping"]
        }"#;
        let parsed_v3: HealthResponse = serde_json::from_str(v3_json).unwrap();
        assert_eq!(parsed_v3.bound_port, Some(18100));
        assert!(parsed_v3.has_capability(CAPABILITY_AUDIT));
        assert!(parsed_v3.has_capability(CAPABILITY_TEST_PING));
    }

    #[test]
    fn pair_request_uses_comma_separated_scopes_and_optional_unique_name() {
        let req = PairRequest::from_scopes(
            "my-bot",
            &[ClientScope::Express, ClientScope::Briefing, ClientScope::Remind],
            Some(true),
        );
        let val = serde_json::to_value(&req).unwrap();
        assert_eq!(
            val,
            json!({
                "name": "my-bot",
                "scopes": "express,briefing,remind",
                "uniqueName": true
            })
        );
    }

    #[test]
    fn observation_ack_requires_selection_id_while_dismiss_keeps_it_optional() {
        let missing_selection = r#"{
            "clientId": "client-0123456789ab",
            "sourceId": "hook-codex",
            "sessionId": "s-1",
            "host": "codex",
            "sequence": 1
        }"#;
        assert!(serde_json::from_str::<ObservationAckRequest>(missing_selection).is_err());
        let dismiss: ObservationDismissRequest = serde_json::from_str(missing_selection).unwrap();
        assert!(dismiss.selection_id.is_none());

        let with_selection = r#"{
            "selectionId": "sel-123",
            "clientId": "client-0123456789ab",
            "sourceId": "hook-codex",
            "sessionId": "s-1",
            "host": "codex",
            "sequence": 1
        }"#;
        let ack: ObservationAckRequest = serde_json::from_str(with_selection).unwrap();
        assert_eq!(ack.selection_id, "sel-123");
    }

    #[test]
    fn ws_messages_match_v2_and_v3_frames() {
        let auth = WsClientMessage::Auth {
            ticket: "secret-ticket-value".to_string(),
        };
        assert!(!format!("{auth:?}").contains("secret-ticket"));
        assert_eq!(
            serde_json::to_value(&auth).unwrap(),
            json!({"type": "auth", "ticket": "secret-ticket-value"})
        );

        let ready: WsServerMessage = serde_json::from_str(
            r#"{"type":"ready","connectionId":"conn-1","runtimeEpoch":"epoch-1"}"#,
        )
        .unwrap();
        assert!(matches!(
            ready,
            WsServerMessage::Ready {
                ref connection_id,
                ref runtime_epoch
            } if connection_id == "conn-1" && runtime_epoch == "epoch-1"
        ));

        let ping_frame: WsServerMessage = serde_json::from_str(
            r#"{
                "type": "event",
                "event": {
                    "eventId": "evt-7",
                    "occurredAt": "2026-12-30T10:00:00.000Z",
                    "kind": "observations.test_ping",
                    "payload": {
                        "host": "codex",
                        "clientId": "client-0123456789ab",
                        "receivedAt": 1767088800000
                    }
                }
            }"#,
        )
        .unwrap();
        let WsServerMessage::Event { event } = ping_frame else {
            panic!("expected event frame");
        };
        assert!(matches!(
            event.parse_typed().unwrap(),
            TypedWsEvent::ObservationsTestPing(TestPingPayload {
                host: ObservationHost::Codex,
                received_at: 1767088800000,
                ..
            })
        ));
    }

    #[test]
    fn diagnostics_export_bundle_enforces_schema_cap_and_zero_secrets() {
        let mut drops = BTreeMap::new();
        drops.insert(
            "codex".to_string(),
            Some(HookDropRecord {
                at: "2026-12-30T10:00:00Z".to_string(),
                reason: HookDropReason::InputTooLarge,
            }),
        );
        let runtime = DiagnosticsResponse {
            schema_version: 1,
            version: "0.3.0-alpha.1".to_string(),
            protocol_version: 2,
            capabilities: V3_CAPABILITIES.iter().map(|s| (*s).to_string()).collect(),
            mode: RuntimeMode::Standard,
            bound_port: 18100,
            uptime_seconds: 120,
            memory_private_bytes: 9_437_184,
            sqlite: SqliteDiagnostics {
                schema_version: 6,
                healthy: true,
            },
            ws_clients: 1,
            paired_clients: PairedClientsDiagnostics {
                active_count: 1,
                revoked_count: 0,
                items: vec![ClientInfo {
                    client_id: "client-0123456789ab".to_string(),
                    name: "codex-watchdog".to_string(),
                    scopes: vec!["observe".to_string()],
                    created_at: "2026-12-30T09:00:00Z".to_string(),
                    revoked_at: None,
                    last_seen_at: Some(1_767_088_800_000),
                }],
            },
            observations: ObservationsDiagnostics {
                online_sources: 1,
                offline_sources: 0,
                active_sessions: 2,
                waiting_sessions: 1,
            },
            hook_drops: drops,
        };

        // 构造包含敏感泄漏尝试的 60 条审计，验证截断至 50 条且彻底脱敏
        let mut audit = Vec::new();
        for i in 0..60 {
            audit.push(AuditEvent {
                id: format!("evt-{i}"),
                occurred_at: 1_767_088_800_000 + i,
                category: AuditCategory::Auth,
                kind: AuditKind::ClientPaired,
                subject: r#"Bearer super_secret_token at C:\Users\alice\clients\bot.json"#.to_string(),
                host: Some("codex".to_string()),
                phase: None,
                reason: None,
                latency_ms: Some(11),
                detail: Some(json!({
                    "token": "LEAKED_TOKEN",
                    "apiKey": "sk-ant-1234567890123456",
                    "prompt": "do not leak prompt",
                    "cwd": r"C:\Users\alice\secret-repo",
                    "pid": 12345,
                    "scopeCount": 1
                })),
            });
        }

        let mut detected = BTreeMap::new();
        detected.insert("codex".to_string(), HostDetectionStatus::Command);
        let desktop = DesktopDiagnosticsMetrics {
            hotkey_status: "primary".to_string(),
            desktop_memory_private_bytes: 15_000_000,
            process_tree_memory_private_bytes: 24_500_000,
            dpi_scale_percent: 125,
            appearance_mode: AppearanceMode::Auto,
            selected_pack_id: "starlight-neko".to_string(),
            detected_hosts: detected,
        };

        let bundle = DiagnosticsExportBundle::new_redacted(
            "2026-12-30T10:05:00Z",
            runtime,
            audit,
            Some(desktop),
        );
        assert_eq!(bundle.schema, DIAGNOSTICS_EXPORT_SCHEMA);
        assert_eq!(bundle.recent_audit.len(), MAX_EXPORT_AUDIT_ENTRIES);

        let exported = bundle.to_redacted_json_string().unwrap();
        assert!(exported.contains("\"schema\": \"maneki-diagnostics-v1\""));
        assert!(!exported.contains("LEAKED_TOKEN"));
        assert!(!exported.contains("super_secret_token"));
        assert!(!exported.contains("sk-ant-"));
        assert!(!exported.contains("do not leak prompt"));
        assert!(!exported.contains("alice"));
        assert!(!exported.contains("\"pid\""));
        assert!(exported.contains("\"scopeCount\": 1"));
    }

    #[test]
    fn usage_config_update_target_balance_distinguishes_omitted_null_and_value() {
        // 1. 缺省省略 -> None，序列化后不出现 targetBalance 键
        let omitted: UsageConfigUpdateRequest = serde_json::from_str(r#"{}"#).unwrap();
        assert_eq!(omitted.target_balance, None);
        let omitted_val = serde_json::to_value(&omitted).unwrap();
        assert_eq!(omitted_val, json!({}));
        assert_eq!(
            serde_json::from_value::<UsageConfigUpdateRequest>(omitted_val).unwrap(),
            omitted
        );

        // 2. 显式 null -> Some(None)，序列化后保留 `"targetBalance": null`
        let cleared: UsageConfigUpdateRequest =
            serde_json::from_str(r#"{"targetBalance":null}"#).unwrap();
        assert_eq!(cleared.target_balance, Some(None));
        let cleared_val = serde_json::to_value(&cleared).unwrap();
        assert_eq!(cleared_val, json!({"targetBalance": null}));
        assert_eq!(
            serde_json::from_value::<UsageConfigUpdateRequest>(cleared_val).unwrap(),
            cleared
        );

        // 3. 显式数值 -> Some(Some(50.0))，序列化往返一致
        let set_val: UsageConfigUpdateRequest =
            serde_json::from_str(r#"{"targetBalance":50.0}"#).unwrap();
        assert_eq!(set_val.target_balance, Some(Some(50.0)));
        let encoded = serde_json::to_value(&set_val).unwrap();
        assert_eq!(encoded, json!({"targetBalance": 50.0}));
        assert_eq!(
            serde_json::from_value::<UsageConfigUpdateRequest>(encoded).unwrap(),
            set_val
        );
    }
}
