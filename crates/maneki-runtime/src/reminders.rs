//! 单次与重复提醒管理（每日/工作日/指定星期）、小时限流配额与确定性调度投递循环。
//!
//! 严格兼容 SQLite v6 表结构与全部 `runtime_kv` 键名（对标 `daily-reminders.ts`、`reminder-scheduler.ts`、`assistant-store.ts`）。

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{Days, NaiveDate};
use maneki_core::{
    is_canonical_uuid, is_valid_reminder_request_id, local_parts, next_recurring_occurrence,
    normalize_agent_reminder_cancel_json, normalize_agent_reminder_json,
    normalize_agent_reminder_reschedule_json, normalize_daily_reminder_cancel_json,
    normalize_daily_reminder_json, normalize_daily_reminder_reschedule_json,
    normalize_weekly_reminder_days, normalize_weekly_reminder_json,
    normalize_weekly_reminder_reschedule_json, valid_date_only, valid_time_zone,
    AgentReminderReceipt, AgentReminderSummary, AuditCategory, AuditEvent, AuditKind, AuditSink,
    Clock, NotificationOutcome, NotificationPayload, NotificationQuotaWindow, NotificationStatus,
    PersonalReminder, RecurringCadence, ReminderStatus, SystemNotifier, MAX_DAILY_REMINDERS,
    MAX_DAILY_REMINDERS_PER_CLIENT, MAX_WEEKLY_REMINDERS, MAX_WEEKLY_REMINDERS_PER_CLIENT,
};
use maneki_protocol::{WS_EVENT_ASSISTANT_CHANGED, WS_EVENT_ASSISTANT_REMINDER};
use maneki_storage::{kv_keys, MutationCheck, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::clock::format_local_datetime_zh;
use crate::error::ApiError;
use crate::events::EventFeed;

const MAX_AGENT_REMINDERS_PER_HOUR: u32 = 30;
const SCAN_INTERVAL_MS: u64 = 30_000;
const REMINDER_PREVIEW_LIMIT: usize = 4;
const REMINDER_HISTORY_LABEL: &str = "进度 → 提醒记录";
const MAX_RECURRING_STATE_LEN: usize = 100_000;

/// 默认无操作通知器（供 headless 测试与 Phase 4A 接入 `WinRtSystemNotifier` 前的默认装配）。
#[derive(Debug, Default)]
pub struct NoopSystemNotifier;

impl SystemNotifier for NoopSystemNotifier {
    fn notify(&self, _payload: &NotificationPayload) -> NotificationOutcome {
        NotificationOutcome::accepted()
    }
}

/// 重复提醒周期类型（对应 3 组独立 SQLite `runtime_kv` 键）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecurringKind {
    Daily,
    Weekday,
    Weekly,
}

impl RecurringKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Weekday => "weekday",
            Self::Weekly => "weekly",
        }
    }

    pub const fn state_kv_key(self) -> &'static str {
        match self {
            Self::Daily => kv_keys::DAILY_REMINDERS,
            Self::Weekday => kv_keys::WEEKDAY_REMINDERS,
            Self::Weekly => kv_keys::WEEKLY_REMINDERS,
        }
    }

    pub const fn versions_kv_key(self) -> &'static str {
        match self {
            Self::Daily => kv_keys::DAILY_REMINDER_VERSIONS,
            Self::Weekday => kv_keys::WEEKDAY_REMINDER_VERSIONS,
            Self::Weekly => kv_keys::WEEKLY_REMINDER_VERSIONS,
        }
    }

    pub const fn max_rules(self) -> usize {
        match self {
            Self::Weekly => MAX_WEEKLY_REMINDERS,
            Self::Daily | Self::Weekday => MAX_DAILY_REMINDERS,
        }
    }

    pub const fn max_per_client(self) -> usize {
        match self {
            Self::Weekly => MAX_WEEKLY_REMINDERS_PER_CLIENT,
            Self::Daily | Self::Weekday => MAX_DAILY_REMINDERS_PER_CLIENT,
        }
    }
}

/// 单次提醒取消回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReminderCancelReceipt {
    pub request_id: String,
    pub reminder_id: String,
    pub cancelled: bool,
}

/// 单次提醒改期回执。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReminderRescheduleReceipt {
    pub request_id: String,
    pub reminder_id: String,
    pub remind_at: i64,
    pub version: u64,
}

/// 单次提醒列表响应。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReminderListResponse {
    pub reminders: Vec<AgentReminderSummary>,
}

/// 重复提醒摘要条目。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurringReminderSummary {
    pub series_id: String,
    pub local_time: String,
    pub message: String,
    pub time_zone: String,
    pub next_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_of_week: Option<Vec<u8>>,
}

