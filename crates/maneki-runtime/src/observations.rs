//! 多 Agent 守夜聚合器（增量事件、全量快照、v3 `testPing` 限流、UUID 跨源合并、等待通知与处置）。
//!
//! 严格对标 `packages/runtime/src/session-observations.ts` 与 `docs/architecture.md §4、§10.5`。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use maneki_core::{
    is_canonical_uuid, is_observation_project_name, is_observation_project_parent,
    is_valid_session_id, is_valid_source_or_profile_id, logical_observation_key,
    sanitize_observation_summary, validate_and_sanitize_event, AuditCategory, AuditKind, AuditSink,
    BriefingWaiting, Clock, HostRegistry, ObservationEventKind, ObservationHost, ObservationPhase,
    ObservedSession, PetState, SessionFocusHint, SessionObservationEventInput,
    SessionObservationSource, SessionSnapshotInput, TestPingRateLimiter, MAX_BRIEFING_ITEMS,
};
use maneki_protocol::{
    ObservationAckRequest, ObservationDismissRequest, ObservationEventReceipt,
    ObservationReportMeta, ObservationsDiagnostics, TestPingPayload, WaitingClearedPayload,
    WaitingObservationPayload, WS_EVENT_ASSISTANT_OBSERVATIONS_CHANGED, WS_EVENT_EXPRESSION_SAY,
    WS_EVENT_OBSERVATIONS_TEST_PING, WS_EVENT_OBSERVATIONS_WAITING,
    WS_EVENT_OBSERVATIONS_WAITING_CLEARED,
};
use serde_json::json;
use uuid::Uuid;

use crate::error::ApiError;
use crate::events::EventFeed;
use crate::expressions::ExpressionStateFeed;

const SNAPSHOT_TTL_MS: i64 = 15_000;
const MAX_SOURCES: usize = 64;
const MAX_SESSIONS_PER_SOURCE: usize = 64;
const MAX_OBSERVED_AT_FUTURE_SKEW_MS: i64 = 60_000;
const TEST_PING_EPHEMERAL_TTL_MS: i64 = 3_000;
const RESULT_NOTICE_COOLDOWN_MS: i64 = 15_000;
const RESULT_NOTICE_TTL_MS: u32 = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceMode {
    Snapshot,
    Event,
}

#[derive(Debug, Clone)]
struct SourceRecord {
    mode: SourceMode,
    client_id: String,
    source_id: String,
    host: Option<ObservationHost>,
    profile_id: String,
    report_sequence: u64,
    connected: bool,
    truncated: bool,
    last_seen_at: i64,
    sessions: Vec<ObservedSession>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WaitChange {
    Repeat,
    Replace,
}

#[derive(Debug, Clone)]
struct ObservationEntry {
    source_key: String,
    client_id: String,
    source_id: String,
    profile_id: String,
    row_index: usize,
    row: ObservedSession,
    host: ObservationHost,
    online: bool,
    wait_change: Option<WaitChange>,
}

#[derive(Debug, Clone)]
struct SelectionEntry {
    id: String,
    source_id: String,
    online: bool,
    phase: ObservationPhase,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DispositionAction {
    Dismiss,
    Ack,
}

#[derive(Debug, Clone, Copy)]
struct LocalDisposition {
    phase: ObservationPhase,
    action: DispositionAction,
}

#[derive(Debug, Clone)]
struct LatestWatermark {
    observed_at: i64,
    phase: ObservationPhase,
    source_id: String,
    sequence: Option<u64>,
    expired_terminal: bool,
}

#[derive(Debug, Clone)]
struct WaitingIdentity {
    waiting_id: String,
    host: ObservationHost,
    client_id: String,
    source_id: String,
    session_id: String,
}

#[derive(Debug, Clone)]
struct WaitingState {
    identity: WaitingIdentity,
    acknowledged: bool,
}

#[derive(Debug, Clone)]
struct EphemeralTestPing {
    client_id: String,
    expires_at: i64,
}

/// 简报中所需的会话观察汇总段。
#[derive(Debug, Clone)]
pub struct ObservationBriefingSlice {
    pub waiting: Vec<BriefingWaiting>,
    pub active_count: usize,
    pub online_sources: usize,
    pub offline_sources: usize,
    pub partial_sessions: bool,
}

struct Inner {
    sources: HashMap<String, SourceRecord>,
    selections: HashMap<String, SelectionEntry>,
    dispositions: HashMap<String, LocalDisposition>,
    waiting: HashMap<String, WaitingState>,
    latest: HashMap<String, LatestWatermark>,
    last_report: Option<ObservationReportMeta>,
    test_ping_limiter: TestPingRateLimiter,
    ephemeral_test_pings: Vec<EphemeralTestPing>,
    next_result_notice_at: i64,
}

struct SideEffects {
    aggregate_state: Option<Option<PetState>>,
    waiting_cleared: Vec<WaitingClearedPayload>,
    waiting_notices: Vec<WaitingObservationPayload>,
    result_notice: Option<(String, &'static str)>,
    publish_changed: bool,
    audit_events: Vec<(ObservationHost, ObservationPhase, String)>,
}

impl SideEffects {
    fn empty() -> Self {
        Self {
            aggregate_state: None,
            waiting_cleared: Vec::new(),
            waiting_notices: Vec::new(),
            result_notice: None,
            publish_changed: false,
            audit_events: Vec::new(),
        }
    }
}

/// 跨宿主有界会话观察聚合器。
pub struct SessionObservations {
    inner: Mutex<Inner>,
    registry: HostRegistry,
    clock: Arc<dyn Clock>,
    feed: Arc<EventFeed>,
    expressions: Arc<ExpressionStateFeed>,
    audit: Arc<dyn AuditSink>,
    is_client_active: Arc<dyn Fn(&str) -> bool + Send + Sync>,
    is_dnd: Arc<dyn Fn() -> bool + Send + Sync>,
}

impl SessionObservations {
    pub fn new(
        clock: Arc<dyn Clock>,
        feed: Arc<EventFeed>,
        expressions: Arc<ExpressionStateFeed>,
        audit: Arc<dyn AuditSink>,
        is_client_active: Arc<dyn Fn(&str) -> bool + Send + Sync>,
        is_dnd: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        Self {
            inner: Mutex::new(Inner {
                sources: HashMap::new(),
                selections: HashMap::new(),
                dispositions: HashMap::new(),
                waiting: HashMap::new(),
                latest: HashMap::new(),
                last_report: None,
                test_ping_limiter: TestPingRateLimiter::new(),
                ephemeral_test_pings: Vec::new(),
                next_result_notice_at: 0,
            }),
            registry: HostRegistry::builtin(),
            clock,
            feed,
            expressions,
            audit,
            is_client_active,
            is_dnd,
        }
    }

