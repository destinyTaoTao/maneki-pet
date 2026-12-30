//! 异步单连接回环 HTTP/1.1（`tokio` + `hyper 1`）与 `/v1/events` WebSocket 客户端（`tokio-tungstenite`）。
//!
//! 通过 `async-client` Cargo Feature 控制编译，使 `maneki hook` 同步快路径零 Tokio 依赖。

use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::Path;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::Request;
use hyper_util::rt::TokioIo;
use maneki_core::{PetState, SessionObservationEventInput, SessionSnapshotInput, WorkBriefing};
use serde::de::DeserializeOwned;
use serde::Serialize;
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{client_async_with_config, WebSocketStream};

use crate::dto::{
    AssistantSessionsViewResponse, AssistantSnapshotResponse, AuditListQuery, AuditListResponse,
    ClientListResponse, DiagnosticsResponse, DndState, DndUpdateRequest, ExpressionPlayRequest,
    ExpressionPlayResponse, ExpressionSayRequest, ExpressionSayResponse, ExpressionStateRequest,
    ExpressionStateResponse, HealthResponse, IdentityResponse, ObservationAckRequest,
    ObservationAckResponse, ObservationDismissRequest, ObservationDismissResponse,
    ObservationEventReceipt, ObservationSessionsReceipt, PairRequest, PairResponse, RevokeRequest,
    RevokeResponse, ShutdownResponse, WsClientMessage, WsRuntimeEvent, WsServerMessage,
    WsTicketResponse, HEADER_CHALLENGE, HEADER_CLIENT_ID, PROTOCOL_VERSION,
};
use crate::error::ProtocolError;
use crate::files::{parse_loopback_base_url, PairedClientCredential, RootToken};
use crate::hmac::{
    generate_challenge, is_valid_instance_id, verify_client_identity_proof_with_token,
    verify_runtime_identity_proof,
};
use crate::http1::{is_redirect_status, remaining_timeout, validate_request_path, HttpMethod, HttpResponse};
use crate::sync_client::{
    decode_json_response, has_optional_observation_fields, strip_optional_observation_fields,
    LoopbackTransportConfig, ObservationCapabilities, VerifiedHealth, DEFAULT_MAX_RESPONSE_BYTES,
    MAX_HEALTH_RESPONSE_BYTES, SNAPSHOT_MAX_RESPONSE_BYTES,
};

/// WebSocket 单帧/单消息最大字节数（与 v2 `ws.ts::MAX_FRAME_BYTES` 一致，64 KiB）。
pub const MAX_WS_FRAME_BYTES: usize = 64 * 1024;
/// WebSocket 握手与首帧票据鉴权默认超时（5 秒，与 v2 `ws.ts` 一致）。
pub const DEFAULT_WS_AUTH_TIMEOUT: Duration = Duration::from_secs(5);

struct AbortOnDrop(tokio::task::JoinHandle<()>);
impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// 异步单连接客户端传输（使用 `tokio::net::TcpStream` + `hyper 1` 单连接握手，无连接池重连）。
#[derive(Debug, Clone)]
pub struct AsyncLoopbackTransport {
    credential: PairedClientCredential,
    port: u16,
    config: LoopbackTransportConfig,
}

impl AsyncLoopbackTransport {
    /// 从内存凭证构造异步单连接传输。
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

    /// 从磁盘凭证文件安全读取并构造异步传输。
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

    /// 仅校验本机 Runtime 健康检查与 HMAC 客户端证明（不发送 Bearer 令牌）。
    pub async fn verify_health(&self) -> Result<VerifiedHealth, ProtocolError> {
        let deadline = Instant::now() + self.config.timeout;
        let (verified, _sender, _guard) = self.connect_and_verify(deadline).await?;
        Ok(verified)
    }

