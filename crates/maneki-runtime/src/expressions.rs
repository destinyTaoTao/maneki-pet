//! 外部表现状态 15 秒租约仲裁、气泡频率限流与事件推送（对标 `expression-state.ts`）。

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use maneki_core::{arbitrate_pet_state, Clock, PetState};
use maneki_protocol::WS_EVENT_EXPRESSION_STATE;
use serde_json::json;

use crate::events::EventFeed;

/// 外部状态租约有效期（15 秒）。
pub const EXPRESSION_LEASE_TTL_MS: i64 = 15_000;
/// 最大并发外部状态来源数。
pub const MAX_EXPRESSION_SOURCES: usize = 64;
/// 外部气泡限流窗口（60 秒）与每客户端上限（20 次/分）。
pub const EXPRESSION_SAY_WINDOW_MS: i64 = 60_000;
pub const EXPRESSION_SAY_MAX_PER_MIN: usize = 20;

#[derive(Debug, Clone)]
struct SourceLease {
    client_id: String,
    state: PetState,
    expires_at_ms: i64,
}

struct Inner {
    sources: HashMap<String, SourceLease>,
    observed_state: Option<PetState>,
    current_state: PetState,
    say_rates: HashMap<String, VecDeque<i64>>,
}

/// 跨来源短租约表现状态仲裁器（合并外部 `express` 租约与多 Agent 观察聚合态）。
pub struct ExpressionStateFeed {
    inner: Mutex<Inner>,
    clock: Arc<dyn Clock>,
    feed: Arc<EventFeed>,
    is_client_active: Arc<dyn Fn(&str) -> bool + Send + Sync>,
}

impl ExpressionStateFeed {
    pub fn new(
        clock: Arc<dyn Clock>,
        feed: Arc<EventFeed>,
        is_client_active: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    ) -> Self {
        Self {
            inner: Mutex::new(Inner {
                sources: HashMap::new(),
                observed_state: None,
                current_state: PetState::Idle,
                say_rates: HashMap::new(),
            }),
            clock,
            feed,
            is_client_active,
        }
    }

    /// 写入或清除指定 `(clientId, sourceId)` 的 15 秒状态租约；超过 64 个活跃来源返回 `false`。
    pub fn update(&self, client_id: &str, source_id: &str, state: PetState) -> bool {
        let published = {
            let mut inner = self.inner.lock().expect("expression mutex poisoned");
            self.refresh_locked(&mut inner);
            let key = format!("{client_id}:{source_id}");
            if state == PetState::Idle {
                inner.sources.remove(&key);
            } else {
                if !inner.sources.contains_key(&key) && inner.sources.len() >= MAX_EXPRESSION_SOURCES
                {
                    return false;
                }
                let now = self.clock.wall_utc_ms();
                inner.sources.insert(
                    key,
                    SourceLease {
                        client_id: client_id.to_string(),
                        state,
                        expires_at_ms: now.saturating_add(EXPRESSION_LEASE_TTL_MS),
                    },
                );
            }
            self.refresh_locked(&mut inner)
        };
        if let Some(next_state) = published {
            self.feed
                .publish(WS_EVENT_EXPRESSION_STATE, json!({ "state": next_state }));
        }
        true
    }

    /// 更新由会话观察器聚合出的状态（与外部 15 秒租约独立生命周期）。
    pub fn set_observed_state(&self, state: Option<PetState>) {
        let published = {
            let mut inner = self.inner.lock().expect("expression mutex poisoned");
            inner.observed_state = state;
            self.refresh_locked(&mut inner)
        };
        if let Some(next_state) = published {
            self.feed
                .publish(WS_EVENT_EXPRESSION_STATE, json!({ "state": next_state }));
        }
    }

    /// 读取当前仲裁后的表现状态（自动驱逐过期或已撤销租约）。
    pub fn current(&self) -> PetState {
        let (state, published) = {
            let mut inner = self.inner.lock().expect("expression mutex poisoned");
            let published = self.refresh_locked(&mut inner);
            (inner.current_state, published)
        };
        if let Some(next_state) = published {
            self.feed
                .publish(WS_EVENT_EXPRESSION_STATE, json!({ "state": next_state }));
        }
        state
    }

    /// 定期检查租约是否到期并发布变更事件。
    pub fn tick(&self) {
        let _ = self.current();
    }

    /// 外部表达气泡限流：每客户端每分钟最多 20 条。
    pub fn admit_say(&self, client_id: &str) -> bool {
        let now = self.clock.wall_utc_ms();
        let cutoff = now.saturating_sub(EXPRESSION_SAY_WINDOW_MS);
        let mut inner = self.inner.lock().expect("expression mutex poisoned");
        let queue = inner.say_rates.entry(client_id.to_string()).or_default();
        while queue.front().is_some_and(|&ts| ts <= cutoff) {
            queue.pop_front();
        }
        if queue.len() >= EXPRESSION_SAY_MAX_PER_MIN {
            return false;
        }
        queue.push_back(now);
        true
    }

    /// 客户端被撤销时立即清空其表达租约与气泡限流状态并重新仲裁。
    pub fn revoke_client(&self, client_id: &str) {
        let published = {
            let mut inner = self.inner.lock().expect("expression mutex poisoned");
            inner.say_rates.remove(client_id);
            let before = inner.sources.len();
            inner.sources.retain(|_, v| v.client_id != client_id);
            if inner.sources.len() != before {
                self.refresh_locked(&mut inner)
            } else {
                None
            }
        };
        if let Some(next_state) = published {
            self.feed
                .publish(WS_EVENT_EXPRESSION_STATE, json!({ "state": next_state }));
        }
    }

    /// 关闭时清空全部内存租约。
    pub fn close(&self) {
        if let Ok(mut inner) = self.inner.lock() {
            inner.sources.clear();
            inner.say_rates.clear();
        }
    }

    fn refresh_locked(&self, inner: &mut Inner) -> Option<PetState> {
        let now = self.clock.wall_utc_ms();
        let mut active_cache: HashMap<String, bool> = HashMap::new();
        let mut states = Vec::with_capacity(inner.sources.len() + 1);
        if let Some(obs) = inner.observed_state {
            states.push(obs);
        }

        let is_active = &self.is_client_active;
        inner.sources.retain(|_, lease| {
            if lease.expires_at_ms <= now {
                return false;
            }
            let alive = *active_cache
                .entry(lease.client_id.clone())
                .or_insert_with(|| is_active(&lease.client_id));
            if alive {
                states.push(lease.state);
                true
            } else {
                false
            }
        });

        let next = arbitrate_pet_state(states);
        if next != inner.current_state {
            inner.current_state = next;
            Some(next)
        } else {
            None
        }
    }
}
