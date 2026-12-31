//! `/v1/events` WebSocket 事件推送中心（首帧一次性票据鉴权、64 KiB 帧上限、scope/受众过滤与撤销即断）。
//!
//! 严格对标 `packages/runtime/src/ws.ts` 与 `docs/architecture.md §3、§10.5`。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::ws::{CloseFrame, Message, WebSocket};
use futures_util::{SinkExt, StreamExt};
use maneki_core::Clock;
use maneki_protocol::{
    WsClientMessage, WsRuntimeEvent, WsServerMessage, WS_EVENT_ASSISTANT_COMPANION,
    WS_EVENT_OBSERVATIONS_TEST_PING, WS_EVENT_OBSERVATIONS_WAITING,
    WS_EVENT_OBSERVATIONS_WAITING_CLEARED,
};
use tokio::sync::{broadcast, mpsc};
use uuid::Uuid;

use crate::auth::{ClientScopesLookup, TicketIssuer};
use crate::events::{BroadcastEnvelope, EventFeed};

/// 单帧/单消息硬上限（64 KiB，与 `ws.ts` 和 `maneki-protocol` 一致）。
pub const MAX_WS_FRAME_BYTES: usize = 64 * 1024;
/// 最大并发 WS 连接数。
pub const MAX_WS_CONNECTIONS: usize = 64;
/// 默认首帧鉴权超时（5 秒）。
pub const DEFAULT_WS_AUTH_TIMEOUT: Duration = Duration::from_secs(5);
/// `assistant.companion` 定向消息单帧上限（16 KiB）。
const MAX_COMPANION_FRAME_BYTES: usize = 16 * 1024;

struct ReadyConnection {
    client_id: String,
    close_tx: mpsc::Sender<(u16, &'static str)>,
}

struct HubInner {
    total_sockets: usize,
    ready: HashMap<String, ReadyConnection>,
}

type ConnectionClosedCallback = Arc<dyn Fn(&str) + Send + Sync>;

/// RAII 占位守卫：即使 WS 升级回调因连接中途中断而未执行，析构时仍自动归还并发槽位。
pub struct WsSocketPermit {
    hub: Arc<WsHub>,
}

impl Drop for WsSocketPermit {
    fn drop(&mut self) {
        if let Ok(mut inner) = self.hub.inner.lock() {
            inner.total_sockets = inner.total_sockets.saturating_sub(1);
        }
    }
}

/// WebSocket 连接管理与事件分发中心。
pub struct WsHub {
    runtime_epoch: String,
    auth_timeout: Duration,
    inner: Mutex<HubInner>,
    tickets: Arc<TicketIssuer>,
    feed: Arc<EventFeed>,
    clock: Arc<dyn Clock>,
    client_scopes: ClientScopesLookup,
    on_connection_closed: Mutex<Option<ConnectionClosedCallback>>,
}

impl WsHub {
    pub fn new(
        tickets: Arc<TicketIssuer>,
        feed: Arc<EventFeed>,
        clock: Arc<dyn Clock>,
        client_scopes: ClientScopesLookup,
        auth_timeout: Duration,
    ) -> Self {
        Self {
            runtime_epoch: Uuid::new_v4().to_string(),
            auth_timeout,
            inner: Mutex::new(HubInner {
                total_sockets: 0,
                ready: HashMap::new(),
            }),
            tickets,
            feed,
            clock,
            client_scopes,
            on_connection_closed: Mutex::new(None),
        }
    }

    pub fn runtime_epoch(&self) -> &str {
        &self.runtime_epoch
    }

    pub fn set_on_connection_closed(&self, cb: Arc<dyn Fn(&str) + Send + Sync>) {
        if let Ok(mut guard) = self.on_connection_closed.lock() {
            *guard = Some(cb);
        }
    }

    /// 尝试预占一个 WS 连接槽位（达 64 上限时返回 `None`，对应 503）。
    pub fn try_reserve_socket(self: &Arc<Self>) -> Option<WsSocketPermit> {
        let mut inner = self.inner.lock().expect("ws hub mutex poisoned");
        if inner.total_sockets >= MAX_WS_CONNECTIONS {
            return None;
        }
        inner.total_sockets += 1;
        Some(WsSocketPermit {
            hub: Arc::clone(self),
        })
    }

    /// 当前已完成鉴权的活跃 WS 连接数（供 `/v1/assistant/diagnostics` 展示）。
    pub fn active_count(&self) -> usize {
        self.inner
            .lock()
            .expect("ws hub mutex poisoned")
            .ready
            .len()
    }