    /// 在单条 TCP 连接上先完成 `/v1/health` 身份核验，再在同一连接发送 Bearer 请求。
    pub async fn exchange_verified<F>(
        &self,
        method: HttpMethod,
        path: &str,
        build_body: F,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, ProtocolError>
    where
        F: FnOnce(&VerifiedHealth) -> Result<Option<Vec<u8>>, ProtocolError>,
    {
        validate_request_path(path)?;
        let deadline = Instant::now() + self.config.timeout;
        let (verified, mut sender, _guard) = self.connect_and_verify(deadline).await?;

        let payload = build_body(&verified)?;
        let limit = if max_response_bytes == 0 {
            self.config.max_response_bytes
        } else {
            max_response_bytes
        };
        send_authed_on_sender(
            &mut sender,
            self.port,
            method,
            path,
            &self.credential.token,
            payload,
            limit,
            deadline,
        )
        .await
    }

    /// 发送固定可选字节体的已鉴权请求。
    pub async fn exchange(
        &self,
        method: HttpMethod,
        path: &str,
        body: Option<Vec<u8>>,
        max_response_bytes: usize,
    ) -> Result<HttpResponse, ProtocolError> {
        self.exchange_verified(method, path, |_| Ok(body), max_response_bytes)
            .await
    }

    async fn connect_and_verify(
        &self,
        deadline: Instant,
    ) -> Result<(VerifiedHealth, http1::SendRequest<Full<Bytes>>, AbortOnDrop), ProtocolError> {
        let (mut sender, guard) = handshake_loopback_http1(self.port, deadline).await?;
        let host = format!("127.0.0.1:{}", self.port);
        let challenge = generate_challenge();

        let req = Request::builder()
            .method("GET")
            .uri("/v1/health")
            .header("Host", &host)
            .header(HEADER_CLIENT_ID, &self.credential.client_id)
            .header(HEADER_CHALLENGE, &challenge)
            .header("Connection", "keep-alive")
            .body(Full::new(Bytes::new()))
            .map_err(|e| ProtocolError::MalformedHttp(e.to_string()))?;

        let health_resp =
            send_hyper_bounded(&mut sender, req, MAX_HEALTH_RESPONSE_BYTES, deadline).await?;
        if health_resp.status != 200 {
            return Err(ProtocolError::HealthCheckFailed(health_resp.status));
        }
        if response_requests_close(&health_resp) {
            return Err(ProtocolError::ConnectionNotKeptAlive);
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

        Ok((
            VerifiedHealth {
                health,
                headers: health_resp.headers,
                bound_port: self.port,
            },
            sender,
            guard,
        ))
    }
}

/// 异步单连接管理员传输（使用 `root-token` 与 `maneki-runtime-identity-v1`）。
#[derive(Debug, Clone)]
pub struct AsyncAdminTransport {
    root_token: RootToken,
    port: u16,
    expected_instance_id: Option<String>,
    config: LoopbackTransportConfig,
}

impl AsyncAdminTransport {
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

    pub async fn verify_health(&self) -> Result<VerifiedHealth, ProtocolError> {
        let deadline = Instant::now() + self.config.timeout;
        let (verified, _sender, _guard) = self.connect_and_verify(deadline).await?;
        Ok(verified)
    }

    pub async fn exchange_with_bearer(
        &self,
        method: HttpMethod,
        path: &str,
        body: Option<Vec<u8>>,
        bearer_override: Option<&str>,
        max_response_bytes: usize,
    ) -> Result<(VerifiedHealth, HttpResponse), ProtocolError> {
        validate_request_path(path)?;
        let deadline = Instant::now() + self.config.timeout;
        let (verified, mut sender, _guard) = self.connect_and_verify(deadline).await?;
        let token = bearer_override.unwrap_or_else(|| self.root_token.as_str());
        let limit = if max_response_bytes == 0 {
            self.config.max_response_bytes
        } else {
            max_response_bytes
        };
        let resp =
            send_authed_on_sender(&mut sender, self.port, method, path, token, body, limit, deadline)
                .await?;
        Ok((verified, resp))
    }

    async fn connect_and_verify(
        &self,
        deadline: Instant,
    ) -> Result<(VerifiedHealth, http1::SendRequest<Full<Bytes>>, AbortOnDrop), ProtocolError> {
        let (mut sender, guard) = handshake_loopback_http1(self.port, deadline).await?;
        let host = format!("127.0.0.1:{}", self.port);
        let challenge = generate_challenge();

        let req = Request::builder()
            .method("GET")
            .uri("/v1/health")
            .header("Host", &host)
            .header(HEADER_CHALLENGE, &challenge)
            .header("Connection", "keep-alive")
            .body(Full::new(Bytes::new()))
            .map_err(|e| ProtocolError::MalformedHttp(e.to_string()))?;

        let health_resp =
            send_hyper_bounded(&mut sender, req, MAX_HEALTH_RESPONSE_BYTES, deadline).await?;
        if health_resp.status != 200 {
            return Err(ProtocolError::HealthCheckFailed(health_resp.status));
        }
        if response_requests_close(&health_resp) {
            return Err(ProtocolError::ConnectionNotKeptAlive);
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

        Ok((
            VerifiedHealth {
                health,
                headers: health_resp.headers,
                bound_port: self.port,
            },
            sender,
            guard,
        ))
    }
}

async fn handshake_loopback_http1(
    port: u16,
    deadline: Instant,
) -> Result<(http1::SendRequest<Full<Bytes>>, AbortOnDrop), ProtocolError> {
    let rem = remaining_timeout(deadline)?;
    let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
    let stream = timeout(rem, TcpStream::connect(addr))
        .await
        .map_err(|_| ProtocolError::Timeout)?
        .map_err(ProtocolError::Io)?;
    let _ = stream.set_nodelay(true);

    let rem = remaining_timeout(deadline)?;
    let (sender, conn) = timeout(rem, http1::handshake(TokioIo::new(stream)))
        .await
        .map_err(|_| ProtocolError::Timeout)?
        .map_err(|e| ProtocolError::MalformedHttp(e.to_string()))?;

    let handle = tokio::spawn(async move {
        let _ = conn.await;
    });
    Ok((sender, AbortOnDrop(handle)))
}

#[allow(clippy::too_many_arguments)]
async fn send_authed_on_sender(
    sender: &mut http1::SendRequest<Full<Bytes>>,
    port: u16,
    method: HttpMethod,
    path: &str,
    bearer_token: &str,
    payload: Option<Vec<u8>>,
    max_response_bytes: usize,
    deadline: Instant,
) -> Result<HttpResponse, ProtocolError> {
    let rem = remaining_timeout(deadline)?;
    // 确认底层仍是同一条未关闭的连接；若服务端在健康检查后断开，ready() 直接返回错误，绝不重连
    timeout(rem, sender.ready())
        .await
        .map_err(|_| ProtocolError::Timeout)?
        .map_err(|_| ProtocolError::ConnectionNotKeptAlive)?;

    let host = format!("127.0.0.1:{port}");
    let auth = format!("Bearer {bearer_token}");
    let mut builder = Request::builder()
        .method(method.as_str())
        .uri(path)
        .header("Host", &host)
        .header("Authorization", &auth)
        .header("Connection", "close");

    let body = if let Some(bytes) = payload {
        builder = builder
            .header("Content-Type", "application/json")
            .header("Content-Length", bytes.len().to_string());
        Full::new(Bytes::from(bytes))
    } else {
        Full::new(Bytes::new())
    };

    let req = builder
        .body(body)
        .map_err(|e| ProtocolError::MalformedHttp(e.to_string()))?;

    send_hyper_bounded(sender, req, max_response_bytes, deadline).await
}

async fn send_hyper_bounded(
    sender: &mut http1::SendRequest<Full<Bytes>>,
    req: Request<Full<Bytes>>,
    max_body_bytes: usize,
    deadline: Instant,
) -> Result<HttpResponse, ProtocolError> {
    let rem = remaining_timeout(deadline)?;
    let resp = timeout(rem, sender.send_request(req))
        .await
        .map_err(|_| ProtocolError::Timeout)?
        .map_err(|e| ProtocolError::MalformedHttp(e.to_string()))?;

    let status = resp.status().as_u16();
    if is_redirect_status(status) {
        return Err(ProtocolError::RedirectRejected(status));
    }

    let mut headers: BTreeMap<String, String> = BTreeMap::new();
    for (name, value) in resp.headers() {
        let key = name.as_str().to_ascii_lowercase();
        let val = value.to_str().unwrap_or("").to_string();
        if let Some(existing) = headers.get_mut(&key) {
            existing.push_str(", ");
            existing.push_str(&val);
        } else {
            headers.insert(key, val);
        }
    }

    let mut incoming = resp.into_body();
    let mut body = Vec::new();
    while let Some(frame_res) = {
        let rem = remaining_timeout(deadline)?;
        timeout(rem, incoming.frame())
            .await
            .map_err(|_| ProtocolError::Timeout)?
    } {
        let frame = frame_res.map_err(|e| ProtocolError::MalformedHttp(e.to_string()))?;
        if let Some(data) = frame.data_ref() {
            if body.len().saturating_add(data.len()) > max_body_bytes {
                return Err(ProtocolError::ResponseTooLarge {
                    max: max_body_bytes,
                });
            }
            body.extend_from_slice(data);
        }
    }

    Ok(HttpResponse {
        status,
        headers,
        body,
    })
}

fn response_requests_close(resp: &HttpResponse) -> bool {
    resp.header("connection").is_some_and(|v| {
        v.split(',')
            .any(|tok| tok.trim().eq_ignore_ascii_case("close"))
    })
}

// ---------------------------------------------------------------------------
// High-Level Async Client & WebSocket `/v1/events` Client
// ---------------------------------------------------------------------------

/// 强类型异步 Maneki 客户端（支持同连接 HTTP/1.1 与一次性票据 WebSocket 订阅）。
#[derive(Debug, Clone)]
pub struct AsyncManekiClient {
    transport: AsyncLoopbackTransport,
}

impl AsyncManekiClient {
    pub const fn new(transport: AsyncLoopbackTransport) -> Self {
        Self { transport }
    }

    pub const fn transport(&self) -> &AsyncLoopbackTransport {
        &self.transport
    }

    pub async fn identity(&self) -> Result<IdentityResponse, ProtocolError> {
        self.get_json("/v1/identity", DEFAULT_MAX_RESPONSE_BYTES)
            .await
    }

    pub async fn report_observation_event(
        &self,
        event: &SessionObservationEventInput,
    ) -> Result<ObservationEventReceipt, ProtocolError> {
        let resp = self
            .transport
            .exchange_verified(
                HttpMethod::Post,
                "/v1/observations/event",
                |verified| {
                    let mut outbound = event.clone();
                    if !verified.supports_focus_hint() {
                        outbound.focus_hint = None;
                    }
                    Ok(Some(serde_json::to_vec(&outbound)?))
                },
                DEFAULT_MAX_RESPONSE_BYTES,
            )
            .await?;

        if resp.status == 400 {
            if event.test_ping == Some(true) {
                return Err(ProtocolError::RuntimeUpgradeRequired);
            }
            if has_optional_observation_fields(event) {
                let fallback = strip_optional_observation_fields(event);
                let body = serde_json::to_vec(&fallback)?;
                let retry = self
                    .transport
                    .exchange(
                        HttpMethod::Post,
                        "/v1/observations/event",
                        Some(body),
                        DEFAULT_MAX_RESPONSE_BYTES,
                    )
                    .await?;
                return decode_json_response(&retry, &[200, 202]);
            }
        }
        decode_json_response(&resp, &[200, 202])
    }

    pub async fn report_observation_sessions(
        &self,
        snapshot: &SessionSnapshotInput,
    ) -> Result<(ObservationSessionsReceipt, ObservationCapabilities), ProtocolError> {
        let body = serde_json::to_vec(snapshot)?;
        let resp = self
            .transport
            .exchange(
                HttpMethod::Post,
                "/v1/observations/sessions",
                Some(body),
                DEFAULT_MAX_RESPONSE_BYTES,
            )
            .await?;
        let caps = ObservationCapabilities::from_response(&resp);
        let receipt = decode_json_response(&resp, &[200, 202])?;
        Ok((receipt, caps))
    }

    pub async fn ack_observation(
        &self,
        req: &ObservationAckRequest,
    ) -> Result<ObservationAckResponse, ProtocolError> {
        self.post_json("/v1/observations/ack", req, &[200]).await
    }

    pub async fn dismiss_observation(
        &self,
        req: &ObservationDismissRequest,
    ) -> Result<ObservationDismissResponse, ProtocolError> {
        self.post_json("/v1/observations/dismiss", req, &[200]).await
    }

    pub async fn get_briefing(&self) -> Result<WorkBriefing, ProtocolError> {
        self.get_json("/v1/briefing", DEFAULT_MAX_RESPONSE_BYTES)
            .await
    }

    pub async fn get_state(&self) -> Result<PetState, ProtocolError> {
        let resp: ExpressionStateResponse = self
            .get_json("/v1/expressions/state", DEFAULT_MAX_RESPONSE_BYTES)
            .await?;
        Ok(resp.state)
    }

    pub async fn set_state(&self, req: &ExpressionStateRequest) -> Result<PetState, ProtocolError> {
        let resp: ExpressionStateResponse = self
            .post_json("/v1/expressions/state", req, &[200, 202])
            .await?;
        Ok(resp.state)
    }

    pub async fn say(
        &self,
        req: &ExpressionSayRequest,
    ) -> Result<ExpressionSayResponse, ProtocolError> {
        self.post_json("/v1/expressions/say", req, &[200, 202]).await
    }

    pub async fn play(
        &self,
        req: &ExpressionPlayRequest,
    ) -> Result<ExpressionPlayResponse, ProtocolError> {
        self.post_json("/v1/expressions/play", req, &[200, 202]).await
    }

    pub async fn get_dnd(&self) -> Result<DndState, ProtocolError> {
        self.get_json("/v1/dnd", DEFAULT_MAX_RESPONSE_BYTES).await
    }

    pub async fn set_dnd(&self, enabled: bool) -> Result<DndState, ProtocolError> {
        self.post_json("/v1/dnd", &DndUpdateRequest::new(enabled), &[200])
            .await
    }

    pub async fn request_ws_ticket(&self) -> Result<WsTicketResponse, ProtocolError> {
        let resp = self
            .transport
            .exchange(
                HttpMethod::Post,
                "/v1/ws-ticket",
                None,
                DEFAULT_MAX_RESPONSE_BYTES,
            )
            .await?;
        decode_json_response(&resp, &[200])
    }

    pub async fn get_assistant_snapshot(&self) -> Result<AssistantSnapshotResponse, ProtocolError> {
        self.get_json("/v1/assistant/snapshot", SNAPSHOT_MAX_RESPONSE_BYTES)
            .await
    }

    pub async fn get_assistant_sessions(
        &self,
    ) -> Result<AssistantSessionsViewResponse, ProtocolError> {
        self.get_json(
            "/v1/assistant/snapshot?view=sessions",
            DEFAULT_MAX_RESPONSE_BYTES,
        )
        .await
    }

    pub async fn get_audit(
        &self,
        query: &AuditListQuery,
    ) -> Result<AuditListResponse, ProtocolError> {
        let path = query.to_request_path()?;
        self.get_json(&path, DEFAULT_MAX_RESPONSE_BYTES).await
    }

    pub async fn get_diagnostics(&self) -> Result<DiagnosticsResponse, ProtocolError> {
        self.get_json("/v1/assistant/diagnostics", DEFAULT_MAX_RESPONSE_BYTES)
            .await
    }

    /// 申请一次性短期 WS 票据并建立已鉴权的 `/v1/events` WebSocket 事件流。
    pub async fn connect_events(
        &self,
        origin: Option<&str>,
    ) -> Result<WsEventClient, ProtocolError> {
        let ticket = self.request_ws_ticket().await?;
        WsEventClient::connect_with_ticket(
            self.transport.bound_port(),
            &ticket.ticket,
            origin,
            DEFAULT_WS_AUTH_TIMEOUT,
        )
        .await
    }

    pub async fn get_json<R: DeserializeOwned>(
        &self,
        path: &str,
        max_response_bytes: usize,
    ) -> Result<R, ProtocolError> {
        let resp = self
            .transport
            .exchange(HttpMethod::Get, path, None, max_response_bytes)
            .await?;
        decode_json_response(&resp, &[200])
    }

    pub async fn post_json<B: Serialize, R: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
        expected_statuses: &[u16],
    ) -> Result<R, ProtocolError> {
        let bytes = serde_json::to_vec(body)?;
        let resp = self
            .transport
            .exchange(
                HttpMethod::Post,
                path,
                Some(bytes),
                DEFAULT_MAX_RESPONSE_BYTES,
            )
            .await?;
        decode_json_response(&resp, expected_statuses)
    }
}

/// 强类型异步管理员客户端。
#[derive(Debug, Clone)]
pub struct AsyncAdminClient {
    transport: AsyncAdminTransport,
}

impl AsyncAdminClient {
    pub const fn new(transport: AsyncAdminTransport) -> Self {
        Self { transport }
    }

    pub async fn verify_health(&self) -> Result<VerifiedHealth, ProtocolError> {
        self.transport.verify_health().await
    }

    pub async fn pair(&self, req: &PairRequest) -> Result<PairResponse, ProtocolError> {
        let bytes = serde_json::to_vec(req)?;
        let (_, resp) = self
            .transport
            .exchange_with_bearer(
                HttpMethod::Post,
                "/v1/pair",
                Some(bytes),
                None,
                DEFAULT_MAX_RESPONSE_BYTES,
            )
            .await?;
        decode_json_response(&resp, &[200])
    }

    pub async fn list_clients(&self) -> Result<ClientListResponse, ProtocolError> {
        let (_, resp) = self
            .transport
            .exchange_with_bearer(
                HttpMethod::Get,
                "/v1/clients",
                None,
                None,
                DEFAULT_MAX_RESPONSE_BYTES,
            )
            .await?;
        decode_json_response(&resp, &[200])
    }

    pub async fn revoke(&self, req: &RevokeRequest) -> Result<RevokeResponse, ProtocolError> {
        let bytes = serde_json::to_vec(req)?;
        let (_, resp) = self
            .transport
            .exchange_with_bearer(
                HttpMethod::Post,
                "/v1/clients/revoke",
                Some(bytes),
                None,
                DEFAULT_MAX_RESPONSE_BYTES,
            )
            .await?;
        decode_json_response(&resp, &[200])
    }

    pub async fn shutdown(&self) -> Result<ShutdownResponse, ProtocolError> {
        let (_, resp) = self
            .transport
            .exchange_with_bearer(
                HttpMethod::Post,
                "/v1/shutdown",
                None,
                None,
                DEFAULT_MAX_RESPONSE_BYTES,
            )
            .await?;
        decode_json_response(&resp, &[200])
    }
}

/// `/v1/events` WebSocket 事件订阅客户端（票据仅经首条文本帧发送，绝不写入 URL）。
pub struct WsEventClient {
    stream: WebSocketStream<TcpStream>,
    connection_id: String,
    runtime_epoch: String,
}

impl WsEventClient {
    /// 连接到 `ws://127.0.0.1:<port>/v1/events` 并使用一次性短期票据完成鉴权握手。
    pub async fn connect_with_ticket(
        port: u16,
        ticket: &str,
        origin: Option<&str>,
        auth_timeout: Duration,
    ) -> Result<Self, ProtocolError> {
        if port == 0 {
            return Err(ProtocolError::InvalidLoopbackUrl(
                "port 0 is invalid".to_string(),
            ));
        }
        let deadline = Instant::now() + auth_timeout;
        let addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port));
        let tcp = timeout(remaining_timeout(deadline)?, TcpStream::connect(addr))
            .await
            .map_err(|_| ProtocolError::Timeout)?
            .map_err(ProtocolError::Io)?;
        let _ = tcp.set_nodelay(true);

        let uri = format!("ws://127.0.0.1:{port}/v1/events");
        let mut req = uri
            .into_client_request()
            .map_err(|e| ProtocolError::WebSocket(e.to_string()))?;
        if let Some(origin_str) = origin {
            let val = HeaderValue::from_str(origin_str)
                .map_err(|e| ProtocolError::WebSocket(format!("invalid Origin header: {e}")))?;
            req.headers_mut().insert("Origin", val);
        }

        let ws_config = WebSocketConfig::default()
            .max_message_size(Some(MAX_WS_FRAME_BYTES))
            .max_frame_size(Some(MAX_WS_FRAME_BYTES));

        let (mut ws, _) = timeout(
            remaining_timeout(deadline)?,
            client_async_with_config(req, tcp, Some(ws_config)),
        )
        .await
        .map_err(|_| ProtocolError::Timeout)?
        .map_err(|e| ProtocolError::WebSocket(e.to_string()))?;

        // 首帧必须是 {"type":"auth","ticket":"..."}
        let auth_json = serde_json::to_string(&WsClientMessage::Auth {
            ticket: ticket.to_string(),
        })?;
        timeout(
            remaining_timeout(deadline)?,
            ws.send(Message::Text(auth_json.into())),
        )
        .await
        .map_err(|_| ProtocolError::Timeout)?
        .map_err(|e| ProtocolError::WebSocket(e.to_string()))?;

        // 等待服务端返回 {"type":"ready","connectionId":...,"runtimeEpoch":...}
        loop {
            let next = timeout(remaining_timeout(deadline)?, ws.next())
                .await
                .map_err(|_| ProtocolError::Timeout)?;
            match next {
                Some(Ok(Message::Text(text))) => {
                    let msg: WsServerMessage = serde_json::from_str(&text)?;
                    match msg {
                        WsServerMessage::Ready {
                            connection_id,
                            runtime_epoch,
                        } => {
                            return Ok(Self {
                                stream: ws,
                                connection_id,
                                runtime_epoch,
                            });
                        }
                        WsServerMessage::Event { .. } => {
                            return Err(ProtocolError::WebSocket(
                                "expected 'ready' frame before events".to_string(),
                            ));
                        }
                    }
                }
                Some(Ok(Message::Ping(data))) => {
                    ws.send(Message::Pong(data))
                        .await
                        .map_err(|e| ProtocolError::WebSocket(e.to_string()))?;
                }
                Some(Ok(Message::Close(frame))) => {
                    return Err(ProtocolError::WebSocket(format!(
                        "server closed websocket during auth: {frame:?}"
                    )));
                }
                Some(Ok(_)) => {
                    return Err(ProtocolError::WebSocket(
                        "unexpected non-text websocket frame during auth".to_string(),
                    ));
                }
                Some(Err(err)) => return Err(ProtocolError::WebSocket(err.to_string())),
                None => {
                    return Err(ProtocolError::WebSocket(
                        "websocket closed before ready frame".to_string(),
                    ));
                }
            }
        }
    }

