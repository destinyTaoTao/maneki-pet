//! 模板轻陪伴协议 v1、确定性主动打扰裁决与四角色原创中文台词目录。
//!
//! 严格忠实移植 `packages/core/src/companion-types.ts`、`companion-policy.ts` 与
//! `companion-templates.ts`（每角色 24 条 × 4 角色 = 96 条原创台词）。

use std::collections::HashSet;

use chrono::NaiveDate;
use serde::{Deserialize, Serialize};

use crate::reminder::local_parts;
use crate::routine::RoutineFrequency;

/// 轻陪伴协议 v1 固定预算与租约上限。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionLimits {
    pub min_interval_ms: i64,
    pub max_per_local_day: usize,
    pub max_per_rolling_24h: usize,
    pub lease_ms: i64,
    pub renew_every_ms: i64,
    pub candidate_ttl_ms: i64,
    pub reply_ttl_ms: i64,
}

pub const COMPANION_LIMITS: CompanionLimits = CompanionLimits {
    min_interval_ms: 7_200_000,
    max_per_local_day: 4,
    max_per_rolling_24h: 4,
    lease_ms: 15_000,
    renew_every_ms: 5_000,
    candidate_ttl_ms: 15_000,
    reply_ttl_ms: 600_000,
};

/// 轻陪伴展示时长（6 秒）。
pub const COMPANION_DISPLAY_DURATION_MS: u64 = 6_000;

/// 暂停 2 小时时长（毫秒）。
pub const COMPANION_SNOOZE_DURATION_MS: i64 = 2 * 3_600_000;

/// 最大合法时间戳边界（`9999-12-31T23:59:59.999Z`）。
const MAX_TRUSTED_TIMESTAMP_MS: i64 = 253_402_300_799_999;

/// 轻陪伴协议 v1 偏好设置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionPreferences {
    pub murmur_enabled: bool,
    pub murmur_snoozed_until: Option<i64>,
}

