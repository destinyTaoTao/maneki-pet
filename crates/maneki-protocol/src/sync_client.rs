//! 零 Tokio 同步单连接回环 HTTP/1.1 传输与客户端（`< 15 ms` `maneki hook` 快速路径）。
//!
//! 核心安全保证：
//! 1. 仅允许连接 `127.0.0.1:<port>`，拒绝一切非回环地址与 HTTP 重定向；
//! 2. 每次业务请求先在同一条 `std::net::TcpStream` 上发送 `GET /v1/health` + 随机 challenge；
//! 3. 恒定时间校验 HMAC-SHA256 身份证明与 `instanceId`；任意核验失败立即关闭连接，
//!    **Bearer 令牌绝不会被写入套接字**；
//! 4. 校验通过后在**完全相同的 `TcpStream`** 上携带 `Authorization: Bearer <token>` 与
//!    `Connection: close` 发送业务请求，全程遵守统一截止时间（默认 ≤ 1.5s）与响应上限（256 KiB）。

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::path::Path;
use std::time::{Duration, Instant};

use maneki_core::{
    PetState, SessionObservationEventInput, SessionSnapshotInput, WorkBriefing,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::dto::{
    ApiErrorResponse, AssistantSessionsViewResponse, AssistantSnapshotResponse, AuditListQuery,
    AuditListResponse, ClientListResponse, DiagnosticsResponse, DndState, DndUpdateRequest,
    ExpressionPlayRequest, ExpressionPlayResponse, ExpressionSayRequest, ExpressionSayResponse,
    ExpressionStateRequest, ExpressionStateResponse, HealthResponse, IdentityResponse,
    ObservationAckRequest, ObservationAckResponse, ObservationDismissRequest,
    ObservationDismissResponse, ObservationEventReceipt, ObservationSessionsReceipt, PairRequest,
    PairResponse, RevokeRequest, RevokeResponse, ShutdownResponse, WsTicketResponse,
    HEADER_CHALLENGE, HEADER_CLIENT_ID, HEADER_FOCUS_HINT, HEADER_PROJECT_PARENT,
    HEADER_WAIT_START, PROTOCOL_VERSION,
};
use crate::error::ProtocolError;
use crate::files::{parse_loopback_base_url, PairedClientCredential, RootToken};
use crate::hmac::{
    generate_challenge, is_valid_instance_id, verify_client_identity_proof_with_token,
    verify_runtime_identity_proof,
};
use crate::http1::{
    read_http1_response, remaining_timeout, write_http1_request, HttpMethod, HttpResponse,
};

/// Hook 快速路径默认整体超时（1.5 秒，严格不阻塞宿主）。
pub const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_millis(1_500);
/// 常规同步请求默认超时（3 秒）。
pub const DEFAULT_SYNC_TIMEOUT: Duration = Duration::from_millis(3_000);
/// `/v1/health` 响应正文上限（4 KiB）。
pub const MAX_HEALTH_RESPONSE_BYTES: usize = 4 * 1024;
/// 常规业务响应默认正文上限（256 KiB）。
pub const DEFAULT_MAX_RESPONSE_BYTES: usize = 256 * 1024;
/// 完整助理快照响应上限（640 KiB，与 v2 `transport.ts` 对齐）。
pub const SNAPSHOT_MAX_RESPONSE_BYTES: usize = 640 * 1024;

/// 已通过同连接 HMAC 证明校验的健康检查结果及协商出的响应头能力。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedHealth {
    pub health: HealthResponse,
    pub headers: BTreeMap<String, String>,
    pub bound_port: u16,
}

impl VerifiedHealth {
    /// 按大小写不敏感读取 `/v1/health` 响应头。
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// Runtime 是否在本次 `/v1/health` 响应头中声明支持 `focusHint`（`x-maneki-focus-hint: 1`）。
    pub fn supports_focus_hint(&self) -> bool {
        self.header(HEADER_FOCUS_HINT)
            .is_some_and(|v| v.trim() == "1")
    }

    /// Runtime 是否声明支持 `projectParent`（`x-maneki-project-parent: 1`）。
    pub fn supports_project_parent(&self) -> bool {
        self.header(HEADER_PROJECT_PARENT)
            .is_some_and(|v| v.trim() == "1")
    }

    /// Runtime 是否声明支持 `waitStartSequence`（`x-maneki-wait-start: 1`）。
    pub fn supports_wait_start(&self) -> bool {
        self.header(HEADER_WAIT_START)
            .is_some_and(|v| v.trim() == "1")
    }

    /// Runtime 是否在 v3 `capabilities` 数组中声明了指定能力。
    pub fn has_capability(&self, cap: &str) -> bool {
        self.health.has_capability(cap)
    }
}

/// 快照上报响应头携带的能力标志集合（用于 `POST /v1/observations/sessions`）。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ObservationCapabilities {
    pub focus_hint: bool,
    pub project_parent: bool,
    pub wait_start: bool,
}

impl ObservationCapabilities {
    pub fn from_response(resp: &HttpResponse) -> Self {
        Self {
            focus_hint: resp.has_capability_header(HEADER_FOCUS_HINT),
            project_parent: resp.has_capability_header(HEADER_PROJECT_PARENT),
            wait_start: resp.has_capability_header(HEADER_WAIT_START),
        }
    }
}

/// 同连接验证完成后用于按能力头动态构建请求体的回调类型（保持 `Transport` 对象安全）。
pub type BodyBuilder<'a> =
    &'a mut dyn FnMut(&VerifiedHealth) -> Result<Option<Vec<u8>>, ProtocolError>;