    /// 服务端分配的本连接标识（用于轻陪伴展示租约绑定）。
    pub fn connection_id(&self) -> &str {
        &self.connection_id
    }

    /// 服务端当前运行纪元。
    pub fn runtime_epoch(&self) -> &str {
        &self.runtime_epoch
    }

    /// 接收下一条 Runtime 实时事件；连接正常关闭时返回 `Ok(None)`。
    pub async fn next_event(&mut self) -> Result<Option<WsRuntimeEvent>, ProtocolError> {
        loop {
            match self.stream.next().await {
                Some(Ok(Message::Text(text))) => {
                    let msg: WsServerMessage = serde_json::from_str(&text)?;
                    match msg {
                        WsServerMessage::Event { event } => return Ok(Some(event)),
                        WsServerMessage::Ready { .. } => {
                            return Err(ProtocolError::WebSocket(
                                "unexpected duplicate 'ready' frame".to_string(),
                            ));
                        }
                    }
                }
                Some(Ok(Message::Ping(data))) => {
                    self.stream
                        .send(Message::Pong(data))
                        .await
                        .map_err(|e| ProtocolError::WebSocket(e.to_string()))?;
                }
                Some(Ok(Message::Pong(_))) => continue,
                Some(Ok(Message::Close(_))) | None => return Ok(None),
                Some(Ok(_)) => {
                    return Err(ProtocolError::WebSocket(
                        "unexpected binary websocket frame".to_string(),
                    ));
                }
                Some(Err(err)) => return Err(ProtocolError::WebSocket(err.to_string())),
            }
        }
    }