    /// 增量事件上报（`POST /v1/observations/event`），支持 v3 `testPing: true`。
    pub fn report_event(
        &self,
        client_id: &str,
        raw: SessionObservationEventInput,
    ) -> Result<ObservationEventReceipt, ApiError> {
        let now = self.clock.wall_utc_ms();
        let sanitized = validate_and_sanitize_event(&raw, &self.registry, now)
            .map_err(|_| ApiError::bad_request("observation_report_invalid"))?;

        // v3 临时测试招手通路（不写活动会话表、不改状态/waitingCount、3 秒自动过期、受 6/min 限流）
        if sanitized.test_ping == Some(true) {
            {
                let mut inner = self.inner.lock().expect("observations mutex poisoned");
                prune_test_pings(&mut inner.ephemeral_test_pings, now);
                if !inner.test_ping_limiter.check_and_record(client_id, now) {
                    return Err(ApiError::too_many_requests("test_ping_rate_limited"));
                }
                inner.ephemeral_test_pings.push(EphemeralTestPing {
                    client_id: client_id.to_string(),
                    expires_at: now.saturating_add(TEST_PING_EPHEMERAL_TTL_MS),
                });
            }

            let payload = TestPingPayload {
                host: sanitized.host,
                client_id: client_id.to_string(),
                received_at: now,
            };
            // 无论勿扰是否开启，均向桌面广播验证回执（见 architecture §10.5）
            self.feed.publish(
                WS_EVENT_OBSERVATIONS_TEST_PING,
                serde_json::to_value(&payload).unwrap_or_else(|_| json!({})),
            );
            self.audit.record(maneki_core::AuditEvent::new_redacted(
                "",
                now,
                AuditCategory::Session,
                AuditKind::TestPingReceived,
                client_id,
                Some(sanitized.host.as_str()),
                None,
                None,
                None,
                Some(&json!({ "testPing": true })),
            ));
            return Ok(ObservationEventReceipt {
                accepted: true,
                session: None,
                test_ping: Some(true),
                received_at: Some(now),
            });
        }

        let host = sanitized.host;
        let source_id = sanitized
            .source_id
            .clone()
            .unwrap_or_else(|| format!("hook-{}", host.as_str()));
        let profile_id = sanitized
            .profile_id
            .clone()
            .unwrap_or_else(|| host.as_str().to_string());
        let observed_at = sanitized.observed_at.unwrap_or(now);
        let session_id = sanitized.session_id.clone();
        let project_name = sanitized.project_name.clone();
        let project_parent = sanitized.project_parent.clone();
        let phase = sanitized.phase;
        let summary = sanitized.summary.clone();
        let incoming_focus = sanitized.focus_hint.clone();
        let explicit_profile = raw.profile_id.is_some();

        let (mut returned_session, effects) = {
            let mut inner = self.inner.lock().expect("observations mutex poisoned");
            let mut effects = self.refresh_locked(&mut inner, now);

            let key = format!("{client_id}:{source_id}");
            if let Some(prev) = inner.sources.get(&key) {
                if prev.mode != SourceMode::Event
                    || (explicit_profile && prev.profile_id != profile_id)
                {
                    return Err(ApiError::bad_request("observation_report_invalid"));
                }
            }

            let effective_profile = inner
                .sources
                .get(&key)
                .map(|p| p.profile_id.clone())
                .unwrap_or_else(|| profile_id.clone());

            let existing_idx = inner.sources.get(&key).and_then(|p| {
                p.sessions
                    .iter()
                    .position(|s| s.session_id == session_id && s.host == Some(host))
            });
            let existing = existing_idx
                .and_then(|idx| inner.sources.get(&key).map(|p| p.sessions[idx].clone()));

            if let Some(ref ex) = existing {
                if observed_at < ex.observed_at {
                    return Ok(ObservationEventReceipt {
                        accepted: true,
                        session: Some(strip_local_focus(ex)),
                        test_ping: None,
                        received_at: None,
                    });
                }
            }

            let logical_key = logical_observation_key(
                &self.registry,
                client_id,
                &source_id,
                &effective_profile,
                host,
                &session_id,
            );

            if sanitized.event_kind == Some(ObservationEventKind::SessionEnded) {
                let (view_rows, _) = self.compute_view_locked(&mut inner, now, false);
                if let Some(current) = view_rows.get(&logical_key) {
                    if current.online && current.row.phase.is_terminal() {
                        return Ok(ObservationEventReceipt {
                            accepted: true,
                            session: Some(strip_local_focus(&current.row)),
                            test_ping: None,
                            received_at: None,
                        });
                    }
                }
            }

            let next_sequence = existing.as_ref().map_or(0, |e| e.sequence).saturating_add(1);
            let merged_focus = merge_focus_hint(
                existing.as_ref().and_then(|e| e.focus_hint.as_ref()),
                incoming_focus.as_ref(),
            );
            let focus_pid_at = if incoming_focus.as_ref().and_then(|h| h.pid).is_some() {
                Some(observed_at.min(now))
            } else {
                existing.as_ref().and_then(|e| e.focus_pid_at)
            };

            let updated = ObservedSession {
                session_id: session_id.clone(),
                project_name,
                project_parent,
                phase,
                selection_id: None,
                acknowledged: None,
                sequence: next_sequence,
                wait_start_sequence: None,
                observed_at,
                host: Some(host),
                summary,
                focus_hint: merged_focus,
                focus_pid_at,
            };

            if !is_current_event(&updated, now) {
                let should_mark_expired = inner.latest.get(&logical_key).is_some_and(|latest| {
                    phase.is_terminal()
                        && (observed_at > latest.observed_at
                            || (observed_at == latest.observed_at
                                && source_id.as_str() >= latest.source_id.as_str()))
                        && !(latest.expired_terminal
                            && observed_at == latest.observed_at
                            && source_id == latest.source_id)
                });
                if should_mark_expired {
                    inner.latest.insert(
                        logical_key.clone(),
                        LatestWatermark {
                            phase,
                            observed_at,
                            source_id: source_id.clone(),
                            sequence: None,
                            expired_terminal: true,
                        },
                    );
                    inner.dispositions.remove(&logical_key);
                    inner.last_report = Some(ObservationReportMeta {
                        host,
                        received_at: now,
                    });
                    let change_fx = self.notify_change_locked(&mut inner, now);
                    merge_effects(&mut effects, change_fx);
                }
                (updated, effects)
            } else {
                let has_previous = inner.sources.contains_key(&key);
                ensure_source_capacity_locked(&mut inner, has_previous)?;

                let (mut sessions, mut truncated, prev_report_seq) =
                    match inner.sources.get(&key) {
                        Some(p) => (p.sessions.clone(), p.truncated, p.report_sequence),
                        None => (Vec::new(), false, 0),
                    };

                if let Some(idx) = existing_idx {
                    sessions[idx] = updated.clone();
                } else {
                    if sessions.len() >= MAX_SESSIONS_PER_SOURCE {
                        let evict_idx = sessions
                            .iter()
                            .enumerate()
                            .filter(|(_, s)| s.phase.is_terminal())
                            .min_by_key(|(_, s)| s.observed_at)
                            .map(|(i, _)| i);
                        if let Some(i) = evict_idx {
                            sessions.remove(i);
                        } else {
                            truncated = true;
                            if let Some((i, _)) = sessions
                                .iter()
                                .enumerate()
                                .min_by_key(|(_, s)| s.observed_at)
                            {
                                sessions.remove(i);
                            }
                        }
                    }
                    sessions.push(updated.clone());
                }

                let next_source = SourceRecord {
                    mode: SourceMode::Event,
                    client_id: client_id.to_string(),
                    source_id: source_id.clone(),
                    host: Some(host),
                    profile_id: effective_profile,
                    report_sequence: prev_report_seq.saturating_add(1),
                    connected: true,
                    truncated,
                    last_seen_at: now,
                    sessions,
                };
                inner.sources.insert(key, next_source.clone());

                let results = if matches!(
                    phase,
                    ObservationPhase::Completed | ObservationPhase::Failed
                ) {
                    vec![updated.clone()]
                } else {
                    Vec::new()
                };
                let report_fx =
                    self.notify_report_locked(&mut inner, now, host, &next_source, &results);
                merge_effects(&mut effects, report_fx);
                if existing.as_ref().map(|e| e.phase) != Some(phase) {
                    effects
                        .audit_events
                        .push((host, phase, client_id.to_string()));
                }
                (updated, effects)
            }
        };

        self.flush_effects(effects, now);
        // 进程线索只留在桌面快照，绝不泄漏到 202 回执、CLI 输出或宿主日志
        returned_session.focus_hint = None;
        returned_session.focus_pid_at = None;
        Ok(ObservationEventReceipt {
            accepted: true,
            session: Some(returned_session),
            test_ping: None,
            received_at: None,
        })
    }

