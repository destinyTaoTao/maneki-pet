//! `maneki-protocol` — Maneki v3 线协议 DTO、v2 兼容 HMAC 身份证明、本地凭证编解码与同连接单套接字传输。
//!
//! 关键不变量：
//! - 所有 HTTP/WS 传输严格限定 `127.0.0.1:<port>`，拒绝重定向与非回环地址；
//! - Bearer 令牌仅在同 TCP 连接完成 `/v1/health` HMAC-SHA256 身份证明校验后发送；
//! - 同步客户端（[`sync_client`]）完全零 Tokio 依赖，支撑 `< 15 ms` `maneki hook` 快速路径；
//! - 异步客户端与 WebSocket 订阅（[`async_client`]）由可选 Feature `async-client`（默认开启）提供。

pub use maneki_core as core;

#[cfg(feature = "async-client")]
pub mod async_client;
pub mod dto;
pub mod error;
pub mod files;
pub mod hmac;
pub mod http1;
pub mod sync_client;

#[cfg(feature = "async-client")]
pub use async_client::{
    AsyncAdminClient, AsyncAdminTransport, AsyncLoopbackTransport, AsyncManekiClient,
    WsEventClient, DEFAULT_WS_AUTH_TIMEOUT, MAX_WS_FRAME_BYTES,
};
pub use dto::{
    ApiErrorResponse, AssistantChangedPayload, AssistantMessage, AssistantMessageRole,
    AssistantSessionsViewResponse, AssistantSettingsView, AssistantSnapshotResponse,
    AuditFilterKind, AuditListQuery, AuditListResponse, ClaudeUsageReportRequest,
    ClaudeUsageReportResponse, ClientInfo, ClientListResponse, DesktopDiagnosticsMetrics,
    DiagnosticsExportBundle, DiagnosticsResponse, DndState, DndUpdateRequest,
    ExpressionPlayPayload, ExpressionPlayRequest, ExpressionPlayResponse, ExpressionSayPayload,
    ExpressionSayRequest, ExpressionSayResponse, ExpressionStatePayload, ExpressionStateRequest,
    ExpressionStateResponse, HealthResponse, HookDropReason, HookDropRecord, HostDetectionStatus,
    IdentityResponse, ObservationAckRequest, ObservationAckResponse, ObservationDismissRequest,
    ObservationDismissResponse, ObservationEventReceipt, ObservationReportMeta,
    ObservationSessionsReceipt, ObservationsDiagnostics, PairRequest, PairResponse,
    PairedClientsDiagnostics, RevokeRequest, RevokeResponse, RuntimeMode, ShutdownResponse,
    SqliteDiagnostics, TestPingPayload, TypedWsEvent, UsageConfigResponse,
    UsageConfigUpdateRequest, UsageProvidersResponse, WaitingClearedPayload,
    WaitingObservationPayload, WsClientMessage, WsRuntimeEvent, WsServerMessage, WsTicketResponse,
    CAPABILITY_AUDIT, CAPABILITY_DIAGNOSTICS, CAPABILITY_FOCUS_HINT, CAPABILITY_PROJECT_PARENT,
    CAPABILITY_TEST_PING, CAPABILITY_WAIT_START, DEFAULT_AUDIT_LIST_LIMIT, DEFAULT_LOOPBACK_HOST,
    DEFAULT_RUNTIME_PORT, DIAGNOSTICS_EXPORT_SCHEMA, HEADER_CHALLENGE, HEADER_CLIENT_ID,
    HEADER_FOCUS_HINT, HEADER_PROJECT_PARENT, HEADER_WAIT_START, MAX_AUDIT_LIST_LIMIT,
    MAX_EXPORT_AUDIT_ENTRIES, PROTOCOL_VERSION, TRIAL_RUNTIME_PORT, V3_CAPABILITIES,
    WS_EVENT_ASSISTANT_CHANGED, WS_EVENT_ASSISTANT_COMPANION,
    WS_EVENT_ASSISTANT_OBSERVATIONS_CHANGED, WS_EVENT_ASSISTANT_REMINDER, WS_EVENT_DND_CHANGED,
    WS_EVENT_EXPRESSION_PLAY, WS_EVENT_EXPRESSION_SAY, WS_EVENT_EXPRESSION_STATE,
    WS_EVENT_OBSERVATIONS_TEST_PING, WS_EVENT_OBSERVATIONS_WAITING,
    WS_EVENT_OBSERVATIONS_WAITING_CLEARED,
};
pub use error::ProtocolError;
pub use files::{
    format_loopback_base_url, is_valid_installation_executable, parse_loopback_base_url,
    AssistantControlAction, AssistantControlResponse, AssistantRuntimeState, InstallationRecord,
    PairedClientCredential, RootToken, RootTokenFile, INSTALLATION_PROTOCOL_VERSION,
    INSTALLATION_SCHEMA_VERSION, MAX_ASSISTANT_CONTROL_JSON_BYTES, MAX_CREDENTIAL_FILE_BYTES,
    MAX_INSTALLATION_FILE_BYTES, MAX_ROOT_TOKEN_FILE_BYTES,
};
pub use hmac::{
    check_host_header, check_origin_header, client_identity_proof,
    client_identity_proof_from_token, constant_time_eq, generate_challenge, generate_client_id,
    generate_instance_id, generate_token, generate_ws_ticket, hash_token, is_valid_challenge,
    is_valid_client_id, is_valid_hex64, is_valid_instance_id, is_valid_token, parse_bearer_header,
    runtime_identity_proof, verify_client_identity_proof, verify_client_identity_proof_with_token,
    verify_runtime_identity_proof, verify_token_hash, CLIENT_PROOF_DOMAIN, RUNTIME_IDENTITY_DOMAIN,
};
pub use http1::{HttpMethod, HttpResponse, MAX_HTTP_HEADERS, MAX_HTTP_HEADER_BYTES};
pub use sync_client::{
    has_optional_observation_fields, strip_optional_observation_fields, BodyBuilder,
    LoopbackTransportConfig, ObservationCapabilities, SyncAdminClient, SyncAdminTransport,
    SyncLoopbackTransport, SyncManekiClient, Transport, VerifiedHealth, DEFAULT_HOOK_TIMEOUT,
    DEFAULT_MAX_RESPONSE_BYTES, DEFAULT_SYNC_TIMEOUT, MAX_HEALTH_RESPONSE_BYTES,
    SNAPSHOT_MAX_RESPONSE_BYTES,
};
