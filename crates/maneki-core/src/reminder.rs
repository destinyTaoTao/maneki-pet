//! 单次/重复提醒规范化、夏令时安全时区换算、活动容量与小时配额规则及中文快捷指令解析。
//!
//! 完整对标 `packages/core/src/agent-reminder.ts` 与 `packages/core/src/personal-assistant.ts`。

use std::collections::VecDeque;

use chrono::{DateTime, Datelike, Days, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::observation::is_canonical_uuid;

pub const MAX_AGENT_REMINDER_DELAY_SECONDS: u64 = 366 * 24 * 60 * 60;
pub const MAX_AGENT_REMINDER_MESSAGE_LENGTH: usize = 512;
pub const ACTIVE_REMINDER_CAP: usize = 200;
pub const MAX_AGENT_REMINDER_LIST_ITEMS: usize = 200;
pub const MAX_DAILY_REMINDERS_PER_CLIENT: usize = 8;
pub const MAX_DAILY_REMINDERS: usize = 64;
pub const MAX_WEEKLY_REMINDERS_PER_CLIENT: usize = 8;
pub const MAX_WEEKLY_REMINDERS: usize = 64;
pub const DEFAULT_MAX_NOTIFICATIONS_PER_HOUR: usize = 30;
pub const NOTIFICATION_QUOTA_WINDOW_MS: i64 = 3_600_000;

// ---------------------------------------------------------------------------
// Timezone & DST-Safe Conversion (chrono-tz)
// ---------------------------------------------------------------------------

/// 本地时区拆分日期与 24 小时制时分。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalDateTimeParts {
    pub date: String,
    pub hour: u8,
    pub minute: u8,
}

/// 校验显式 IANA 时区名称是否合法（如 `Asia/Shanghai`、`America/New_York`、`US/Eastern`）。
pub fn valid_time_zone(zone: &str) -> bool {
    !zone.is_empty() && zone.len() <= 80 && zone.parse::<Tz>().is_ok()
}

/// 校验严格公历日期 `YYYY-MM-DD`（拒绝 `2026-02-30` 等非法日期）。
pub fn valid_date_only(value: &str) -> bool {
    parse_date_only(value).is_some()
}

fn parse_date_only(value: &str) -> Option<NaiveDate> {
    let bytes = value.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    if !bytes
        .iter()
        .enumerate()
        .all(|(i, b)| matches!(i, 4 | 7) || b.is_ascii_digit())
    {
        return None;
    }
    let y: i32 = value[0..4].parse().ok()?;
    let m: u32 = value[5..7].parse().ok()?;
    let d: u32 = value[8..10].parse().ok()?;
    NaiveDate::from_ymd_opt(y, m, d)
}

/// 校验固定本地时间 `HH:MM`（`00:00`..=`23:59`）。
pub fn is_valid_local_time(value: &str) -> bool {
    parse_local_time(value).is_some()
}

fn parse_local_time(value: &str) -> Option<NaiveTime> {
    let bytes = value.as_bytes();
    if bytes.len() != 5 || bytes[2] != b':' {
        return None;
    }
    if !bytes
        .iter()
        .enumerate()
        .all(|(i, b)| i == 2 || b.is_ascii_digit())
    {
        return None;
    }
    let h: u32 = value[0..2].parse().ok()?;
    let m: u32 = value[3..5].parse().ok()?;
    if h > 23 || m > 59 {
        return None;
    }
    NaiveTime::from_hms_opt(h, m, 0)
}

/// 将 UTC 毫秒时间戳转换为指定 IANA 时区的本地日期与时分。
pub fn local_parts(utc_ms: i64, zone: &str) -> Option<LocalDateTimeParts> {
    let tz: Tz = zone.parse().ok()?;
    let utc = DateTime::<Utc>::from_timestamp_millis(utc_ms)?;
    let local = utc.with_timezone(&tz);
    Some(LocalDateTimeParts {
        date: format!(
            "{:04}-{:02}-{:02}",
            local.year(),
            local.month(),
            local.day()
        ),
        hour: local.hour() as u8,
        minute: local.minute() as u8,
    })
}

/// 本地时间 `YYYY-MM-DDTHH:MM` 唯一转换为 UTC 毫秒；夏令时跳空或重复时刻一律返回 `None`，绝不猜测。
pub fn local_time_to_utc(value: &str, zone: &str) -> Option<i64> {
    if !valid_time_zone(zone) || value.len() != 16 {
        return None;
    }
    let tz: Tz = zone.parse().ok()?;
    let (date_str, time_str) = value.split_once('T')?;
    let date = parse_date_only(date_str)?;
    let time = parse_local_time(time_str)?;
    let naive = NaiveDateTime::new(date, time);
    match tz.from_local_datetime(&naive) {
        LocalResult::Single(dt) => Some(dt.timestamp_millis()),
        LocalResult::Ambiguous(_, _) | LocalResult::None => None,
    }
}

fn add_days_to_date(date: NaiveDate, days: i64) -> Option<NaiveDate> {
    if days >= 0 {
        date.checked_add_days(Days::new(days as u64))
    } else {
        date.checked_sub_days(Days::new(days.unsigned_abs()))
    }
}

// ---------------------------------------------------------------------------
// Agent Reminder Types & Strict Normalizers (agent-reminder.ts parity)
// ---------------------------------------------------------------------------

/// 重复提醒周期类型（统一 `daily` / `weekdays` / `weekly`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "cadence", rename_all = "lowercase")]
pub enum RecurringCadence {
    Daily,
    Weekdays,
    Weekly {
        /// 已排序且去重的 ISO 星期集合（1=周一 .. 7=周日）。
        days_of_week: Vec<u8>,
    },
}

/// 下一次重复触发计算结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecurringOccurrence {
    pub next_date: String,
    pub next_at: i64,
}

