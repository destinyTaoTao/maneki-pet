//! 进程内实时事件源（驱动 `/v1/events` WebSocket 广播与定向投递）。

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use maneki_core::Clock;
use maneki_protocol::WsRuntimeEvent;
use serde_json::{json, Value};
use tokio::sync::broadcast;

use crate::clock::format_utc_millis;

/// 事件通道有界容量（防止慢客户端导致内存无限增长）。
const EVENT_CHANNEL_CAPACITY: usize = 256;

/// 定向事件受众（用于 `assistant.companion` 只推给持有租约的单条连接）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventAudience {
    pub client_id: String,
    pub connection_id: String,
}

/// 广播信封：事件本体 + 可选定向受众。
#[derive(Debug, Clone)]
pub struct BroadcastEnvelope {
    pub event: WsRuntimeEvent,
    pub audience: Option<EventAudience>,
}

/// 共享进程内事件源。
pub struct EventFeed {
    next_id: AtomicU64,
    tx: broadcast::Sender<BroadcastEnvelope>,
    clock: Arc<dyn Clock>,
}

impl EventFeed {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        let (tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        Self {
            next_id: AtomicU64::new(0),
            tx,
            clock,
        }
    }

    /// 订阅后续事件流。
    pub fn subscribe(&self) -> broadcast::Receiver<BroadcastEnvelope> {
        self.tx.subscribe()
    }

    /// 发布广播事件（无定向受众）。
    pub fn publish(&self, kind: &str, payload: Value) -> WsRuntimeEvent {
        self.publish_targeted(kind, payload, None)
    }

    /// 发布无载荷事件（payload 默认为空对象 `{}`）。
    pub fn publish_empty(&self, kind: &str) -> WsRuntimeEvent {
        self.publish(kind, json!({}))
    }

    /// 发布可选定向受众的实时事件。
    pub fn publish_targeted(
        &self,
        kind: &str,
        payload: Value,
        audience: Option<EventAudience>,
    ) -> WsRuntimeEvent {
        let seq = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let event = WsRuntimeEvent {
            event_id: format!("evt-{seq}"),
            occurred_at: format_utc_millis(self.clock.wall_utc_ms()),
            kind: kind.to_string(),
            payload,
        };
        let _ = self.tx.send(BroadcastEnvelope {
            event: event.clone(),
            audience,
        });
        event
    }
}