    /// 校验 `(clientId, connectionId)` 是否仍在线且具备 `assistant` 或 `desktop` 权限。
    pub fn owns_connection(&self, client_id: &str, connection_id: &str) -> bool {
        let owned = {
            let inner = self.inner.lock().expect("ws hub mutex poisoned");
            inner
                .ready
                .get(connection_id)
                .is_some_and(|c| c.client_id == client_id)
        };
        if !owned {
            return false;
        }
        (self.client_scopes)(client_id)
            .is_some_and(|scopes| scopes.iter().any(|s| s == "assistant" || s == "desktop"))
    }

    /// 客户端被撤销时立即向其名下所有 WS 连接发送 `4001` 关闭帧并移除。
    pub fn revoke_client(&self, client_id: &str) {
        let to_close: Vec<(String, mpsc::Sender<(u16, &'static str)>)> = {
            let mut inner = self.inner.lock().expect("ws hub mutex poisoned");
            let ids: Vec<String> = inner
                .ready
                .iter()
                .filter(|(_, c)| c.client_id == client_id)
                .map(|(id, _)| id.clone())
                .collect();
            ids.into_iter()
                .filter_map(|id| inner.ready.remove(&id).map(|c| (id, c.close_tx)))
                .collect()
        };

        let on_close = self
            .on_connection_closed
            .lock()
            .ok()
            .and_then(|g| g.clone());
        for (conn_id, tx) in to_close {
            let _ = tx.try_send((4001, "client revoked"));
            if let Some(ref cb) = on_close {
                cb(&conn_id);
            }
        }
    }

    /// 服务优雅停机时向所有已连接客户端发送 `1001` 关闭帧。
    pub fn close_all(&self) {
        let to_close: Vec<(String, mpsc::Sender<(u16, &'static str)>)> = {
            let mut inner = self.inner.lock().expect("ws hub mutex poisoned");
            inner
                .ready
                .drain()
                .map(|(id, c)| (id, c.close_tx))
                .collect()
        };
        let on_close = self
            .on_connection_closed
            .lock()
            .ok()
            .and_then(|g| g.clone());
        for (conn_id, tx) in to_close {
            let _ = tx.try_send((1001, "server stopping"));
            if let Some(ref cb) = on_close {
                cb(&conn_id);
            }
        }
    }

    /// 处理单条已升级的 WebSocket 连接（包含 5 秒首帧票据鉴权与实时事件循环）。
    pub async fn handle_socket(
        self: Arc<Self>,
        socket: WebSocket,
        origin: Option<String>,
        _permit: WsSocketPermit,
    ) {
        let (mut ws_tx, mut ws_rx) = socket.split();

        // 1. 首帧必须在 auth_timeout 内收到合法的 {"type":"auth","ticket":"..."} 文本帧
        let first_msg = tokio::time::timeout(self.auth_timeout, ws_rx.next()).await;
        let auth_result = match first_msg {
            Err(_) => Err((4001u16, "auth timeout")),
            Ok(None) | Ok(Some(Err(_))) => return,
            Ok(Some(Ok(Message::Text(text)))) => {
                if text.len() > MAX_WS_FRAME_BYTES {
                    Err((1002u16, "invalid frame"))
                } else {
                    self.authenticate_text(text.as_str(), origin.as_deref())
                }
            }
            Ok(Some(Ok(Message::Close(_)))) => return,
            Ok(Some(Ok(_))) => Err((4001u16, "first frame must be a text auth message")),
        };

        let client_id = match auth_result {
            Ok(cid) => cid,
            Err((code, reason)) => {
                let _ = ws_tx
                    .send(Message::Close(Some(CloseFrame {
                        code,
                        reason: reason.into(),
                    })))
                    .await;
                let _ = ws_tx.close().await;
                return;
            }
        };

        // 2. 先订阅事件源再发 ready，避免鉴权后到循环启动期间丢失事件
        let mut feed_rx = self.feed.subscribe();
        let connection_id = Uuid::new_v4().to_string();
        let (close_tx, mut close_rx) = mpsc::channel::<(u16, &'static str)>(4);

        {
            let mut inner = self.inner.lock().expect("ws hub mutex poisoned");
            inner.ready.insert(
                connection_id.clone(),
                ReadyConnection {
                    client_id: client_id.clone(),
                    close_tx,
                },
            );
        }

        let ready_frame = WsServerMessage::Ready {
            connection_id: connection_id.clone(),
            runtime_epoch: self.runtime_epoch.clone(),
        };
        if let Ok(encoded) = serde_json::to_string(&ready_frame) {
            if ws_tx.send(Message::Text(encoded.into())).await.is_err() {
                self.remove_ready(&connection_id);
                return;
            }
        }

        // 3. 主循环：转发符合 scope 与受众过滤的事件、响应 Ping/Close 与撤销信号
        loop {
            tokio::select! {
                close_cmd = close_rx.recv() => {
                    if let Some((code, reason)) = close_cmd {
                        let _ = ws_tx.send(Message::Close(Some(CloseFrame {
                            code,
                            reason: reason.into(),
                        }))).await;
                        let _ = ws_tx.close().await;
                    }
                    break;
                }
                ev = feed_rx.recv() => {
                    match ev {
                        Ok(envelope) => {
                            if let Some(text) = self.filter_and_encode(&client_id, &connection_id, &envelope) {
                                if ws_tx.send(Message::Text(text.into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                        Err(broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(broadcast::error::RecvError::Closed) => break,
                    }
                }
                incoming = ws_rx.next() => {
                    match incoming {
                        None | Some(Err(_)) => break,
                        Some(Ok(Message::Close(_))) => {
                            let _ = ws_tx.send(Message::Close(Some(CloseFrame {
                                code: 1000,
                                reason: "bye".into(),
                            }))).await;
                            break;
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            if payload.len() > 125 {
                                let _ = ws_tx.send(Message::Close(Some(CloseFrame {
                                    code: 1002,
                                    reason: "invalid frame".into(),
                                }))).await;
                                break;
                            }
                            if ws_tx.send(Message::Pong(payload)).await.is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Pong(_))) => {}
                        Some(Ok(Message::Text(t))) => {
                            if t.len() > MAX_WS_FRAME_BYTES {
                                let _ = ws_tx.send(Message::Close(Some(CloseFrame {
                                    code: 1002,
                                    reason: "invalid frame".into(),
                                }))).await;
                                break;
                            }
                        }
                        Some(Ok(Message::Binary(_))) => {
                            let _ = ws_tx.send(Message::Close(Some(CloseFrame {
                                code: 1002,
                                reason: "invalid frame".into(),
                            }))).await;
                            break;
                        }
                    }
                }
            }
        }

        self.remove_ready(&connection_id);
    }

    fn remove_ready(&self, connection_id: &str) {
        let removed = {
            let mut inner = self.inner.lock().expect("ws hub mutex poisoned");
            inner.ready.remove(connection_id).is_some()
        };
        if removed {
            let on_close = self
                .on_connection_closed
                .lock()
                .ok()
                .and_then(|g| g.clone());
            if let Some(cb) = on_close {
                cb(connection_id);
            }
        }
    }

    fn authenticate_text(
        &self,
        text: &str,
        origin: Option<&str>,
    ) -> Result<String, (u16, &'static str)> {
        let parsed: WsClientMessage =
            serde_json::from_str(text).map_err(|_| (4001, "auth message must be {type:\"auth\", ticket}"))?;
        let WsClientMessage::Auth { ticket } = parsed;
        let now = self.clock.wall_utc_ms();
        let identity = self
            .tickets
            .redeem(&ticket, origin, now)
            .ok_or((4001, "ticket invalid, expired or already redeemed"))?;
        let current_scopes = (self.client_scopes)(&identity.client_id)
            .ok_or((4001, "ticket invalid, expired or already redeemed"))?;

        let allowed = ["express", "assistant", "desktop"].iter().any(|&scope| {
            identity.scopes.iter().any(|s| s == scope) && current_scopes.iter().any(|s| s == scope)
        });
        if !allowed {
            return Err((4001, "ticket invalid, expired or already redeemed"));
        }
        Ok(identity.client_id)
    }

    fn filter_and_encode(
        &self,
        client_id: &str,
        connection_id: &str,
        envelope: &BroadcastEnvelope,
    ) -> Option<String> {
        if let Some(ref aud) = envelope.audience {
            if aud.client_id != client_id || aud.connection_id != connection_id {
                return None;
            }
        }
        let scopes = (self.client_scopes)(client_id)?;
        if !event_permitted(&envelope.event, &scopes, envelope.audience.is_some()) {
            return None;
        }
        let frame = WsServerMessage::Event {
            event: envelope.event.clone(),
        };
        let text = serde_json::to_string(&frame).ok()?;
        if envelope.event.kind == WS_EVENT_ASSISTANT_COMPANION
            && text.len() > MAX_COMPANION_FRAME_BYTES
        {
            return None;
        }
        Some(text)
    }
}

fn event_permitted(event: &WsRuntimeEvent, scopes: &[String], has_audience: bool) -> bool {
    let has = |needed: &str| scopes.iter().any(|s| s == needed);
    if event.kind == WS_EVENT_ASSISTANT_COMPANION {
        return has_audience && (has("assistant") || has("desktop"));
    }
    if event.kind.starts_with("assistant.") {
        return has("assistant") || has("desktop");
    }
    if matches!(
        event.kind.as_str(),
        WS_EVENT_OBSERVATIONS_WAITING
            | WS_EVENT_OBSERVATIONS_WAITING_CLEARED
            | WS_EVENT_OBSERVATIONS_TEST_PING
    ) {
        return has("desktop") || (has("settings") && has("notify"));
    }
    has("express") || has("desktop")
}