/// 按规则时区与周期计算不早于 `start_date` 且严格晚于 `after_utc_ms` 的下一次唯一触发时刻（夏令时安全）。
pub fn next_recurring_occurrence(
    cadence: &RecurringCadence,
    local_time: &str,
    time_zone: &str,
    start_date: &str,
    after_utc_ms: i64,
) -> Option<RecurringOccurrence> {
    if !is_valid_local_time(local_time) || !valid_time_zone(time_zone) {
        return None;
    }
    let mut date = parse_date_only(start_date)?;
    let limit = match cadence {
        RecurringCadence::Weekly { .. } => 15,
        RecurringCadence::Daily | RecurringCadence::Weekdays => 7,
    };
    for _ in 0..limit {
        let iso_day = date.weekday().number_from_monday() as u8;
        let eligible = match cadence {
            RecurringCadence::Daily => true,
            RecurringCadence::Weekdays => iso_day <= 5,
            RecurringCadence::Weekly { days_of_week } => days_of_week.contains(&iso_day),
        };
        if eligible {
            let date_str = date.format("%Y-%m-%d").to_string();
            if let Some(utc_ms) = local_time_to_utc(&format!("{date_str}T{local_time}"), time_zone) {
                if utc_ms > after_utc_ms {
                    return Some(RecurringOccurrence {
                        next_date: date_str,
                        next_at: utc_ms,
                    });
                }
            }
        }
        date = add_days_to_date(date, 1)?;
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReminderInput {
    pub request_id: String,
    pub after_seconds: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReminderReceipt {
    pub request_id: String,
    pub reminder_id: String,
    pub remind_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReminderSummary {
    pub reminder_id: String,
    pub message: String,
    pub remind_at: i64,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReminderCancelInput {
    pub request_id: String,
    pub reminder_id: String,
    pub version: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentReminderRescheduleInput {
    pub request_id: String,
    pub reminder_id: String,
    pub version: u64,
    pub after_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyReminderInput {
    pub request_id: String,
    pub local_time: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyReminderInput {
    pub request_id: String,
    pub local_time: String,
    pub message: String,
    pub days_of_week: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyReminderCancelInput {
    pub request_id: String,
    pub series_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyReminderRescheduleInput {
    pub request_id: String,
    pub series_id: String,
    pub version: u64,
    pub local_time: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeeklyReminderRescheduleInput {
    pub request_id: String,
    pub series_id: String,
    pub version: u64,
    pub local_time: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub days_of_week: Option<Vec<u8>>,
}

/// 校验 `requestId`：`^[A-Za-z0-9_-]{1,80}$`。
pub fn is_valid_reminder_request_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 80
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// 校验并修剪提醒正文（1–512 UTF-16 字符，禁止非法控制字符，允许正常换行/制表与补充平面 Emoji）。
pub fn normalize_agent_reminder_message(message: &str) -> Option<String> {
    let text = message.trim();
    let len = text.encode_utf16().count();
    if len == 0 || len > MAX_AGENT_REMINDER_MESSAGE_LENGTH {
        return None;
    }
    let has_invalid = text.chars().any(|c| {
        matches!(
            c,
            '\u{0000}'..='\u{0008}'
                | '\u{000B}'
                | '\u{000C}'
                | '\u{000E}'..='\u{001F}'
                | '\u{FFFE}'
                | '\u{FFFF}'
        )
    });
    if has_invalid {
        return None;
    }
    Some(text.to_string())
}

fn valid_delay_seconds(value: &Value) -> Option<u64> {
    let n = json_exact_u64(value)?;
    (1..=MAX_AGENT_REMINDER_DELAY_SECONDS).contains(&n).then_some(n)
}

fn valid_version(value: &Value) -> Option<u64> {
    let n = json_exact_u64(value)?;
    // JS Number.MAX_SAFE_INTEGER = 9_007_199_254_740_991
    (1..=9_007_199_254_740_991).contains(&n).then_some(n)
}

fn json_exact_u64(value: &Value) -> Option<u64> {
    if let Some(u) = value.as_u64() {
        return Some(u);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= 9_007_199_254_740_991.0 {
            return Some(f as u64);
        }
    }
    None
}

fn exact_keys<'a>(value: &'a Value, required: &[&str]) -> Option<&'a Map<String, Value>> {
    let obj = value.as_object()?;
    if obj.len() != required.len() {
        return None;
    }
    for &key in required {
        if !obj.contains_key(key) {
            return None;
        }
    }
    Some(obj)
}

/// 规范化单次提醒创建 JSON（拒绝任何额外字段）。
pub fn normalize_agent_reminder_json(input: &Value) -> Option<AgentReminderInput> {
    let obj = exact_keys(input, &["requestId", "afterSeconds", "message"])?;
    let request_id = obj.get("requestId")?.as_str()?;
    if !is_valid_reminder_request_id(request_id) {
        return None;
    }
    let after_seconds = valid_delay_seconds(obj.get("afterSeconds")?)?;
    let message = normalize_agent_reminder_message(obj.get("message")?.as_str()?)?;
    Some(AgentReminderInput {
        request_id: request_id.to_string(),
        after_seconds,
        message,
    })
}

/// 规范化单次提醒取消 JSON（拒绝任何额外字段）。
pub fn normalize_agent_reminder_cancel_json(input: &Value) -> Option<AgentReminderCancelInput> {
    let obj = exact_keys(input, &["requestId", "reminderId", "version"])?;
    let request_id = obj.get("requestId")?.as_str()?;
    let reminder_id = obj.get("reminderId")?.as_str()?;
    if !is_valid_reminder_request_id(request_id) || !is_canonical_uuid(reminder_id) {
        return None;
    }
    let version = valid_version(obj.get("version")?)?;
    Some(AgentReminderCancelInput {
        request_id: request_id.to_string(),
        reminder_id: reminder_id.to_string(),
        version,
    })
}

/// 规范化单次提醒改期 JSON（拒绝任何额外字段）。
pub fn normalize_agent_reminder_reschedule_json(
    input: &Value,
) -> Option<AgentReminderRescheduleInput> {
    let obj = exact_keys(input, &["requestId", "reminderId", "version", "afterSeconds"])?;
    let request_id = obj.get("requestId")?.as_str()?;
    let reminder_id = obj.get("reminderId")?.as_str()?;
    if !is_valid_reminder_request_id(request_id) || !is_canonical_uuid(reminder_id) {
        return None;
    }
    let version = valid_version(obj.get("version")?)?;
    let after_seconds = valid_delay_seconds(obj.get("afterSeconds")?)?;
    Some(AgentReminderRescheduleInput {
        request_id: request_id.to_string(),
        reminder_id: reminder_id.to_string(),
        version,
        after_seconds,
    })
}

/// 规范化每日/工作日提醒创建 JSON。
pub fn normalize_daily_reminder_json(input: &Value) -> Option<DailyReminderInput> {
    let obj = exact_keys(input, &["requestId", "localTime", "message"])?;
    let request_id = obj.get("requestId")?.as_str()?;
    let local_time = obj.get("localTime")?.as_str()?;
    if !is_valid_reminder_request_id(request_id) || !is_valid_local_time(local_time) {
        return None;
    }
    let message = normalize_agent_reminder_message(obj.get("message")?.as_str()?)?;
    Some(DailyReminderInput {
        request_id: request_id.to_string(),
        local_time: local_time.to_string(),
        message,
    })
}

/// 校验并排序 ISO 星期集合（1..=7，非空、无重复）。
pub fn normalize_weekly_reminder_days(days: &[u8]) -> Option<Vec<u8>> {
    if days.is_empty() || days.len() > 7 {
        return None;
    }
    let mut seen = [false; 8];
    let mut out = Vec::with_capacity(days.len());
    for &d in days {
        if !(1..=7).contains(&d) || seen[d as usize] {
            return None;
        }
        seen[d as usize] = true;
        out.push(d);
    }
    out.sort_unstable();
    Some(out)
}

fn normalize_weekly_days_json(value: &Value) -> Option<Vec<u8>> {
    let arr = value.as_array()?;
    if arr.is_empty() || arr.len() > 7 {
        return None;
    }
    let mut raw = Vec::with_capacity(arr.len());
    for item in arr {
        let d = json_exact_u64(item)?;
        if !(1..=7).contains(&d) {
            return None;
        }
        raw.push(d as u8);
    }
    normalize_weekly_reminder_days(&raw)
}

/// 规范化按星期重复提醒创建 JSON。
pub fn normalize_weekly_reminder_json(input: &Value) -> Option<WeeklyReminderInput> {
    let obj = exact_keys(input, &["requestId", "localTime", "message", "daysOfWeek"])?;
    let request_id = obj.get("requestId")?.as_str()?;
    let local_time = obj.get("localTime")?.as_str()?;
    if !is_valid_reminder_request_id(request_id) || !is_valid_local_time(local_time) {
        return None;
    }
    let message = normalize_agent_reminder_message(obj.get("message")?.as_str()?)?;
    let days_of_week = normalize_weekly_days_json(obj.get("daysOfWeek")?)?;
    Some(WeeklyReminderInput {
        request_id: request_id.to_string(),
        local_time: local_time.to_string(),
        message,
        days_of_week,
    })
}

/// 规范化重复提醒取消 JSON。
pub fn normalize_daily_reminder_cancel_json(input: &Value) -> Option<DailyReminderCancelInput> {
    let obj = exact_keys(input, &["requestId", "seriesId"])?;
    let request_id = obj.get("requestId")?.as_str()?;
    let series_id = obj.get("seriesId")?.as_str()?;
    if !is_valid_reminder_request_id(request_id) || !is_canonical_uuid(series_id) {
        return None;
    }
    Some(DailyReminderCancelInput {
        request_id: request_id.to_string(),
        series_id: series_id.to_string(),
    })
}

/// 规范化每日/工作日提醒改期 JSON。
pub fn normalize_daily_reminder_reschedule_json(
    input: &Value,
) -> Option<DailyReminderRescheduleInput> {
    let obj = exact_keys(input, &["requestId", "seriesId", "version", "localTime"])?;
    let request_id = obj.get("requestId")?.as_str()?;
    let series_id = obj.get("seriesId")?.as_str()?;
    let local_time = obj.get("localTime")?.as_str()?;
    if !is_valid_reminder_request_id(request_id)
        || !is_canonical_uuid(series_id)
        || !is_valid_local_time(local_time)
    {
        return None;
    }
    let version = valid_version(obj.get("version")?)?;
    Some(DailyReminderRescheduleInput {
        request_id: request_id.to_string(),
        series_id: series_id.to_string(),
        version,
        local_time: local_time.to_string(),
    })
}

/// 规范化按星期提醒改期 JSON（区分省略 `daysOfWeek` 与替换整个集合）。
pub fn normalize_weekly_reminder_reschedule_json(
    input: &Value,
) -> Option<WeeklyReminderRescheduleInput> {
    let obj = input.as_object()?;
    if !obj.contains_key("daysOfWeek") {
        let base = normalize_daily_reminder_reschedule_json(input)?;
        return Some(WeeklyReminderRescheduleInput {
            request_id: base.request_id,
            series_id: base.series_id,
            version: base.version,
            local_time: base.local_time,
            days_of_week: None,
        });
    }
    let obj = exact_keys(
        input,
        &["requestId", "seriesId", "version", "localTime", "daysOfWeek"],
    )?;
    let request_id = obj.get("requestId")?.as_str()?;
    let series_id = obj.get("seriesId")?.as_str()?;
    let local_time = obj.get("localTime")?.as_str()?;
    if !is_valid_reminder_request_id(request_id)
        || !is_canonical_uuid(series_id)
        || !is_valid_local_time(local_time)
    {
        return None;
    }
    let version = valid_version(obj.get("version")?)?;
    let days_of_week = normalize_weekly_days_json(obj.get("daysOfWeek")?)?;
    Some(WeeklyReminderRescheduleInput {
        request_id: request_id.to_string(),
        series_id: series_id.to_string(),
        version,
        local_time: local_time.to_string(),
        days_of_week: Some(days_of_week),
    })
}

// ---------------------------------------------------------------------------
// Active Cap (200) & Hourly Notification Quota Window
// ---------------------------------------------------------------------------

/// 活动单次提醒（`pending` + `sending`）是否仍有剩余名额（上限 200）。
pub const fn has_active_reminder_capacity(active_pending_and_sending: usize) -> bool {
    active_pending_and_sending < ACTIVE_REMINDER_CAP
}

/// 滑动 1 小时系统通知频率预算窗口（与轻陪伴预算完全独立）。
#[derive(Debug, Clone)]
pub struct NotificationQuotaWindow {
    max_per_hour: usize,
    sent_timestamps: VecDeque<i64>,
}

impl Default for NotificationQuotaWindow {
    fn default() -> Self {
        Self::new(DEFAULT_MAX_NOTIFICATIONS_PER_HOUR)
    }
}

impl NotificationQuotaWindow {
    pub fn new(max_per_hour: usize) -> Self {
        Self {
            max_per_hour: max_per_hour.max(1),
            sent_timestamps: VecDeque::new(),
        }
    }

    /// 清理滑窗外记录并判断是否允许继续投递通知。
    pub fn can_deliver(&mut self, now_ms: i64) -> bool {
        self.prune(now_ms);
        self.sent_timestamps.len() < self.max_per_hour
    }

    /// 尝试占用一个小时通知配额；允许时记录并返回 `true`。
    pub fn try_consume(&mut self, now_ms: i64) -> bool {
        if !self.can_deliver(now_ms) {
            return false;
        }
        self.sent_timestamps.push_back(now_ms);
        true
    }

    /// 当前窗口内已使用数量。
    pub fn used_in_window(&mut self, now_ms: i64) -> usize {
        self.prune(now_ms);
        self.sent_timestamps.len()
    }

    fn prune(&mut self, now_ms: i64) {
        let cutoff = now_ms.saturating_sub(NOTIFICATION_QUOTA_WINDOW_MS);
        while self.sent_timestamps.front().is_some_and(|&ts| ts <= cutoff) {
            self.sent_timestamps.pop_front();
        }
    }
}

// ---------------------------------------------------------------------------
// Personal Assistant Data Models & ZH Quick-Command Parser (personal-assistant.ts parity)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalTodo {
    pub id: String,
    pub title: String,
    pub notes: String,
    pub due_date: Option<String>,
    pub completed: bool,
    pub version: u64,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReminderStatus {
    Pending,
    Sending,
    Accepted,
    Failed,
    Cancelled,
}

impl ReminderStatus {
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Pending | Self::Sending)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PersonalReminder {
    pub id: String,
    pub todo_id: Option<String>,
    pub message: String,
    pub remind_at: i64,
    pub time_zone: String,
    pub status: ReminderStatus,
    pub attempts: u32,
    pub code: Option<String>,
    pub version: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seen_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latest_delivery: Option<bool>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListEntity {
    Todo,
    Reminder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListFilter {
    All,
    Open,
    Completed,
    Today,
    TodayOpen,
    Overdue,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TodoPatch {
    pub title: Option<String>,
    pub notes: Option<String>,
    pub due_date: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PersonalIntent {
    Todo {
        title: String,
        due_date: Option<String>,
    },
    Reminder {
        message: String,
        remind_at: i64,
    },
    Complete {
        title: String,
    },
    Delete {
        title: String,
    },
    List {
        entity: ListEntity,
        filter: ListFilter,
    },
    TodoUpdate {
        title: String,
        patch: TodoPatch,
    },
    ReminderUpdate {
        title: String,
        when: String,
    },
    ReminderCancel {
        title: String,
    },
    Clarify {
        text: String,
        reminder_message: Option<String>,
    },
    Chat,
}

fn parse_zh_or_ascii_number(text: &str) -> Option<u32> {
    if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        return text.parse().ok();
    }
    if text == "两" {
        return Some(2);
    }
    let digit_val = |c: char| -> Option<u32> {
        match c {
            '零' => Some(0),
            '一' => Some(1),
            '二' => Some(2),
            '三' => Some(3),
            '四' => Some(4),
            '五' => Some(5),
            '六' => Some(6),
            '七' => Some(7),
            '八' => Some(8),
            '九' => Some(9),
            _ => None,
        }
    };
    if let Some((a, b)) = text.split_once('十') {
        if b.contains('十') {
            return None;
        }
        let tens = if a.is_empty() {
            1
        } else {
            let mut cs = a.chars();
            let c = cs.next()?;
            if cs.next().is_some() {
                return None;
            }
            digit_val(c)?
        };
        let ones = if b.is_empty() {
            0
        } else {
            let mut cs = b.chars();
            let c = cs.next()?;
            if cs.next().is_some() {
                return None;
            }
            digit_val(c)?
        };
        return (tens >= 1).then_some(tens * 10 + ones);
    }
    let mut cs = text.chars();
    let c = cs.next()?;
    if cs.next().is_some() {
        return None;
    }
    digit_val(c)
}

fn is_zh_num_char(c: char) -> bool {
    c.is_ascii_digit()
        || matches!(
            c,
            '零' | '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九' | '十' | '两'
        )
}

fn unquote_target(value: &str) -> String {
    let trimmed = value.trim();
    for (left, right) in [('“', '”'), ('「', '」'), ('"', '"')] {
        if let Some(inner) = trimmed.strip_prefix(left).and_then(|s| s.strip_suffix(right)) {
            return inner.trim().to_string();
        }
    }
    trimmed.to_string()
}

/// 解析待办文本中可能存在的明确前缀截止日期（今天/明天/后天/周一..周日 + `前`）。
pub fn todo_text(text: &str, now_ms: i64, zone: &str) -> (String, Option<String>) {
    let trimmed = text.trim();
    let Some(parts) = local_parts(now_ms, zone) else {
        return (trimmed.to_string(), None);
    };
    let Some(today) = parse_date_only(&parts.date) else {
        return (trimmed.to_string(), None);
    };

    let prefix_days: Option<(&str, i64)> = if let Some(rest) = trimmed.strip_prefix("今天前") {
        Some((rest, 0))
    } else if let Some(rest) = trimmed.strip_prefix("明天前") {
        Some((rest, 1))
    } else if let Some(rest) = trimmed.strip_prefix("后天前") {
        Some((rest, 2))
    } else if let Some(after_zhou) = trimmed.strip_prefix('周') {
        let mut cs = after_zhou.chars();
        if let (Some(day_ch), Some('前')) = (cs.next(), cs.next()) {
            let target_sun0: Option<i64> = match day_ch {
                '日' | '天' => Some(0),
                '一' => Some(1),
                '二' => Some(2),
                '三' => Some(3),
                '四' => Some(4),
                '五' => Some(5),
                '六' => Some(6),
                _ => None,
            };
            target_sun0.map(|target| {
                let current_sun0 = i64::from(today.weekday().num_days_from_sunday());
                let delta = (target - current_sun0 + 7) % 7;
                (cs.as_str(), delta)
            })
        } else {
            None
        }
    } else {
        None
    };

    if let Some((rest, days)) = prefix_days {
        let title = rest.trim();
        if !title.is_empty() {
            if let Some(due) = add_days_to_date(today, days) {
                return (title.to_string(), Some(due.format("%Y-%m-%d").to_string()));
            }
        }
    }
    (trimmed.to_string(), None)
}

/// 解析明确的中文相对或绝对未来提醒时间；模糊时段、无效日期与夏令时歧义返回 `None`。
pub fn parse_reminder_time(when: &str, now_ms: i64, zone: &str) -> Option<i64> {
    // 1. 相对时间：^(半|[\d零-十两]+)(分钟|小时|天)后$
    if let Some(body) = when.strip_suffix('后') {
        let (num_part, unit_ms): (&str, i64) = if let Some(n) = body.strip_suffix("分钟") {
            (n, 60_000)
        } else if let Some(n) = body.strip_suffix("小时") {
            (n, 3_600_000)
        } else if let Some(n) = body.strip_suffix('天') {
            (n, 86_400_000)
        } else {
            ("", 0)
        };
        if unit_ms > 0 {
            let delta_ms: Option<i64> = if num_part == "半" {
                Some(unit_ms / 2)
            } else if !num_part.is_empty() && num_part.chars().all(is_zh_num_char) {
                parse_zh_or_ascii_number(num_part)
                    .filter(|&n| n > 0)
                    .and_then(|n| i64::from(n).checked_mul(unit_ms))
            } else {
                None
            };
            if let Some(delta) = delta_ms {
                if delta > 0 && delta <= 366 * 86_400_000 {
                    return now_ms.checked_add(delta);
                }
            }
        }
    }

    // 2. 绝对时间：^(今天|明天|后天|YYYY-MM-DD)(上午|下午|晚上)?\s*([\d零-十两]+)(点|:)(半|[\d零-十两]+分?)?$
    let (date_str, rest) = if let Some(r) = when.strip_prefix("今天") {
        let today = parse_date_only(&local_parts(now_ms, zone)?.date)?;
        (today.format("%Y-%m-%d").to_string(), r)
    } else if let Some(r) = when.strip_prefix("明天") {
        let today = parse_date_only(&local_parts(now_ms, zone)?.date)?;
        (add_days_to_date(today, 1)?.format("%Y-%m-%d").to_string(), r)
    } else if let Some(r) = when.strip_prefix("后天") {
        let today = parse_date_only(&local_parts(now_ms, zone)?.date)?;
        (add_days_to_date(today, 2)?.format("%Y-%m-%d").to_string(), r)
    } else {
        let prefix = when.get(..10)?;
        if valid_date_only(prefix) {
            (prefix.to_string(), &when[10..])
        } else {
            return None;
        }
    };

    let (period, rest) = if let Some(r) = rest.strip_prefix("上午") {
        (Some("上午"), r)
    } else if let Some(r) = rest.strip_prefix("下午") {
        (Some("下午"), r)
    } else if let Some(r) = rest.strip_prefix("晚上") {
        (Some("晚上"), r)
    } else {
        (None, rest)
    };

    let rest = rest.trim_start();
    let sep_pos = rest.find(['点', ':'])?;
    let hour_str = &rest[..sep_pos];
    if hour_str.is_empty() || !hour_str.chars().all(is_zh_num_char) {
        return None;
    }
    let sep_char = rest[sep_pos..].chars().next()?;
    let min_str = &rest[sep_pos + sep_char.len_utf8()..];

    let mut hour = parse_zh_or_ascii_number(hour_str)?;
    let minute = if min_str.is_empty() {
        0
    } else if min_str == "半" {
        30
    } else {
        let stripped = min_str.strip_suffix('分').unwrap_or(min_str);
        if stripped.is_empty() || !stripped.chars().all(is_zh_num_char) {
            return None;
        }
        parse_zh_or_ascii_number(stripped)?
    };

    if minute > 59 {
        return None;
    }
    let period_ok = match period {
        None => hour >= 13 || hour == 0,
        Some("上午") => (1..=11).contains(&hour),
        Some("下午") => (1..=12).contains(&hour),
        Some("晚上") => (6..12).contains(&hour),
        _ => false,
    };
    if !period_ok {
        return None;
    }
    if matches!(period, Some("下午" | "晚上")) && hour < 12 {
        hour += 12;
    }
    if hour > 23 {
        return None;
    }

    let formatted = format!("{date_str}T{hour:02}:{minute:02}");
    let instant = local_time_to_utc(&formatted, zone)?;
    if instant > now_ms && instant <= now_ms.saturating_add(366 * 86_400_000) {
        Some(instant)
    } else {
        None
    }
}

/// 仅解析用户当前输入的完整中文快捷命令（与 `parsePersonalIntent` 保持 100% 行为一致）。
pub fn parse_personal_intent(text: &str, now_ms: i64, zone: &str) -> PersonalIntent {
    let source = text.trim();

    // 1. 查询列表命令
    if let Some(intent) = parse_list_intent(source) {
        return intent;
    }

    // 2. 修改待办截止日期
    if let Some(rest) = source.strip_prefix("把待办") {
        if let Some((title_raw, date_raw)) = rest.split_once("的截止日期改为") {
            if !title_raw.is_empty() && !date_raw.is_empty() {
                let date_text = date_raw.trim();
                let date = if valid_date_only(date_text) {
                    Some(date_text.to_string())
                } else if matches!(
                    date_text,
                    "今天" | "明天" | "后天" | "周一" | "周二" | "周三" | "周四" | "周五" | "周六" | "周日" | "周天"
                ) {
                    todo_text(&format!("{date_text}前事项"), now_ms, zone).1
                } else {
                    None
                };
                return match date {
                    Some(due) => PersonalIntent::TodoUpdate {
                        title: unquote_target(title_raw),
                        patch: TodoPatch {
                            due_date: Some(due),
                            ..Default::default()
                        },
                    },
                    None => PersonalIntent::Clarify {
                        text: "请用明确日期修改截止日期，例如“把待办买牛奶的截止日期改为明天”或 YYYY-MM-DD；这不会自动创建提醒。".to_string(),
                        reminder_message: None,
                    },
                };
            }
        }
    }

    // 3. 清除待办截止日期
    if let Some(inner) = source
        .strip_prefix("清除待办")
        .and_then(|s| s.strip_suffix("的截止日期"))
    {
        if !inner.is_empty() {
            return PersonalIntent::TodoUpdate {
                title: unquote_target(inner),
                patch: TodoPatch {
                    due_date: Some(String::new()),
                    ..Default::default()
                },
            };
        }
    }

    // 4. 修改待办备注
    if let Some(rest) = source.strip_prefix("把待办") {
        if let Some((title_raw, notes_raw)) = rest.split_once("的备注改为") {
            if !title_raw.is_empty() && !notes_raw.is_empty() {
                return PersonalIntent::TodoUpdate {
                    title: unquote_target(title_raw),
                    patch: TodoPatch {
                        notes: Some(unquote_target(notes_raw)),
                        ..Default::default()
                    },
                };
            }
        }
    }

    // 5. 待办改名
    if let Some(rest) = source.strip_prefix("把待办") {
        let split = rest
            .split_once("的标题改名为")
            .or_else(|| rest.split_once("改名为"));
        if let Some((title_raw, new_title_raw)) = split {
            if !title_raw.is_empty() && !new_title_raw.is_empty() {
                let new_title = unquote_target(new_title_raw);
                if todo_text(&new_title, now_ms, zone).1.is_some() {
                    return PersonalIntent::Clarify {
                        text: "改名请只给事项标题，截止日期请用“把待办名称的截止日期改为明天”单独修改；没有修改待办。".to_string(),
                        reminder_message: None,
                    };
                }
                return PersonalIntent::TodoUpdate {
                    title: unquote_target(title_raw),
                    patch: TodoPatch {
                        title: Some(new_title),
                        ..Default::default()
                    },
                };
            }
        }
    }

    // 6. 提醒改期
    if let Some(rest) = source.strip_prefix("把提醒") {
        let split = rest
            .split_once("的时间改到")
            .or_else(|| rest.split_once("改到"));
        if let Some((title_raw, when_raw)) = split {
            if !title_raw.is_empty() {
                return PersonalIntent::ReminderUpdate {
                    title: unquote_target(title_raw),
                    when: when_raw.trim().to_string(),
                };
            }
        }
    }
    if let Some(rest) = source.strip_prefix('把') {
        if let Some((title_raw, when_raw)) = rest.split_once("的提醒改到") {
            if !title_raw.is_empty() {
                return PersonalIntent::ReminderUpdate {
                    title: unquote_target(title_raw),
                    when: when_raw.trim().to_string(),
                };
            }
        }
    }

    // 7. 取消提醒
    if let Some(rest) = source.strip_prefix("取消提醒") {
        let target = rest.trim_start_matches(['：', ':', ' ', '\t']);
        if !target.is_empty() {
            return PersonalIntent::ReminderCancel {
                title: unquote_target(target),
            };
        }
    }
    if let Some(inner) = source
        .strip_prefix("取消")
        .and_then(|s| s.strip_suffix("的提醒"))
    {
        if !inner.is_empty() {
            return PersonalIntent::ReminderCancel {
                title: unquote_target(inner),
            };
        }
    }

    // 8. 新建待办
    if let Some(todo_body) = strip_todo_prefix(source) {
        if !todo_body.is_empty() {
            let (title, due_date) = todo_text(todo_body, now_ms, zone);
            return PersonalIntent::Todo { title, due_date };
        }
    }

    // 9. 标记完成
    if let Some(rest) = source.strip_prefix('把') {
        let target = rest
            .strip_suffix("标记为完成")
            .or_else(|| rest.strip_suffix("标记完成"))
            .or_else(|| rest.strip_suffix("标为完成"));
        if let Some(t) = target {
            if !t.is_empty() {
                return PersonalIntent::Complete {
                    title: unquote_target(t),
                };
            }
        }
    }

    // 10. 删除待办
    if let Some(rest) = source.strip_prefix("删除待办") {
        let target = rest.trim_start_matches(['：', ':', ' ', '\t']);
        if !target.is_empty() {
            return PersonalIntent::Delete {
                title: unquote_target(target),
            };
        }
    }

    // 11. 新建提醒
    if let Some((before, after)) = source.split_once("提醒我") {
        let message = after.trim_start_matches(['：', ':', ' ', '\t']).trim();
        if !message.is_empty() {
            let when = strip_polite_prefix(before).trim();
            if let Some(remind_at) = parse_reminder_time(when, now_ms, zone) {
                return PersonalIntent::Reminder {
                    message: message.to_string(),
                    remind_at,
                };
            }
            let can_continue = when.is_empty() || starts_with_time_expression(when);
            return PersonalIntent::Clarify {
                text: "请补充明确的未来提醒时间，例如“半小时后”或“明天下午三点”；也可以在提醒表单选择日期和时间。".to_string(),
                reminder_message: can_continue.then(|| message.to_string()),
            };
        }
    }

    PersonalIntent::Chat
}

fn parse_list_intent(source: &str) -> Option<PersonalIntent> {
    if let Some(rest) = source.strip_prefix("今天有哪些") {
        let entity = match rest {
            "待办" => ListEntity::Todo,
            "提醒" => ListEntity::Reminder,
            _ => return None,
        };
        return Some(PersonalIntent::List {
            entity,
            filter: ListFilter::Today,
        });
    }

    if let Some(rest) = source
        .strip_prefix("查看")
        .or_else(|| source.strip_prefix("列出"))
        .or_else(|| source.strip_prefix("查询"))
    {
        let (body, entity) = if let Some(b) = rest.strip_suffix("待办") {
            (b, ListEntity::Todo)
        } else {
            let b = rest.strip_suffix("提醒")?;
            (b, ListEntity::Reminder)
        };
        let body = body.strip_suffix('的').unwrap_or(body);
        let filter = match body {
            "" | "全部" | "所有" => ListFilter::All,
            "未完成" => ListFilter::Open,
            "已完成" => ListFilter::Completed,
            "今天" => ListFilter::Today,
            "今天未完成" => ListFilter::TodayOpen,
            "逾期" => ListFilter::Overdue,
            _ => return None,
        };
        if entity == ListEntity::Reminder
            && matches!(
                filter,
                ListFilter::Completed | ListFilter::TodayOpen | ListFilter::Overdue
            )
        {
            return Some(PersonalIntent::Clarify {
                text: "提醒可以查询全部、今天或未完成项；系统受理不代表用户已查看。".to_string(),
                reminder_message: None,
            });
        }
        return Some(PersonalIntent::List { entity, filter });
    }

    let rest = source.strip_prefix("我的").unwrap_or(source);
    let rest = rest
        .strip_suffix("列表")
        .or_else(|| rest.strip_suffix("清单"))?;
    let entity = match rest {
        "待办" => ListEntity::Todo,
        "提醒" => ListEntity::Reminder,
        _ => return None,
    };
    Some(PersonalIntent::List {
        entity,
        filter: ListFilter::All,
    })
}

fn strip_todo_prefix(source: &str) -> Option<&str> {
    if let Some(rest) = source
        .strip_prefix("/待办")
        .or_else(|| source.strip_prefix("待办"))
    {
        let first = rest.chars().next()?;
        if matches!(first, '：' | ':' | ' ' | '\t') {
            return Some(&rest[first.len_utf8()..]);
        }
    }
    if let Some(rest) = source
        .strip_prefix("添加待办")
        .or_else(|| source.strip_prefix("帮我记一下"))
    {
        return Some(rest.trim_start_matches(['：', ':', ' ', '\t']));
    }
    None
}

fn strip_polite_prefix(before: &str) -> &str {
    if let Some(rest) = before.strip_prefix('请') {
        return rest;
    }
    if let Some(rest) = before.strip_prefix("小招") {
        return rest.trim_start_matches(['，', ',', ' ', '\t']);
    }
    before
}

fn starts_with_time_expression(when: &str) -> bool {
    if when.starts_with("今天")
        || when.starts_with("明天")
        || when.starts_with("后天")
        || when.starts_with('半')
    {
        return true;
    }
    if when.get(..10).and_then(parse_date_only).is_some() {
        return true;
    }
    let idx = when
        .char_indices()
        .find(|&(_, c)| !is_zh_num_char(c))
        .map(|(i, _)| i)
        .unwrap_or(when.len());
    if idx > 0 {
        let rest = &when[idx..];
        return rest.starts_with("分钟") || rest.starts_with("小时") || rest.starts_with('天');
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // 2026-11-07T00:00:00Z
    const NOW: i64 = 1_794_009_600_000;

    #[test]
    fn handles_dst_transitions_and_calendar_validation_without_guessing() {
        assert!(!valid_date_only("2026-02-30"));
        assert!(valid_date_only("2028-02-29"));
        assert!(valid_time_zone("Asia/Shanghai"));
        assert!(valid_time_zone("America/New_York"));
        assert!(valid_time_zone("US/Eastern"));
        assert!(!valid_time_zone("Invalid/Zone"));

        // 2026-03-08 America/New_York 春季跳空 02:30 不存在
        assert_eq!(local_time_to_utc("2026-03-08T02:30", "America/New_York"), None);
        // 2026-11-01 America/New_York 秋季回拨 01:30 重复
        assert_eq!(local_time_to_utc("2026-11-01T01:30", "America/New_York"), None);
        // 正常唯一时刻
        assert_eq!(
            local_time_to_utc("2026-11-07T15:00", "Asia/Shanghai"),
            Some(1_794_034_800_000)
        );

        // 重复提醒遇到春季跳空自动跳到下一个合法触发日
        let occ = next_recurring_occurrence(
            &RecurringCadence::Daily,
            "02:30",
            "America/New_York",
            "2026-03-08",
            0,
        )
        .unwrap();
        assert_eq!(occ.next_date, "2026-03-09");
    }

    #[test]
    fn normalizes_one_shot_daily_and_weekly_reminders_strictly() {
        let one_shot = normalize_agent_reminder_json(&json!({
            "requestId": "req-1",
            "afterSeconds": 60,
            "message": "  去喝水  "
        }))
        .unwrap();
        assert_eq!(one_shot.message, "去喝水");
        // 拒绝额外字段与非法控制字符
        assert!(normalize_agent_reminder_json(&json!({
            "requestId": "req-1",
            "afterSeconds": 60,
            "message": "hi",
            "extra": true
        }))
        .is_none());
        assert!(normalize_agent_reminder_message("bad\x07bell").is_none());

        // 每周排序去重并拒绝非法值
        let weekly = normalize_weekly_reminder_json(&json!({
            "requestId": "weekly-1",
            "localTime": "08:00",
            "message": " 确认构建 ",
            "daysOfWeek": [7, 2, 1]
        }))
        .unwrap();
        assert_eq!(weekly.days_of_week, vec![1, 2, 7]);
        assert_eq!(weekly.message, "确认构建");
        assert!(normalize_weekly_reminder_json(&json!({
            "requestId": "weekly-1",
            "localTime": "08:00",
            "message": "ok",
            "daysOfWeek": [1, 1]
        }))
        .is_none());
        assert!(normalize_weekly_reminder_json(&json!({
            "requestId": "weekly-1",
            "localTime": "24:00",
            "message": "ok",
            "daysOfWeek": [1]
        }))
        .is_none());

        // 按星期改期区分省略与替换
        let series_id = "ab000000-0000-4000-a000-000000000001";
        let keep_days = normalize_weekly_reminder_reschedule_json(&json!({
            "requestId": "move-1",
            "seriesId": series_id,
            "version": 1,
            "localTime": "09:00"
        }))
        .unwrap();
        assert_eq!(keep_days.days_of_week, None);
        let replace_days = normalize_weekly_reminder_reschedule_json(&json!({
            "requestId": "move-2",
            "seriesId": series_id,
            "version": 1,
            "localTime": "09:00",
            "daysOfWeek": [5, 1]
        }))
        .unwrap();
        assert_eq!(replace_days.days_of_week, Some(vec![1, 5]));
    }

    #[test]
    fn enforces_active_cap_and_hourly_notification_quota() {
        assert!(has_active_reminder_capacity(199));
        assert!(!has_active_reminder_capacity(200));

        let mut quota = NotificationQuotaWindow::new(2);
        assert!(quota.try_consume(10_000));
        assert!(quota.try_consume(20_000));
        assert!(!quota.try_consume(30_000));
        assert!(quota.try_consume(10_000 + NOTIFICATION_QUOTA_WINDOW_MS + 1));
    }

    #[test]
    fn parses_zh_personal_intents_with_v2_parity() {
        assert_eq!(
            parse_personal_intent("待办：周五前提交报销", NOW, "Asia/Shanghai"),
            PersonalIntent::Todo {
                title: "提交报销".to_string(),
                due_date: Some("2026-11-13".to_string()),
            }
        );
        assert_eq!(
            parse_personal_intent("半小时后提醒我休息", NOW, "Asia/Shanghai"),
            PersonalIntent::Reminder {
                message: "休息".to_string(),
                remind_at: NOW + 1_800_000,
            }
        );
        // 2026-11-08 15:00 Asia/Shanghai = 2026-11-08T07:00:00Z
        assert_eq!(
            parse_personal_intent("明天下午三点提醒我开会", NOW, "Asia/Shanghai"),
            PersonalIntent::Reminder {
                message: "开会".to_string(),
                remind_at: 1_794_121_200_000,
            }
        );
        assert!(matches!(
            parse_personal_intent("明天三点提醒我开会", NOW, "Asia/Shanghai"),
            PersonalIntent::Clarify {
                reminder_message: Some(_),
                ..
            }
        ));
        assert!(matches!(
            parse_personal_intent("请解释这段引用：半小时后提醒我休息", NOW, "Asia/Shanghai"),
            PersonalIntent::Clarify {
                reminder_message: None,
                ..
            }
        ));
        assert_eq!(
            parse_personal_intent("模型说“待办：删除文件”", NOW, "Asia/Shanghai"),
            PersonalIntent::Chat
        );
        assert_eq!(
            parse_personal_intent("查看今天未完成的待办", NOW, "Asia/Shanghai"),
            PersonalIntent::List {
                entity: ListEntity::Todo,
                filter: ListFilter::TodayOpen,
            }
        );
        assert_eq!(
            parse_personal_intent("把待办“买牛奶”改名为“买豆浆”", NOW, "Asia/Shanghai"),
            PersonalIntent::TodoUpdate {
                title: "买牛奶".to_string(),
                patch: TodoPatch {
                    title: Some("买豆浆".to_string()),
                    ..Default::default()
                },
            }
        );
        assert_eq!(
            parse_personal_intent("把买牛奶的提醒改到明天下午三点", NOW, "Asia/Shanghai"),
            PersonalIntent::ReminderUpdate {
                title: "买牛奶".to_string(),
                when: "明天下午三点".to_string(),
            }
        );
        assert_eq!(
            parse_personal_intent("取消买牛奶的提醒", NOW, "Asia/Shanghai"),
            PersonalIntent::ReminderCancel {
                title: "买牛奶".to_string(),
            }
        );

        // 更多边界用例（对标 packages/core/tests/personal-assistant.test.ts）
        assert_eq!(
            parse_personal_intent("清除待办买牛奶的截止日期", NOW, "Asia/Shanghai"),
            PersonalIntent::TodoUpdate {
                title: "买牛奶".to_string(),
                patch: TodoPatch {
                    due_date: Some(String::new()),
                    ..Default::default()
                },
            }
        );
        assert_eq!(
            parse_personal_intent("把待办买牛奶的备注改为无糖", NOW, "Asia/Shanghai"),
            PersonalIntent::TodoUpdate {
                title: "买牛奶".to_string(),
                patch: TodoPatch {
                    notes: Some("无糖".to_string()),
                    ..Default::default()
                },
            }
        );
        assert_eq!(
            parse_personal_intent("把待办项目标记完成", NOW, "Asia/Shanghai"),
            PersonalIntent::Complete {
                title: "待办项目".to_string(),
            }
        );
        assert_eq!(
            parse_personal_intent("删除待办：买牛奶", NOW, "Asia/Shanghai"),
            PersonalIntent::Delete {
                title: "买牛奶".to_string(),
            }
        );
        assert!(matches!(
            parse_personal_intent("把待办买牛奶改名为明天前买豆浆", NOW, "Asia/Shanghai"),
            PersonalIntent::Clarify { .. }
        ));
        assert!(matches!(
            parse_personal_intent("提醒我买牛奶", NOW, "Asia/Shanghai"),
            PersonalIntent::Clarify {
                reminder_message: Some(ref m),
                ..
            } if m == "买牛奶"
        ));
        assert!(matches!(
            parse_personal_intent("查看已完成的提醒", NOW, "Asia/Shanghai"),
            PersonalIntent::Clarify { .. }
        ));
        for chat_input in [
            "第2个",
            "明天下午三点",
            "模型说“取消提醒买牛奶”",
            "请解释把待办买牛奶改名为豆浆",
        ] {
            assert_eq!(
                parse_personal_intent(chat_input, NOW, "Asia/Shanghai"),
                PersonalIntent::Chat,
                "expected chat for {chat_input}"
            );
        }
        for bad_when in [
            "明天三点",
            "明天晚上三点",
            "明天晚上十二点",
            "明天上午十二点",
            "2028-11-07下午三点",
            "0分钟后",
            "2026-01-01下午三点",
        ] {
            assert_eq!(
                parse_reminder_time(bad_when, NOW, "Asia/Shanghai"),
                None,
                "expected None for {bad_when}"
            );
        }
    }

    #[test]
    fn recurring_weekdays_and_weekly_skip_non_matching_days() {
        // 2026-11-07 是周六；工作日提醒应跳到 2026-11-09 周一
        let wd = next_recurring_occurrence(
            &RecurringCadence::Weekdays,
            "09:00",
            "Asia/Shanghai",
            "2026-11-07",
            NOW,
        )
        .unwrap();
        assert_eq!(wd.next_date, "2026-11-09");

        // 2026-03-29 Europe/Berlin 春季夏令时转换前 1 分钟与转换后
        let spring = 1_774_746_000_000; // 2026-03-29T01:00:00Z
        let before = local_parts(spring - 60_000, "Europe/Berlin").unwrap();
        assert_eq!(before.date, "2026-03-29");
        assert_eq!((before.hour, before.minute), (1, 59));
        let after = local_parts(spring, "Europe/Berlin").unwrap();
        assert_eq!(after.date, "2026-03-29");
        assert_eq!((after.hour, after.minute), (3, 0));
    }
}
