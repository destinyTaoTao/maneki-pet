//! 模板轻陪伴服务、确定性时钟漂移检测与展示租约管理（对标 `companion-*.ts` 与 architecture §7）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use maneki_core::{
    companion_day_key, companion_templates_for, evaluate_companion, is_canonical_uuid,
    is_valid_reminder_request_id, local_parts, select_companion_template, Clock,
    CompanionAckRequest, CompanionAckResult, CompanionAcquireRequest, CompanionAttempt,
    CompanionAutomaticBlock, CompanionBudget, CompanionCharacter, CompanionDisplayState,
    CompanionLease, CompanionMode, CompanionPolicyEvent, CompanionPolicyInput,
    CompanionPreferences, CompanionReference, CompanionReleaseRequest, CompanionRenewRequest,
    CompanionReplyTo, CompanionSayRequest, CompanionSayResponse, CompanionStatus,
    CompanionUsedTemplate, CompanionUtterance, RoutineFrequency, TemplateSelectionInput,
    COMPANION_LIMITS,
};
use maneki_protocol::WS_EVENT_ASSISTANT_COMPANION;
use maneki_storage::SqliteStore;
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::auth::ClientScopesLookup;
use crate::error::ApiError;
use crate::events::{EventAudience, EventFeed};
use crate::ws::WsHub;

const COMPANION_POLICY_EVENT_KIND: &str = "assistant.companion.policy";
const CLOCK_BLOCK_MS: u64 = 7_200_000;
const CLOCK_DRIFT_TOLERANCE_MS: i64 = 1_000;
const LEASE_TTL_MS: i64 = 15_000;
const LEASE_TTL_MONO_MS: u64 = 15_000;
const REPLY_TTL_MS: i64 = 600_000;
const REPLY_TTL_MONO_MS: u64 = 600_000;
const ACK_WINDOW_MS: i64 = 60_000;
const ACK_WINDOW_MONO_MS: u64 = 60_000;
const MANUAL_COOLDOWN_MS: i64 = 3_000;
const MAX_ACTIVE_LEASES: usize = 32;
const MAX_LEASES_PER_CLIENT: usize = 4;
const MAX_ITEMS: usize = 256;
const MAX_ITEMS_PER_CLIENT: usize = 64;
const MAX_ITEMS_PER_DISPLAY: usize = 32;

/// 墙钟与单调时钟一致性监测器（发现时间回拨或 >1s 跳变后保守暂停自动陪伴 2 小时）。
#[derive(Debug, Default)]
struct CompanionClockGuard {
    last: Option<(i64, u64)>,
    blocked_until_mono: Option<u64>,
}

impl CompanionClockGuard {
    fn sample(&mut self, clock: &dyn Clock, last_trusted_wall_at: i64) -> (i64, u64, bool) {
        let now_ms = clock.wall_utc_ms();
        let mono_ms = clock.monotonic_ms();
        if now_ms < 0 || last_trusted_wall_at < 0 {
            return (now_ms, mono_ms, false);
        }
        if self.last.is_none() && now_ms < last_trusted_wall_at {
            self.blocked_until_mono = Some(mono_ms.saturating_add(CLOCK_BLOCK_MS));
        }
        if let Some((last_wall, last_mono)) = self.last {
            let wall_delta = now_ms.saturating_sub(last_wall);
            let mono_delta = mono_ms.saturating_sub(last_mono) as i64;
            if mono_ms < last_mono || (wall_delta - mono_delta).abs() > CLOCK_DRIFT_TOLERANCE_MS {
                self.blocked_until_mono = Some(mono_ms.saturating_add(CLOCK_BLOCK_MS));
            }
        }
        self.last = Some((now_ms, mono_ms));
        let trusted = now_ms >= last_trusted_wall_at
            && self
                .blocked_until_mono
                .map_or(true, |until| mono_ms >= until);
        if trusted {
            self.blocked_until_mono = None;
        }
        (now_ms, mono_ms, trusted)
    }
}

#[derive(Debug, Clone)]
struct LeaseEntry {
    client_id: String,
    lease: CompanionLease,
    acquired_lease: CompanionLease,
    state: CompanionDisplayState,
    acquire_fingerprint: String,
    renew_fingerprint: Option<String>,
    deadline_mono: u64,
    terminal: bool,
    released: bool,
    activity: u64,
    order: u64,
}

#[derive(Debug, Clone)]
struct UtteranceItem {
    client_id: String,
    utterance: CompanionUtterance,
    created_mono: u64,
    result: Option<CompanionAckResult>,
    invalid: bool,
}

#[derive(Debug, Clone)]
struct ExpiredRef {
    client_id: String,
    display_instance_id: String,
    lease_id: String,
    until_ms: i64,
}

#[derive(Debug, Clone)]
struct ManualEntry {
    request_id: String,
    at_ms: i64,
    at_mono: u64,
    response: CompanionSayResponse,
}