/// 统一客户端传输抽象（对象安全，支持单元测试注入 Mock 传输）。
pub trait Transport: Send + Sync {
    /// 先在同一回环连接完成健康检查与 HMAC 证明，再构造并发送已鉴权请求。
    fn exchange_verified(
        &self,
        method: HttpMethod,
        path: &str,
        build_body: BodyBuilder<'_>,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, ProtocolError>;

    /// 发送固定可选字节体的已鉴权请求。
    fn exchange(
        &self,
        method: HttpMethod,
        path: &str,
        body: Option<&[u8]>,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, ProtocolError> {
        let mut once = Some(body.map(<[u8]>::to_vec));
        let mut builder = |_: &VerifiedHealth| Ok(once.take().flatten());
        self.exchange_verified(method, path, &mut builder, max_response_bytes)
    }
}

/// 单连接传输配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoopbackTransportConfig {
    /// 单次完整往返（含连接、健康校验与业务请求）的整体截止时长。
    pub timeout: Duration,
    /// 默认响应正文上限字节数。
    pub max_response_bytes: usize,
}

impl LoopbackTransportConfig {
    /// 面向 `maneki hook` 快速路径的 1.5 秒配置。
    pub const fn for_hook() -> Self {
        Self {
            timeout: DEFAULT_HOOK_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

impl Default for LoopbackTransportConfig {
    fn default() -> Self {
        Self {
            timeout: DEFAULT_SYNC_TIMEOUT,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

/// 零 Tokio 同步单连接客户端传输（使用已配对客户端凭证与 `maneki-client-proof-v2`）。
#[derive(Debug, Clone)]
pub struct SyncLoopbackTransport {
    credential: PairedClientCredential,
    port: u16,
    config: LoopbackTransportConfig,
}

impl SyncLoopbackTransport {
    /// 从内存凭证构造传输（校验凭证与严格回环地址）。
    pub fn new(
        credential: PairedClientCredential,
        override_base_url: Option<&str>,
        config: LoopbackTransportConfig,
    ) -> Result<Self, ProtocolError> {
        credential.validate()?;
        let port = credential.resolve_port(override_base_url)?;
        Ok(Self {
            credential,
            port,
            config,
        })
    }

    /// 从磁盘凭证文件安全读取并构造传输（拒绝 `root-token` 与非回环 URL）。
    pub fn from_token_file(
        token_file: &Path,
        override_base_url: Option<&str>,
        config: LoopbackTransportConfig,
    ) -> Result<Self, ProtocolError> {
        let credential = PairedClientCredential::read_from_file(token_file)?;
        Self::new(credential, override_base_url, config)
    }

    pub fn credential(&self) -> &PairedClientCredential {
        &self.credential
    }

    pub const fn bound_port(&self) -> u16 {
        self.port
    }

    pub const fn config(&self) -> LoopbackTransportConfig {
        self.config
    }

    /// 仅执行单连接 `/v1/health` 与 HMAC 客户端证明验证（不发送 Bearer 令牌）。
    pub fn verify_health(&self) -> Result<VerifiedHealth, ProtocolError> {
        let deadline = Instant::now() + self.config.timeout;
        let (verified, _stream) = self.connect_and_verify(deadline)?;
        Ok(verified)
    }

    fn connect_and_verify(
        &self,
        deadline: Instant,
    ) -> Result<(VerifiedHealth, TcpStream), ProtocolError> {
        let mut stream = connect_loopback(self.port, deadline)?;
        let host_header = format!("127.0.0.1:{}", self.port);
        let challenge = generate_challenge();

        write_http1_request(
            &mut stream,
            HttpMethod::Get,
            "/v1/health",
            &host_header,
            &[
                (HEADER_CLIENT_ID, self.credential.client_id.as_str()),
                (HEADER_CHALLENGE, challenge.as_str()),
            ],
            None,
            true,
            deadline,
        )?;

        let (health_resp, kept_stream) =
            read_http1_response(stream, MAX_HEALTH_RESPONSE_BYTES, true, deadline)?;
        if health_resp.status != 200 {
            return Err(ProtocolError::HealthCheckFailed(health_resp.status));
        }
        let health: HealthResponse = serde_json::from_slice(&health_resp.body)?;
        if health.status != "ok" || health.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolError::IdentityVerificationFailed(
                "unexpected health status or protocolVersion".to_string(),
            ));
        }
        if health.instance_id != self.credential.instance_id {
            return Err(ProtocolError::IdentityVerificationFailed(
                "runtime instanceId mismatch".to_string(),
            ));
        }
        let proof = health.client_proof.as_deref().ok_or_else(|| {
            ProtocolError::IdentityVerificationFailed("missing clientProof".to_string())
        })?;
        if !verify_client_identity_proof_with_token(
            &self.credential.token,
            &self.credential.client_id,
            &challenge,
            &self.credential.instance_id,
            self.port,
            proof,
        ) {
            return Err(ProtocolError::IdentityVerificationFailed(
                "HMAC-SHA256 clientProof mismatch".to_string(),
            ));
        }

        let stream = kept_stream.ok_or(ProtocolError::ConnectionNotKeptAlive)?;
        Ok((
            VerifiedHealth {
                health,
                headers: health_resp.headers,
                bound_port: self.port,
            },
            stream,
        ))
    }
}

impl Transport for SyncLoopbackTransport {
    fn exchange_verified(
        &self,
        method: HttpMethod,
        path: &str,
        build_body: BodyBuilder<'_>,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, ProtocolError> {
        let deadline = Instant::now() + self.config.timeout;
        let (verified, mut stream) = self.connect_and_verify(deadline)?;

        // 只有在同连接 HMAC 证明通过后才构造并发送 Bearer 请求
        let payload = build_body(&verified)?;
        let host_header = format!("127.0.0.1:{}", self.port);
        let auth_header = format!("Bearer {}", self.credential.token);
        let limit = if max_response_bytes == 0 {
            self.config.max_response_bytes
        } else {
            max_response_bytes
        };

        write_http1_request(
            &mut stream,
            method,
            path,
            &host_header,
            &[("Authorization", auth_header.as_str())],
            payload.as_deref(),
            false,
            deadline,
        )?;

        let (resp, _) = read_http1_response(stream, limit, false, deadline)?;
        Ok(resp)
    }
}

/// 零 Tokio 同步单连接管理员传输（使用 `root-token` 与 `maneki-runtime-identity-v1`）。
#[derive(Debug, Clone)]
pub struct SyncAdminTransport {
    root_token: RootToken,
    port: u16,
    expected_instance_id: Option<String>,
    config: LoopbackTransportConfig,
}

impl SyncAdminTransport {
    /// 从根令牌与回环地址构造管理员传输。
    pub fn new(
        root_token: RootToken,
        base_url: &str,
        expected_instance_id: Option<String>,
        config: LoopbackTransportConfig,
    ) -> Result<Self, ProtocolError> {
        let port = parse_loopback_base_url(base_url)?;
        if let Some(ref inst) = expected_instance_id {
            if !is_valid_instance_id(inst) {
                return Err(ProtocolError::InvalidFile(
                    "invalid expected instanceId".to_string(),
                ));
            }
        }
        Ok(Self {
            root_token,
            port,
            expected_instance_id,
            config,
        })
    }

    pub const fn bound_port(&self) -> u16 {
        self.port
    }

    /// 仅校验本机 Runtime 管理员身份并返回 `VerifiedHealth`（不发送 root Bearer 令牌）。
    pub fn verify_health(&self) -> Result<VerifiedHealth, ProtocolError> {
        let deadline = Instant::now() + self.config.timeout;
        let (verified, _stream) = self.connect_and_verify(deadline)?;
        Ok(verified)
    }

    /// 在验证 Runtime 根身份后的同一 TCP 连接上，使用指定 Bearer 令牌（缺省为 root 令牌）发送请求。
    pub fn exchange_with_bearer(
        &self,
        method: HttpMethod,
        path: &str,
        body: Option<&[u8]>,
        bearer_override: Option<&str>,
        max_response_bytes: usize,
    ) -> Result<(VerifiedHealth, HttpResponse), ProtocolError> {
        let deadline = Instant::now() + self.config.timeout;
        let (verified, mut stream) = self.connect_and_verify(deadline)?;

        let token = bearer_override.unwrap_or_else(|| self.root_token.as_str());
        let host_header = format!("127.0.0.1:{}", self.port);
        let auth_header = format!("Bearer {token}");
        let limit = if max_response_bytes == 0 {
            self.config.max_response_bytes
        } else {
            max_response_bytes
        };

        write_http1_request(
            &mut stream,
            method,
            path,
            &host_header,
            &[("Authorization", auth_header.as_str())],
            body,
            false,
            deadline,
        )?;

        let (resp, _) = read_http1_response(stream, limit, false, deadline)?;
        Ok((verified, resp))
    }

    fn connect_and_verify(
        &self,
        deadline: Instant,
    ) -> Result<(VerifiedHealth, TcpStream), ProtocolError> {
        let mut stream = connect_loopback(self.port, deadline)?;
        let host_header = format!("127.0.0.1:{}", self.port);
        let challenge = generate_challenge();

        write_http1_request(
            &mut stream,
            HttpMethod::Get,
            "/v1/health",
            &host_header,
            &[(HEADER_CHALLENGE, challenge.as_str())],
            None,
            true,
            deadline,
        )?;

        let (health_resp, kept_stream) =
            read_http1_response(stream, MAX_HEALTH_RESPONSE_BYTES, true, deadline)?;
        if health_resp.status != 200 {
            return Err(ProtocolError::HealthCheckFailed(health_resp.status));
        }
        let health: HealthResponse = serde_json::from_slice(&health_resp.body)?;
        if health.status != "ok" || health.protocol_version != PROTOCOL_VERSION {
            return Err(ProtocolError::IdentityVerificationFailed(
                "unexpected health status or protocolVersion".to_string(),
            ));
        }
        if !is_valid_instance_id(&health.instance_id) {
            return Err(ProtocolError::IdentityVerificationFailed(
                "malformed instanceId in health response".to_string(),
            ));
        }
        if let Some(expected) = self.expected_instance_id.as_deref() {
            if health.instance_id != expected {
                return Err(ProtocolError::IdentityVerificationFailed(
                    "runtime instanceId mismatch".to_string(),
                ));
            }
        }
        let proof = health.identity_proof.as_deref().ok_or_else(|| {
            ProtocolError::IdentityVerificationFailed("missing identityProof".to_string())
        })?;
        if !verify_runtime_identity_proof(
            self.root_token.as_str(),
            &challenge,
            PROTOCOL_VERSION,
            &health.instance_id,
            self.port,
            proof,
        ) {
            return Err(ProtocolError::IdentityVerificationFailed(
                "HMAC-SHA256 identityProof mismatch".to_string(),
            ));
        }

        let stream = kept_stream.ok_or(ProtocolError::ConnectionNotKeptAlive)?;
        Ok((
            VerifiedHealth {
                health,
                headers: health_resp.headers,
                bound_port: self.port,
            },
            stream,
        ))
    }
}

impl Transport for SyncAdminTransport {
    fn exchange_verified(
        &self,
        method: HttpMethod,
        path: &str,
        build_body: BodyBuilder<'_>,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, ProtocolError> {
        let deadline = Instant::now() + self.config.timeout;
        let (verified, mut stream) = self.connect_and_verify(deadline)?;
        let payload = build_body(&verified)?;
        let host_header = format!("127.0.0.1:{}", self.port);
        let auth_header = format!("Bearer {}", self.root_token.as_str());
        let limit = if max_response_bytes == 0 {
            self.config.max_response_bytes
        } else {
            max_response_bytes
        };

        write_http1_request(
            &mut stream,
            method,
            path,
            &host_header,
            &[("Authorization", auth_header.as_str())],
            payload.as_deref(),
            false,
            deadline,
        )?;
        let (resp, _) = read_http1_response(stream, limit, false, deadline)?;
        Ok(resp)
    }
}

fn connect_loopback(port: u16, deadline: Instant) -> Result<TcpStream, ProtocolError> {
    let rem = remaining_timeout(deadline)?;
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let stream = TcpStream::connect_timeout(&addr, rem).map_err(|err| {
        if matches!(
            err.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ) {
            ProtocolError::Timeout
        } else {
            ProtocolError::Io(err)
        }
    })?;
    // 关闭 Nagle 算法，避免 Windows 回环 keep-alive 二次请求触发延迟 ACK 抖动
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

// ---------------------------------------------------------------------------
// Backward-Compatible Observation Field Stripping
// ---------------------------------------------------------------------------

/// 剥离旧版 v2 Runtime 可能拒绝的全部可选扩展字段：
/// `focusHint`、`projectParent`、`eventKind`、`testPing`。
pub fn strip_optional_observation_fields(
    event: &SessionObservationEventInput,
) -> SessionObservationEventInput {
    let mut legacy = event.clone();
    legacy.focus_hint = None;
    legacy.project_parent = None;
    legacy.event_kind = None;
    legacy.test_ping = None;
    legacy
}

/// 判断事件是否包含任何可能在旧版 v2 Runtime 上触发 400 的可选扩展字段。
pub const fn has_optional_observation_fields(event: &SessionObservationEventInput) -> bool {
    event.focus_hint.is_some()
        || event.project_parent.is_some()
        || event.event_kind.is_some()
        || event.test_ping.is_some()
}

// ---------------------------------------------------------------------------
// High-Level Typed Sync Clients (Generic over `Transport`)
// ---------------------------------------------------------------------------

/// 强类型同步 Maneki 客户端（可注入任意 `Transport`，便于单元测试）。
#[derive(Debug, Clone)]
pub struct SyncManekiClient<T: Transport> {
    transport: T,
}

impl<T: Transport> SyncManekiClient<T> {
    pub const fn new(transport: T) -> Self {
        Self { transport }
    }

    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// `GET /v1/identity`
    pub fn identity(&self) -> Result<IdentityResponse, ProtocolError> {
        let resp =
            self.transport
                .exchange(HttpMethod::Get, "/v1/identity", None, DEFAULT_MAX_RESPONSE_BYTES)?;
        decode_json_response(&resp, &[200])
    }

    /// `POST /v1/observations/event`（自动按 `X-Maneki-Focus-Hint: 1` 协商是否发送 `focusHint`，
    /// 遇旧版 Runtime 返回 HTTP 400 时剥离扩展字段并重试一次；`testPing: true` 遇 400 返回
    /// `RuntimeUpgradeRequired` 绝不降级发送脏会话）。
    pub fn report_observation_event(
        &self,
        event: &SessionObservationEventInput,
    ) -> Result<ObservationEventReceipt, ProtocolError> {
        let mut builder = |verified: &VerifiedHealth| {
            let mut outbound = event.clone();
            if !verified.supports_focus_hint() {
                outbound.focus_hint = None;
            }
            Ok(Some(serde_json::to_vec(&outbound)?))
        };
        let resp = self.transport.exchange_verified(
            HttpMethod::Post,
            "/v1/observations/event",
            &mut builder,
            DEFAULT_MAX_RESPONSE_BYTES,
        )?;
        if resp.status == 400 {
            if event.test_ping == Some(true) {
                return Err(ProtocolError::RuntimeUpgradeRequired);
            }
            if has_optional_observation_fields(event) {
                let fallback = strip_optional_observation_fields(event);
                let body = serde_json::to_vec(&fallback)?;
                let retry = self.transport.exchange(
                    HttpMethod::Post,
                    "/v1/observations/event",
                    Some(&body),
                    DEFAULT_MAX_RESPONSE_BYTES,
                )?;
                return decode_json_response(&retry, &[200, 202]);
            }
        }
        decode_json_response(&resp, &[200, 202])
    }

    /// `POST /v1/observations/sessions`（同时返回响应头中协商出的能力标志）。
    pub fn report_observation_sessions(
        &self,
        snapshot: &SessionSnapshotInput,
    ) -> Result<(ObservationSessionsReceipt, ObservationCapabilities), ProtocolError> {
        let body = serde_json::to_vec(snapshot)?;
        let resp = self.transport.exchange(
            HttpMethod::Post,
            "/v1/observations/sessions",
            Some(&body),
            DEFAULT_MAX_RESPONSE_BYTES,
        )?;
        let caps = ObservationCapabilities::from_response(&resp);
        let receipt = decode_json_response(&resp, &[200, 202])?;
        Ok((receipt, caps))
    }

    /// `POST /v1/observations/ack`
    pub fn ack_observation(
        &self,
        req: &ObservationAckRequest,
    ) -> Result<ObservationAckResponse, ProtocolError> {
        self.post_json("/v1/observations/ack", req, &[200])
    }

    /// `POST /v1/observations/dismiss`
    pub fn dismiss_observation(
        &self,
        req: &ObservationDismissRequest,
    ) -> Result<ObservationDismissResponse, ProtocolError> {
        self.post_json("/v1/observations/dismiss", req, &[200])
    }

    /// `GET /v1/briefing`
    pub fn get_briefing(&self) -> Result<WorkBriefing, ProtocolError> {
        self.get_json("/v1/briefing", DEFAULT_MAX_RESPONSE_BYTES)
    }

    /// `GET /v1/expressions/state`
    pub fn get_state(&self) -> Result<PetState, ProtocolError> {
        let resp: ExpressionStateResponse =
            self.get_json("/v1/expressions/state", DEFAULT_MAX_RESPONSE_BYTES)?;
        Ok(resp.state)
    }

    /// `POST /v1/expressions/state`
    pub fn set_state(&self, req: &ExpressionStateRequest) -> Result<PetState, ProtocolError> {
        let resp: ExpressionStateResponse =
            self.post_json("/v1/expressions/state", req, &[200, 202])?;
        Ok(resp.state)
    }

    /// `POST /v1/expressions/say`
    pub fn say(&self, req: &ExpressionSayRequest) -> Result<ExpressionSayResponse, ProtocolError> {
        self.post_json("/v1/expressions/say", req, &[200, 202])
    }

    /// `POST /v1/expressions/play`
    pub fn play(
        &self,
        req: &ExpressionPlayRequest,
    ) -> Result<ExpressionPlayResponse, ProtocolError> {
        self.post_json("/v1/expressions/play", req, &[200, 202])
    }

    /// `GET /v1/dnd`
    pub fn get_dnd(&self) -> Result<DndState, ProtocolError> {
        self.get_json("/v1/dnd", DEFAULT_MAX_RESPONSE_BYTES)
    }

    /// `POST /v1/dnd`
    pub fn set_dnd(&self, enabled: bool) -> Result<DndState, ProtocolError> {
        self.post_json("/v1/dnd", &DndUpdateRequest::new(enabled), &[200])
    }

    /// `POST /v1/ws-ticket`
    pub fn request_ws_ticket(&self) -> Result<WsTicketResponse, ProtocolError> {
        let resp = self.transport.exchange(
            HttpMethod::Post,
            "/v1/ws-ticket",
            None,
            DEFAULT_MAX_RESPONSE_BYTES,
        )?;
        decode_json_response(&resp, &[200])
    }

    /// `GET /v1/assistant/snapshot`
    pub fn get_assistant_snapshot(&self) -> Result<AssistantSnapshotResponse, ProtocolError> {
        self.get_json("/v1/assistant/snapshot", SNAPSHOT_MAX_RESPONSE_BYTES)
    }

    /// `GET /v1/assistant/snapshot?view=sessions`
    pub fn get_assistant_sessions(&self) -> Result<AssistantSessionsViewResponse, ProtocolError> {
        self.get_json(
            "/v1/assistant/snapshot?view=sessions",
            DEFAULT_MAX_RESPONSE_BYTES,
        )
    }

    /// `GET /v1/assistant/audit`
    pub fn get_audit(&self, query: &AuditListQuery) -> Result<AuditListResponse, ProtocolError> {
        let path = query.to_request_path()?;
        self.get_json(&path, DEFAULT_MAX_RESPONSE_BYTES)
    }

    /// `GET /v1/assistant/diagnostics`
    pub fn get_diagnostics(&self) -> Result<DiagnosticsResponse, ProtocolError> {
        self.get_json("/v1/assistant/diagnostics", DEFAULT_MAX_RESPONSE_BYTES)
    }

    /// 通用已鉴权 GET JSON 请求。
    pub fn get_json<R: DeserializeOwned>(
        &self,
        path: &str,
        max_response_bytes: usize,
    ) -> Result<R, ProtocolError> {
        let resp = self
            .transport
            .exchange(HttpMethod::Get, path, None, max_response_bytes)?;
        decode_json_response(&resp, &[200])
    }

    /// 通用已鉴权 POST JSON 请求。
    pub fn post_json<B: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        expected_statuses: &[u16],
    ) -> Result<R, ProtocolError> {
        let bytes = serde_json::to_vec(body)?;
        let resp = self.transport.exchange(
            HttpMethod::Post,
            path,
            Some(&bytes),
            DEFAULT_MAX_RESPONSE_BYTES,
        )?;
        decode_json_response(&resp, expected_statuses)
    }
}

/// 强类型同步管理员客户端（使用 `root-token` 同连接证明）。
#[derive(Debug, Clone)]
pub struct SyncAdminClient {
    transport: SyncAdminTransport,
}

impl SyncAdminClient {
    pub const fn new(transport: SyncAdminTransport) -> Self {
        Self { transport }
    }

    pub const fn transport(&self) -> &SyncAdminTransport {
        &self.transport
    }

    /// 仅校验 Runtime 根身份证明。
    pub fn verify_health(&self) -> Result<VerifiedHealth, ProtocolError> {
        self.transport.verify_health()
    }

    /// `POST /v1/pair`
    pub fn pair(&self, req: &PairRequest) -> Result<PairResponse, ProtocolError> {
        let bytes = serde_json::to_vec(req)?;
        let (_, resp) = self.transport.exchange_with_bearer(
            HttpMethod::Post,
            "/v1/pair",
            Some(&bytes),
            None,
            DEFAULT_MAX_RESPONSE_BYTES,
        )?;
        decode_json_response(&resp, &[200])
    }

    /// `GET /v1/clients`
    pub fn list_clients(&self) -> Result<ClientListResponse, ProtocolError> {
        let (_, resp) = self.transport.exchange_with_bearer(
            HttpMethod::Get,
            "/v1/clients",
            None,
            None,
            DEFAULT_MAX_RESPONSE_BYTES,
        )?;
        decode_json_response(&resp, &[200])
    }

    /// `POST /v1/clients/revoke`
    pub fn revoke(&self, req: &RevokeRequest) -> Result<RevokeResponse, ProtocolError> {
        let bytes = serde_json::to_vec(req)?;
        let (_, resp) = self.transport.exchange_with_bearer(
            HttpMethod::Post,
            "/v1/clients/revoke",
            Some(&bytes),
            None,
            DEFAULT_MAX_RESPONSE_BYTES,
        )?;
        decode_json_response(&resp, &[200])
    }

    /// `POST /v1/shutdown`
    pub fn shutdown(&self) -> Result<ShutdownResponse, ProtocolError> {
        let (_, resp) = self.transport.exchange_with_bearer(
            HttpMethod::Post,
            "/v1/shutdown",
            None,
            None,
            DEFAULT_MAX_RESPONSE_BYTES,
        )?;
        decode_json_response(&resp, &[200])
    }

    /// 在验证 Runtime 根身份后，用目标客户端的 Bearer 令牌探测 `GET /v1/identity`（用于复核既有凭证有效性）。
    pub fn probe_client_identity(
        &self,
        client_token: &str,
    ) -> Result<IdentityResponse, ProtocolError> {
        let (_, resp) = self.transport.exchange_with_bearer(
            HttpMethod::Get,
            "/v1/identity",
            None,
            Some(client_token),
            DEFAULT_MAX_RESPONSE_BYTES,
        )?;
        decode_json_response(&resp, &[200])
    }
}

pub(crate) fn decode_json_response<R: DeserializeOwned>(
    resp: &HttpResponse,
    expected_statuses: &[u16],
) -> Result<R, ProtocolError> {
    if !expected_statuses.contains(&resp.status) {
        let code = serde_json::from_slice::<ApiErrorResponse>(&resp.body)
            .map(|e| e.error)
            .unwrap_or_else(|_| format!("HTTP {}", resp.status));
        return Err(ProtocolError::ApiError {
            status: resp.status,
            code,
        });
    }
    Ok(serde_json::from_slice(&resp.body)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::thread;

    use maneki_core::{FocusHintApp, ObservationEventKind, ObservationHost, ObservationPhase, SessionFocusHint};

    use crate::hmac::{client_identity_proof_from_token, runtime_identity_proof};

    struct RawReq {
        method: String,
        path: String,
        headers: BTreeMap<String, String>,
        body: Vec<u8>,
    }

    fn read_server_req(reader: &mut BufReader<TcpStream>) -> Option<RawReq> {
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
        Some(RawReq {
            method,
            path,
            headers,
            body,
        })
    }

    fn write_server_json(
        stream: &mut TcpStream,
        status: u16,
        extra_headers: &[(&str, &str)],
        body: &str,
        keep_alive: bool,
    ) {
        let mut resp = format!(
            "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: {}\r\n",
            body.len(),
            if keep_alive { "keep-alive" } else { "close" }
        );
        for (k, v) in extra_headers {
            resp.push_str(&format!("{k}: {v}\r\n"));
        }
        resp.push_str("\r\n");
        resp.push_str(body);
        let _ = stream.write_all(resp.as_bytes());
        let _ = stream.flush();
    }

    fn sample_cred(port: u16) -> PairedClientCredential {
        PairedClientCredential {
            instance_id: "rt-AbCdEf012345".to_string(),
            client_id: "client-0123456789ab".to_string(),
            name: Some("codex-watchdog".to_string()),
            scopes: vec!["observe".to_string()],
            token: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
            base_url: Some(format!("http://127.0.0.1:{port}")),
        }
    }

    #[test]
    fn same_socket_keep_alive_verifies_hmac_and_transmits_bearer_on_single_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = sample_cred(port);
        let cred_srv = cred.clone();
        let accepted_conns = Arc::new(AtomicUsize::new(0));
        let accepted_srv = Arc::clone(&accepted_conns);

        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            accepted_srv.fetch_add(1, Ordering::SeqCst);
            let mut reader = BufReader::new(stream);

            // 1. 同连接首条请求：GET /v1/health
            let req1 = read_server_req(&mut reader).unwrap();
            assert_eq!(req1.method, "GET");
            assert_eq!(req1.path, "/v1/health");
            assert_eq!(
                req1.headers.get("host").map(String::as_str),
                Some(format!("127.0.0.1:{port}").as_str())
            );
            assert!(!req1.headers.contains_key("authorization"));
            let challenge = req1.headers.get("x-maneki-challenge").unwrap().clone();
            let cid = req1.headers.get("x-maneki-client-id").unwrap().clone();
            assert_eq!(cid, cred_srv.client_id);

            let proof = client_identity_proof_from_token(
                &cred_srv.token,
                &cid,
                &challenge,
                &cred_srv.instance_id,
                port,
            );
            let health_json = serde_json::json!({
                "status": "ok",
                "version": "0.3.0-alpha.1",
                "protocolVersion": 2,
                "instanceId": cred_srv.instance_id,
                "clientProof": proof
            })
            .to_string();
            write_server_json(
                reader.get_mut(),
                200,
                &[(HEADER_FOCUS_HINT, "1")],
                &health_json,
                true,
            );

            // 2. 同一条 TCP 连接上的第二条请求：POST /v1/observations/event
            let req2 = read_server_req(&mut reader).unwrap();
            assert_eq!(req2.method, "POST");
            assert_eq!(req2.path, "/v1/observations/event");
            assert_eq!(
                req2.headers.get("authorization").map(String::as_str),
                Some(format!("Bearer {}", cred_srv.token).as_str())
            );
            assert_eq!(
                req2.headers.get("connection").map(String::as_str),
                Some("close")
            );
            let parsed_event: SessionObservationEventInput =
                serde_json::from_slice(&req2.body).unwrap();
            // 服务端声明了 X-Maneki-Focus-Hint: 1，因此客户端保留 focusHint
            assert_eq!(parsed_event.focus_hint.as_ref().and_then(|h| h.pid), Some(4242));

            let receipt = serde_json::json!({
                "accepted": true,
                "session": {
                    "sessionId": parsed_event.session_id,
                    "projectName": parsed_event.project_name,
                    "phase": "working",
                    "sequence": 1,
                    "observedAt": 1767088800000i64,
                    "host": "codex"
                }
            })
            .to_string();
            write_server_json(reader.get_mut(), 202, &[], &receipt, false);
        });

        let transport =
            SyncLoopbackTransport::new(cred, None, LoopbackTransportConfig::for_hook()).unwrap();
        let client = SyncManekiClient::new(transport);
        let receipt = client
            .report_observation_event(&SessionObservationEventInput {
                event_kind: None,
                host: ObservationHost::Codex,
                source_id: None,
                profile_id: None,
                session_id: "sess-1".to_string(),
                project_name: "maneki-pet".to_string(),
                project_parent: Some("dev".to_string()),
                phase: ObservationPhase::Working,
                summary: Some("running cargo test".to_string()),
                observed_at: Some(1_767_088_800_000),
                focus_hint: Some(SessionFocusHint {
                    pid: Some(4242),
                    app: Some(FocusHintApp::WindowsTerminal),
                }),
                test_ping: None,
            })
            .unwrap();
        assert!(receipt.accepted);
        assert_eq!(receipt.session.unwrap().session_id, "sess-1");
        handle.join().unwrap();
        assert_eq!(accepted_conns.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn forged_proof_fails_closed_and_never_transmits_bearer_token() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = sample_cred(port);
        let bearer_seen = Arc::new(AtomicBool::new(false));
        let bearer_srv = Arc::clone(&bearer_seen);

        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let _req1 = read_server_req(&mut reader).unwrap();
            let forged_health = serde_json::json!({
                "status": "ok",
                "version": "0.3.0-alpha.1",
                "protocolVersion": 2,
                "instanceId": "rt-AbCdEf012345",
                "clientProof": "0".repeat(64)
            })
            .to_string();
            write_server_json(reader.get_mut(), 200, &[], &forged_health, true);

            // 验证客户端在校验失败后立即关闭连接，绝不发送第二条含 Bearer 的请求
            if let Some(req2) = read_server_req(&mut reader) {
                if req2.headers.contains_key("authorization") {
                    bearer_srv.store(true, Ordering::SeqCst);
                }
            }
        });

        let transport =
            SyncLoopbackTransport::new(cred, None, LoopbackTransportConfig::for_hook()).unwrap();
        let err = transport
            .exchange(HttpMethod::Get, "/v1/identity", None, DEFAULT_MAX_RESPONSE_BYTES)
            .unwrap_err();
        assert!(matches!(err, ProtocolError::IdentityVerificationFailed(_)));
        handle.join().unwrap();
        assert!(
            !bearer_seen.load(Ordering::SeqCst),
            "Bearer token MUST NEVER be transmitted when proof verification fails!"
        );
    }

    #[test]
    fn strips_focus_hint_without_header_and_retries_once_on_400_for_legacy_runtime() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = sample_cred(port);
        let cred_srv = cred.clone();

        let handle = thread::spawn(move || {
            // 第一次尝试：服务端不返回 X-Maneki-Focus-Hint，并因 projectParent/eventKind 返回 400
            {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let req1 = read_server_req(&mut reader).unwrap();
                let challenge = req1.headers.get("x-maneki-challenge").unwrap();
                let proof = client_identity_proof_from_token(
                    &cred_srv.token,
                    &cred_srv.client_id,
                    challenge,
                    &cred_srv.instance_id,
                    port,
                );
                let health = serde_json::json!({
                    "status": "ok",
                    "version": "0.2.0-alpha.4",
                    "protocolVersion": 2,
                    "instanceId": cred_srv.instance_id,
                    "clientProof": proof
                })
                .to_string();
                write_server_json(reader.get_mut(), 200, &[], &health, true);

                let req2 = read_server_req(&mut reader).unwrap();
                let body: serde_json::Value = serde_json::from_slice(&req2.body).unwrap();
                // 未声明 X-Maneki-Focus-Hint: 1 时，首轮已剔除 focusHint
                assert!(body.get("focusHint").is_none());
                assert!(body.get("projectParent").is_some());
                assert!(body.get("eventKind").is_some());
                write_server_json(
                    reader.get_mut(),
                    400,
                    &[],
                    r#"{"error":"observation_report_invalid"}"#,
                    false,
                );
            }

            // 第二次重试：应已剥离全部可选字段（focusHint / projectParent / eventKind / testPing）
            {
                let (stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let req1 = read_server_req(&mut reader).unwrap();
                let challenge = req1.headers.get("x-maneki-challenge").unwrap();
                let proof = client_identity_proof_from_token(
                    &cred_srv.token,
                    &cred_srv.client_id,
                    challenge,
                    &cred_srv.instance_id,
                    port,
                );
                let health = serde_json::json!({
                    "status": "ok",
                    "version": "0.2.0-alpha.4",
                    "protocolVersion": 2,
                    "instanceId": cred_srv.instance_id,
                    "clientProof": proof
                })
                .to_string();
                write_server_json(reader.get_mut(), 200, &[], &health, true);

                let req2 = read_server_req(&mut reader).unwrap();
                let body: serde_json::Value = serde_json::from_slice(&req2.body).unwrap();
                assert!(body.get("focusHint").is_none());
                assert!(body.get("projectParent").is_none());
                assert!(body.get("eventKind").is_none());
                assert!(body.get("testPing").is_none());

                let receipt = serde_json::json!({
                    "accepted": true,
                    "session": {
                        "sessionId": "sess-legacy",
                        "projectName": "maneki-pet",
                        "phase": "cancelled",
                        "sequence": 1,
                        "observedAt": 1767088800000i64,
                        "host": "codex"
                    }
                })
                .to_string();
                write_server_json(reader.get_mut(), 202, &[], &receipt, false);
            }
        });

        let transport =
            SyncLoopbackTransport::new(cred, None, LoopbackTransportConfig::for_hook()).unwrap();
        let client = SyncManekiClient::new(transport);
        let receipt = client
            .report_observation_event(&SessionObservationEventInput {
                event_kind: Some(ObservationEventKind::SessionEnded),
                host: ObservationHost::Codex,
                source_id: None,
                profile_id: None,
                session_id: "sess-legacy".to_string(),
                project_name: "maneki-pet".to_string(),
                project_parent: Some("workspace".to_string()),
                phase: ObservationPhase::Cancelled,
                summary: None,
                observed_at: Some(1_767_088_800_000),
                focus_hint: Some(SessionFocusHint {
                    pid: Some(999),
                    app: Some(FocusHintApp::Vscode),
                }),
                test_ping: None,
            })
            .unwrap();
        assert!(receipt.accepted);
        handle.join().unwrap();
    }

    #[test]
    fn test_ping_400_returns_upgrade_required_without_sending_dirty_session() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = sample_cred(port);
        let cred_srv = cred.clone();

        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let req1 = read_server_req(&mut reader).unwrap();
            let challenge = req1.headers.get("x-maneki-challenge").unwrap();
            let proof = client_identity_proof_from_token(
                &cred_srv.token,
                &cred_srv.client_id,
                challenge,
                &cred_srv.instance_id,
                port,
            );
            let health = serde_json::json!({
                "status": "ok",
                "version": "0.2.0-alpha.10",
                "protocolVersion": 2,
                "instanceId": cred_srv.instance_id,
                "clientProof": proof
            })
            .to_string();
            write_server_json(reader.get_mut(), 200, &[], &health, true);

            let _req2 = read_server_req(&mut reader).unwrap();
            write_server_json(
                reader.get_mut(),
                400,
                &[],
                r#"{"error":"observation_report_invalid"}"#,
                false,
            );
        });