    /// 主动关闭事件流连接。
    pub async fn close(&mut self) -> Result<(), ProtocolError> {
        self.stream
            .close(None)
            .await
            .map_err(|e| ProtocolError::WebSocket(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;

    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::TcpListener;
    use tokio_tungstenite::accept_async;

    use crate::dto::{TypedWsEvent, WS_EVENT_DND_CHANGED};
    use crate::hmac::client_identity_proof_from_token;

    fn sample_cred(port: u16) -> PairedClientCredential {
        PairedClientCredential {
            instance_id: "rt-AbCdEf012345".to_string(),
            client_id: "client-0123456789ab".to_string(),
            name: Some("desktop-shell".to_string()),
            scopes: vec!["desktop".to_string(), "express".to_string()],
            token: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
            base_url: Some(format!("http://127.0.0.1:{port}")),
        }
    }

    async fn read_req(reader: &mut BufReader<TcpStream>) -> Option<(String, BTreeMap<String, String>, Vec<u8>)> {
        let mut first = String::new();
        if reader.read_line(&mut first).await.ok()? == 0 {
            return None;
        }
        let path = first.split_whitespace().nth(1)?.to_string();
        let mut headers: BTreeMap<String, String> = BTreeMap::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).await.ok()? == 0 {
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
            reader.read_exact(&mut body).await.ok()?;
        }
        Some((path, headers, body))
    }

    #[tokio::test]
    async fn async_single_socket_http_and_forged_proof_fail_closed() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let cred = sample_cred(port);
        let cred_srv = cred.clone();
        let conns = Arc::new(AtomicUsize::new(0));
        let conns_srv = Arc::clone(&conns);
        let leaked_bearer = Arc::new(AtomicBool::new(false));
        let leaked_srv = Arc::clone(&leaked_bearer);

        let srv = tokio::spawn(async move {
            // 连接 1：合法证明 -> 同连接返回 DndState
            {
                let (stream, _) = listener.accept().await.unwrap();
                conns_srv.fetch_add(1, Ordering::SeqCst);
                let mut reader = BufReader::new(stream);
                let (path1, h1, _) = read_req(&mut reader).await.unwrap();
                assert_eq!(path1, "/v1/health");
                let challenge = h1.get("x-maneki-challenge").unwrap();
                let proof = client_identity_proof_from_token(
                    &cred_srv.token,
                    &cred_srv.client_id,
                    challenge,
                    &cred_srv.instance_id,
                    port,
                );
                let health = serde_json::json!({
                    "status": "ok",
                    "version": "0.3.0-alpha.1",
                    "protocolVersion": 2,
                    "instanceId": cred_srv.instance_id,
                    "clientProof": proof
                })
                .to_string();
                let resp1 = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                    health.len(),
                    health
                );
                reader.get_mut().write_all(resp1.as_bytes()).await.unwrap();

                let (path2, h2, _) = read_req(&mut reader).await.unwrap();
                assert_eq!(path2, "/v1/dnd");
                assert_eq!(
                    h2.get("authorization").map(String::as_str),
                    Some(format!("Bearer {}", cred_srv.token).as_str())
                );
                let dnd = r#"{"enabled":true,"dnd":true}"#;
                let resp2 = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    dnd.len(),
                    dnd
                );
                reader.get_mut().write_all(resp2.as_bytes()).await.unwrap();
            }

            // 连接 2：伪造证明 -> 客户端必须立即断开，绝不发送 Bearer
            {
                let (stream, _) = listener.accept().await.unwrap();
                let mut reader = BufReader::new(stream);
                let _ = read_req(&mut reader).await.unwrap();
                let forged = serde_json::json!({
                    "status": "ok",
                    "version": "0.3.0-alpha.1",
                    "protocolVersion": 2,
                    "instanceId": cred_srv.instance_id,
                    "clientProof": "f".repeat(64)
                })
                .to_string();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{}",
                    forged.len(),
                    forged
                );
                reader.get_mut().write_all(resp.as_bytes()).await.unwrap();
                if let Some((_, h2, _)) = read_req(&mut reader).await {
                    if h2.contains_key("authorization") {
                        leaked_srv.store(true, Ordering::SeqCst);
                    }
                }
            }
        });

        let transport =
            AsyncLoopbackTransport::new(cred, None, LoopbackTransportConfig::default()).unwrap();
        let client = AsyncManekiClient::new(transport);

        let dnd = client.get_dnd().await.unwrap();
        assert!(dnd.enabled && dnd.dnd);
        assert_eq!(conns.load(Ordering::SeqCst), 1);

        let err = client.get_dnd().await.unwrap_err();
        assert!(matches!(err, ProtocolError::IdentityVerificationFailed(_)));

        srv.await.unwrap();
        assert!(!leaked_bearer.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn ws_event_client_authenticates_with_ticket_and_receives_typed_event() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let expected_ticket = "TTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTTT".to_string();
        let srv_ticket = expected_ticket.clone();

        let srv = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = accept_async(tcp).await.unwrap();

            let first = ws.next().await.unwrap().unwrap();
            let Message::Text(auth_text) = first else {
                panic!("expected text auth frame");
            };
            let auth: WsClientMessage = serde_json::from_str(&auth_text).unwrap();
            assert_eq!(
                auth,
                WsClientMessage::Auth {
                    ticket: srv_ticket
                }
            );

            let ready = serde_json::to_string(&WsServerMessage::Ready {
                connection_id: "conn-42".to_string(),
                runtime_epoch: "epoch-99".to_string(),
            })
            .unwrap();
            ws.send(Message::Text(ready.into())).await.unwrap();

            let evt = serde_json::to_string(&WsServerMessage::Event {
                event: WsRuntimeEvent {
                    event_id: "evt-1".to_string(),
                    occurred_at: "2026-12-30T10:00:00Z".to_string(),
                    kind: WS_EVENT_DND_CHANGED.to_string(),
                    payload: serde_json::json!({"enabled": true, "dnd": true}),
                },
            })
            .unwrap();
            ws.send(Message::Text(evt.into())).await.unwrap();
            let _ = ws.close(None).await;
        });

        let mut ws_client = WsEventClient::connect_with_ticket(
            port,
            &expected_ticket,
            None,
            DEFAULT_WS_AUTH_TIMEOUT,
        )
        .await
        .unwrap();
        assert_eq!(ws_client.connection_id(), "conn-42");
        assert_eq!(ws_client.runtime_epoch(), "epoch-99");

        let evt = ws_client.next_event().await.unwrap().unwrap();
        assert_eq!(evt.event_id, "evt-1");
        assert_eq!(
            evt.parse_typed().unwrap(),
            TypedWsEvent::DndChanged(DndState::new(true))
        );
        assert!(ws_client.next_event().await.unwrap().is_none());
        srv.await.unwrap();
    }
}