/// 重复提醒改期目标（附带乐观锁 `version`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurringRescheduleTarget {
    pub series_id: String,
    pub local_time: String,
    pub message: String,
    pub time_zone: String,
    pub next_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_of_week: Option<Vec<u8>>,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurringReminderReceipt {
    pub request_id: String,
    pub series_id: String,
    pub local_time: String,
    pub time_zone: String,
    pub next_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_of_week: Option<Vec<u8>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurringCancelReceipt {
    pub request_id: String,
    pub series_id: String,
    pub cancelled: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecurringRescheduleReceipt {
    pub request_id: String,
    pub series_id: String,
    pub local_time: String,
    pub time_zone: String,
    pub next_at: i64,
    pub version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_of_week: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredRecurringRule {
    series_id: String,
    client_id: String,
    local_time: String,
    message: String,
    time_zone: String,
    next_date: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    days_of_week: Option<Vec<u8>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredRecurringState {
    version: u32,
    rules: Vec<StoredRecurringRule>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredVersionsState {
    version: u32,
    by_series: HashMap<String, u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DateFloor {
    first_date: String,
    next_date: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredDateFloorsState {
    version: u32,
    by_series: HashMap<String, DateFloor>,
}

#[derive(Debug, Clone)]
struct ResolvedRule {
    stored: StoredRecurringRule,
    next_date: String,
    next_at: i64,
}

#[derive(Debug, Clone)]
struct RecurringDelivery {
    id: String,
    message: String,
    time_zone: String,
    remind_at: i64,
}

#[derive(Debug, Clone, Copy)]
pub enum QuotaOp {
    Creation,
    Reschedule,
    DailyCreation,
    DailyReschedule,
}

/// 事务内消耗逐客户端每小时提醒配额（30 次/小时，严格保留 v2 `runtime_kv` 键与回拨语义）。
pub fn consume_agent_reminder_quota(
    store: &SqliteStore,
    op: QuotaOp,
    client_id: &str,
    now_ms: i64,
) -> Result<(), ApiError> {
    let key = match op {
        QuotaOp::Creation => kv_keys::reminder_creation_quota(client_id),
        QuotaOp::Reschedule => kv_keys::reminder_reschedule_quota(client_id),
        QuotaOp::DailyCreation => kv_keys::daily_reminder_creation_quota(client_id),
        QuotaOp::DailyReschedule => kv_keys::daily_reminder_reschedule_quota(client_id),
    };
    let op_name = match op {
        QuotaOp::Creation => "creation",
        QuotaOp::Reschedule => "reschedule",
        QuotaOp::DailyCreation => "daily_creation",
        QuotaOp::DailyReschedule => "daily_reschedule",
    };

    #[derive(Serialize, Deserialize)]
    struct QuotaBucket {
        hour: i64,
        count: u32,
    }

    let hour = now_ms.div_euclid(3_600_000);
    let previous = match store.kv_get(&key)? {
        None => QuotaBucket { hour, count: 0 },
        Some(raw) => serde_json::from_str::<QuotaBucket>(&raw)
            .map_err(|_| ApiError::service_unavailable("reminder_quota_unavailable"))?,
    };
    if previous.count > MAX_AGENT_REMINDERS_PER_HOUR {
        return Err(ApiError::service_unavailable("reminder_quota_unavailable"));
    }
    let count = if hour > previous.hour {
        0
    } else {
        previous.count
    };
    let is_creation = matches!(op, QuotaOp::Creation);
    if count >= MAX_AGENT_REMINDERS_PER_HOUR || (!is_creation && hour < previous.hour) {
        return Err(ApiError::too_many_requests(format!(
            "reminder_{op_name}_quota"
        )));
    }
    store.kv_set_json(
        &key,
        &QuotaBucket {
            hour: hour.max(previous.hour),
            count: count + 1,
        },
    )?;
    Ok(())
}

pub fn agent_reminder_owner_key(reminder_id: &str) -> String {
    format!("assistant.agentReminderOwner.{reminder_id}")
}

/// 计算规范化 SHA-256 幂等请求指纹。
pub fn fingerprint_value(value: &Value) -> String {
    let encoded = serde_json::to_string(value).unwrap_or_default();
    hex::encode(Sha256::digest(encoded.as_bytes()))
}

// ---------------------------------------------------------------------------
// Single-Shot Agent Reminder Operations (`/v1/reminders*`)
// ---------------------------------------------------------------------------

pub fn create_agent_reminder(
    store: &SqliteStore,
    clock: &dyn Clock,
    time_zone: &str,
    client_id: &str,
    raw: &Value,
) -> Result<(AgentReminderReceipt, bool), ApiError> {
    let input = normalize_agent_reminder_json(raw)
        .ok_or_else(|| ApiError::bad_request("reminder_input_invalid"))?;
    let hash = fingerprint_value(&json!([
        "reminder.create",
        input.request_id,
        input.after_seconds,
        input.message
    ]));
    let now = clock.wall_utc_ms();

    // 单事务原子校验幂等重放/冲突、扣减配额、校验 200 活动上限并落库
    let remind_at = now.saturating_add((input.after_seconds as i64).saturating_mul(1_000));
    let reminder_id = Uuid::new_v4().to_string();
    let receipt = AgentReminderReceipt {
        request_id: input.request_id.clone(),
        reminder_id: reminder_id.clone(),
        remind_at,
    };
    let receipt_json = serde_json::to_string(&receipt)
        .map_err(|_| ApiError::internal("reminder_receipt_encode_failed"))?;

    let mut api_err: Option<ApiError> = None;
    let tx_out = store.with_immediate_transaction(|tx| {
        match tx.check_mutation(client_id, &input.request_id, &hash)? {
            MutationCheck::Conflict => {
                return Err(maneki_storage::StorageError::RequestIdConflict);
            }
            MutationCheck::Replay { result } => {
                let restored: AgentReminderReceipt = serde_json::from_str(&result)?;
                return Ok((restored, false));
            }
            MutationCheck::New => {}
        }
        if let Err(e) = consume_agent_reminder_quota(tx, QuotaOp::Creation, client_id, now) {
            api_err = Some(e);
            return Err(maneki_storage::StorageError::InvalidConfig(
                "quota_abort".into(),
            ));
        }
        tx.require_reminder_slot()?;
        tx.save_reminder(&PersonalReminder {
            id: reminder_id.clone(),
            todo_id: None,
            message: input.message.clone(),
            remind_at,
            time_zone: time_zone.to_string(),
            status: ReminderStatus::Pending,
            attempts: 0,
            code: None,
            version: 1,
            seen_at: None,
            latest_delivery: None,
        })?;
        tx.kv_set(&agent_reminder_owner_key(&reminder_id), client_id)?;
        tx.remember_mutation(client_id, &input.request_id, &hash, &receipt_json)?;
        tx.bump_assistant_revision()?;
        Ok((receipt.clone(), true))
    });

    if let Some(e) = api_err {
        return Err(e);
    }
    tx_out.map_err(ApiError::from)
}

pub fn list_agent_reminders(
    store: &SqliteStore,
    creator_id: &str,
) -> Result<AgentReminderListResponse, ApiError> {
    let reminders = store.list_agent_reminders(creator_id)?;
    Ok(AgentReminderListResponse { reminders })
}

pub fn cancel_agent_reminder(
    store: &SqliteStore,
    client_id: &str,
    creator_id: &str,
    raw: &Value,
) -> Result<(AgentReminderCancelReceipt, bool), ApiError> {
    let input = normalize_agent_reminder_cancel_json(raw)
        .ok_or_else(|| ApiError::bad_request("reminder_cancel_input_invalid"))?;
    let hash = fingerprint_value(&json!([
        "reminder.cancel",
        input.request_id,
        input.reminder_id,
        input.version
    ]));
    let receipt = AgentReminderCancelReceipt {
        request_id: input.request_id.clone(),
        reminder_id: input.reminder_id.clone(),
        cancelled: true,
    };
    let receipt_json = serde_json::to_string(&receipt)
        .map_err(|_| ApiError::internal("reminder_receipt_encode_failed"))?;

    let mut api_err: Option<ApiError> = None;
    let tx_out = store.with_immediate_transaction(|tx| {
        match tx.check_mutation(client_id, &input.request_id, &hash)? {
            MutationCheck::Conflict => {
                return Err(maneki_storage::StorageError::RequestIdConflict);
            }
            MutationCheck::Replay { result } => {
                if result != receipt_json {
                    api_err = Some(ApiError::service_unavailable(
                        "reminder_cancel_receipt_unavailable",
                    ));
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
                return Ok((receipt.clone(), false));
            }
            MutationCheck::New => {}
        }

        if let Err(e) = require_pending_agent_reminder(tx, creator_id, &input.reminder_id, input.version) {
            api_err = Some(e);
            return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
        }
        tx.delete_reminder(&input.reminder_id)?;
        let _ = tx.kv_delete(&agent_reminder_owner_key(&input.reminder_id));
        tx.remember_mutation(client_id, &input.request_id, &hash, &receipt_json)?;
        tx.bump_assistant_revision()?;
        Ok((receipt.clone(), true))
    });

    if let Some(e) = api_err {
        return Err(e);
    }
    tx_out.map_err(ApiError::from)
}

pub fn reschedule_agent_reminder(
    store: &SqliteStore,
    clock: &dyn Clock,
    client_id: &str,
    creator_id: &str,
    raw: &Value,
) -> Result<(AgentReminderRescheduleReceipt, bool), ApiError> {
    let input = normalize_agent_reminder_reschedule_json(raw)
        .ok_or_else(|| ApiError::bad_request("reminder_reschedule_input_invalid"))?;
    let hash = fingerprint_value(&json!([
        "reminder.reschedule",
        input.request_id,
        input.reminder_id,
        input.version,
        input.after_seconds
    ]));
    let next_version = input.version.saturating_add(1);
    let now = clock.wall_utc_ms();

    let mut api_err: Option<ApiError> = None;
    let tx_out = store.with_immediate_transaction(|tx| {
        match tx.check_mutation(client_id, &input.request_id, &hash)? {
            MutationCheck::Conflict => {
                return Err(maneki_storage::StorageError::RequestIdConflict);
            }
            MutationCheck::Replay { result } => {
                let parsed: AgentReminderRescheduleReceipt =
                    serde_json::from_str(&result).map_err(|_| {
                        api_err = Some(ApiError::service_unavailable(
                            "reminder_reschedule_receipt_unavailable",
                        ));
                        maneki_storage::StorageError::InvalidConfig("abort".into())
                    })?;
                if parsed.request_id != input.request_id
                    || parsed.reminder_id != input.reminder_id
                    || parsed.version != next_version
                    || parsed.remind_at <= 0
                {
                    api_err = Some(ApiError::service_unavailable(
                        "reminder_reschedule_receipt_unavailable",
                    ));
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
                return Ok((parsed, false));
            }
            MutationCheck::New => {}
        }

        if let Err(e) = require_pending_agent_reminder(tx, creator_id, &input.reminder_id, input.version) {
            api_err = Some(e);
            return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
        }
        if let Err(e) = consume_agent_reminder_quota(tx, QuotaOp::Reschedule, client_id, now) {
            api_err = Some(e);
            return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
        }

        let remind_at = now.saturating_add((input.after_seconds as i64).saturating_mul(1_000));
        tx.update_reminder_optimistic(&input.reminder_id, input.version, remind_at, None)?;
        let receipt = AgentReminderRescheduleReceipt {
            request_id: input.request_id.clone(),
            reminder_id: input.reminder_id.clone(),
            remind_at,
            version: next_version,
        };
        let receipt_json = serde_json::to_string(&receipt)?;
        tx.remember_mutation(client_id, &input.request_id, &hash, &receipt_json)?;
        tx.bump_assistant_revision()?;
        Ok((receipt, true))
    });

    if let Some(e) = api_err {
        return Err(e);
    }
    tx_out.map_err(ApiError::from)
}

fn require_pending_agent_reminder(
    tx: &SqliteStore,
    creator_id: &str,
    reminder_id: &str,
    expected_version: u64,
) -> Result<(), ApiError> {
    let Some(reminder) = tx.get_reminder(reminder_id)? else {
        return Err(ApiError::not_found("reminder_not_found"));
    };
    let listed_owned = tx
        .list_agent_reminders(creator_id)?
        .iter()
        .any(|r| r.reminder_id == reminder_id);
    let kv_owned = tx
        .kv_get(&agent_reminder_owner_key(reminder_id))?
        .as_deref()
        == Some(creator_id);
    if !listed_owned && !kv_owned {
        return Err(ApiError::not_found("reminder_not_found"));
    }
    if reminder.version != expected_version {
        return Err(ApiError::conflict("version_conflict"));
    }
    if reminder.status != ReminderStatus::Pending || reminder.attempts != 0 {
        return Err(ApiError::conflict("reminder_not_pending"));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Recurring Reminders (`daily` / `weekday` / `weekly`)
// ---------------------------------------------------------------------------

pub struct RecurringManager {
    kind: RecurringKind,
}

impl RecurringManager {
    pub const fn new(kind: RecurringKind) -> Self {
        Self { kind }
    }

    fn unavailable(&self) -> ApiError {
        ApiError::service_unavailable(format!("{}_reminder_storage_unavailable", self.kind.as_str()))
    }

    fn cadence_for(&self, days: Option<&[u8]>) -> Result<RecurringCadence, ApiError> {
        match self.kind {
            RecurringKind::Daily => Ok(RecurringCadence::Daily),
            RecurringKind::Weekday => Ok(RecurringCadence::Weekdays),
            RecurringKind::Weekly => {
                let d = days
                    .and_then(normalize_weekly_reminder_days)
                    .ok_or_else(|| self.unavailable())?;
                Ok(RecurringCadence::Weekly { days_of_week: d })
            }
        }
    }

    fn resolve_rule(&self, stored: StoredRecurringRule, after_ms: i64) -> Result<ResolvedRule, ApiError> {
        let cadence = self.cadence_for(stored.days_of_week.as_deref())?;
        let occ = next_recurring_occurrence(
            &cadence,
            &stored.local_time,
            &stored.time_zone,
            &stored.next_date,
            after_ms,
        )
        .ok_or_else(|| self.unavailable())?;
        Ok(ResolvedRule {
            stored,
            next_date: occ.next_date,
            next_at: occ.next_at,
        })
    }

    fn current_occurrence(
        &self,
        rule: ResolvedRule,
        now_ms: i64,
        day_cache: &mut HashMap<String, String>,
    ) -> Result<ResolvedRule, ApiError> {
        if rule.next_at > now_ms {
            return Ok(rule);
        }
        let today = match day_cache.get(&rule.stored.time_zone) {
            Some(d) => d.clone(),
            None => {
                let d = local_parts(now_ms, &rule.stored.time_zone)
                    .ok_or_else(|| self.unavailable())?
                    .date;
                day_cache.insert(rule.stored.time_zone.clone(), d.clone());
                d
            }
        };
        if rule.stored.next_date >= today {
            return Ok(rule);
        }
        if rule.next_date == today {
            let mut moved = rule.stored;
            moved.next_date = today.clone();
            return Ok(ResolvedRule {
                stored: moved,
                next_date: today,
                next_at: rule.next_at,
            });
        }
        let cadence = self.cadence_for(rule.stored.days_of_week.as_deref())?;
        let occ = next_recurring_occurrence(
            &cadence,
            &rule.stored.local_time,
            &rule.stored.time_zone,
            &today,
            i64::MIN,
        )
        .ok_or_else(|| self.unavailable())?;
        let mut moved = rule.stored;
        moved.next_date = occ.next_date.clone();
        Ok(ResolvedRule {
            stored: moved,
            next_date: occ.next_date,
            next_at: occ.next_at,
        })
    }

    fn read_rules(&self, tx: &SqliteStore) -> Result<Vec<ResolvedRule>, ApiError> {
        let Some(raw) = tx.kv_get(self.kind.state_kv_key())? else {
            return Ok(Vec::new());
        };
        if raw.len() > MAX_RECURRING_STATE_LEN {
            return Err(self.unavailable());
        }
        let state: StoredRecurringState =
            serde_json::from_str(&raw).map_err(|_| self.unavailable())?;
        if state.version != 1 || state.rules.len() > self.kind.max_rules() {
            return Err(self.unavailable());
        }
        let mut ids = HashSet::new();
        let mut per_client: HashMap<String, usize> = HashMap::new();
        let mut resolved = Vec::with_capacity(state.rules.len());
        for rule in state.rules {
            if !is_canonical_uuid(&rule.series_id)
                || !is_valid_reminder_request_id(&rule.client_id)
                || !valid_time_zone(&rule.time_zone)
                || !valid_date_only(&rule.next_date)
                || !ids.insert(rule.series_id.clone())
            {
                return Err(self.unavailable());
            }
            let cnt = per_client.entry(rule.client_id.clone()).or_insert(0);
            *cnt += 1;
            if *cnt > self.kind.max_per_client() {
                return Err(self.unavailable());
            }
            resolved.push(self.resolve_rule(rule, i64::MIN)?);
        }
        Ok(resolved)
    }

    fn save_rules(
        &self,
        tx: &SqliteStore,
        rules: &[ResolvedRule],
        floors: Option<&HashMap<String, DateFloor>>,
    ) -> Result<(), ApiError> {
        let state = StoredRecurringState {
            version: 1,
            rules: rules.iter().map(|r| r.stored.clone()).collect(),
        };
        tx.kv_set_json(self.kind.state_kv_key(), &state)?;
        if let Some(floors_map) = floors {
            let mut active_floors = HashMap::new();
            for r in rules {
                if let Some(f) = floors_map.get(&r.stored.series_id) {
                    active_floors.insert(r.stored.series_id.clone(), f.clone());
                }
            }
            tx.kv_set_json(
                kv_keys::WEEKLY_REMINDER_DATE_FLOORS,
                &StoredDateFloorsState {
                    version: 1,
                    by_series: active_floors,
                },
            )?;
        }
        Ok(())
    }

    fn read_versions(&self, tx: &SqliteStore) -> Result<HashMap<String, u64>, ApiError> {
        let Some(raw) = tx.kv_get(self.kind.versions_kv_key())? else {
            return Ok(HashMap::new());
        };
        let state: StoredVersionsState =
            serde_json::from_str(&raw).map_err(|_| self.unavailable())?;
        if state.version != 1 {
            return Err(self.unavailable());
        }
        Ok(state.by_series)
    }

    fn save_versions(
        &self,
        tx: &SqliteStore,
        rules: &[ResolvedRule],
        versions: &HashMap<String, u64>,
    ) -> Result<(), ApiError> {
        let mut active = HashMap::new();
        for r in rules {
            if let Some(&v) = versions.get(&r.stored.series_id) {
                active.insert(r.stored.series_id.clone(), v);
            }
        }
        tx.kv_set_json(
            self.kind.versions_kv_key(),
            &StoredVersionsState {
                version: 1,
                by_series: active,
            },
        )?;
        Ok(())
    }

    fn read_weekly_floors(
        &self,
        tx: &SqliteStore,
    ) -> Result<Option<HashMap<String, DateFloor>>, ApiError> {
        if self.kind != RecurringKind::Weekly {
            return Ok(None);
        }
        let Some(raw) = tx.kv_get(kv_keys::WEEKLY_REMINDER_DATE_FLOORS)? else {
            return Ok(Some(HashMap::new()));
        };
        let parsed: StoredDateFloorsState =
            serde_json::from_str(&raw).map_err(|_| self.unavailable())?;
        if parsed.version != 1 {
            return Err(self.unavailable());
        }
        Ok(Some(parsed.by_series))
    }

    pub fn create(
        &self,
        store: &SqliteStore,
        clock: &dyn Clock,
        time_zone: &str,
        client_id: &str,
        raw: &Value,
    ) -> Result<RecurringReminderReceipt, ApiError> {
        let (request_id, local_time, message, days_of_week) = match self.kind {
            RecurringKind::Weekly => {
                let inp = normalize_weekly_reminder_json(raw)
                    .ok_or_else(|| ApiError::bad_request("weekly_reminder_input_invalid"))?;
                (
                    inp.request_id,
                    inp.local_time,
                    inp.message,
                    Some(inp.days_of_week),
                )
            }
            RecurringKind::Daily | RecurringKind::Weekday => {
                let inp = normalize_daily_reminder_json(raw).ok_or_else(|| {
                    ApiError::bad_request(format!("{}_reminder_input_invalid", self.kind.as_str()))
                })?;
                (inp.request_id, inp.local_time, inp.message, None)
            }
        };

        let owner = format!("daily-reminder:{client_id}");
        let action = if self.kind == RecurringKind::Daily {
            "create".to_string()
        } else {
            format!("create-{}", self.kind.as_str())
        };
        let hash = match &days_of_week {
            Some(days) => fingerprint_value(&json!([action, local_time, message, days])),
            None => fingerprint_value(&json!([action, local_time, message])),
        };
        let now = clock.wall_utc_ms();

        let mut api_err: Option<ApiError> = None;
        let out = store.with_immediate_transaction(|tx| {
            let mut rules = match self.read_rules(tx) {
                Ok(r) => r,
                Err(e) => {
                    api_err = Some(e);
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };
            match tx.check_mutation(&owner, &request_id, &hash)? {
                MutationCheck::Conflict => {
                    return Err(maneki_storage::StorageError::RequestIdConflict);
                }
                MutationCheck::Replay { result } => {
                    let parsed: RecurringReminderReceipt =
                        serde_json::from_str(&result).map_err(|_| {
                            api_err = Some(self.unavailable());
                            maneki_storage::StorageError::InvalidConfig("abort".into())
                        })?;
                    return Ok(parsed);
                }
                MutationCheck::New => {}
            }

            let client_count = rules
                .iter()
                .filter(|r| r.stored.client_id == client_id)
                .count();
            if rules.len() >= self.kind.max_rules() || client_count >= self.kind.max_per_client() {
                api_err = Some(ApiError::conflict(format!(
                    "{}_reminder_limit",
                    self.kind.as_str()
                )));
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }

            let today = match local_parts(now, time_zone) {
                Some(p) => p.date,
                None => {
                    api_err = Some(self.unavailable());
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };
            let cadence = match self.cadence_for(days_of_week.as_deref()) {
                Ok(c) => c,
                Err(e) => {
                    api_err = Some(e);
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };
            let Some(occ) =
                next_recurring_occurrence(&cadence, &local_time, time_zone, &today, now)
            else {
                api_err = Some(self.unavailable());
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            };

            if let Err(e) =
                consume_agent_reminder_quota(tx, QuotaOp::DailyCreation, client_id, now)
            {
                api_err = Some(e);
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }

            let series_id = Uuid::new_v4().to_string();
            let mut floors = match self.read_weekly_floors(tx) {
                Ok(f) => f,
                Err(e) => {
                    api_err = Some(e);
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };
            if let Some(ref mut map) = floors {
                map.insert(
                    series_id.clone(),
                    DateFloor {
                        first_date: today,
                        next_date: occ.next_date.clone(),
                    },
                );
            }

            let stored = StoredRecurringRule {
                series_id: series_id.clone(),
                client_id: client_id.to_string(),
                local_time: local_time.clone(),
                message: message.clone(),
                time_zone: time_zone.to_string(),
                next_date: occ.next_date.clone(),
                days_of_week: days_of_week.clone(),
            };
            rules.push(ResolvedRule {
                stored,
                next_date: occ.next_date,
                next_at: occ.next_at,
            });
            if let Err(e) = self.save_rules(tx, &rules, floors.as_ref()) {
                api_err = Some(e);
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }

            let receipt = RecurringReminderReceipt {
                request_id: request_id.clone(),
                series_id,
                local_time,
                time_zone: time_zone.to_string(),
                next_at: occ.next_at,
                days_of_week,
            };
            let receipt_json = serde_json::to_string(&receipt)?;
            tx.remember_mutation(&owner, &request_id, &hash, &receipt_json)?;
            Ok(receipt)
        });

        if let Some(e) = api_err {
            return Err(e);
        }
        out.map_err(ApiError::from)
    }

    pub fn list(
        &self,
        store: &SqliteStore,
        clock: &dyn Clock,
        client_id: &str,
    ) -> Result<Vec<RecurringReminderSummary>, ApiError> {
        let now = clock.wall_utc_ms();
        let mut day_cache = HashMap::new();
        let mut list: Vec<ResolvedRule> = self
            .read_rules(store)?
            .into_iter()
            .filter(|r| r.stored.client_id == client_id)
            .map(|r| self.current_occurrence(r, now, &mut day_cache))
            .collect::<Result<Vec<_>, _>>()?;
        list.sort_by(|a, b| {
            a.next_at
                .cmp(&b.next_at)
                .then_with(|| a.stored.series_id.cmp(&b.stored.series_id))
        });
        Ok(list
            .into_iter()
            .map(|r| RecurringReminderSummary {
                series_id: r.stored.series_id,
                local_time: r.stored.local_time,
                message: r.stored.message,
                time_zone: r.stored.time_zone,
                next_at: r.next_at,
                days_of_week: r.stored.days_of_week,
            })
            .collect())
    }

    pub fn list_reschedule_targets(
        &self,
        store: &SqliteStore,
        clock: &dyn Clock,
        client_id: &str,
    ) -> Result<Vec<RecurringRescheduleTarget>, ApiError> {
        let versions = self.read_versions(store)?;
        let summaries = self.list(store, clock, client_id)?;
        Ok(summaries
            .into_iter()
            .map(|s| {
                let ver = versions.get(&s.series_id).copied().unwrap_or(1);
                RecurringRescheduleTarget {
                    series_id: s.series_id,
                    local_time: s.local_time,
                    message: s.message,
                    time_zone: s.time_zone,
                    next_at: s.next_at,
                    days_of_week: s.days_of_week,
                    version: ver,
                }
            })
            .collect())
    }

    pub fn cancel(
        &self,
        store: &SqliteStore,
        client_id: &str,
        raw: &Value,
    ) -> Result<RecurringCancelReceipt, ApiError> {
        let input = normalize_daily_reminder_cancel_json(raw).ok_or_else(|| {
            ApiError::bad_request(format!(
                "{}_reminder_cancel_input_invalid",
                self.kind.as_str()
            ))
        })?;
        let owner = format!("daily-reminder:{client_id}");
        let action = if self.kind == RecurringKind::Daily {
            "cancel".to_string()
        } else {
            format!("cancel-{}", self.kind.as_str())
        };
        let hash = fingerprint_value(&json!([action, input.series_id]));
        let receipt = RecurringCancelReceipt {
            request_id: input.request_id.clone(),
            series_id: input.series_id.clone(),
            cancelled: true,
        };
        let receipt_json = serde_json::to_string(&receipt)
            .map_err(|_| ApiError::internal("reminder_receipt_encode_failed"))?;

        let mut api_err: Option<ApiError> = None;
        let out = store.with_immediate_transaction(|tx| {
            let rules = match self.read_rules(tx) {
                Ok(r) => r,
                Err(e) => {
                    api_err = Some(e);
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };
            match tx.check_mutation(&owner, &input.request_id, &hash)? {
                MutationCheck::Conflict => {
                    return Err(maneki_storage::StorageError::RequestIdConflict);
                }
                MutationCheck::Replay { result } => {
                    if result != receipt_json {
                        api_err = Some(self.unavailable());
                        return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                    }
                    return Ok(receipt.clone());
                }
                MutationCheck::New => {}
            }

            let remaining: Vec<ResolvedRule> = rules
                .iter()
                .filter(|r| {
                    !(r.stored.series_id == input.series_id && r.stored.client_id == client_id)
                })
                .cloned()
                .collect();
            if remaining.len() == rules.len() {
                api_err = Some(ApiError::not_found(format!(
                    "{}_reminder_not_found",
                    self.kind.as_str()
                )));
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }
            let floors = match self.read_weekly_floors(tx) {
                Ok(f) => f,
                Err(_) if remaining.is_empty() && self.kind == RecurringKind::Weekly => {
                    Some(HashMap::new())
                }
                Err(_) => None,
            };
            if let Err(e) = self.save_rules(tx, &remaining, floors.as_ref()) {
                api_err = Some(e);
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }
            tx.remember_mutation(&owner, &input.request_id, &hash, &receipt_json)?;
            Ok(receipt.clone())
        });

        if let Some(e) = api_err {
            return Err(e);
        }
        out.map_err(ApiError::from)
    }

    pub fn reschedule(
        &self,
        store: &SqliteStore,
        clock: &dyn Clock,
        actor_id: &str,
        owner_id: &str,
        raw: &Value,
    ) -> Result<(RecurringRescheduleReceipt, bool), ApiError> {
        let (request_id, series_id, version, local_time, days_of_week) = match self.kind {
            RecurringKind::Weekly => {
                let inp = normalize_weekly_reminder_reschedule_json(raw).ok_or_else(|| {
                    ApiError::bad_request("weekly_reminder_reschedule_input_invalid")
                })?;
                (
                    inp.request_id,
                    inp.series_id,
                    inp.version,
                    inp.local_time,
                    inp.days_of_week,
                )
            }
            RecurringKind::Daily | RecurringKind::Weekday => {
                let inp = normalize_daily_reminder_reschedule_json(raw).ok_or_else(|| {
                    ApiError::bad_request(format!(
                        "{}_reminder_reschedule_input_invalid",
                        self.kind.as_str()
                    ))
                })?;
                (inp.request_id, inp.series_id, inp.version, inp.local_time, None)
            }
        };

        let actor_key = format!("daily-reminder-reschedule:{actor_id}");
        let hash = match (self.kind, &days_of_week) {
            (RecurringKind::Daily, _) => {
                fingerprint_value(&json!([owner_id, series_id, local_time, version]))
            }
            (_, Some(days)) => fingerprint_value(&json!([
                self.kind.as_str(),
                owner_id,
                series_id,
                local_time,
                version,
                days
            ])),
            (_, None) => fingerprint_value(&json!([
                self.kind.as_str(),
                owner_id,
                series_id,
                local_time,
                version
            ])),
        };
        let next_version = version.saturating_add(1);
        let now = clock.wall_utc_ms();

        let mut api_err: Option<ApiError> = None;
        let out = store.with_immediate_transaction(|tx| {
            match tx.check_mutation(&actor_key, &request_id, &hash)? {
                MutationCheck::Conflict => {
                    return Err(maneki_storage::StorageError::RequestIdConflict);
                }
                MutationCheck::Replay { result } => {
                    let parsed: RecurringRescheduleReceipt =
                        serde_json::from_str(&result).map_err(|_| {
                            api_err = Some(self.unavailable());
                            maneki_storage::StorageError::InvalidConfig("abort".into())
                        })?;
                    return Ok((parsed, false));
                }
                MutationCheck::New => {}
            }

            let mut rules = match self.read_rules(tx) {
                Ok(r) => r,
                Err(e) => {
                    api_err = Some(e);
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };
            let Some(pos) = rules
                .iter()
                .position(|r| r.stored.series_id == series_id && r.stored.client_id == owner_id)
            else {
                api_err = Some(ApiError::not_found(format!(
                    "{}_reminder_not_found",
                    self.kind.as_str()
                )));
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            };

            let mut versions = match self.read_versions(tx) {
                Ok(v) => v,
                Err(e) => {
                    api_err = Some(e);
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };
            let current_ver = versions.get(&series_id).copied().unwrap_or(1);
            if current_ver != version {
                api_err = Some(ApiError::conflict("version_conflict"));
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }

            let existing = rules[pos].stored.clone();
            let days_changed =
                days_of_week.is_some() && days_of_week.as_deref() != existing.days_of_week.as_deref();
            if existing.local_time == local_time && !days_changed {
                api_err = Some(ApiError::conflict(format!(
                    "{}_reminder_time_unchanged",
                    self.kind.as_str()
                )));
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }

            let today = match local_parts(now, &existing.time_zone) {
                Some(p) => p.date,
                None => {
                    api_err = Some(self.unavailable());
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };
            let mut floors = match self.read_weekly_floors(tx) {
                Ok(f) => f,
                Err(e) => {
                    api_err = Some(e);
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };

            let floor = match floors.as_ref().and_then(|m| m.get(&series_id)) {
                Some(f) if f.first_date > today => f.first_date.clone(),
                _ => today.clone(),
            };
            let first_date = if days_changed {
                floor.clone()
            } else if existing.next_date > floor {
                existing.next_date.clone()
            } else {
                floor.clone()
            };

            let next_days = days_of_week.or(existing.days_of_week.clone());
            let cadence = match self.cadence_for(next_days.as_deref()) {
                Ok(c) => c,
                Err(e) => {
                    api_err = Some(e);
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
            };
            let Some(occ) = next_recurring_occurrence(
                &cadence,
                &local_time,
                &existing.time_zone,
                &first_date,
                now,
            ) else {
                api_err = Some(self.unavailable());
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            };

            if let Err(e) =
                consume_agent_reminder_quota(tx, QuotaOp::DailyReschedule, actor_id, now)
            {
                api_err = Some(e);
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }

            let updated_stored = StoredRecurringRule {
                local_time: local_time.clone(),
                next_date: occ.next_date.clone(),
                days_of_week: next_days.clone(),
                ..existing
            };
            if let Some(ref mut map) = floors {
                map.insert(
                    series_id.clone(),
                    DateFloor {
                        first_date: floor,
                        next_date: occ.next_date.clone(),
                    },
                );
            }
            rules[pos] = ResolvedRule {
                stored: updated_stored.clone(),
                next_date: occ.next_date,
                next_at: occ.next_at,
            };
            versions.insert(series_id.clone(), next_version);

            if let Err(e) = self.save_rules(tx, &rules, floors.as_ref()) {
                api_err = Some(e);
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }
            if let Err(e) = self.save_versions(tx, &rules, &versions) {
                api_err = Some(e);
                return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
            }

            let receipt = RecurringRescheduleReceipt {
                request_id: request_id.clone(),
                series_id,
                local_time,
                time_zone: updated_stored.time_zone,
                next_at: occ.next_at,
                version: next_version,
                days_of_week: next_days,
            };
            let receipt_json = serde_json::to_string(&receipt)?;
            tx.remember_mutation(&actor_key, &request_id, &hash, &receipt_json)?;
            Ok((receipt, true))
        });

        if let Some(e) = api_err {
            return Err(e);
        }
        out.map_err(ApiError::from)
    }

    fn next_due(&self, store: &SqliteStore) -> Option<i64> {
        self.read_rules(store)
            .ok()?
            .into_iter()
            .map(|r| r.next_at)
            .min()
    }

    fn advance(&self, store: &SqliteStore, now_ms: i64, allowed: bool) -> Option<RecurringDelivery> {
        let next = self.next_due(store)?;
        if next > now_ms {
            return None;
        }
        store
            .with_immediate_transaction(|tx| {
                let Ok(rules) = self.read_rules(tx) else {
                    return Ok(None);
                };
                let mut day_cache = HashMap::new();
                let mut current = Vec::with_capacity(rules.len());
                let mut any_advanced = false;
                for rule in &rules {
                    let Ok(moved) = self.current_occurrence(rule.clone(), now_ms, &mut day_cache) else {
                        return Ok(None);
                    };
                    if moved.next_date != rule.next_date {
                        any_advanced = true;
                    }
                    current.push(moved);
                }

                let mut due_idx: Option<usize> = None;
                if allowed {
                    for (idx, r) in current.iter().enumerate() {
                        if r.next_at <= now_ms {
                            let better = match due_idx {
                                None => true,
                                Some(prev) => {
                                    r.next_at < current[prev].next_at
                                        || (r.next_at == current[prev].next_at
                                            && r.stored.series_id < current[prev].stored.series_id)
                                }
                            };
                            if better {
                                due_idx = Some(idx);
                            }
                        }
                    }
                }
                if due_idx.is_none() && !any_advanced {
                    return Ok(None);
                }

                let mut floors = self.read_weekly_floors(tx).ok().flatten();
                if let Some(ref mut map) = floors {
                    if any_advanced {
                        for (old, new_r) in rules.iter().zip(current.iter()) {
                            if new_r.next_date != old.next_date {
                                if let Some(today) = day_cache.get(&new_r.stored.time_zone) {
                                    let prev_first = map
                                        .get(&new_r.stored.series_id)
                                        .map(|f| f.first_date.as_str())
                                        .unwrap_or(today.as_str());
                                    let first_date = if today.as_str() > prev_first {
                                        today.clone()
                                    } else {
                                        prev_first.to_string()
                                    };
                                    map.insert(
                                        new_r.stored.series_id.clone(),
                                        DateFloor {
                                            first_date,
                                            next_date: new_r.next_date.clone(),
                                        },
                                    );
                                }
                            }
                        }
                    }
                }

                let Some(idx) = due_idx else {
                    let _ = self.save_rules(tx, &current, floors.as_ref());
                    return Ok(None);
                };

                let due = current[idx].clone();
                let delivery_date = due.next_date.clone();
                let next_day = offset_date_str(&delivery_date, 1)?;
                let Ok(cadence) = self.cadence_for(due.stored.days_of_week.as_deref()) else {
                    return Ok(None);
                };
                let Some(following) = next_recurring_occurrence(
                    &cadence,
                    &due.stored.local_time,
                    &due.stored.time_zone,
                    &next_day,
                    i64::MIN,
                ) else {
                    return Ok(None);
                };
                if let Some(ref mut map) = floors {
                    map.insert(
                        due.stored.series_id.clone(),
                        DateFloor {
                            first_date: next_day,
                            next_date: following.next_date.clone(),
                        },
                    );
                }
                let mut updated_stored = due.stored.clone();
                updated_stored.next_date = following.next_date.clone();
                current[idx] = ResolvedRule {
                    stored: updated_stored,
                    next_date: following.next_date,
                    next_at: following.next_at,
                };
                let _ = self.save_rules(tx, &current, floors.as_ref());
                Ok(Some(RecurringDelivery {
                    id: format!("{}:{delivery_date}", due.stored.series_id),
                    message: due.stored.message,
                    time_zone: due.stored.time_zone,
                    remind_at: due.next_at,
                }))
            })
            .ok()
            .flatten()
    }
}

fn offset_date_str(date: &str, days: u64) -> Result<String, maneki_storage::StorageError> {
    let parsed = NaiveDate::parse_from_str(date, "%Y-%m-%d")
        .map_err(|_| maneki_storage::StorageError::CorruptData("bad date".into()))?;
    let next = parsed
        .checked_add_days(Days::new(days))
        .ok_or_else(|| maneki_storage::StorageError::CorruptData("date overflow".into()))?;
    Ok(next.format("%Y-%m-%d").to_string())
}

// ---------------------------------------------------------------------------
// ReminderScheduler (Deterministic Coalescing & SystemNotifier Delivery)
// ---------------------------------------------------------------------------

pub struct ReminderScheduler {
    store: Arc<Mutex<SqliteStore>>,
    notifier: Arc<dyn SystemNotifier>,
    budget: Arc<Mutex<NotificationQuotaWindow>>,
    clock: Arc<dyn Clock>,
    feed: Arc<EventFeed>,
    audit: Arc<dyn AuditSink>,
    dnd_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    wake_notify: Arc<tokio::sync::Notify>,
    recurring: [RecurringManager; 3],
}

impl ReminderScheduler {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        store: Arc<Mutex<SqliteStore>>,
        notifier: Arc<dyn SystemNotifier>,
        budget: Arc<Mutex<NotificationQuotaWindow>>,
        clock: Arc<dyn Clock>,
        feed: Arc<EventFeed>,
        audit: Arc<dyn AuditSink>,
        dnd_fn: Arc<dyn Fn() -> bool + Send + Sync>,
    ) -> Self {
        Self {
            store,
            notifier,
            budget,
            clock,
            feed,
            audit,
            dnd_fn,
            wake_notify: Arc::new(tokio::sync::Notify::new()),
            recurring: [
                RecurringManager::new(RecurringKind::Daily),
                RecurringManager::new(RecurringKind::Weekday),
                RecurringManager::new(RecurringKind::Weekly),
            ],
        }
    }

    pub fn wake(&self) {
        self.wake_notify.notify_one();
    }

    fn allowed(&self, now_ms: i64) -> bool {
        if (self.dnd_fn)() {
            return false;
        }
        self.budget
            .lock()
            .map(|mut b| b.can_deliver(now_ms))
            .unwrap_or(false)
    }

    /// 立即扫描并投递所有已到期提醒（同时供后台循环与确定性测试直接调用）。
    pub async fn deliver_due_now(&self) {
        let now = self.clock.wall_utc_ms();
        if self.allowed(now) {
            self.deliver_once(now).await;
        }

        for mgr in &self.recurring {
            let now_step = self.clock.wall_utc_ms();
            let allowed = self.allowed(now_step);
            let delivery = self
                .store
                .lock()
                .ok()
                .and_then(|s| mgr.advance(&s, now_step, allowed));
            let Some(item) = delivery else {
                continue;
            };
            if let Ok(mut b) = self.budget.lock() {
                let _ = b.try_consume(now_step);
            }
            let body = format_reminder_line(&item.message, item.remind_at, &item.time_zone);
            let outcome = self.invoke_notifier(&item.id, 1, &body).await;
            self.audit.record(AuditEvent::new_redacted(
                "",
                self.clock.wall_utc_ms(),
                AuditCategory::Reminder,
                AuditKind::ReminderSettled,
                "recurring-reminder",
                None,
                None,
                outcome.code.as_deref(),
                None,
                Some(&json!({
                    "count": 1,
                    "status": outcome.status,
                })),
            ));
            self.publish_reminder_event(&item.id, &body, outcome.status);
        }
    }

    async fn deliver_once(&self, now_ms: i64) {
        let claim_batch: Option<(String, Vec<PersonalReminder>)> = {
            let Ok(store) = self.store.lock() else {
                return;
            };
            let Ok(due) = store.due_reminders(now_ms) else {
                return;
            };
            if due.is_empty() {
                return;
            }
            let recovered = store.reminder_delivery_id(&due[0].id).ok().flatten();
            let delivery_id = recovered
                .clone()
                .unwrap_or_else(|| Uuid::new_v4().to_string());
            let claimed = store
                .with_immediate_transaction(|tx| {
                    let mut out = Vec::new();
                    for item in &due {
                        if tx.reminder_delivery_id(&item.id)? == recovered
                            && tx.claim_reminder(&item.id, &delivery_id)?
                        {
                            out.push(item.clone());
                        }
                    }
                    Ok(out)
                })
                .ok()
                .unwrap_or_default();
            if claimed.is_empty() {
                None
            } else {
                Some((delivery_id, claimed))
            }
        };

        let Some((delivery_id, claimed)) = claim_batch else {
            return;
        };

        if let Ok(mut b) = self.budget.lock() {
            let _ = b.try_consume(now_ms);
        }

        let count = claimed.len();
        let mut lines: Vec<String> = claimed
            .iter()
            .take(REMINDER_PREVIEW_LIMIT)
            .map(|r| format_reminder_line(&r.message, r.remind_at, &r.time_zone))
            .collect();
        if count > REMINDER_PREVIEW_LIMIT {
            lines.push(format!(
                "另有 {} 项，请到「{}」查看",
                count - REMINDER_PREVIEW_LIMIT,
                REMINDER_HISTORY_LABEL
            ));
        }
        let body = lines.join("\n");

        let outcome = self.invoke_notifier(&delivery_id, count, &body).await;
        let final_status = match outcome.status {
            NotificationStatus::Accepted => ReminderStatus::Accepted,
            NotificationStatus::Failed => ReminderStatus::Failed,
        };

        let revision = {
            let Ok(store) = self.store.lock() else {
                return;
            };
            let ids: Vec<String> = claimed.iter().map(|r| r.id.clone()).collect();
            let _ = store.with_immediate_transaction(|tx| {
                for item in &claimed {
                    tx.finish_reminder_delivery(&item.id, final_status, outcome.code.as_deref())?;
                }
                tx.set_last_reminder_batch(&ids)?;
                Ok(())
            });
            store.assistant_revision().unwrap_or(0)
        };

        self.audit.record(AuditEvent::new_redacted(
            "",
            self.clock.wall_utc_ms(),
            AuditCategory::Reminder,
            AuditKind::ReminderSettled,
            "single-reminder",
            None,
            None,
            outcome.code.as_deref(),
            None,
            Some(&json!({
                "count": count,
                "status": outcome.status,
            })),
        ));

        self.publish_reminder_event(&delivery_id, &body, outcome.status);
        self.feed
            .publish(WS_EVENT_ASSISTANT_CHANGED, json!({ "revision": revision }));
    }

    async fn invoke_notifier(&self, id: &str, count: usize, body: &str) -> NotificationOutcome {
        let payload = NotificationPayload {
            id: id.to_string(),
            title: if count == 1 {
                "小招提醒".to_string()
            } else {
                format!("小招提醒 · {count} 项 · {REMINDER_HISTORY_LABEL}")
            },
            body: body.to_string(),
        };
        self.notifier.notify(&payload)
    }

    fn publish_reminder_event(&self, id: &str, body: &str, status: NotificationStatus) {
        if !(self.dnd_fn)() {
            let status_str = match status {
                NotificationStatus::Accepted => "accepted",
                NotificationStatus::Failed => "failed",
            };
            self.feed.publish(
                WS_EVENT_ASSISTANT_REMINDER,
                json!({
                    "id": id,
                    "body": body,
                    "status": status_str,
                }),
            );
        }
    }

    fn next_sleep_duration(&self) -> Duration {
        let now = self.clock.wall_utc_ms();
        if !self.allowed(now) {
            return Duration::from_millis(SCAN_INTERVAL_MS);
        }
        let next = self.store.lock().ok().and_then(|store| {
            let mut earliest = store.next_due_reminder_at().ok().flatten();
            for mgr in &self.recurring {
                if let Some(due) = mgr.next_due(&store) {
                    earliest = Some(earliest.map_or(due, |cur| cur.min(due)));
                }
            }
            earliest
        });
        match next {
            Some(at_ms) => {
                let delta = (at_ms - now).clamp(5, SCAN_INTERVAL_MS as i64) as u64;
                Duration::from_millis(delta)
            }
            None => Duration::from_millis(SCAN_INTERVAL_MS),
        }
    }
}

/// 后台提醒调度循环（在 `current_thread` 运行时中常驻，零轮询空转）。
pub async fn run_reminder_scheduler_loop(
    scheduler: Arc<ReminderScheduler>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    let notify = Arc::clone(&scheduler.wake_notify);
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        scheduler.deliver_due_now().await;
        let sleep_dur = scheduler.next_sleep_duration();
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

fn format_reminder_line(message: &str, remind_at: i64, time_zone: &str) -> String {
    let formatted = format_local_datetime_zh(remind_at, time_zone);
    format!("{message}（原定 {formatted}）")
}