#[derive(Debug, Default)]
struct ManualState {
    client_id: String,
    seq: u64,
    cache: HashMap<u64, ManualEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HealthState {
    Healthy,
    StorageUnavailable,
    ClockUntrusted,
}

/// 轻陪伴读取的当前助手设置快照。
#[derive(Debug, Clone)]
pub struct CompanionSettingsSnapshot {
    pub version: u64,
    pub time_zone: String,
    pub frequency: RoutineFrequency,
    pub history_epoch: u64,
}

struct Inner {
    clock_guard: CompanionClockGuard,
    leases: HashMap<String, LeaseEntry>, // keyed by connection_id
    serial: u64,
    items: HashMap<String, UtteranceItem>,
    expired_refs: HashMap<String, ExpiredRef>,
    manual: HashMap<String, ManualState>,
    last_manual: HashMap<String, i64>,
    last_manual_template: Option<String>,
    policy_revision: u64,
    health: Option<HealthState>,
    write_failed: bool,
    next_health_probe_mono: u64,
    unavailable_day: HashMap<CompanionCharacter, String>,
    closed: bool,
}

/// 模板轻陪伴协议 v1 核心服务。
pub struct CompanionService {
    inner: Mutex<Inner>,
    store: Arc<Mutex<SqliteStore>>,
    ws: Arc<WsHub>,
    feed: Arc<EventFeed>,
    clock: Arc<dyn Clock>,
    settings_fn: Arc<dyn Fn() -> Result<CompanionSettingsSnapshot, ApiError> + Send + Sync>,
    dnd_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    client_scopes_fn: ClientScopesLookup,
    wake_notify: Arc<tokio::sync::Notify>,
}

impl CompanionService {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<Mutex<SqliteStore>>,
        ws: Arc<WsHub>,
        feed: Arc<EventFeed>,
        clock: Arc<dyn Clock>,
        settings_fn: Arc<dyn Fn() -> Result<CompanionSettingsSnapshot, ApiError> + Send + Sync>,
        dnd_fn: Arc<dyn Fn() -> bool + Send + Sync>,
        client_scopes_fn: ClientScopesLookup,
    ) -> Self {
        let service = Self {
            inner: Mutex::new(Inner {
                clock_guard: CompanionClockGuard::default(),
                leases: HashMap::new(),
                serial: 0,
                items: HashMap::new(),
                expired_refs: HashMap::new(),
                manual: HashMap::new(),
                last_manual: HashMap::new(),
                last_manual_template: None,
                policy_revision: 0,
                health: None,
                write_failed: false,
                next_health_probe_mono: 0,
                unavailable_day: HashMap::new(),
                closed: false,
            }),
            store,
            ws,
            feed,
            clock,
            settings_fn,
            dnd_fn,
            client_scopes_fn,
            wake_notify: Arc::new(tokio::sync::Notify::new()),
        };
        let _ = service.initialize_storage();
        service
    }

    pub fn wake_notifier(&self) -> Arc<tokio::sync::Notify> {
        Arc::clone(&self.wake_notify)
    }

    fn initialize_storage(&self) -> Result<(), ApiError> {
        let now_ms = self.clock.wall_utc_ms();
        let store = self
            .store
            .lock()
            .map_err(|_| ApiError::service_unavailable("companion_state_unavailable"))?;
        store
            .with_immediate_transaction(|s| {
                let p = s.get_companion_preferences()?;
                let b = s.get_companion_budget()?;
                if p.is_none() && b.is_none() {
                    s.set_companion_preferences(&CompanionPreferences::default())?;
                    s.set_companion_budget(&CompanionBudget {
                        format_version: 1,
                        initialized_at: now_ms,
                        first_eligible_at: None,
                        last_trusted_wall_at: now_ms,
                        last_automatic_attempt_at: None,
                        attempts: Vec::new(),
                        used_templates: Vec::new(),
                        last_automatic_theme: None,
                    })?;
                }
                Ok(())
            })
            .map_err(|_| ApiError::service_unavailable("companion_state_unavailable"))
    }

    pub fn storage_failure(&self) {
        {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            inner.write_failed = true;
            inner.next_health_probe_mono = self.clock.monotonic_ms().saturating_add(30_000);
        }
        let _ = self.status();
    }

    /// `GET /v1/assistant/companion/status`
    pub fn status(&self) -> Result<CompanionStatus, ApiError> {
        let settings = (self.settings_fn)()?;
        let now = self.clock.wall_utc_ms();
        let mono = self.clock.monotonic_ms();
        let dnd = (self.dnd_fn)();

        let (result, policy_event) = {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            if inner.write_failed && mono >= inner.next_health_probe_mono {
                let probe_ok = self.store.lock().ok().is_some_and(|s| {
                    s.with_immediate_transaction(|tx| {
                        let Some(b) = tx.get_companion_budget()? else {
                            return Err(maneki_storage::StorageError::CorruptData(
                                "missing budget".into(),
                            ));
                        };
                        tx.set_companion_budget(&b)
                    })
                    .is_ok()
                });
                if probe_ok {
                    inner.write_failed = false;
                } else {
                    inner.next_health_probe_mono = mono.saturating_add(30_000);
                }
            }

            let state = if !inner.write_failed {
                read_companion_state(&self.store).ok()
            } else {
                None
            };

            let eligible_lease = self.select_eligible_locked(&mut inner);
            let trusted = state.as_ref().is_some_and(|(_, budget)| {
                inner
                    .clock_guard
                    .sample(self.clock.as_ref(), budget.last_trusted_wall_at)
                    .2
            });

            let current_health = if state.is_none() {
                HealthState::StorageUnavailable
            } else if !trusted {
                HealthState::ClockUntrusted
            } else {
                HealthState::Healthy
            };

            let verdict = match &state {
                Some((prefs, budget)) => {
                    let ch = eligible_lease
                        .as_ref()
                        .and_then(|(_, ch)| *ch)
                        .unwrap_or(CompanionCharacter::Cat);
                    let day_key = companion_day_key(now, &settings.time_zone);
                    let content_available = day_key
                        .as_deref()
                        .map_or(true, |dk| inner.unavailable_day.get(&ch).map(String::as_str) != Some(dk));
                    evaluate_companion(&CompanionPolicyInput {
                        frequency: settings.frequency,
                        now_ms: now,
                        time_zone: &settings.time_zone,
                        preferences: prefs,
                        budget: Some(budget),
                        dnd,
                        storage_healthy: true,
                        clock_trusted: trusted,
                        display_available: eligible_lease.is_some(),
                        content_available,
                    })
                }
                None => maneki_core::CompanionDecision {
                    allowed: false,
                    reason: Some(CompanionAutomaticBlock::StorageUnavailable),
                    next_eligible_at: None,
                },
            };

            let changed = match inner.health {
                None => current_health != HealthState::Healthy,
                Some(prev) => prev != current_health,
            };
            inner.health = Some(current_health);
            if changed {
                inner.policy_revision = inner.policy_revision.saturating_add(1);
                invalidate_pending_locked(&mut inner);
            }

            let status = CompanionStatus {
                protocol_version: 1,
                character_templates: Some(true),
                starlight_templates: Some(true),
                runtime_epoch: self.ws.runtime_epoch().to_string(),
                policy_revision: inner.policy_revision,
                settings_version: settings.version,
                history_epoch: settings.history_epoch,
                dnd,
                companion: state.map(|(p, _)| p),
                server_now: now,
                automatic_block: verdict.reason,
                next_eligible_at: verdict.next_eligible_at,
                limits: COMPANION_LIMITS,
            };
            let policy_ev = changed.then(|| CompanionPolicyEvent {
                runtime_epoch: status.runtime_epoch.clone(),
                policy_revision: status.policy_revision,
                settings_version: status.settings_version,
                history_epoch: status.history_epoch,
                dnd: status.dnd,
                companion: status.companion.clone(),
                healthy: current_health == HealthState::Healthy,
            });
            (status, policy_ev)
        };

        if let Some(ev) = policy_event {
            self.publish_policy_event(&ev);
        }
        Ok(result)
    }