    /// 常驻宿主全量快照上报（`POST /v1/observations/sessions`，用于 dsh 插件）。
    pub fn report_snapshot(
        &self,
        client_id: &str,
        input: SessionSnapshotInput,
    ) -> Result<(), ApiError> {
        let now = self.clock.wall_utc_ms();
        let host = input.host.unwrap_or(ObservationHost::Dsh);
        if !is_canonical_uuid(&input.source_id)
            || !is_valid_source_or_profile_id(&input.profile_id)
            || input.sessions.len() > MAX_SESSIONS_PER_SOURCE
        {
            return Err(ApiError::bad_request("observation_report_invalid"));
        }

        let key = format!("{client_id}:{}", input.source_id);
        let latest_allowed = now.saturating_add(MAX_OBSERVED_AT_FUTURE_SKEW_MS);

        let effects = {
            let mut inner = self.inner.lock().expect("observations mutex poisoned");
            let mut rows = Vec::with_capacity(input.sessions.len());
            let mut seen_ids = HashSet::with_capacity(input.sessions.len());

            for raw_row in &input.sessions {
                if !is_valid_session_id(&raw_row.session_id)
                    || !seen_ids.insert(raw_row.session_id.as_str())
                {
                    return Err(ApiError::bad_request("observation_report_invalid"));
                }
                let allow_empty_dsh =
                    host == ObservationHost::Dsh && raw_row.project_name.is_empty();
                if !allow_empty_dsh && !is_observation_project_name(&raw_row.project_name) {
                    return Err(ApiError::bad_request("observation_report_invalid"));
                }
                if let Some(parent) = raw_row.project_parent.as_deref() {
                    if !is_observation_project_parent(parent) {
                        return Err(ApiError::bad_request("observation_report_invalid"));
                    }
                }
                if let Some(ref hint) = raw_row.focus_hint {
                    if !hint.is_valid() {
                        return Err(ApiError::bad_request("observation_report_invalid"));
                    }
                }
                if let Some(wait_start) = raw_row.wait_start_sequence {
                    if host != ObservationHost::Dsh
                        || raw_row.phase != ObservationPhase::WaitingInput
                        || wait_start > raw_row.sequence
                    {
                        return Err(ApiError::bad_request("observation_report_invalid"));
                    }
                }
                if raw_row.observed_at < 0 {
                    return Err(ApiError::bad_request("observation_report_invalid"));
                }

                let focus_hint = if input.connected {
                    raw_row.focus_hint.clone()
                } else {
                    None
                };
                let summary = sanitize_observation_summary(raw_row.summary.as_deref());
                let mut value = ObservedSession {
                    session_id: raw_row.session_id.clone(),
                    project_name: raw_row.project_name.clone(),
                    project_parent: raw_row.project_parent.clone(),
                    phase: raw_row.phase,
                    selection_id: None,
                    acknowledged: None,
                    sequence: raw_row.sequence,
                    wait_start_sequence: raw_row.wait_start_sequence,
                    observed_at: raw_row.observed_at,
                    host: Some(host),
                    summary,
                    focus_pid_at: focus_hint
                        .as_ref()
                        .and_then(|h| h.pid)
                        .map(|_| now.min(raw_row.observed_at)),
                    focus_hint,
                };

                // 时钟回拨保护：仅 dsh 同一客户端、来源、配置与会话已受理的原样心跳可沿用旧时间戳
                if value.observed_at > latest_allowed {
                    let prior = inner
                        .sources
                        .get(&key)
                        .filter(|s| {
                            host == ObservationHost::Dsh
                                && s.mode == SourceMode::Snapshot
                                && s.profile_id == input.profile_id
                        })
                        .and_then(|s| s.sessions.iter().find(|r| r.session_id == value.session_id));
                    let Some(prior) = prior else {
                        return Err(ApiError::bad_request("observation_report_invalid"));
                    };
                    if !snapshot_row_matches_prior(prior, &value, input.connected) {
                        return Err(ApiError::bad_request("observation_report_invalid"));
                    }
                    value.focus_pid_at = if input.connected {
                        prior.focus_pid_at
                    } else {
                        None
                    };
                }

                rows.push(value);
            }

            let mut effects = self.refresh_locked(&mut inner, now);
            let previous = inner.sources.get(&key).cloned();
            if let Some(ref prev) = previous {
                if prev.mode != SourceMode::Snapshot {
                    return Err(ApiError::bad_request("observation_report_invalid"));
                }
                if input.report_sequence <= prev.report_sequence {
                    return Ok(());
                }
                if prev.profile_id != input.profile_id {
                    return Err(ApiError::bad_request("observation_report_invalid"));
                }
            }

            let prior_rows: HashMap<&str, &ObservedSession> = previous
                .as_ref()
                .map(|p| {
                    p.sessions
                        .iter()
                        .filter(|r| r.host == Some(host))
                        .map(|r| (r.session_id.as_str(), r))
                        .collect()
                })
                .unwrap_or_default();

            for row in &rows {
                if let Some(&older) = prior_rows.get(row.session_id.as_str()) {
                    let wait_start_conflict = older.wait_start_sequence.is_some()
                        && row.wait_start_sequence.is_some()
                        && older.wait_start_sequence != row.wait_start_sequence;
                    if row.sequence < older.sequence
                        || (row.sequence == older.sequence
                            && (older.phase != row.phase
                                || older.observed_at != row.observed_at
                                || wait_start_conflict))
                    {
                        return Err(ApiError::conflict("observation_sequence_conflict"));
                    }
                }
            }

            ensure_source_capacity_locked(&mut inner, previous.is_some())?;

            let next = SourceRecord {
                mode: SourceMode::Snapshot,
                client_id: client_id.to_string(),
                source_id: input.source_id.clone(),
                host: Some(host),
                profile_id: input.profile_id.clone(),
                report_sequence: input.report_sequence,
                connected: input.connected,
                truncated: input.truncated,
                last_seen_at: now,
                sessions: rows.clone(),
            };
            inner.sources.insert(key, next.clone());

            let changed = match &previous {
                None => true,
                Some(prev) => {
                    prev.connected != next.connected
                        || prev.truncated != next.truncated
                        || prev.sessions != rows
                }
            };
            if changed {
                let results: Vec<ObservedSession> =
                    if previous.as_ref().is_some_and(|p| p.connected) && next.connected {
                        rows.iter()
                            .filter(|row| {
                                matches!(
                                    row.phase,
                                    ObservationPhase::Completed | ObservationPhase::Failed
                                ) && prior_rows
                                    .get(row.session_id.as_str())
                                    .is_some_and(|prior| !prior.phase.is_terminal())
                            })
                            .cloned()
                            .collect()
                    } else {
                        Vec::new()
                    };
                let report_fx = self.notify_report_locked(&mut inner, now, host, &next, &results);
                merge_effects(&mut effects, report_fx);
            }
            effects
        };

        self.flush_effects(effects, now);
        Ok(())
    }