impl Default for CompanionPreferences {
    fn default() -> Self {
        Self {
            murmur_enabled: true,
            murmur_snoozed_until: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionAttempt {
    pub utterance_id: String,
    pub at: i64,
    pub day_key: String,
    pub time_zone: String,
    pub template_id: String,
    pub content_hash: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionUsedTemplate {
    pub template_id: String,
    pub content_hash: String,
    pub last_used_at: i64,
}

/// 轻陪伴独立持久预算记录（与提醒预算隔离）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionBudget {
    pub format_version: u32,
    pub initialized_at: i64,
    pub first_eligible_at: Option<i64>,
    pub last_trusted_wall_at: i64,
    pub last_automatic_attempt_at: Option<i64>,
    pub attempts: Vec<CompanionAttempt>,
    pub used_templates: Vec<CompanionUsedTemplate>,
    pub last_automatic_theme: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompanionBusyReason {
    Input,
    Drag,
    Panel,
    Important,
}

/// 支持的角色台词身份（兼容旧版 `cat` 及三套正式角色）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompanionCharacter {
    #[default]
    Cat,
    Monkey,
    Dragon,
    Starlight,
}

pub const COMPANION_CHARACTERS: &[CompanionCharacter] = &[
    CompanionCharacter::Cat,
    CompanionCharacter::Monkey,
    CompanionCharacter::Dragon,
    CompanionCharacter::Starlight,
];

impl CompanionCharacter {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Cat => "cat",
            Self::Monkey => "monkey",
            Self::Dragon => "dragon",
            Self::Starlight => "starlight",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionDisplayState {
    pub visible: bool,
    pub busy_reasons: Vec<CompanionBusyReason>,
    pub activity_seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub character: Option<CompanionCharacter>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionLease {
    pub runtime_epoch: String,
    pub connection_id: String,
    pub display_instance_id: String,
    pub lease_id: String,
    pub state_seq: u64,
    pub server_now: i64,
    pub expires_at: i64,
    pub lease_ms: i64,
    pub policy_revision: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompanionMode {
    Automatic,
    Manual,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionUtterance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub character: Option<CompanionCharacter>,
    pub runtime_epoch: String,
    pub display_instance_id: String,
    pub lease_id: String,
    pub utterance_id: String,
    pub protocol_version: u32,
    pub mode: CompanionMode,
    pub template_id: String,
    pub theme: String,
    pub text: String,
    pub action_id: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub reply_expires_at: i64,
    pub display_state_seq: u64,
    pub policy_revision: u64,
    pub settings_version: u64,
    pub history_epoch: u64,
    pub display_duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionReplyTo {
    pub runtime_epoch: String,
    pub display_instance_id: String,
    pub utterance_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionReference {
    pub utterance_id: String,
    pub text: String,
    pub mode: CompanionMode,
    pub created_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompanionAutomaticBlock {
    Disabled,
    Snoozed,
    Dnd,
    StorageUnavailable,
    ClockUntrusted,
    NoDisplay,
    WarmingUp,
    Budget,
    NoContent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionPolicyEvent {
    pub runtime_epoch: String,
    pub policy_revision: u64,
    pub settings_version: u64,
    pub history_epoch: u64,
    pub dnd: bool,
    pub companion: Option<CompanionPreferences>,
    pub healthy: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionStatus {
    pub protocol_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub character_templates: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub starlight_templates: Option<bool>,
    pub runtime_epoch: String,
    pub policy_revision: u64,
    pub settings_version: u64,
    pub history_epoch: u64,
    pub dnd: bool,
    pub companion: Option<CompanionPreferences>,
    pub server_now: i64,
    pub automatic_block: Option<CompanionAutomaticBlock>,
    pub next_eligible_at: Option<i64>,
    pub limits: CompanionLimits,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionAcquireRequest {
    pub protocol_version: u32,
    pub runtime_epoch: String,
    pub connection_id: String,
    pub display_instance_id: String,
    pub state: CompanionDisplayState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionRenewRequest {
    pub protocol_version: u32,
    pub runtime_epoch: String,
    pub lease_id: String,
    pub state_seq: u64,
    pub state: CompanionDisplayState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionReleaseRequest {
    pub protocol_version: u32,
    pub runtime_epoch: String,
    pub lease_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionSayRequest {
    pub protocol_version: u32,
    pub runtime_epoch: String,
    pub lease_id: String,
    pub request_id: String,
    pub request_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionSayResponse {
    pub utterance: CompanionUtterance,
    pub supersedes: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CompanionAckResult {
    Displayed,
    Discarded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompanionAckRequest {
    pub protocol_version: u32,
    pub runtime_epoch: String,
    pub lease_id: String,
    pub utterance_id: String,
    pub result: CompanionAckResult,
}

// ---------------------------------------------------------------------------
// Deterministic Interruption Policy & Quiet Hours
// ---------------------------------------------------------------------------

/// 主动打扰优先级（系统提醒 > 会话待答 > 额度告急 > 自动轻陪伴）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum InterruptionPriority {
    CompanionMurmur = 0,
    UsageAlert = 1,
    WaitingSession = 2,
    SystemReminder = 3,
}

/// 确认在存在更高优先级事件或用户忙碌时，自动轻陪伴必须让位。
pub const fn can_emit_automatic_murmur(
    has_active_reminder: bool,
    has_waiting_session: bool,
    has_usage_alert: bool,
    user_busy: bool,
) -> bool {
    !has_active_reminder && !has_waiting_session && !has_usage_alert && !user_busy
}

/// 夜间静默时段判定：当地时间 23:00–次日 07:00（即 `hour >= 23 || hour < 7`）。
pub const fn is_quiet_hour(local_hour: u8) -> bool {
    local_hour >= 23 || local_hour < 7
}

/// 夜间 23:00–07:00 间隔加倍（用于自发空闲动作及夜间轻陪伴间隔）。
pub const fn quiet_hours_adjusted_interval_ms(base_interval_ms: i64, local_hour: u8) -> i64 {
    if is_quiet_hour(local_hour) {
        base_interval_ms.saturating_mul(2)
    } else {
        base_interval_ms
    }
}

/// 计算“暂停 2 小时”对应的截止 UTC 毫秒时间戳。
pub const fn snooze_two_hours_until(now_ms: i64) -> i64 {
    now_ms.saturating_add(COMPANION_SNOOZE_DURATION_MS)
}

/// 计算指定时刻与 IANA 时区下的本地日期键 `YYYY-MM-DD`。
pub fn companion_day_key(at_ms: i64, time_zone: &str) -> Option<String> {
    local_parts(at_ms, time_zone).map(|p| p.date)
}

/// 二分查找下一个本地日期边界（不假设一天恒为 24 小时，严格兼容 23/25 小时夏令时日）。
fn next_local_day_boundary(now_ms: i64, time_zone: &str) -> Option<i64> {
    let key = companion_day_key(now_ms, time_zone)?;
    let mut lo = now_ms;
    let mut hi = now_ms.saturating_add(27 * 3_600_000);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if companion_day_key(mid, time_zone).as_deref() == Some(key.as_str()) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(hi)
}

fn valid_ts(ts: i64) -> bool {
    (0..=MAX_TRUSTED_TIMESTAMP_MS).contains(&ts)
}

/// 轻陪伴自动展示策略输入。
#[derive(Debug, Clone)]
pub struct CompanionPolicyInput<'a> {
    pub frequency: RoutineFrequency,
    pub now_ms: i64,
    pub time_zone: &'a str,
    pub preferences: &'a CompanionPreferences,
    pub budget: Option<&'a CompanionBudget>,
    pub dnd: bool,
    pub storage_healthy: bool,
    pub clock_trusted: bool,
    pub display_available: bool,
    pub content_available: bool,
}

/// 轻陪伴自动展示裁决结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompanionDecision {
    pub allowed: bool,
    pub reason: Option<CompanionAutomaticBlock>,
    pub next_eligible_at: Option<i64>,
}

impl CompanionDecision {
    const fn allow() -> Self {
        Self {
            allowed: true,
            reason: None,
            next_eligible_at: None,
        }
    }

    const fn block(reason: CompanionAutomaticBlock, next_eligible_at: Option<i64>) -> Self {
        Self {
            allowed: false,
            reason: Some(reason),
            next_eligible_at,
        }
    }
}

/// 确定性轻陪伴自动展示裁决（完全遵循 v2 保守阻断顺序 + 夜间 23:00–07:00 间隔加倍）。
pub fn evaluate_companion(input: &CompanionPolicyInput<'_>) -> CompanionDecision {
    let now = input.now_ms;
    let p = input.preferences;

    let Some(b) = input.budget else {
        return CompanionDecision::block(CompanionAutomaticBlock::StorageUnavailable, None);
    };
    if !input.storage_healthy
        || b.format_version != 1
        || !valid_ts(now)
        || !valid_ts(b.initialized_at)
        || !valid_ts(b.last_trusted_wall_at)
        || b.first_eligible_at.is_some_and(|ts| !valid_ts(ts))
        || b.last_automatic_attempt_at.is_some_and(|ts| !valid_ts(ts))
        || b.attempts.len() > 16
        || b.used_templates.len() > 256
        || b.attempts.iter().any(|a| !valid_ts(a.at))
        || p.murmur_snoozed_until.is_some_and(|ts| !valid_ts(ts))
    {
        return CompanionDecision::block(CompanionAutomaticBlock::StorageUnavailable, None);
    }

    if !input.clock_trusted || now < b.last_trusted_wall_at {
        return CompanionDecision::block(CompanionAutomaticBlock::ClockUntrusted, None);
    }
    if !p.murmur_enabled {
        return CompanionDecision::block(CompanionAutomaticBlock::Disabled, None);
    }
    if let Some(snoozed_until) = p.murmur_snoozed_until {
        if now < snoozed_until {
            return CompanionDecision::block(CompanionAutomaticBlock::Snoozed, Some(snoozed_until));
        }
    }
    if input.dnd {
        return CompanionDecision::block(CompanionAutomaticBlock::Dnd, None);
    }
    if !input.display_available {
        return CompanionDecision::block(CompanionAutomaticBlock::NoDisplay, None);
    }

    let Some(first_eligible) = b.first_eligible_at else {
        return CompanionDecision::block(CompanionAutomaticBlock::WarmingUp, None);
    };
    let warm = first_eligible.saturating_add(COMPANION_LIMITS.min_interval_ms);
    if now < warm {
        return CompanionDecision::block(CompanionAutomaticBlock::WarmingUp, Some(warm));
    }

    let Some(now_local) = local_parts(now, input.time_zone) else {
        return CompanionDecision::block(CompanionAutomaticBlock::StorageUnavailable, None);
    };

    let base_interval = input
        .frequency
        .interval_ms()
        .max(COMPANION_LIMITS.min_interval_ms);
    let effective_interval = quiet_hours_adjusted_interval_ms(base_interval, now_local.hour);

    let mut next_at = match b.last_automatic_attempt_at {
        None => now,
        Some(last) => last.saturating_add(effective_interval),
    };

    // 滚动 24 小时最多 4 次
    let mut rolling: Vec<i64> = b
        .attempts
        .iter()
        .map(|a| a.at)
        .filter(|&at| at > now - 86_400_000)
        .collect();
    rolling.sort_unstable();
    if rolling.len() >= COMPANION_LIMITS.max_per_rolling_24h {
        let cutoff = rolling[rolling.len() - COMPANION_LIMITS.max_per_rolling_24h];
        next_at = next_at.max(cutoff.saturating_add(86_400_000));
    }

    // 当地自然日最多 4 次（按真实时区夏令时日界计算）
    let mut today_count = 0usize;
    for attempt in &b.attempts {
        let Some(day) = companion_day_key(attempt.at, input.time_zone) else {
            return CompanionDecision::block(CompanionAutomaticBlock::StorageUnavailable, None);
        };
        if day == now_local.date {
            today_count += 1;
        }
    }
    if today_count >= COMPANION_LIMITS.max_per_local_day {
        let Some(boundary) = next_local_day_boundary(now, input.time_zone) else {
            return CompanionDecision::block(CompanionAutomaticBlock::StorageUnavailable, None);
        };
        next_at = next_at.max(boundary);
    }

    if next_at > now {
        return CompanionDecision::block(CompanionAutomaticBlock::Budget, Some(next_at));
    }
    if !input.content_available {
        return CompanionDecision::block(CompanionAutomaticBlock::NoContent, None);
    }

    CompanionDecision::allow()
}

// ---------------------------------------------------------------------------
// Original Chinese Companion Templates (24 per character × 4 = 96 total)
// ---------------------------------------------------------------------------

/// 单条轻陪伴原创模板。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompanionTemplate {
    pub id: &'static str,
    pub theme: &'static str,
    pub text: &'static str,
    pub action_id: Option<&'static str>,
    pub hours: &'static [u8],
}

const HOURS_ALL: &[u8] = &[];
const HOURS_MORNING: &[u8] = &[5, 6, 7, 8, 9, 10];
const HOURS_NOON: &[u8] = &[11, 12, 13];
const HOURS_AFTERNOON: &[u8] = &[14, 15, 16, 17, 18];
const HOURS_NIGHT: &[u8] = &[19, 20, 21, 22, 23, 0, 1, 2, 3, 4];

/// 原橘子猫模板目录（24 条，逐字与 `packages/core/src/companion-templates.ts` 保持一致）。
pub const CAT_TEMPLATES: &[CompanionTemplate] = &[
    CompanionTemplate { id: "company_1", theme: "company", text: "小招在这里，陪你把今天慢慢展开。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "company_2", theme: "company", text: "不用急着回应，我在旁边安静待着。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "company_3", theme: "company", text: "给今天留一点空白，也留一只小招。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "company_4", theme: "company", text: "我把尾巴收好了，这一小块桌面就交给我。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "stretch_1", theme: "stretch", text: "我先伸个懒腰，陪你慢慢来。", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "stretch_2", theme: "stretch", text: "爪子往前伸一伸，小招的伸展时间到了。", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "stretch_3", theme: "stretch", text: "把肩膀放松一点也不错，我先示范一个懒腰。", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "stretch_4", theme: "stretch", text: "小招抖抖耳朵，换个舒服的姿势。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "cheer_1", theme: "cheer", text: "先走一小步也很好，小招给你招招手。", action_id: Some("wave"), hours: HOURS_ALL },
    CompanionTemplate { id: "cheer_2", theme: "cheer", text: "今天的好运先放这里，随时可以来拿。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "cheer_3", theme: "cheer", text: "给正在尝试的你，送一朵小小的纸花。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "cheer_4", theme: "cheer", text: "小招举爪：愿下一步比想象中顺利。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "quiet_1", theme: "quiet", text: "我把爪子垫在下巴底下，安静一会儿。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "quiet_2", theme: "quiet", text: "安静也是一种很舒服的相处方式。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "quiet_3", theme: "quiet", text: "这一刻不说大道理，小招只负责待在这里。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "quiet_4", theme: "quiet", text: "让思绪慢一点，我陪你守着这片小角落。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "play_1", theme: "play", text: "如果桌面有阳光，小招想在那里打个滚。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "play_2", theme: "play", text: "小招认真考虑了一下：今天也要做一只好猫。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "play_3", theme: "play", text: "给想象中的小鱼干排个队，第一条留给好运。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "play_4", theme: "play", text: "我练习了一次招财手势，感觉还挺像那么回事。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "greeting_1", theme: "greeting", text: "早呀，伸个懒腰，今天也请多关照。", action_id: Some("stretch"), hours: HOURS_MORNING },
    CompanionTemplate { id: "greeting_2", theme: "greeting", text: "午间好，愿这一小段时光轻松些。", action_id: None, hours: HOURS_NOON },
    CompanionTemplate { id: "greeting_3", theme: "greeting", text: "下午好，趁爪子还没睡着，跟你招招手。", action_id: Some("wave"), hours: HOURS_AFTERNOON },
    CompanionTemplate { id: "greeting_4", theme: "greeting", text: "夜里很静，正好听我呼噜噜。", action_id: None, hours: HOURS_NIGHT },
];

/// 星夜小招模板目录（24 条）。
pub const STARLIGHT_TEMPLATES: &[CompanionTemplate] = &[
    CompanionTemplate { id: "starlight_company_1", theme: "company", text: "我在这儿值星，铃铛先用爪子捂好。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_company_2", theme: "company", text: "桌角有一小块光，刚好够我坐下。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_company_3", theme: "company", text: "小招把星图摊平了。你慢慢想，我慢慢看。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_company_4", theme: "company", text: "我往旁边挪了半步，给你的灵感留个座。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_stretch_1", theme: "stretch", text: "抬头望一眼远处吧，我也转转耳朵。", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_stretch_2", theme: "stretch", text: "伸个懒腰，差点够到北斗星的勺柄。", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_stretch_3", theme: "stretch", text: "松松肩，给脖子也放个小假。", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_stretch_4", theme: "stretch", text: "我把尾巴伸直，量了量窗外那束光。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_cheer_1", theme: "cheer", text: "给今天的小进展画一颗星，大小正合适。", action_id: Some("wave"), hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_cheer_2", theme: "cheer", text: "刚捡到一颗流星，许愿的机会留给你。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_cheer_3", theme: "cheer", text: "手伸出来，接一颗亮晶晶的糖。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_cheer_4", theme: "cheer", text: "先走一小步也好。星座也是一点点连起来的。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_quiet_1", theme: "quiet", text: "铃铛收好啦。我在这儿听风。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_quiet_2", theme: "quiet", text: "让眼睛歇一小会儿，星星不会跑远。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_quiet_3", theme: "quiet", text: "我把星图翻到空白页，留给你发发呆。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_quiet_4", theme: "quiet", text: "轻轻合上手账，留一角月光当书签。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_play_1", theme: "play", text: "刚才那颗星眨了眼，我也眨回去了。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_play_2", theme: "play", text: "你说，把星星串成项链，会不会有点烫？", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_play_3", theme: "play", text: "影子学我摇尾巴，居然一次都没慢过。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_play_4", theme: "play", text: "我给自己的脚印取了个名字，叫小爪座。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "starlight_greeting_1", theme: "greeting", text: "早呀，晨星把值班的小铃铛交给我了。", action_id: Some("stretch"), hours: HOURS_MORNING },
    CompanionTemplate { id: "starlight_greeting_2", theme: "greeting", text: "中午好，我把最暖和的窗台分你一半。", action_id: None, hours: HOURS_NOON },
    CompanionTemplate { id: "starlight_greeting_3", theme: "greeting", text: "下午好，小招带着一杯星星冰茶来啦。", action_id: Some("wave"), hours: HOURS_AFTERNOON },
    CompanionTemplate { id: "starlight_greeting_4", theme: "greeting", text: "夜色正好。今天的最后一颗星，留给好梦。", action_id: None, hours: HOURS_NIGHT },
];

/// 桃桃猴模板目录（24 条）。
pub const MONKEY_TEMPLATES: &[CompanionTemplate] = &[
    CompanionTemplate { id: "monkey_company_1", theme: "company", text: "桃桃来啦！我坐在这根树枝上，刚好能看见你。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_company_2", theme: "company", text: "不用腾手招呼我，我正忙着剥一颗小栗子。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_company_3", theme: "company", text: "桌角这块空地，够我翻半个跟头。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_company_4", theme: "company", text: "尾巴绕好啦，保证不扫到你的键盘。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_stretch_1", theme: "stretch", text: "左手够一够，右手够一够，差一点就摘到桃子了！", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_stretch_2", theme: "stretch", text: "看我把胳膊伸得长长的，像不像一座吊桥？", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_stretch_3", theme: "stretch", text: "肩膀抖两下，树叶簌簌落下来。", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_stretch_4", theme: "stretch", text: "刚挠完耳朵，又想伸个大懒腰。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_cheer_1", theme: "cheer", text: "来，隔空击个掌！啪！", action_id: Some("wave"), hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_cheer_2", theme: "cheer", text: "送你一颗脆桃，咬一口会咔嚓响。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_cheer_3", theme: "cheer", text: "我在树梢给你留了个看日落的好位置。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_cheer_4", theme: "cheer", text: "这一跳没够着也没事，旁边还有根矮树枝。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_quiet_1", theme: "quiet", text: "嘘，桃桃把鼓掌换成了一个小小的点头。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_quiet_2", theme: "quiet", text: "我数一会儿桃核，数到哪儿算哪儿。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_quiet_3", theme: "quiet", text: "今天学树懒，先从坐着不动开始。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_quiet_4", theme: "quiet", text: "树叶底下凉快，我在这儿歇会儿。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_play_1", theme: "play", text: "要是能从窗口荡到窗口，我肯定第一个报名！", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_play_2", theme: "play", text: "桃桃今天的绝活是用尾巴画问号。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_play_3", theme: "play", text: "猜猜哪只手里有桃子？嘿嘿，两只都有。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_play_4", theme: "play", text: "我试着单手鼓掌，结果挠到了自己的脑袋。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "monkey_greeting_1", theme: "greeting", text: "早呀！桃桃从树梢一路蹦下来啦。", action_id: Some("stretch"), hours: HOURS_MORNING },
    CompanionTemplate { id: "monkey_greeting_2", theme: "greeting", text: "中午好，分你半颗刚洗好的桃子。", action_id: None, hours: HOURS_NOON },
    CompanionTemplate { id: "monkey_greeting_3", theme: "greeting", text: "下午好！我在这边挥手，你看见了吗？", action_id: Some("wave"), hours: HOURS_AFTERNOON },
    CompanionTemplate { id: "monkey_greeting_4", theme: "greeting", text: "晚啦，桃桃轻手轻脚地爬回小吊床。", action_id: None, hours: HOURS_NIGHT },
];

/// 青团龙模板目录（24 条）。
pub const DRAGON_TEMPLATES: &[CompanionTemplate] = &[
    CompanionTemplate { id: "dragon_company_1", theme: "company", text: "青团探出角尖，想看看今天的新鲜事。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_company_2", theme: "company", text: "我在旁边守着，听见风声就动一动耳朵。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_company_3", theme: "company", text: "留一点点地方给我，刚好可以盘成一圈。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_company_4", theme: "company", text: "尾巴尖收进来啦，腾出来的地方给你。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_stretch_1", theme: "stretch", text: "从角尖一直伸到尾巴尖，原来我有这么长！", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_stretch_2", theme: "stretch", text: "小爪往前探一探，能摸到一片云吗？", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_stretch_3", theme: "stretch", text: "我把背上的小鳞片一片片舒展开。", action_id: Some("stretch"), hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_stretch_4", theme: "stretch", text: "扭扭脖子，让两只角都晒晒太阳。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_cheer_1", theme: "cheer", text: "青团朝你挥挥爪，顺手送来一阵小顺风。", action_id: Some("wave"), hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_cheer_2", theme: "cheer", text: "我攒了一小团云，捏成了好运的形状。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_cheer_3", theme: "cheer", text: "这片亮晶晶的鳞片，送给愿意试一试的你。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_cheer_4", theme: "cheer", text: "山顶有点远，先飞到那棵树旁边也很好。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_quiet_1", theme: "quiet", text: "我把小角藏进云里，安安静静陪一会儿。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_quiet_2", theme: "quiet", text: "青团在听一颗露珠慢慢滑过叶子。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_quiet_3", theme: "quiet", text: "风停了，小龙也盘好尾巴歇一歇。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_quiet_4", theme: "quiet", text: "我守着这片小角落，只留一只耳朵听风。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_play_1", theme: "play", text: "如果云有味道，会不会像刚蒸好的青团？", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_play_2", theme: "play", text: "小龙的两只角，能不能收到星星的悄悄话？", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_play_3", theme: "play", text: "我吹了一个泡泡，里面装着一座小山。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_play_4", theme: "play", text: "刚学会把尾巴卷成一朵云，还差一点蓬松。", action_id: None, hours: HOURS_ALL },
    CompanionTemplate { id: "dragon_greeting_1", theme: "greeting", text: "早呀，青团从晨雾里钻出来啦。", action_id: Some("stretch"), hours: HOURS_MORNING },
    CompanionTemplate { id: "dragon_greeting_2", theme: "greeting", text: "午安，我找了片大叶子，刚好够遮两个人。", action_id: None, hours: HOURS_NOON },
    CompanionTemplate { id: "dragon_greeting_3", theme: "greeting", text: "下午好，远处挥动的那截小尾巴是我。", action_id: Some("wave"), hours: HOURS_AFTERNOON },
    CompanionTemplate { id: "dragon_greeting_4", theme: "greeting", text: "夜深了，我把角尖的星光调暗一点。", action_id: None, hours: HOURS_NIGHT },
];

/// 按角色返回对应的 24 条原创模板。
pub const fn companion_templates_for(character: CompanionCharacter) -> &'static [CompanionTemplate] {
    match character {
        CompanionCharacter::Cat => CAT_TEMPLATES,
        CompanionCharacter::Starlight => STARLIGHT_TEMPLATES,
        CompanionCharacter::Monkey => MONKEY_TEMPLATES,
        CompanionCharacter::Dragon => DRAGON_TEMPLATES,
    }
}

/// 模板选择参数。
#[derive(Debug)]
pub struct TemplateSelectionInput<'a> {
    pub mode: CompanionMode,
    pub hour: u8,
    pub day_key: Option<&'a str>,
    pub excluded_ids: &'a HashSet<String>,
    pub last_theme: Option<&'a str>,
    pub last_template_id: Option<&'a str>,
}

/// 按本地日期、时段、去重集合与主题轮换挑选下一条台词（与 TS 实现算法完全一致）。
pub fn select_companion_template<'a>(
    input: &TemplateSelectionInput<'_>,
    templates: &'a [CompanionTemplate],
) -> Option<&'a CompanionTemplate> {
    let pool: Vec<&CompanionTemplate> = templates
        .iter()
        .filter(|t| t.hours.is_empty() || t.hours.contains(&input.hour))
        .collect();
    let manual = input.mode == CompanionMode::Manual;
    let eligible: Vec<&CompanionTemplate> = pool
        .iter()
        .copied()
        .filter(|t| {
            Some(t.id) != input.last_template_id && (manual || Some(t.theme) != input.last_theme)
        })
        .collect();
    let fresh: Vec<&CompanionTemplate> = eligible
        .iter()
        .copied()
        .filter(|t| !input.excluded_ids.contains(t.id))
        .collect();
    let candidates = if manual && fresh.is_empty() {
        &eligible
    } else {
        &fresh
    };
    if candidates.is_empty() {
        return None;
    }

    let previous_theme = if manual {
        input
            .last_template_id
            .and_then(|id| templates.iter().find(|t| t.id == id))
            .map(|t| t.theme)
    } else {
        input.last_theme
    };

    let mut themes: Vec<&'static str> = Vec::new();
    for t in &pool {
        if !themes.contains(&t.theme) {
            themes.push(t.theme);
        }
    }
    if themes.is_empty() {
        return None;
    }

    let previous_idx = previous_theme.and_then(|pt| themes.iter().position(|&t| t == pt));
    let day_num: usize = input
        .day_key
        .and_then(|dk| NaiveDate::parse_from_str(dk, "%Y-%m-%d").ok())
        .map(|d| {
            let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
            (d - epoch).num_days().unsigned_abs() as usize
        })
        .unwrap_or(0);

    let offset = match previous_idx {
        Some(idx) => idx + 1,
        None => day_num + usize::from(input.hour / 4),
    };

    for i in 0..themes.len() {
        let theme = themes[(offset + i) % themes.len()];
        let lines: Vec<&CompanionTemplate> = candidates
            .iter()
            .copied()
            .filter(|t| t.theme == theme)
            .collect();
        if !lines.is_empty() {
            return Some(lines[day_num % lines.len()]);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR_MS: i64 = 3_600_000;
    // 2026-11-14T12:00:00Z -> Asia/Shanghai 20:00 (非夜间静默时段)
    const NOW_DAYTIME_SH: i64 = 1_794_657_600_000;

    fn sample_budget(now: i64) -> CompanionBudget {
        CompanionBudget {
            format_version: 1,
            initialized_at: now - 3 * HOUR_MS,
            first_eligible_at: Some(now - 2 * HOUR_MS),
            last_trusted_wall_at: now,
            last_automatic_attempt_at: None,
            attempts: Vec::new(),
            used_templates: Vec::new(),
            last_automatic_theme: None,
        }
    }

    #[test]
    fn all_four_characters_have_24_unique_templates_matching_v2() {
        let mut all_ids = HashSet::new();
        let mut all_texts = HashSet::new();
        for &ch in COMPANION_CHARACTERS {
            let lines = companion_templates_for(ch);
            assert_eq!(lines.len(), 24);
            for (idx, line) in lines.iter().enumerate() {
                assert_eq!(line.theme, CAT_TEMPLATES[idx].theme);
                assert_eq!(line.hours, CAT_TEMPLATES[idx].hours);
                assert_eq!(line.action_id, CAT_TEMPLATES[idx].action_id);
                assert!(!line.text.trim().is_empty());
                assert!(line.text.chars().count() <= 80);
                if ch != CompanionCharacter::Cat {
                    assert!(
                        !line.text.contains('猫')
                            && !line.text.contains('喵')
                            && !line.text.contains("鱼干")
                            && !line.text.contains("呼噜噜"),
                        "unexpected cat wording in {ch:?}: {}",
                        line.text
                    );
                }
                assert!(all_ids.insert(line.id));
                assert!(all_texts.insert(line.text));
            }
        }
        assert_eq!(all_ids.len(), 96);
        assert_eq!(all_texts.len(), 96);
    }

    #[test]
    fn enforces_warmup_dnd_snooze_and_failure_ordering() {
        let prefs = CompanionPreferences::default();
        let mut budget = sample_budget(NOW_DAYTIME_SH);
        budget.first_eligible_at = Some(NOW_DAYTIME_SH - 2 * HOUR_MS + 1);
        let res = evaluate_companion(&CompanionPolicyInput {
            frequency: RoutineFrequency::Often,
            now_ms: NOW_DAYTIME_SH,
            time_zone: "Asia/Shanghai",
            preferences: &prefs,
            budget: Some(&budget),
            dnd: false,
            storage_healthy: true,
            clock_trusted: true,
            display_available: true,
            content_available: true,
        });
        assert!(!res.allowed);
        assert_eq!(res.reason, Some(CompanionAutomaticBlock::WarmingUp));
        assert_eq!(res.next_eligible_at, Some(NOW_DAYTIME_SH + 1));

        // 满 2 小时放行
        let res_ok = evaluate_companion(&CompanionPolicyInput {
            frequency: RoutineFrequency::Often,
            now_ms: NOW_DAYTIME_SH + 1,
            time_zone: "Asia/Shanghai",
            preferences: &prefs,
            budget: Some(&budget),
            dnd: false,
            storage_healthy: true,
            clock_trusted: true,
            display_available: true,
            content_available: true,
        });
        assert!(res_ok.allowed);

        // 暂停 2 小时与勿扰优先级
        let snoozed_prefs = CompanionPreferences {
            murmur_enabled: true,
            murmur_snoozed_until: Some(snooze_two_hours_until(NOW_DAYTIME_SH)),
        };
        let res_snooze = evaluate_companion(&CompanionPolicyInput {
            frequency: RoutineFrequency::Often,
            now_ms: NOW_DAYTIME_SH,
            time_zone: "Asia/Shanghai",
            preferences: &snoozed_prefs,
            budget: Some(&budget),
            dnd: true,
            storage_healthy: true,
            clock_trusted: true,
            display_available: true,
            content_available: true,
        });
        assert_eq!(res_snooze.reason, Some(CompanionAutomaticBlock::Snoozed));
        assert_eq!(
            res_snooze.next_eligible_at,
            Some(NOW_DAYTIME_SH + 2 * HOUR_MS)
        );
    }

    #[test]
    fn doubles_interval_during_quiet_hours_23_to_07() {
        // 2026-11-14T15:30:00Z -> Asia/Shanghai 23:30 (夜间静默时段)
        let night_now = 1_794_670_200_000;
        let prefs = CompanionPreferences::default();
        let mut budget = sample_budget(night_now);
        budget.first_eligible_at = Some(night_now - 10 * HOUR_MS);
        budget.last_automatic_attempt_at = Some(night_now - 3 * HOUR_MS);

        // 平时 2h 已过，但 23:30 夜间间隔翻倍为 4h，因此还差 1h
        let res = evaluate_companion(&CompanionPolicyInput {
            frequency: RoutineFrequency::Often,
            now_ms: night_now,
            time_zone: "Asia/Shanghai",
            preferences: &prefs,
            budget: Some(&budget),
            dnd: false,
            storage_healthy: true,
            clock_trusted: true,
            display_available: true,
            content_available: true,
        });
        assert!(!res.allowed);
        assert_eq!(res.reason, Some(CompanionAutomaticBlock::Budget));
        assert_eq!(res.next_eligible_at, Some(night_now + HOUR_MS));

        assert!(is_quiet_hour(23));
        assert!(is_quiet_hour(0));
        assert!(is_quiet_hour(6));
        assert!(!is_quiet_hour(7));
        assert!(!is_quiet_hour(22));
    }

    #[test]
    fn enforces_25_hour_dst_local_day_budget() {
        // 2026-11-02T04:50:00Z in US/Eastern = 2026-11-01 23:50 EST (25h DST day)
        let now = 1_793_595_000_000;
        let prefs = CompanionPreferences::default();
        let mut budget = sample_budget(now);
        budget.initialized_at = now - 48 * HOUR_MS;
        budget.first_eligible_at = Some(now - 48 * HOUR_MS);
        budget.last_trusted_wall_at = now;
        let base_attempt = 1_793_506_200_000; // 2026-11-01T04:10:00Z (00:10 EDT)
        budget.attempts = [0, 2, 4, 6]
            .into_iter()
            .map(|h| CompanionAttempt {
                utterance_id: h.to_string(),
                at: base_attempt + h * HOUR_MS,
                day_key: "2026-11-01".to_string(),
                time_zone: "America/New_York".to_string(),
                template_id: "company_1".to_string(),
                content_hash: "a".repeat(64),
            })
            .collect();
        let res = evaluate_companion(&CompanionPolicyInput {
            frequency: RoutineFrequency::Often,
            now_ms: now,
            time_zone: "US/Eastern",
            preferences: &prefs,
            budget: Some(&budget),
            dnd: false,
            storage_healthy: true,
            clock_trusted: true,
            display_available: true,
            content_available: true,
        });
        assert!(!res.allowed);
        assert_eq!(res.reason, Some(CompanionAutomaticBlock::Budget));
        // 2026-11-02T05:00:00Z = 00:00 EST
        assert_eq!(res.next_eligible_at, Some(1_793_595_600_000));
    }

    #[test]
    fn rotates_all_themes_and_matches_greeting_hours() {
        let mut excluded = HashSet::new();
        let mut seen_themes = Vec::new();
        for _ in 0..6 {
            let last_theme = seen_themes.last().copied();
            let picked = select_companion_template(
                &TemplateSelectionInput {
                    mode: CompanionMode::Automatic,
                    hour: 8,
                    day_key: Some("2026-12-12"),
                    excluded_ids: &excluded,
                    last_theme,
                    last_template_id: None,
                },
                CAT_TEMPLATES,
            )
            .unwrap();
            assert_ne!(Some(picked.theme), last_theme);
            if picked.theme == "greeting" {
                assert_eq!(picked.id, "greeting_1");
            }
            excluded.insert(picked.id.to_string());
            seen_themes.push(picked.theme);
        }
        let unique: HashSet<_> = seen_themes.into_iter().collect();
        assert_eq!(unique.len(), 6);
    }

    #[test]
    fn system_reminder_and_waiting_session_take_priority_over_murmur() {
        assert!(InterruptionPriority::SystemReminder > InterruptionPriority::WaitingSession);
        assert!(InterruptionPriority::WaitingSession > InterruptionPriority::CompanionMurmur);
        assert!(!can_emit_automatic_murmur(true, false, false, false));
        assert!(!can_emit_automatic_murmur(false, true, false, false));
        assert!(can_emit_automatic_murmur(false, false, false, false));
    }
}