    pub fn policy_changed(&self) {
        if let Ok(mut s) = self.status() {
            let healthy = {
                let mut inner = self.inner.lock().expect("companion mutex poisoned");
                inner.policy_revision = inner.policy_revision.saturating_add(1);
                invalidate_pending_locked(&mut inner);
                s.policy_revision = inner.policy_revision;
                inner.health == Some(HealthState::Healthy)
            };
            self.publish_policy_event(&CompanionPolicyEvent {
                runtime_epoch: s.runtime_epoch,
                policy_revision: s.policy_revision,
                settings_version: s.settings_version,
                history_epoch: s.history_epoch,
                dnd: s.dnd,
                companion: s.companion,
                healthy,
            });
        }
        self.wake();
    }

    /// `POST /v1/assistant/companion/display/acquire`
    pub fn acquire(
        &self,
        client_id: &str,
        req: &CompanionAcquireRequest,
    ) -> Result<CompanionLease, ApiError> {
        validate_acquire(req)?;
        self.check_identity(client_id, &req.runtime_epoch)?;
        if !self.ws.owns_connection(client_id, &req.connection_id) {
            return Err(ApiError::not_found("companion_display_not_found"));
        }

        let fp = serde_json::to_string(&(
            req.protocol_version,
            &req.runtime_epoch,
            &req.connection_id,
            &req.display_instance_id,
            state_fingerprint(&req.state),
        ))
        .unwrap_or_default();

        let (lease, should_mark_eligible) = {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            if let Some(existing) = inner.leases.get(&req.connection_id).cloned() {
                if !self.is_lease_alive(&existing) {
                    if let Some(e) = inner.leases.get_mut(&req.connection_id) {
                        e.terminal = true;
                    }
                    return Err(ApiError::gone("companion_lease_expired"));
                }
                if existing.acquire_fingerprint != fp {
                    return Err(ApiError::conflict("companion_display_conflict"));
                }
                return Ok(existing.acquired_lease);
            }

            // 驱逐失效租约后统计容量
            let keys: Vec<String> = inner.leases.keys().cloned().collect();
            for k in keys {
                let alive = inner.leases.get(&k).is_some_and(|e| self.is_lease_alive(e));
                if !alive {
                    if let Some(e) = inner.leases.get_mut(&k) {
                        e.terminal = true;
                    }
                }
            }
            let active_total = inner.leases.values().filter(|e| !e.terminal).count();
            let active_client = inner
                .leases
                .values()
                .filter(|e| !e.terminal && e.client_id == client_id)
                .count();
            if active_total >= MAX_ACTIVE_LEASES || active_client >= MAX_LEASES_PER_CLIENT {
                return Err(ApiError::too_many_requests("companion_capacity"));
            }

            let now = self.clock.wall_utc_ms();
            let mono = self.clock.monotonic_ms();
            inner.serial = inner.serial.saturating_add(1);
            let activity = if req.state.activity_seq > 0 {
                let s = inner.serial;
                inner.serial = inner.serial.saturating_add(1);
                s
            } else {
                0
            };
            let order = inner.serial;

            let lease = CompanionLease {
                runtime_epoch: self.ws.runtime_epoch().to_string(),
                connection_id: req.connection_id.clone(),
                display_instance_id: req.display_instance_id.clone(),
                lease_id: Uuid::new_v4().to_string(),
                state_seq: 0,
                server_now: now,
                expires_at: now.saturating_add(LEASE_TTL_MS),
                lease_ms: LEASE_TTL_MS,
                policy_revision: inner.policy_revision,
            };

            inner.leases.insert(
                req.connection_id.clone(),
                LeaseEntry {
                    client_id: client_id.to_string(),
                    lease: lease.clone(),
                    acquired_lease: lease.clone(),
                    state: req.state.clone(),
                    acquire_fingerprint: fp,
                    renew_fingerprint: None,
                    deadline_mono: mono.saturating_add(LEASE_TTL_MONO_MS),
                    terminal: false,
                    released: false,
                    activity,
                    order,
                },
            );
            let eligible =
                !inner.write_failed && req.state.visible && req.state.busy_reasons.is_empty();
            (lease, eligible)
        };

        if should_mark_eligible {
            self.maybe_stamp_first_eligible();
        }
        self.wake();
        Ok(lease)
    }

    /// `POST /v1/assistant/companion/display/renew`
    pub fn renew(
        &self,
        client_id: &str,
        req: &CompanionRenewRequest,
    ) -> Result<CompanionLease, ApiError> {
        validate_renew(req)?;
        self.check_identity(client_id, &req.runtime_epoch)?;

        let fp = serde_json::to_string(&(
            req.protocol_version,
            &req.runtime_epoch,
            &req.lease_id,
            req.state_seq,
            state_fingerprint(&req.state),
        ))
        .unwrap_or_default();

        let (lease, should_mark_eligible) = {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            let conn_id = self.find_live_lease_key_locked(&mut inner, client_id, &req.lease_id)?;
            let next_serial = inner.serial.saturating_add(1);
            let policy_rev = inner.policy_revision;
            let write_failed = inner.write_failed;

            let entry = inner.leases.get_mut(&conn_id).expect("lease exists");
            if req.state_seq == entry.lease.state_seq
                && entry.renew_fingerprint.as_deref() == Some(fp.as_str())
            {
                return Ok(entry.lease.clone());
            }
            if req.state_seq != entry.lease.state_seq.saturating_add(1)
                || req.state.activity_seq < entry.state.activity_seq
            {
                return Err(ApiError::conflict("companion_sequence_conflict"));
            }
            let bumped = req.state.activity_seq > entry.state.activity_seq;
            if bumped {
                entry.activity = next_serial;
            }
            entry.state = req.state.clone();
            entry.renew_fingerprint = Some(fp);
            entry.deadline_mono = self.clock.monotonic_ms().saturating_add(LEASE_TTL_MONO_MS);
            let now = self.clock.wall_utc_ms();
            entry.lease.state_seq = req.state_seq;
            entry.lease.server_now = now;
            entry.lease.expires_at = now.saturating_add(LEASE_TTL_MS);
            entry.lease.policy_revision = policy_rev;
            let lease = entry.lease.clone();
            if bumped {
                inner.serial = next_serial;
            }
            let eligible =
                !write_failed && req.state.visible && req.state.busy_reasons.is_empty();
            (lease, eligible)
        };

        if should_mark_eligible {
            self.maybe_stamp_first_eligible();
        }
        self.wake();
        Ok(lease)
    }