    /// 桌面确认已看见某轮等待（`POST /v1/observations/ack`，强制校验 `selectionId`）。
    pub fn acknowledge(&self, req: &ObservationAckRequest) -> Result<(), ApiError> {
        self.apply_disposition(
            Some(req.selection_id.as_str()),
            &req.client_id,
            &req.source_id,
            &req.session_id,
            req.host,
            req.sequence,
            DispositionAction::Ack,
        )
    }

    /// 桌面隐藏/忽略某条观察记录（`POST /v1/observations/dismiss`，可选校验 `selectionId`）。
    pub fn dismiss(&self, req: &ObservationDismissRequest) -> Result<(), ApiError> {
        self.apply_disposition(
            req.selection_id.as_deref(),
            &req.client_id,
            &req.source_id,
            &req.session_id,
            req.host,
            req.sequence,
            DispositionAction::Dismiss,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_disposition(
        &self,
        selection_id: Option<&str>,
        client_id: &str,
        source_id: &str,
        session_id: &str,
        host: ObservationHost,
        sequence: u64,
        action: DispositionAction,
    ) -> Result<(), ApiError> {
        if client_id.is_empty()
            || client_id.len() > 64
            || source_id.is_empty()
            || source_id.len() > 64
            || session_id.is_empty()
            || session_id.len() > 160
        {
            return Err(ApiError::bad_request("observation_report_invalid"));
        }
        if let Some(sel) = selection_id {
            if sel.is_empty() || sel.len() > 36 {
                return Err(ApiError::bad_request("observation_report_invalid"));
            }
        } else if action == DispositionAction::Ack {
            return Err(ApiError::bad_request("observation_report_invalid"));
        }

        let now = self.clock.wall_utc_ms();
        let effects = {
            let mut inner = self.inner.lock().expect("observations mutex poisoned");
            let mut effects = self.refresh_locked(&mut inner, now);
            let source_key = format!("{client_id}:{source_id}");
            let (source_profile, row_seq, row_phase, row_idx) = {
                let source = inner
                    .sources
                    .get(&source_key)
                    .ok_or_else(|| ApiError::not_found("observation_not_found"))?;
                let (idx, row) = source
                    .sessions
                    .iter()
                    .enumerate()
                    .find(|(_, item)| {
                        item.session_id == session_id && item.host.or(source.host) == Some(host)
                    })
                    .ok_or_else(|| ApiError::not_found("observation_not_found"))?;
                (source.profile_id.clone(), row.sequence, row.phase, idx)
            };

            let logical_key = logical_observation_key(
                &self.registry,
                client_id,
                source_id,
                &source_profile,
                host,
                session_id,
            );
            let (view_rows, _) = self.compute_view_locked(&mut inner, now, false);
            let Some(selected) = view_rows.get(&logical_key) else {
                return Err(ApiError::conflict("observation_changed"));
            };
            let matches_row =
                selected.source_key == source_key && selected.row_index == row_idx;
            let current_sel = selection_id_locked(&mut inner, &logical_key, selected);
            let sel_mismatch = selection_id.is_some_and(|want| want != current_sel);
            let is_hidden = is_hidden_locked(&inner, &logical_key, row_phase);

            if row_seq != sequence
                || !matches_row
                || sel_mismatch
                || (action == DispositionAction::Ack
                    && (!selected.online
                        || row_phase != ObservationPhase::WaitingInput
                        || is_hidden))
            {
                return Err(ApiError::conflict("observation_changed"));
            }

            inner.dispositions.insert(
                logical_key,
                LocalDisposition {
                    action,
                    phase: row_phase,
                },
            );
            let change_fx = self.notify_change_locked(&mut inner, now);
            merge_effects(&mut effects, change_fx);
            effects
        };

        self.flush_effects(effects, now);
        Ok(())
    }

    /// 客户端被撤销时，立即移除其名下所有观察源与测试招手限流状态。
    pub fn revoke_client(&self, client_id: &str) {
        let now = self.clock.wall_utc_ms();
        let effects = {
            let mut inner = self.inner.lock().expect("observations mutex poisoned");
            inner.test_ping_limiter.remove_client(client_id);
            inner
                .ephemeral_test_pings
                .retain(|p| p.client_id != client_id);
            let before = inner.sources.len();
            inner.sources.retain(|_, s| s.client_id != client_id);
            if inner.sources.len() != before {
                self.notify_change_locked(&mut inner, now)
            } else {
                SideEffects::empty()
            }
        };
        self.flush_effects(effects, now);
    }

    /// 定期检查租约过期（事件 TTL 与 15s 快照心跳租约）并清理 3 秒临时测试招手。
    pub fn tick(&self) {
        let now = self.clock.wall_utc_ms();
        let effects = {
            let mut inner = self.inner.lock().expect("observations mutex poisoned");
            prune_test_pings(&mut inner.ephemeral_test_pings, now);
            self.refresh_locked(&mut inner, now)
        };
        self.flush_effects(effects, now);
    }

    /// 返回最近一次上报元信息。
    pub fn latest_report(&self) -> Option<ObservationReportMeta> {
        self.inner
            .lock()
            .expect("observations mutex poisoned")
            .last_report
            .clone()
    }

    /// 桌面快照视图（包含内存态 `focusHint`、`focusPidAt`、`selectionId` 与 `acknowledged`）。
    pub fn snapshot(&self) -> Vec<SessionObservationSource> {
        let now = self.clock.wall_utc_ms();
        let (result, effects) = {
            let mut inner = self.inner.lock().expect("observations mutex poisoned");
            let effects = self.refresh_locked(&mut inner, now);
            let (view_rows, _) = self.compute_view_locked(&mut inner, now, false);

            let mut by_source: HashMap<String, Vec<ObservedSession>> = HashMap::new();
            for (logical_key, obs) in &view_rows {
                if is_hidden_locked(&inner, logical_key, obs.row.phase) {
                    continue;
                }
                let sel_id = selection_id_locked(&mut inner, logical_key, obs);
                let acked = inner
                    .dispositions
                    .get(logical_key)
                    .is_some_and(|d| d.action == DispositionAction::Ack && d.phase == obs.row.phase);
                let mut row = obs.row.clone();
                row.selection_id = Some(sel_id);
                row.acknowledged = if acked { Some(true) } else { None };
                by_source
                    .entry(obs.source_key.clone())
                    .or_default()
                    .push(row);
            }

            let mut ordered_sources: Vec<(String, &SourceRecord)> = inner
                .sources
                .iter()
                .map(|(k, v)| (k.clone(), v))
                .collect();
            ordered_sources.sort_by_key(|a| std::cmp::Reverse(a.1.last_seen_at));

            let out = ordered_sources
                .into_iter()
                .map(|(key, src)| SessionObservationSource {
                    client_id: src.client_id.clone(),
                    source_id: src.source_id.clone(),
                    host: src.host,
                    profile_id: src.profile_id.clone(),
                    connected: src.connected,
                    truncated: src.truncated,
                    last_seen_at: src.last_seen_at,
                    sessions: by_source.remove(&key).unwrap_or_default(),
                })
                .collect();
            (out, effects)
        };
        self.flush_effects(effects, now);
        result
    }

    /// 跨 Agent 开工简报投影（严禁包含 `focusHint`、`focusPidAt`、`selectionId`）。
    pub fn briefing(&self) -> ObservationBriefingSlice {
        let now = self.clock.wall_utc_ms();
        let mut inner = self.inner.lock().expect("observations mutex poisoned");
        let (view_rows, online_keys) = self.compute_view_locked(&mut inner, now, false);

        let mut active_count = 0usize;
        let mut partial_sessions = online_keys
            .iter()
            .any(|k| inner.sources.get(k).is_some_and(|s| s.truncated));
        let mut waiting: Vec<BriefingWaiting> = Vec::new();

        for (logical_key, obs) in &view_rows {
            if !obs.online || is_hidden_locked(&inner, logical_key, obs.row.phase) {
                continue;
            }
            if matches!(
                obs.row.phase,
                ObservationPhase::Working | ObservationPhase::Thinking
            ) {
                active_count += 1;
            }
            if obs.row.phase != ObservationPhase::WaitingInput {
                continue;
            }
            waiting.push(BriefingWaiting {
                host: obs.host,
                client_id: obs.client_id.clone(),
                profile_id: obs.profile_id.clone(),
                source_id: obs.source_id.clone(),
                project_name: obs.row.project_name.clone(),
                session_id: obs.row.session_id.clone(),
                summary: obs.row.summary.clone(),
                observed_at: obs.row.observed_at,
            });
        }
        waiting.sort_by_key(|w| std::cmp::Reverse(w.observed_at));
        if waiting.len() > MAX_BRIEFING_ITEMS {
            partial_sessions = true;
            waiting.truncate(MAX_BRIEFING_ITEMS);
        }

        let online_sources = online_keys.len();
        let offline_sources = inner.sources.len().saturating_sub(online_sources);
        ObservationBriefingSlice {
            waiting,
            active_count,
            online_sources,
            offline_sources,
            partial_sessions,
        }
    }

    /// 返回诊断统计摘要（零正文、零路径、零 PID）。
    pub fn diagnostics(&self) -> ObservationsDiagnostics {
        let now = self.clock.wall_utc_ms();
        let mut inner = self.inner.lock().expect("observations mutex poisoned");
        let (view_rows, online_keys) = self.compute_view_locked(&mut inner, now, false);
        let mut active_sessions = 0usize;
        let mut waiting_sessions = 0usize;
        for (logical_key, obs) in &view_rows {
            if !obs.online || is_hidden_locked(&inner, logical_key, obs.row.phase) {
                continue;
            }
            if !obs.row.phase.is_terminal() {
                active_sessions += 1;
            }
            if obs.row.phase == ObservationPhase::WaitingInput {
                waiting_sessions += 1;
            }
        }
        let online_sources = online_keys.len();
        let offline_sources = inner.sources.len().saturating_sub(online_sources);
        ObservationsDiagnostics {
            online_sources,
            offline_sources,
            active_sessions,
            waiting_sessions,
        }
    }

    /// 返回当前未过期的临时测试招手数量（3 秒后自动归零）。
    pub fn active_test_ping_count(&self) -> usize {
        let now = self.clock.wall_utc_ms();
        let mut inner = self.inner.lock().expect("observations mutex poisoned");
        prune_test_pings(&mut inner.ephemeral_test_pings, now);
        inner.ephemeral_test_pings.len()
    }

    /// 关闭观察器并清除待答提示。
    pub fn close(&self) {
        let cleared: Vec<WaitingClearedPayload> = {
            let mut inner = self.inner.lock().expect("observations mutex poisoned");
            inner.sources.clear();
            inner.selections.clear();
            inner.latest.clear();
            inner.dispositions.clear();
            inner.ephemeral_test_pings.clear();
            inner
                .waiting
                .drain()
                .map(|(_, w)| WaitingClearedPayload {
                    waiting_id: w.identity.waiting_id,
                    client_id: w.identity.client_id,
                    source_id: w.identity.source_id,
                    host: w.identity.host,
                    session_id: w.identity.session_id,
                    waiting_count: 0,
                })
                .collect()
        };
        for notice in cleared {
            self.feed.publish(
                WS_EVENT_OBSERVATIONS_WAITING_CLEARED,
                serde_json::to_value(&notice).unwrap_or_else(|_| json!({})),
            );
        }
    }

    fn is_source_online(&self, source: &SourceRecord, now: i64) -> bool {
        if !source.connected || !(self.is_client_active)(&source.client_id) {
            return false;
        }
        match source.mode {
            SourceMode::Snapshot => now.saturating_sub(source.last_seen_at) < SNAPSHOT_TTL_MS,
            SourceMode::Event => source.sessions.iter().any(|row| is_current_event(row, now)),
        }
    }

    fn refresh_locked(&self, inner: &mut Inner, now: i64) -> SideEffects {
        let mut changed = false;
        let mut to_remove = Vec::new();
        for (key, source) in inner.sources.iter_mut() {
            if source.mode == SourceMode::Event {
                let before = source.sessions.len();
                source.sessions.retain(|row| is_current_event(row, now));
                if source.sessions.len() != before {
                    changed = true;
                }
                if source.sessions.is_empty() || !(self.is_client_active)(&source.client_id) {
                    to_remove.push(key.clone());
                    changed = true;
                }
            } else if source.connected && !self.is_source_online(source, now) {
                source.connected = false;
                for row in &mut source.sessions {
                    row.focus_hint = None;
                    row.focus_pid_at = None;
                }
                changed = true;
            }
        }
        for key in to_remove {
            inner.sources.remove(&key);
        }
        if changed {
            self.notify_change_locked(inner, now)
        } else {
            SideEffects::empty()
        }
    }

    fn compute_view_locked(
        &self,
        inner: &mut Inner,
        now: i64,
        update_history: bool,
    ) -> (HashMap<String, ObservationEntry>, HashSet<String>) {
        let mut rows: HashMap<String, ObservationEntry> = HashMap::new();
        let mut online_sources: HashSet<String> = HashSet::new();

        for (source_key, source) in &inner.sources {
            let online = self.is_source_online(source, now);
            if online {
                online_sources.insert(source_key.clone());
            }
            for (row_index, row) in source.sessions.iter().enumerate() {
                if source.mode == SourceMode::Event && !is_current_event(row, now) {
                    continue;
                }
                let host = row.host.or(source.host).unwrap_or(ObservationHost::Dsh);
                let logical_key = logical_observation_key(
                    &self.registry,
                    &source.client_id,
                    &source.source_id,
                    &source.profile_id,
                    host,
                    &row.session_id,
                );
                let candidate = ObservationEntry {
                    source_key: source_key.clone(),
                    client_id: source.client_id.clone(),
                    source_id: source.source_id.clone(),
                    profile_id: source.profile_id.clone(),
                    row_index,
                    row: row.clone(),
                    host,
                    online,
                    wait_change: None,
                };
                let replace = match rows.get(&logical_key) {
                    None => true,
                    Some(prev) => {
                        if online != prev.online {
                            online
                        } else {
                            later_observation(&candidate, prev)
                        }
                    }
                };
                if replace {
                    rows.insert(logical_key, candidate);
                }
            }
        }

        if update_history {
            inner.latest.retain(|k, _| rows.contains_key(k));
            inner.dispositions.retain(|k, _| rows.contains_key(k));
        }

        let keys: Vec<String> = rows.keys().cloned().collect();
        for key in keys {
            let Some(obs) = rows.get(&key) else {
                continue;
            };
            let source_mode = inner
                .sources
                .get(&obs.source_key)
                .map(|s| s.mode)
                .unwrap_or(SourceMode::Event);
            let latest = inner.latest.get(&key).cloned();
            let advanced = source_mode == SourceMode::Snapshot
                && latest.as_ref().is_some_and(|l| {
                    l.source_id == obs.source_id
                        && l.sequence.is_some_and(|seq| obs.row.sequence > seq)
                });
            let older = latest.as_ref().is_some_and(|l| {
                !advanced
                    && (obs.row.observed_at < l.observed_at
                        || (obs.row.observed_at == l.observed_at
                            && obs.source_id.as_str() < l.source_id.as_str()))
            });
            let stale_terminal = latest.as_ref().is_some_and(|l| {
                l.expired_terminal
                    && (obs.row.observed_at < l.observed_at
                        || (obs.row.observed_at == l.observed_at
                            && obs.source_id.as_str() <= l.source_id.as_str()))
            });
            if stale_terminal
                || (obs.online
                    && older
                    && latest.as_ref().is_some_and(|l| l.phase != obs.row.phase))
            {
                rows.remove(&key);
                continue;
            }
            if update_history {
                let mut wait_change = None;
                if obs.online && !older {
                    if source_mode == SourceMode::Snapshot
                        && obs.row.phase == ObservationPhase::WaitingInput
                    {
                        if let Some(ref l) = latest {
                            if l.phase == obs.row.phase && l.source_id == obs.source_id {
                                if let Some(prev_seq) = l.sequence {
                                    let replaced = match obs.row.wait_start_sequence {
                                        Some(ws) => ws > prev_seq,
                                        None => {
                                            obs.host == ObservationHost::Dsh
                                                && inner
                                                    .selections
                                                    .get(&key)
                                                    .is_some_and(|s| !s.online)
                                                && obs.row.sequence > prev_seq
                                        }
                                    };
                                    if replaced {
                                        inner.dispositions.remove(&key);
                                        inner.selections.remove(&key);
                                        wait_change = Some(WaitChange::Replace);
                                    } else if obs.row.wait_start_sequence.is_some()
                                        || (prev_seq == obs.row.sequence
                                            && l.observed_at == obs.row.observed_at)
                                    {
                                        wait_change = Some(WaitChange::Repeat);
                                    }
                                }
                            }
                        }
                    }
                    inner.latest.insert(
                        key.clone(),
                        LatestWatermark {
                            phase: obs.row.phase,
                            observed_at: obs.row.observed_at,
                            source_id: obs.source_id.clone(),
                            sequence: Some(obs.row.sequence),
                            expired_terminal: false,
                        },
                    );
                }
                if obs.online
                    && inner
                        .dispositions
                        .get(&key)
                        .is_some_and(|d| d.phase != obs.row.phase)
                {
                    inner.dispositions.remove(&key);
                }
                if let Some(entry) = rows.get_mut(&key) {
                    entry.wait_change = wait_change;
                }
            }
        }

        (rows, online_sources)
    }

    fn notify_report_locked(
        &self,
        inner: &mut Inner,
        now: i64,
        host: ObservationHost,
        source: &SourceRecord,
        results: &[ObservedSession],
    ) -> SideEffects {
        inner.last_report = Some(ObservationReportMeta {
            host,
            received_at: now,
        });
        let candidates: Vec<(String, ObservedSession)> = results
            .iter()
            .map(|row| {
                let key = logical_observation_key(
                    &self.registry,
                    &source.client_id,
                    &source.source_id,
                    &source.profile_id,
                    host,
                    &row.session_id,
                );
                (key, row.clone())
            })
            .filter(|(key, row)| inner.latest.get(key).map(|l| l.phase) != Some(row.phase))
            .collect();

        let (view_rows, mut effects) = self.notify_change_with_view_locked(inner, now);

        let visible: Vec<&ObservedSession> = candidates
            .iter()
            .filter(|(key, row)| {
                view_rows
                    .get(key)
                    .is_some_and(|obs| obs.row.session_id == row.session_id && obs.row.sequence == row.sequence && obs.row.phase == row.phase)
                    && !is_hidden_locked(inner, key, row.phase)
            })
            .map(|(_, row)| row)
            .collect();

        let failed = visible
            .iter()
            .filter(|r| r.phase == ObservationPhase::Failed)
            .count();
        let completed = visible.len().saturating_sub(failed);
        if failed > 0 {
            effects.result_notice = maybe_result_notice(inner, now, host, failed, true, &self.is_dnd);
        } else if completed > 0 {
            effects.result_notice =
                maybe_result_notice(inner, now, host, completed, false, &self.is_dnd);
        }
        effects
    }

    fn notify_change_locked(&self, inner: &mut Inner, now: i64) -> SideEffects {
        let (_, effects) = self.notify_change_with_view_locked(inner, now);
        effects
    }

    fn notify_change_with_view_locked(
        &self,
        inner: &mut Inner,
        now: i64,
    ) -> (HashMap<String, ObservationEntry>, SideEffects) {
        let (view_rows, _) = self.compute_view_locked(inner, now, true);
        inner.selections.retain(|k, _| view_rows.contains_key(k));
        for (key, obs) in &view_rows {
            let _ = selection_id_locked(inner, key, obs);
        }

        let agg = aggregate_pet_state_locked(inner, &view_rows);

        let mut next_waiting: HashMap<String, WaitingState> = HashMap::new();
        let mut new_notices: Vec<WaitingObservationPayload> = Vec::new();
        for (waiting_id, obs) in &view_rows {
            if !obs.online
                || obs.row.phase != ObservationPhase::WaitingInput
                || is_hidden_locked(inner, waiting_id, obs.row.phase)
            {
                continue;
            }
            let acknowledged = inner
                .dispositions
                .get(waiting_id)
                .is_some_and(|d| d.action == DispositionAction::Ack);
            let identity = WaitingIdentity {
                waiting_id: waiting_id.clone(),
                client_id: obs.client_id.clone(),
                source_id: obs.source_id.clone(),
                host: obs.host,
                session_id: obs.row.session_id.clone(),
            };
            let is_new = !acknowledged
                && (obs.wait_change == Some(WaitChange::Replace)
                    || (obs.wait_change.is_none() && !inner.waiting.contains_key(waiting_id)));
            if is_new {
                let sel_id = selection_id_locked(inner, waiting_id, obs);
                new_notices.push(WaitingObservationPayload {
                    waiting_id: identity.waiting_id.clone(),
                    client_id: identity.client_id.clone(),
                    source_id: identity.source_id.clone(),
                    host: identity.host,
                    project_name: obs.row.project_name.clone(),
                    session_id: identity.session_id.clone(),
                    selection_id: Some(sel_id),
                    summary: obs.row.summary.clone(),
                    waiting_count: 0, // 汇总后统一填充
                });
            }
            next_waiting.insert(
                waiting_id.clone(),
                WaitingState {
                    identity,
                    acknowledged,
                },
            );
        }

        let waiting_count = next_waiting.len();
        let previous = std::mem::replace(&mut inner.waiting, next_waiting);

        let mut cleared = Vec::new();
        for (key, prior) in &previous {
            let current = inner.waiting.get(key);
            let replaced = view_rows
                .get(key)
                .is_some_and(|o| o.wait_change == Some(WaitChange::Replace));
            if current.is_none()
                || (!prior.acknowledged && (current.is_some_and(|c| c.acknowledged) || replaced))
            {
                let ident = current
                    .map(|c| &c.identity)
                    .unwrap_or(&prior.identity);
                cleared.push(WaitingClearedPayload {
                    waiting_id: ident.waiting_id.clone(),
                    client_id: ident.client_id.clone(),
                    source_id: ident.source_id.clone(),
                    host: ident.host,
                    session_id: ident.session_id.clone(),
                    waiting_count,
                });
            }
        }
        for notice in &mut new_notices {
            notice.waiting_count = waiting_count;
        }

        let effects = SideEffects {
            aggregate_state: Some(agg),
            waiting_cleared: cleared,
            waiting_notices: new_notices,
            result_notice: None,
            publish_changed: true,
            audit_events: Vec::new(),
        };
        (view_rows, effects)
    }

    fn flush_effects(&self, effects: SideEffects, now: i64) {
        if let Some(agg) = effects.aggregate_state {
            self.expressions.set_observed_state(agg);
        }
        for cleared in effects.waiting_cleared {
            self.feed.publish(
                WS_EVENT_OBSERVATIONS_WAITING_CLEARED,
                serde_json::to_value(&cleared).unwrap_or_else(|_| json!({})),
            );
        }
        if !(self.is_dnd)() {
            for notice in effects.waiting_notices {
                self.feed.publish(
                    WS_EVENT_OBSERVATIONS_WAITING,
                    serde_json::to_value(&notice).unwrap_or_else(|_| json!({})),
                );
            }
        }
        if let Some((text, reason)) = effects.result_notice {
            if !(self.is_dnd)() && self.expressions.current() != PetState::WaitingInput {
                self.feed.publish(
                    WS_EVENT_EXPRESSION_SAY,
                    json!({
                        "text": text,
                        "ttlMs": RESULT_NOTICE_TTL_MS,
                        "reason": reason,
                    }),
                );
            }
        }
        if effects.publish_changed {
            self.feed
                .publish_empty(WS_EVENT_ASSISTANT_OBSERVATIONS_CHANGED);
        }
        for (host, phase, client_id) in effects.audit_events {
            self.audit.record(maneki_core::AuditEvent::new_redacted(
                "",
                now,
                AuditCategory::Session,
                AuditKind::SessionPhaseChanged,
                &client_id,
                Some(host.as_str()),
                Some(phase.as_str()),
                None,
                None,
                None,
            ));
        }
    }
}

fn is_current_event(row: &ObservedSession, now: i64) -> bool {
    now.saturating_sub(row.observed_at) < row.phase.event_ttl_ms()
}

fn later_observation(a: &ObservationEntry, b: &ObservationEntry) -> bool {
    a.row.observed_at > b.row.observed_at
        || (a.row.observed_at == b.row.observed_at && a.source_id > b.source_id)
}

fn merge_focus_hint(
    existing: Option<&SessionFocusHint>,
    incoming: Option<&SessionFocusHint>,
) -> Option<SessionFocusHint> {
    match (existing, incoming) {
        (_, None) => existing.cloned(),
        (None, Some(inc)) => Some(inc.clone()),
        (Some(ex), Some(inc)) => Some(SessionFocusHint {
            pid: inc.pid.or(ex.pid),
            app: inc.app.or(ex.app),
        }),
    }
}

fn strip_local_focus(row: &ObservedSession) -> ObservedSession {
    let mut cloned = row.clone();
    cloned.focus_hint = None;
    cloned.focus_pid_at = None;
    cloned
}

fn snapshot_row_matches_prior(
    prior: &ObservedSession,
    received: &ObservedSession,
    connected: bool,
) -> bool {
    let expected_focus = if connected {
        prior.focus_hint.as_ref()
    } else {
        None
    };
    prior.session_id == received.session_id
        && prior.project_name == received.project_name
        && prior.project_parent == received.project_parent
        && prior.phase == received.phase
        && prior.sequence == received.sequence
        && prior.wait_start_sequence == received.wait_start_sequence
        && prior.observed_at == received.observed_at
        && prior.host == received.host
        && prior.summary == received.summary
        && expected_focus == received.focus_hint.as_ref()
}

fn ensure_source_capacity_locked(inner: &mut Inner, has_previous: bool) -> Result<(), ApiError> {
    if has_previous || inner.sources.len() < MAX_SOURCES {
        return Ok(());
    }
    let oldest_offline = inner
        .sources
        .iter()
        .filter(|(_, s)| !s.connected)
        .min_by_key(|(_, s)| s.last_seen_at)
        .map(|(k, _)| k.clone());
    if let Some(evict_key) = oldest_offline {
        inner.sources.remove(&evict_key);
        Ok(())
    } else {
        Err(ApiError::too_many_requests("observation_source_limit"))
    }
}

fn is_hidden_locked(inner: &Inner, logical_key: &str, phase: ObservationPhase) -> bool {
    inner
        .dispositions
        .get(logical_key)
        .is_some_and(|d| d.action == DispositionAction::Dismiss && d.phase == phase)
}

fn selection_id_locked(
    inner: &mut Inner,
    logical_key: &str,
    obs: &ObservationEntry,
) -> String {
    if let Some(prior) = inner.selections.get(logical_key) {
        if prior.source_id == obs.source_id
            && prior.online == obs.online
            && prior.phase == obs.row.phase
        {
            return prior.id.clone();
        }
    }
    let id = Uuid::new_v4().to_string();
    inner.selections.insert(
        logical_key.to_string(),
        SelectionEntry {
            id: id.clone(),
            source_id: obs.source_id.clone(),
            online: obs.online,
            phase: obs.row.phase,
        },
    );
    id
}

fn aggregate_pet_state_locked(
    inner: &Inner,
    view_rows: &HashMap<String, ObservationEntry>,
) -> Option<PetState> {
    let mut state: Option<PetState> = None;
    for (key, obs) in view_rows {
        if !obs.online || is_hidden_locked(inner, key, obs.row.phase) {
            continue;
        }
        match obs.row.phase {
            ObservationPhase::WaitingInput => return Some(PetState::WaitingInput),
            ObservationPhase::Working => state = Some(PetState::Working),
            ObservationPhase::Thinking => {
                if state.is_none() {
                    state = Some(PetState::Thinking);
                }
            }
            ObservationPhase::Completed
            | ObservationPhase::Failed
            | ObservationPhase::Cancelled => {}
        }
    }
    state
}

fn maybe_result_notice(
    inner: &mut Inner,
    now: i64,
    host: ObservationHost,
    count: usize,
    failed: bool,
    is_dnd: &Arc<dyn Fn() -> bool + Send + Sync>,
) -> Option<(String, &'static str)> {
    if now < inner.next_result_notice_at || is_dnd() {
        return None;
    }
    inner.next_result_notice_at = now.saturating_add(RESULT_NOTICE_COOLDOWN_MS);
    let name = host.label();
    let text = if failed {
        if count == 1 {
            format!("{name} 这轮出错了。")
        } else {
            format!("{name} 有 {count} 个会话出错了。")
        }
    } else if count == 1 {
        format!("{name} 这轮完成啦。")
    } else {
        format!("{name} 有 {count} 个会话完成了。")
    };
    let reason = if failed {
        "session_failed"
    } else {
        "session_completed"
    };
    Some((text, reason))
}

fn prune_test_pings(pings: &mut Vec<EphemeralTestPing>, now: i64) {
    pings.retain(|p| now < p.expires_at);
}

fn merge_effects(dst: &mut SideEffects, src: SideEffects) {
    if src.aggregate_state.is_some() {
        dst.aggregate_state = src.aggregate_state;
    }
    dst.waiting_cleared.extend(src.waiting_cleared);
    dst.waiting_notices.extend(src.waiting_notices);
    if src.result_notice.is_some() {
        dst.result_notice = src.result_notice;
    }
    dst.publish_changed |= src.publish_changed;
    dst.audit_events.extend(src.audit_events);
}