        let transport =
            SyncLoopbackTransport::new(cred, None, LoopbackTransportConfig::for_hook()).unwrap();
        let client = SyncManekiClient::new(transport);
        let err = client
            .report_observation_event(&SessionObservationEventInput {
                event_kind: None,
                host: ObservationHost::Codex,
                source_id: None,
                profile_id: None,
                session_id: "maneki-ping-01234567-89ab-4cde-8f01-23456789abcd".to_string(),
                project_name: "Maneki".to_string(),
                project_parent: None,
                phase: ObservationPhase::Working,
                summary: None,
                observed_at: Some(1_767_088_800_000),
                focus_hint: None,
                test_ping: Some(true),
            })
            .unwrap_err();
        assert!(matches!(err, ProtocolError::RuntimeUpgradeRequired));
        handle.join().unwrap();
    }

    #[test]
    fn admin_single_socket_verifies_runtime_identity_proof_v1_and_pairs_client() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let root = RootToken::new("CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC").unwrap();
        let root_str = root.as_str().to_string();

        let handle = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let req1 = read_server_req(&mut reader).unwrap();
            assert_eq!(req1.path, "/v1/health");
            assert!(!req1.headers.contains_key("x-maneki-client-id"));
            let challenge = req1.headers.get("x-maneki-challenge").unwrap();
            let proof = runtime_identity_proof(&root_str, challenge, 2, "rt-AbCdEf012345", port);
            let health = serde_json::json!({
                "status": "ok",
                "version": "0.3.0-alpha.1",
                "protocolVersion": 2,
                "instanceId": "rt-AbCdEf012345",
                "identityProof": proof
            })
            .to_string();
            write_server_json(reader.get_mut(), 200, &[], &health, true);

            let req2 = read_server_req(&mut reader).unwrap();
            assert_eq!(req2.path, "/v1/pair");
            assert_eq!(
                req2.headers.get("authorization").map(String::as_str),
                Some(format!("Bearer {root_str}").as_str())
            );
            let pair_resp = serde_json::json!({
                "clientId": "client-abcdef012345",
                "name": "bot-1",
                "scopes": ["express", "briefing", "remind"],
                "token": "DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD"
            })
            .to_string();
            write_server_json(reader.get_mut(), 200, &[], &pair_resp, false);
        });

        let admin_transport = SyncAdminTransport::new(
            root,
            &format!("http://127.0.0.1:{port}"),
            None,
            LoopbackTransportConfig::default(),
        )
        .unwrap();
        let admin = SyncAdminClient::new(admin_transport);
        let paired = admin
            .pair(&PairRequest {
                name: "bot-1".to_string(),
                scopes: "express,briefing,remind".to_string(),
                unique_name: Some(true),
            })
            .unwrap();
        assert_eq!(paired.client_id, "client-abcdef012345");
        assert_eq!(paired.scopes.len(), 3);
        handle.join().unwrap();
    }

    #[test]
    fn refuses_http_redirect_and_non_loopback_urls() {
        let cred = sample_cred(18100);
        assert!(matches!(
            SyncLoopbackTransport::new(
                cred.clone(),
                Some("http://localhost:18100"),
                LoopbackTransportConfig::default()
            ),
            Err(ProtocolError::InvalidLoopbackUrl(_))
        ));

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = sample_cred(port);
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = stream.read(&mut buf);
            let _ = stream.write_all(
                b"HTTP/1.1 302 Found\r\nLocation: http://evil.example/\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        });

        let transport =
            SyncLoopbackTransport::new(cred, None, LoopbackTransportConfig::for_hook()).unwrap();
        let err = transport.verify_health().unwrap_err();
        assert!(matches!(err, ProtocolError::RedirectRejected(302)));
        handle.join().unwrap();
    }

    #[test]
    fn wrong_instance_id_and_oversized_response_and_chunked_encoding_are_handled() {
        // 1. instanceId 不匹配时 fail-closed 且不发 Bearer
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = sample_cred(port);
        let cred_srv = cred.clone();
        let bearer_seen = Arc::new(AtomicBool::new(false));
        let bearer_srv = Arc::clone(&bearer_seen);

        let h1 = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let req1 = read_server_req(&mut reader).unwrap();
            let challenge = req1.headers.get("x-maneki-challenge").unwrap();
            let wrong_inst = "rt-OtherInst999";
            let proof = client_identity_proof_from_token(
                &cred_srv.token,
                &cred_srv.client_id,
                challenge,
                wrong_inst,
                port,
            );
            let body = serde_json::json!({
                "status": "ok",
                "version": "0.3.0-alpha.1",
                "protocolVersion": 2,
                "instanceId": wrong_inst,
                "clientProof": proof
            })
            .to_string();
            write_server_json(reader.get_mut(), 200, &[], &body, true);
            if let Some(req2) = read_server_req(&mut reader) {
                if req2.headers.contains_key("authorization") {
                    bearer_srv.store(true, Ordering::SeqCst);
                }
            }
        });
        let transport =
            SyncLoopbackTransport::new(cred, None, LoopbackTransportConfig::for_hook()).unwrap();
        assert!(matches!(
            transport.exchange(HttpMethod::Get, "/v1/dnd", None, DEFAULT_MAX_RESPONSE_BYTES),
            Err(ProtocolError::IdentityVerificationFailed(_))
        ));
        h1.join().unwrap();
        assert!(!bearer_seen.load(Ordering::SeqCst));

        // 2. Chunked 响应解码 + 超限响应拒绝
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let port2 = listener2.local_addr().unwrap().port();
        let cred2 = sample_cred(port2);
        let cred2_srv = cred2.clone();
        let h2 = thread::spawn(move || {
            for oversized in [false, true] {
                let (stream, _) = listener2.accept().unwrap();
                let mut reader = BufReader::new(stream);
                let req1 = read_server_req(&mut reader).unwrap();
                let challenge = req1.headers.get("x-maneki-challenge").unwrap();
                let proof = client_identity_proof_from_token(
                    &cred2_srv.token,
                    &cred2_srv.client_id,
                    challenge,
                    &cred2_srv.instance_id,
                    port2,
                );
                let health = serde_json::json!({
                    "status": "ok",
                    "version": "0.3.0-alpha.1",
                    "protocolVersion": 2,
                    "instanceId": cred2_srv.instance_id,
                    "clientProof": proof
                })
                .to_string();
                write_server_json(reader.get_mut(), 200, &[], &health, true);

                let _req2 = read_server_req(&mut reader).unwrap();
                if !oversized {
                    let resp = concat!(
                        "HTTP/1.1 200 OK\r\n",
                        "Content-Type: application/json\r\n",
                        "Transfer-Encoding: chunked\r\n",
                        "Connection: close\r\n\r\n",
                        "c\r\n{\"enabled\":t\r\n",
                        "f\r\nrue,\"dnd\":true}\r\n",
                        "0\r\n\r\n"
                    );
                    let _ = reader.get_mut().write_all(resp.as_bytes());
                } else {
                    let big = "x".repeat(512);
                    write_server_json(reader.get_mut(), 200, &[], &big, false);
                }
            }
        });
        let transport2 =
            SyncLoopbackTransport::new(cred2, None, LoopbackTransportConfig::for_hook()).unwrap();
        let client2 = SyncManekiClient::new(transport2.clone());
        let dnd = client2.get_dnd().unwrap();
        assert!(dnd.enabled && dnd.dnd);
        assert!(matches!(
            transport2.exchange(HttpMethod::Get, "/v1/dnd", None, 128),
            Err(ProtocolError::ResponseTooLarge { max: 128 })
        ));
        h2.join().unwrap();
    }

    #[test]
    fn transport_trait_allows_mock_injection() {
        struct MockTransport;
        impl Transport for MockTransport {
            fn exchange_verified(
                &self,
                method: HttpMethod,
                path: &str,
                _build_body: BodyBuilder<'_>,
                _max_response_bytes: usize,
            ) -> Result<HttpResponse, ProtocolError> {
                assert_eq!(method, HttpMethod::Get);
                assert_eq!(path, "/v1/dnd");
                Ok(HttpResponse {
                    status: 200,
                    headers: BTreeMap::new(),
                    body: br#"{"enabled":false,"dnd":false}"#.to_vec(),
                })
            }
        }
        let client = SyncManekiClient::new(MockTransport);
        let dnd = client.get_dnd().unwrap();
        assert!(!dnd.enabled && !dnd.dnd);
    }
}