    /// `POST /v1/assistant/companion/display/release`
    pub fn release(
        &self,
        client_id: &str,
        req: &CompanionReleaseRequest,
    ) -> Result<(), ApiError> {
        validate_release(req)?;
        self.check_identity(client_id, &req.runtime_epoch)?;

        {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            if let Some((conn_id, existing)) = inner
                .leases
                .iter()
                .find(|(_, e)| e.lease.lease_id == req.lease_id)
                .map(|(k, v)| (k.clone(), v.clone()))
            {
                if existing.client_id != client_id {
                    return Err(ApiError::not_found("companion_display_not_found"));
                }
                if existing.released
                    && self
                        .ws
                        .owns_connection(client_id, &existing.lease.connection_id)
                {
                    return Ok(());
                }
                if !self.is_lease_alive(&existing) {
                    if let Some(e) = inner.leases.get_mut(&conn_id) {
                        e.terminal = true;
                    }
                    return Err(ApiError::gone("companion_lease_expired"));
                }
                if let Some(e) = inner.leases.get_mut(&conn_id) {
                    e.terminal = true;
                    e.released = true;
                }
            } else {
                return Err(ApiError::gone("companion_lease_expired"));
            }
        }

        self.wake();
        Ok(())
    }

    /// `POST /v1/assistant/companion/say`（用户主动“来一句”，独立于自动门槛）
    pub fn say(
        &self,
        client_id: &str,
        req: &CompanionSayRequest,
    ) -> Result<CompanionSayResponse, ApiError> {
        validate_say(req)?;
        self.check_epoch(&req.runtime_epoch)?;

        let now = self.clock.wall_utc_ms();
        let mono = self.clock.monotonic_ms();

        // 幂等重放与序冲突检查
        {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            self.clean_locked(&mut inner, now, mono);
            if let Some(state) = inner.manual.get(&req.lease_id) {
                if state.client_id != client_id {
                    return Err(ApiError::not_found("companion_display_not_found"));
                }
                if let Some(cached) = state.cache.get(&req.request_seq) {
                    if cached.request_id != req.request_id {
                        return Err(ApiError::conflict("companion_sequence_conflict"));
                    }
                    return Ok(cached.response.clone());
                }
                if req.request_seq <= state.seq {
                    return Err(ApiError::gone("companion_request_expired"));
                }
            }
        }

        if self.status()?.automatic_block == Some(CompanionAutomaticBlock::StorageUnavailable) {
            return Err(ApiError::service_unavailable("companion_state_unavailable"));
        }

        let (lease, display_state, superseded_ids) = {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            let conn_id = self.find_live_lease_key_locked(&mut inner, client_id, &req.lease_id)?;
            let expected_seq = inner
                .manual
                .get(&req.lease_id)
                .map_or(0, |m| m.seq)
                .saturating_add(1);
            if req.request_seq != expected_seq {
                return Err(ApiError::conflict("companion_sequence_conflict"));
            }
            let entry = inner.leases.get(&conn_id).expect("lease exists");
            if !entry.state.visible
                || entry
                    .state
                    .busy_reasons
                    .contains(&maneki_core::CompanionBusyReason::Drag)
            {
                return Err(ApiError::conflict("companion_display_busy"));
            }
            if let Some(&last) = inner.last_manual.get(client_id) {
                if now.saturating_sub(last) < MANUAL_COOLDOWN_MS {
                    return Err(ApiError::too_many_requests("companion_rate_limited"));
                }
            }
            let lease = entry.lease.clone();
            let display_state = entry.state.clone();

            let mut supersedes = Vec::new();
            for item in inner.items.values_mut() {
                if item.client_id == client_id
                    && item.utterance.lease_id == lease.lease_id
                    && item.utterance.mode == CompanionMode::Automatic
                    && !item.invalid
                    && item.result.is_none()
                {
                    item.invalid = true;
                    supersedes.push(item.utterance.utterance_id.clone());
                    break;
                }
            }
            (lease, display_state, supersedes)
        };

        let utterance =
            self.make_utterance(client_id, &lease, CompanionMode::Manual, display_state.character)?;

        let response = CompanionSayResponse {
            utterance: utterance.clone(),
            supersedes: superseded_ids,
        };

        let mut inner = self.inner.lock().expect("companion mutex poisoned");
        inner.last_manual_template = Some(utterance.template_id.clone());
        inner.last_manual.insert(client_id.to_string(), now);
        inner.items.insert(
            utterance.utterance_id.clone(),
            UtteranceItem {
                client_id: client_id.to_string(),
                utterance,
                created_mono: mono,
                result: None,
                invalid: false,
            },
        );
        let manual_state = inner
            .manual
            .entry(req.lease_id.clone())
            .or_insert_with(|| ManualState {
                client_id: client_id.to_string(),
                seq: 0,
                cache: HashMap::new(),
            });
        manual_state.seq = req.request_seq;
        manual_state.cache.insert(
            req.request_seq,
            ManualEntry {
                request_id: req.request_id.clone(),
                at_ms: now,
                at_mono: mono,
                response: response.clone(),
            },
        );
        if manual_state.cache.len() > 16 {
            if let Some(oldest_key) = manual_state.cache.keys().min().copied() {
                manual_state.cache.remove(&oldest_key);
            }
        }
        Ok(response)
    }

    /// `POST /v1/assistant/companion/ack`
    pub fn ack(&self, client_id: &str, req: &CompanionAckRequest) -> Result<(), ApiError> {
        validate_ack(req)?;
        self.check_epoch(&req.runtime_epoch)?;
        let now = self.clock.wall_utc_ms();
        let mono = self.clock.monotonic_ms();

        let mut inner = self.inner.lock().expect("companion mutex poisoned");
        let _ = self.find_live_lease_key_locked(&mut inner, client_id, &req.lease_id)?;

        let Some(item) = inner.items.get_mut(&req.utterance_id) else {
            if let Some(exp) = inner.expired_refs.get(&req.utterance_id) {
                if exp.client_id == client_id && exp.lease_id == req.lease_id && now < exp.until_ms
                {
                    return Err(ApiError::gone("companion_utterance_expired"));
                }
            }
            return Err(ApiError::not_found("companion_reference_not_found"));
        };
        if item.client_id != client_id || item.utterance.lease_id != req.lease_id {
            return Err(ApiError::not_found("companion_reference_not_found"));
        }
        if now >= item.utterance.created_at.saturating_add(ACK_WINDOW_MS)
            || now < item.utterance.created_at
            || mono < item.created_mono
            || mono.saturating_sub(item.created_mono) >= ACK_WINDOW_MONO_MS
        {
            return Err(ApiError::gone("companion_utterance_expired"));
        }
        if let Some(prev) = item.result {
            if prev != req.result {
                return Err(ApiError::conflict("companion_ack_conflict"));
            }
        }
        item.result = Some(req.result);
        Ok(())
    }

    /// 解析对话引用的轻陪伴气泡。
    pub fn resolve_reference(
        &self,
        client_id: &str,
        reply: &CompanionReplyTo,
    ) -> Result<CompanionReference, ApiError> {
        self.check_epoch(&reply.runtime_epoch)?;
        let now = self.clock.wall_utc_ms();
        let mono = self.clock.monotonic_ms();
        let inner = self.inner.lock().expect("companion mutex poisoned");
        let Some(item) = inner.items.get(&reply.utterance_id) else {
            if let Some(exp) = inner.expired_refs.get(&reply.utterance_id) {
                if exp.client_id == client_id
                    && exp.display_instance_id == reply.display_instance_id
                    && now < exp.until_ms
                {
                    return Err(ApiError::gone("companion_reference_expired"));
                }
            }
            return Err(ApiError::not_found("companion_reference_not_found"));
        };
        if item.client_id != client_id
            || item.utterance.display_instance_id != reply.display_instance_id
        {
            return Err(ApiError::not_found("companion_reference_not_found"));
        }
        if now >= item.utterance.reply_expires_at
            || now < item.utterance.created_at
            || mono < item.created_mono
            || mono.saturating_sub(item.created_mono) >= REPLY_TTL_MONO_MS
        {
            return Err(ApiError::gone("companion_reference_expired"));
        }
        Ok(CompanionReference {
            utterance_id: item.utterance.utterance_id.clone(),
            text: item.utterance.text.clone(),
            mode: item.utterance.mode,
            created_at: item.utterance.created_at,
        })
    }

    /// 立即评估一次自动轻陪伴（确定性驱动，返回下一次可触发 UTC 毫秒时间戳）。
    pub fn evaluate_and_emit_automatic(&self) -> Option<i64> {
        let is_closed = self.inner.lock().expect("companion mutex poisoned").closed;
        if is_closed {
            return None;
        }
        let Ok(status) = self.status() else {
            return None;
        };
        if status.automatic_block.is_none() {
            let candidate = {
                let mut inner = self.inner.lock().expect("companion mutex poisoned");
                let now = self.clock.wall_utc_ms();
                let mono = self.clock.monotonic_ms();
                self.clean_locked(&mut inner, now, mono);
                let eligible = self.select_eligible_locked(&mut inner)?;
                let client_id = inner
                    .leases
                    .values()
                    .find(|e| e.lease.lease_id == eligible.0.lease_id && !e.terminal)
                    .map(|e| e.client_id.clone())?;
                if !has_capacity_locked(&inner, &client_id, &eligible.0.display_instance_id) {
                    return None;
                }
                Some((client_id, eligible.0, eligible.1))
            };
            if let Some((client_id, lease, character)) = candidate {
                match self.make_utterance(&client_id, &lease, CompanionMode::Automatic, character) {
                    Ok(utterance) => {
                        let mono = self.clock.monotonic_ms();
                        {
                            let mut inner = self.inner.lock().expect("companion mutex poisoned");
                            inner.items.insert(
                                utterance.utterance_id.clone(),
                                UtteranceItem {
                                    client_id: client_id.clone(),
                                    utterance: utterance.clone(),
                                    created_mono: mono,
                                    result: None,
                                    invalid: false,
                                },
                            );
                        }
                        self.feed.publish_targeted(
                            WS_EVENT_ASSISTANT_COMPANION,
                            serde_json::to_value(&utterance).unwrap_or_else(|_| json!({})),
                            Some(EventAudience {
                                client_id,
                                connection_id: lease.connection_id,
                            }),
                        );
                    }
                    Err(err) if err.code == "companion_content_unavailable" => {
                        if let Ok(settings) = (self.settings_fn)() {
                            if let Some(day) =
                                companion_day_key(self.clock.wall_utc_ms(), &settings.time_zone)
                            {
                                let mut inner = self.inner.lock().expect("companion mutex poisoned");
                                inner
                                    .unavailable_day
                                    .insert(character.unwrap_or(CompanionCharacter::Cat), day);
                            }
                        }
                    }
                    Err(_) => {}
                }
            }
        }
        self.status().ok().and_then(|s| s.next_eligible_at)
    }

    pub fn wake(&self) {
        self.wake_notify.notify_one();
    }

    pub fn connection_closed(&self, connection_id: &str) {
        {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            inner.leases.remove(connection_id);
            let now = self.clock.wall_utc_ms();
            let mono = self.clock.monotonic_ms();
            self.clean_locked(&mut inner, now, mono);
        }
        self.wake();
    }

    pub fn revoke_client(&self, client_id: &str) {
        {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            inner.manual.retain(|_, v| v.client_id != client_id);
            inner.last_manual.remove(client_id);
            inner.leases.retain(|_, v| v.client_id != client_id);
            inner.expired_refs.retain(|_, v| v.client_id != client_id);
            inner.items.retain(|_, v| v.client_id != client_id);
        }
        self.wake();
    }

    pub fn history_cleared(&self) {
        {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            inner.items.clear();
            inner.expired_refs.clear();
        }
        self.policy_changed();
    }

    pub fn stop(&self) {
        let mut inner = self.inner.lock().expect("companion mutex poisoned");
        inner.closed = true;
        inner.leases.clear();
        inner.items.clear();
        inner.expired_refs.clear();
        inner.manual.clear();
        inner.last_manual.clear();
        self.wake_notify.notify_waiters();
    }

    fn make_utterance(
        &self,
        client_id: &str,
        lease: &CompanionLease,
        mode: CompanionMode,
        character: Option<CompanionCharacter>,
    ) -> Result<CompanionUtterance, ApiError> {
        let now = self.clock.wall_utc_ms();
        let mono = self.clock.monotonic_ms();
        let settings = (self.settings_fn)()?;
        let dnd = (self.dnd_fn)();

        let (policy_revision, last_manual_tpl) = {
            let mut inner = self.inner.lock().expect("companion mutex poisoned");
            self.clean_locked(&mut inner, now, mono);
            if !has_capacity_locked(&inner, client_id, &lease.display_instance_id) {
                return Err(ApiError::too_many_requests("companion_capacity"));
            }
            (inner.policy_revision, inner.last_manual_template.clone())
        };

        let tx_res: Result<CompanionUtterance, ApiError> = (|| {
            let store = self
                .store
                .lock()
                .map_err(|_| ApiError::service_unavailable("companion_state_unavailable"))?;
            let (prefs, mut budget) = read_companion_state_locked(&store)?;
            let trusted = {
                let mut inner = self.inner.lock().expect("companion mutex poisoned");
                inner
                    .clock_guard
                    .sample(self.clock.as_ref(), budget.last_trusted_wall_at)
                    .2
            };
            if !trusted {
                return Err(ApiError::service_unavailable("companion_clock_untrusted"));
            }
            if mode == CompanionMode::Automatic {
                let decision = evaluate_companion(&CompanionPolicyInput {
                    frequency: settings.frequency,
                    now_ms: now,
                    time_zone: &settings.time_zone,
                    preferences: &prefs,
                    budget: Some(&budget),
                    dnd,
                    storage_healthy: true,
                    clock_trusted: true,
                    display_available: true,
                    content_available: true,
                });
                if !decision.allowed {
                    return Err(ApiError::service_unavailable("companion_state_unavailable"));
                }
            }

            let now_parts = local_parts(now, &settings.time_zone)
                .ok_or_else(|| ApiError::service_unavailable("companion_state_unavailable"))?;
            let day = now_parts.date;

            let recent: Vec<CompanionUsedTemplate> = budget
                .used_templates
                .iter()
                .filter(|u| {
                    companion_day_key(u.last_used_at, &settings.time_zone).as_deref()
                        == Some(day.as_str())
                        || u.last_used_at > now.saturating_sub(86_400_000)
                })
                .cloned()
                .collect();
            let excluded_hashes: HashSet<&str> =
                recent.iter().map(|u| u.content_hash.as_str()).collect();
            let templates = companion_templates_for(character.unwrap_or(CompanionCharacter::Cat));
            let excluded_ids: HashSet<String> = templates
                .iter()
                .filter(|t| excluded_hashes.contains(sha256_text(t.text).as_str()))
                .map(|t| t.id.to_string())
                .collect();

            let template = select_companion_template(
                &TemplateSelectionInput {
                    mode,
                    hour: now_parts.hour,
                    day_key: Some(&day),
                    excluded_ids: &excluded_ids,
                    last_theme: budget.last_automatic_theme.as_deref(),
                    last_template_id: if mode == CompanionMode::Manual {
                        last_manual_tpl.as_deref()
                    } else {
                        None
                    },
                },
                templates,
            )
            .ok_or_else(|| ApiError::service_unavailable("companion_content_unavailable"))?;

            let digest = sha256_text(template.text);
            let utterance_id = Uuid::new_v4().to_string();

            budget
                .attempts
                .retain(|a| a.at > now.saturating_sub(72 * 3_600_000));
            let mut next_used: Vec<CompanionUsedTemplate> = recent
                .into_iter()
                .filter(|u| u.template_id != template.id && u.content_hash != digest)
                .collect();
            if next_used.len() >= 256
                || (mode == CompanionMode::Automatic && budget.attempts.len() >= 16)
            {
                return Err(ApiError::service_unavailable("companion_state_unavailable"));
            }
            next_used.push(CompanionUsedTemplate {
                template_id: template.id.to_string(),
                content_hash: digest.clone(),
                last_used_at: now,
            });
            budget.used_templates = next_used;
            budget.last_trusted_wall_at = now;
            if mode == CompanionMode::Automatic {
                budget.last_automatic_attempt_at = Some(now);
                budget.last_automatic_theme = Some(template.theme.to_string());
                budget.attempts.push(CompanionAttempt {
                    utterance_id: utterance_id.clone(),
                    at: now,
                    day_key: day.clone(),
                    time_zone: settings.time_zone.clone(),
                    template_id: template.id.to_string(),
                    content_hash: digest,
                });
            }

            store
                .with_immediate_transaction(|tx| tx.set_companion_budget(&budget))
                .map_err(|_| ApiError::service_unavailable("companion_state_unavailable"))?;

            let mut lo = now;
            let mut hi = now.saturating_add(27 * 3_600_000);
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if companion_day_key(mid, &settings.time_zone).as_deref() == Some(day.as_str()) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }

            Ok(CompanionUtterance {
                character,
                runtime_epoch: self.ws.runtime_epoch().to_string(),
                display_instance_id: lease.display_instance_id.clone(),
                lease_id: lease.lease_id.clone(),
                utterance_id,
                protocol_version: 1,
                mode,
                template_id: template.id.to_string(),
                theme: template.theme.to_string(),
                text: template.text.to_string(),
                action_id: template.action_id.map(str::to_string),
                created_at: now,
                expires_at: (now.saturating_add(15_000)).min(hi.saturating_sub(1)),
                reply_expires_at: now.saturating_add(REPLY_TTL_MS),
                display_state_seq: lease.state_seq,
                policy_revision,
                settings_version: settings.version,
                history_epoch: settings.history_epoch,
                display_duration_ms: 6_000,
            })
        })();

        if let Err(ref err) = tx_res {
            if err.code == "companion_state_unavailable" {
                self.storage_failure();
            } else if err.code == "companion_clock_untrusted" {
                let _ = self.status();
            }
        }
        tx_res
    }

    fn maybe_stamp_first_eligible(&self) {
        let Ok(store) = self.store.lock() else {
            return;
        };
        let res = store.with_immediate_transaction(|tx| {
            let Some(mut budget) = tx.get_companion_budget()? else {
                return Ok(());
            };
            if budget.first_eligible_at.is_none() {
                let (now_ms, _, trusted) = {
                    let mut inner = self.inner.lock().expect("companion mutex poisoned");
                    inner
                        .clock_guard
                        .sample(self.clock.as_ref(), budget.last_trusted_wall_at)
                };
                if trusted {
                    budget.first_eligible_at = Some(now_ms);
                    budget.last_trusted_wall_at = now_ms;
                    tx.set_companion_budget(&budget)?;
                }
            }
            Ok(())
        });
        if res.is_err() {
            self.storage_failure();
        }
    }

    fn check_identity(&self, client_id: &str, runtime_epoch: &str) -> Result<(), ApiError> {
        let has_assistant = (self.client_scopes_fn)(client_id)
            .is_some_and(|scopes| scopes.iter().any(|s| s == "assistant"));
        if !has_assistant {
            return Err(ApiError::forbidden("assistant_scope_required"));
        }
        self.check_epoch(runtime_epoch)
    }

    fn check_epoch(&self, runtime_epoch: &str) -> Result<(), ApiError> {
        if runtime_epoch != self.ws.runtime_epoch() {
            return Err(ApiError::conflict("companion_epoch_changed"));
        }
        Ok(())
    }

    fn is_lease_alive(&self, entry: &LeaseEntry) -> bool {
        if entry.terminal {
            return false;
        }
        let has_assistant = (self.client_scopes_fn)(&entry.client_id)
            .is_some_and(|scopes| scopes.iter().any(|s| s == "assistant"));
        if !has_assistant
            || !self
                .ws
                .owns_connection(&entry.client_id, &entry.lease.connection_id)
        {
            return false;
        }
        let now = self.clock.wall_utc_ms();
        let mono = self.clock.monotonic_ms();
        mono < entry.deadline_mono && now < entry.lease.expires_at && now >= entry.lease.server_now
    }

    fn find_live_lease_key_locked(
        &self,
        inner: &mut Inner,
        client_id: &str,
        lease_id: &str,
    ) -> Result<String, ApiError> {
        let found = inner
            .leases
            .iter()
            .find(|(_, e)| e.lease.lease_id == lease_id)
            .map(|(k, v)| (k.clone(), v.clone()));
        let Some((conn_id, entry)) = found else {
            return Err(ApiError::gone("companion_lease_expired"));
        };
        if entry.client_id != client_id {
            return Err(ApiError::not_found("companion_display_not_found"));
        }
        if !self.is_lease_alive(&entry) {
            if let Some(e) = inner.leases.get_mut(&conn_id) {
                e.terminal = true;
            }
            return Err(ApiError::gone("companion_lease_expired"));
        }
        Ok(conn_id)
    }

    fn select_eligible_locked(
        &self,
        inner: &mut Inner,
    ) -> Option<(CompanionLease, Option<CompanionCharacter>)> {
        let keys: Vec<String> = inner.leases.keys().cloned().collect();
        for k in keys {
            let alive = inner.leases.get(&k).is_some_and(|e| self.is_lease_alive(e));
            if !alive {
                if let Some(e) = inner.leases.get_mut(&k) {
                    e.terminal = true;
                }
            }
        }
        let mut eligible: Vec<&LeaseEntry> = inner
            .leases
            .values()
            .filter(|e| !e.terminal && e.state.visible && e.state.busy_reasons.is_empty())
            .collect();
        eligible.sort_by(|a, b| b.activity.cmp(&a.activity).then_with(|| a.order.cmp(&b.order)));
        eligible
            .first()
            .map(|e| (e.lease.clone(), e.state.character))
    }

    fn clean_locked(&self, inner: &mut Inner, now: i64, mono: u64) {
        let expired_ids: Vec<String> = inner
            .items
            .iter()
            .filter(|(_, item)| {
                now >= item.utterance.reply_expires_at
                    || now < item.utterance.created_at
                    || mono < item.created_mono
                    || mono.saturating_sub(item.created_mono) >= REPLY_TTL_MONO_MS
            })
            .map(|(k, _)| k.clone())
            .collect();

        for id in expired_ids {
            if let Some(item) = inner.items.remove(&id) {
                inner.expired_refs.insert(
                    id,
                    ExpiredRef {
                        client_id: item.client_id,
                        display_instance_id: item.utterance.display_instance_id,
                        lease_id: item.utterance.lease_id,
                        until_ms: now.saturating_add(REPLY_TTL_MS),
                    },
                );
            }
        }
        inner.expired_refs.retain(|_, v| now < v.until_ms);
        while inner.expired_refs.len() > 256 {
            if let Some(k) = inner.expired_refs.keys().next().cloned() {
                inner.expired_refs.remove(&k);
            } else {
                break;
            }
        }

        let live_lease_ids: HashSet<String> = inner
            .leases
            .values()
            .filter(|e| self.is_lease_alive(e))
            .map(|e| e.lease.lease_id.clone())
            .collect();
        inner.manual.retain(|lease_id, state| {
            state.cache.retain(|_, entry| {
                now.saturating_sub(entry.at_ms) < REPLY_TTL_MS
                    && now >= entry.at_ms
                    && mono >= entry.at_mono
                    && mono.saturating_sub(entry.at_mono) < REPLY_TTL_MONO_MS
            });
            !state.cache.is_empty() || live_lease_ids.contains(lease_id)
        });
        inner
            .last_manual
            .retain(|_, &mut at| now.saturating_sub(at) < REPLY_TTL_MS);
    }

    fn publish_policy_event(&self, ev: &CompanionPolicyEvent) {
        self.feed.publish(
            COMPANION_POLICY_EVENT_KIND,
            serde_json::to_value(ev).unwrap_or_else(|_| json!({})),
        );
    }
}

/// 后台轻陪伴自动调度循环（依据 `Clock` 确定的 `nextEligibleAt` 定时唤醒）。
pub async fn run_companion_loop(
    service: Arc<CompanionService>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    let notify = service.wake_notifier();
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let next_at = service.evaluate_and_emit_automatic();
        let sleep_dur = match next_at {
            Some(at_ms) => {
                let now_ms = service.clock.wall_utc_ms();
                let delta_ms = (at_ms - now_ms).clamp(50, 300_000) as u64;
                std::time::Duration::from_millis(delta_ms)
            }
            None => std::time::Duration::from_secs(60),
        };
        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = notify.notified() => {}
            _ = tokio::time::sleep(sleep_dur) => {}
        }
    }
}

fn read_companion_state(
    store: &Arc<Mutex<SqliteStore>>,
) -> Result<(CompanionPreferences, CompanionBudget), ApiError> {
    let guard = store
        .lock()
        .map_err(|_| ApiError::service_unavailable("companion_state_unavailable"))?;
    read_companion_state_locked(&guard)
}

fn read_companion_state_locked(
    store: &SqliteStore,
) -> Result<(CompanionPreferences, CompanionBudget), ApiError> {
    let prefs = store
        .get_companion_preferences()
        .map_err(|_| ApiError::service_unavailable("companion_state_unavailable"))?
        .ok_or_else(|| ApiError::service_unavailable("companion_state_unavailable"))?;
    let budget = store
        .get_companion_budget()
        .map_err(|_| ApiError::service_unavailable("companion_state_unavailable"))?
        .ok_or_else(|| ApiError::service_unavailable("companion_state_unavailable"))?;
    Ok((prefs, budget))
}

fn has_capacity_locked(inner: &Inner, client_id: &str, display_id: &str) -> bool {
    let total = inner.items.len();
    let per_client = inner
        .items
        .values()
        .filter(|i| i.client_id == client_id)
        .count();
    let per_display = inner
        .items
        .values()
        .filter(|i| i.client_id == client_id && i.utterance.display_instance_id == display_id)
        .count();
    total < MAX_ITEMS && per_client < MAX_ITEMS_PER_CLIENT && per_display < MAX_ITEMS_PER_DISPLAY
}

fn invalidate_pending_locked(inner: &mut Inner) {
    for item in inner.items.values_mut() {
        if item.result.is_none() {
            item.invalid = true;
        }
    }
}

fn state_fingerprint(state: &CompanionDisplayState) -> (bool, Vec<String>, u64, Option<String>) {
    let mut reasons: Vec<String> = state
        .busy_reasons
        .iter()
        .map(|r| serde_json::to_string(r).unwrap_or_default())
        .collect();
    reasons.sort();
    (
        state.visible,
        reasons,
        state.activity_seq,
        state.character.map(|c| c.as_str().to_string()),
    )
}

fn sha256_text(text: &str) -> String {
    hex::encode(Sha256::digest(text.trim().as_bytes()))
}

fn validate_protocol_and_epoch(protocol_version: u32, runtime_epoch: &str) -> Result<(), ApiError> {
    if protocol_version != 1 {
        return Err(ApiError::bad_request("companion_protocol_unsupported"));
    }
    if !is_canonical_uuid(runtime_epoch) {
        return Err(ApiError::bad_request("companion_request_invalid"));
    }
    Ok(())
}

fn validate_display_state(state: &CompanionDisplayState) -> Result<(), ApiError> {
    if state.busy_reasons.len() > 5 {
        return Err(ApiError::bad_request("companion_request_invalid"));
    }
    let uniq: HashSet<_> = state.busy_reasons.iter().collect();
    if uniq.len() != state.busy_reasons.len() {
        return Err(ApiError::bad_request("companion_request_invalid"));
    }
    Ok(())
}

fn validate_acquire(req: &CompanionAcquireRequest) -> Result<(), ApiError> {
    validate_protocol_and_epoch(req.protocol_version, &req.runtime_epoch)?;
    if !is_canonical_uuid(&req.connection_id) || !is_canonical_uuid(&req.display_instance_id) {
        return Err(ApiError::bad_request("companion_request_invalid"));
    }
    validate_display_state(&req.state)
}

fn validate_renew(req: &CompanionRenewRequest) -> Result<(), ApiError> {
    validate_protocol_and_epoch(req.protocol_version, &req.runtime_epoch)?;
    if !is_canonical_uuid(&req.lease_id) || req.state_seq == 0 {
        return Err(ApiError::bad_request("companion_request_invalid"));
    }
    validate_display_state(&req.state)
}

fn validate_release(req: &CompanionReleaseRequest) -> Result<(), ApiError> {
    validate_protocol_and_epoch(req.protocol_version, &req.runtime_epoch)?;
    if !is_canonical_uuid(&req.lease_id) {
        return Err(ApiError::bad_request("companion_request_invalid"));
    }
    Ok(())
}

fn validate_say(req: &CompanionSayRequest) -> Result<(), ApiError> {
    validate_protocol_and_epoch(req.protocol_version, &req.runtime_epoch)?;
    if !is_canonical_uuid(&req.lease_id)
        || req.request_seq == 0
        || !is_valid_reminder_request_id(&req.request_id)
    {
        return Err(ApiError::bad_request("companion_request_invalid"));
    }
    Ok(())
}

fn validate_ack(req: &CompanionAckRequest) -> Result<(), ApiError> {
    validate_protocol_and_epoch(req.protocol_version, &req.runtime_epoch)?;
    if !is_canonical_uuid(&req.lease_id) || !is_canonical_uuid(&req.utterance_id) {
        return Err(ApiError::bad_request("companion_request_invalid"));
    }
    Ok(())
}
