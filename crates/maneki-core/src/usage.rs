//! 多平台订阅额度模型、窗口归一/去重/排序、v3 Last-Known-Good 保鲜状态机与确定性消耗速率计算。
//!
//! 完整对标 `packages/core/src/agent-usage.ts`、`packages/runtime/src/antigravity-usage.ts`、
//! `apps/desktop/src/usage-order.ts`、`apps/desktop/src/usage-model.ts` 与 `docs/architecture.md §8、§10.6`。

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::security::sanitize_plain_text;
use crate::traits::{ProviderKind, UsageProviderSpec};

/// Claude Code 终端状态栏上报专用客户端名。
pub const CLAUDE_CODE_USAGE_CLIENT: &str = "claude-code-usage";

/// OpenRouter 无限额密钥消费项固定标签（只有金额无比例）。
pub const OPENROUTER_SPEND_LABEL: &str = "累计已用（无限额密钥）";

/// 桌面本地偏好存储键。
pub const USAGE_ORDER_STORAGE_KEY: &str = "maneki.usageProviderOrder";

/// 读数默认保鲜有效期（5 分钟，见 architecture §8 与 `usage-model.ts`）。
pub const USAGE_STALE_AFTER_MS: i64 = 5 * 60_000;

/// 全部 7 个内置订阅额度来源（顺序与 `packages/core/src/agent-usage.ts` 保持一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UsageProviderId {
    Codex,
    ClaudeCode,
    Antigravity,
    KimiCode,
    Glm,
    Deepseek,
    Openrouter,
}

pub const LOCAL_USAGE_PROVIDERS: &[UsageProviderId] = &[
    UsageProviderId::Codex,
    UsageProviderId::ClaudeCode,
    UsageProviderId::Antigravity,
];

pub const API_USAGE_PROVIDERS: &[UsageProviderId] = &[
    UsageProviderId::KimiCode,
    UsageProviderId::Glm,
    UsageProviderId::Deepseek,
    UsageProviderId::Openrouter,
];

pub const USAGE_PROVIDERS: &[UsageProviderId] = &[
    UsageProviderId::Codex,
    UsageProviderId::ClaudeCode,
    UsageProviderId::Antigravity,
    UsageProviderId::KimiCode,
    UsageProviderId::Glm,
    UsageProviderId::Deepseek,
    UsageProviderId::Openrouter,
];

impl UsageProviderId {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::Antigravity => "antigravity",
            Self::KimiCode => "kimi-code",
            Self::Glm => "glm",
            Self::Deepseek => "deepseek",
            Self::Openrouter => "openrouter",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "codex" => Some(Self::Codex),
            "claude-code" => Some(Self::ClaudeCode),
            "antigravity" => Some(Self::Antigravity),
            "kimi-code" => Some(Self::KimiCode),
            "glm" => Some(Self::Glm),
            "deepseek" => Some(Self::Deepseek),
            "openrouter" => Some(Self::Openrouter),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Codex => "Codex",
            Self::ClaudeCode => "Claude Code",
            Self::Antigravity => "Antigravity",
            Self::KimiCode => "Kimi Code",
            Self::Glm => "智谱 GLM",
            Self::Deepseek => "DeepSeek",
            Self::Openrouter => "OpenRouter",
        }
    }

    pub const fn is_api_provider(self) -> bool {
        matches!(
            self,
            Self::KimiCode | Self::Glm | Self::Deepseek | Self::Openrouter
        )
    }

    pub const fn kind(self) -> ProviderKind {
        match self {
            Self::Codex | Self::Antigravity => ProviderKind::LocalCli,
            Self::ClaudeCode => ProviderKind::PushCache,
            Self::KimiCode | Self::Glm | Self::Deepseek | Self::Openrouter => ProviderKind::ApiKey,
        }
    }

    /// 返回该内置平台的声明式规格（域名白名单、超时、冷却与字节上限）。
    pub fn spec(self) -> UsageProviderSpec {
        let allowed_hosts: Vec<String> = match self {
            Self::KimiCode => vec!["api.kimi.com".to_string(), "api.kimi.ai".to_string()],
            Self::Glm => vec!["open.bigmodel.cn".to_string(), "api.z.ai".to_string()],
            Self::Deepseek => vec!["api.deepseek.com".to_string()],
            Self::Openrouter => vec!["openrouter.ai".to_string()],
            Self::Codex | Self::ClaudeCode | Self::Antigravity => Vec::new(),
        };
        UsageProviderSpec {
            id: self.as_str().to_string(),
            label: self.label().to_string(),
            kind: self.kind(),
            supports_refresh: self != Self::ClaudeCode,
            supports_region: matches!(self, Self::KimiCode | Self::Glm),
            supports_target_balance: matches!(self, Self::Deepseek),
            allowed_hosts,
            min_refresh_interval_ms: 30_000,
            timeout_ms: match self {
                Self::Antigravity => 12_000,
                Self::Codex => 7_000,
                Self::ClaudeCode => 0,
                Self::KimiCode | Self::Glm | Self::Deepseek | Self::Openrouter => 8_000,
            },
            max_response_bytes: match self {
                Self::Antigravity => 256 * 1024,
                Self::Codex => 128 * 1024,
                Self::ClaudeCode => 1024,
                Self::KimiCode | Self::Glm | Self::Deepseek | Self::Openrouter => 64 * 1024,
            },
        }
    }
}

/// 返回全部 7 个内置额度平台的声明式规格表。
pub fn builtin_usage_provider_specs() -> Vec<UsageProviderSpec> {
    USAGE_PROVIDERS.iter().map(|p| p.spec()).collect()
}

/// API 平台区域偏好。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UsageRegion {
    #[default]
    Auto,
    Cn,
    Global,
}

/// 额度不可用原因枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentUsageReason {
    NotInstalled,
    AuthRequired,
    NotConfigured,
    InvalidKey,
    RateLimited,
    NetworkError,
}

/// 兼容 v2 顶层状态枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentUsageStatus {
    #[default]
    Idle,
    Ready,
    Unavailable,
}

/// 单个订阅额度窗口或余额项。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageWindow {
    pub duration_minutes: Option<u64>,
    pub used_percent: f64,
    pub resets_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// 单次额度采样快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageSnapshot {
    pub observed_at: i64,
    pub windows: Vec<AgentUsageWindow>,
}

/// v2 兼容额度视图响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentUsageView {
    pub status: AgentUsageStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance_target_configured: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<AgentUsageReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_tag: Option<String>,
    pub snapshot: Option<AgentUsageSnapshot>,
}

/// API 平台配置摘要（绝不返回明文密钥）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageProviderConfigSummary {
    pub provider: UsageProviderId,
    pub configured: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<UsageRegion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_balance: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

// ---------------------------------------------------------------------------
// Provider Ordering (maneki.usageProviderOrder)
// ---------------------------------------------------------------------------

/// 规范化 `maneki.usageProviderOrder`：去重、丢弃未知项、末尾补齐新增内置平台。
pub fn normalize_usage_provider_order<S: AsRef<str>>(input: &[S]) -> Vec<UsageProviderId> {
    let mut seen = HashSet::with_capacity(USAGE_PROVIDERS.len());
    let mut result = Vec::with_capacity(USAGE_PROVIDERS.len());
    for item in input {
        if let Some(provider) = UsageProviderId::parse(item.as_ref()) {
            if seen.insert(provider) {
                result.push(provider);
            }
        }
    }
    for &provider in USAGE_PROVIDERS {
        if seen.insert(provider) {
            result.push(provider);
        }
    }
    result
}

/// 上下移动平台顺序（如提供 `visible`，直接与相邻可见项交换）。
pub fn move_usage_provider(
    order: &[UsageProviderId],
    provider: UsageProviderId,
    move_up: bool,
    visible: Option<&[UsageProviderId]>,
) -> Vec<UsageProviderId> {
    let raw_strs: Vec<&str> = order.iter().map(|p| p.as_str()).collect();
    let mut normalized = normalize_usage_provider_order(&raw_strs);
    let pool: Vec<UsageProviderId> = match visible {
        Some(vis) if !vis.is_empty() => normalized
            .iter()
            .copied()
            .filter(|p| vis.contains(p))
            .collect(),
        _ => normalized.clone(),
    };
    let Some(vis_idx) = pool.iter().position(|&p| p == provider) else {
        return normalized;
    };
    let target_vis_idx = if move_up {
        vis_idx.checked_sub(1)
    } else if vis_idx + 1 < pool.len() {
        Some(vis_idx + 1)
    } else {
        None
    };
    let Some(target_vis_idx) = target_vis_idx else {
        return normalized;
    };
    let neighbor = pool[target_vis_idx];
    if let (Some(from_idx), Some(to_idx)) = (
        normalized.iter().position(|&p| p == provider),
        normalized.iter().position(|&p| p == neighbor),
    ) {
        normalized.swap(from_idx, to_idx);
    }
    normalized
}

/// 将 `from` 平台重排置入 `to` 平台所在位置。
pub fn reorder_usage_provider(
    order: &[UsageProviderId],
    from: UsageProviderId,
    to: UsageProviderId,
) -> Vec<UsageProviderId> {
    let raw_strs: Vec<&str> = order.iter().map(|p| p.as_str()).collect();
    let mut normalized = normalize_usage_provider_order(&raw_strs);
    if from == to {
        return normalized;
    }
    if let (Some(from_idx), Some(to_idx)) = (
        normalized.iter().position(|&p| p == from),
        normalized.iter().position(|&p| p == to),
    ) {
        let item = normalized.remove(from_idx);
        normalized.insert(to_idx, item);
    }
    normalized
}

// ---------------------------------------------------------------------------
// Period Text, Normalization & Window Deduplication (antigravity-usage.ts parity)
// ---------------------------------------------------------------------------

/// 将窗口分钟数转换为历史兼容的紧凑中文周期文字。
pub fn antigravity_period_text(minutes: Option<u64>) -> Option<String> {
    let m = minutes?;
    Some(match m {
        300 => "5 小时".to_string(),
        10_080 => "每周".to_string(),
        1_440 => "24 小时".to_string(),
        43_200 => "每月".to_string(),
        _ if m % 1_440 == 0 => format!("{} 天", m / 1_440),
        _ if m % 60 == 0 => format!("{} 小时", m / 60),
        _ => format!("{m} 分钟"),
    })
}

/// 将百分比夹取到 `[0.0, 100.0]` 并保留一位小数。
pub fn clamp_used_percent(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (value.clamp(0.0, 100.0) * 10.0).round() / 10.0
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PeriodMatch {
    minutes: Option<u64>,
    start: usize,
    end: usize,
}

/// 在单个字段内识别独立周期标记（不拼接多字段、不截断小数尾部、不误将 `2_week` 当单周）。
fn find_period_marker(value: &str) -> Option<PeriodMatch> {
    let hint = value.replace('_', " ");
    let lower = hint.to_ascii_lowercase();
    let bytes = lower.as_bytes();

    // 1. 尝试数字 + 单位形式：(\d+(?:[.,]\d+)?) [\s-]* (hours?|hr?|小时|days?|d|天)
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            // 前缀不能紧邻字母、数字、小数点或逗号
            let prev_blocked = i > 0 && {
                let prev = bytes[i - 1];
                prev.is_ascii_alphanumeric() || prev == b'.' || prev == b','
            };
            let num_start = i;
            let mut j = i;
            while j < bytes.len() && bytes[j].is_ascii_digit() {
                j += 1;
            }
            let mut is_decimal = false;
            if j + 1 < bytes.len()
                && (bytes[j] == b'.' || bytes[j] == b',')
                && bytes[j + 1].is_ascii_digit()
            {
                is_decimal = true;
                j += 1;
                while j < bytes.len() && bytes[j].is_ascii_digit() {
                    j += 1;
                }
            }
            let num_str = &lower[num_start..j];
            if !prev_blocked {
                let mut u = j;
                while u < bytes.len() && (bytes[u] == b' ' || bytes[u] == b'-') {
                    u += 1;
                }
                let rest = &lower[u..];
                let unit_match: Option<(bool, usize)> = if rest.starts_with("小时") {
                    Some((false, "小时".len()))
                } else if rest.starts_with('天') {
                    Some((true, '天'.len_utf8()))
                } else if let Some(ulen) = match_ascii_word(rest, &["hours", "hour", "hr", "h"]) {
                    Some((false, ulen))
                } else {
                    match_ascii_word(rest, &["days", "day", "d"]).map(|ulen| (true, ulen))
                };

                if let Some((is_days, ulen)) = unit_match {
                    let minutes = if is_decimal {
                        None
                    } else if let Ok(n) = num_str.parse::<u64>() {
                        if is_days {
                            if matches!(n, 1 | 7 | 30) {
                                Some(n * 1_440)
                            } else {
                                None
                            }
                        } else if n > 0 && n <= 720 {
                            Some(n * 60)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    return Some(PeriodMatch {
                        minutes,
                        start: num_start,
                        end: u + ulen,
                    });
                }
            }
            i = j;
        } else {
            i += 1;
        }
    }

    // 2. 具名周期标记：five-hour / weekly / week / seven-day / daily / day / monthly / month / 每周 / 每日 / 每月
    let named: &[(&[&str], u64, bool)] = &[
        (&["five hour", "five-hour", "fivehour"], 300, false),
        (&["weekly", "seven day", "seven-day", "sevenday", "每周"], 10_080, false),
        (&["week"], 10_080, true),
        (&["daily", "每日"], 1_440, false),
        (&["day"], 1_440, true),
        (&["monthly", "每月"], 43_200, false),
        (&["month"], 43_200, true),
    ];

    for &(patterns, mins, check_number_prefix) in named {
        for &pat in patterns {
            if let Some((start, end)) = find_word_or_cjk(&lower, pat) {
                if check_number_prefix && preceded_by_number(&lower[..start]) {
                    return Some(PeriodMatch {
                        minutes: None,
                        start,
                        end,
                    });
                }
                return Some(PeriodMatch {
                    minutes: Some(mins),
                    start,
                    end,
                });
            }
        }
    }

    None
}

fn match_ascii_word(rest: &str, candidates: &[&str]) -> Option<usize> {
    for &cand in candidates {
        if let Some(after) = rest.strip_prefix(cand) {
            let boundary_ok = after
                .chars()
                .next()
                .map_or(true, |c| !(c.is_ascii_alphanumeric() || c == '_'));
            if boundary_ok {
                return Some(cand.len());
            }
        }
    }
    None
}

fn find_word_or_cjk(haystack: &str, needle: &str) -> Option<(usize, usize)> {
    let is_ascii = needle.is_ascii();
    for (idx, _) in haystack.match_indices(needle) {
        let end = idx + needle.len();
        if !is_ascii {
            return Some((idx, end));
        }
        let left_ok = haystack[..idx]
            .chars()
            .next_back()
            .map_or(true, |c| !(c.is_ascii_alphanumeric() || c == '_'));
        let right_ok = haystack[end..]
            .chars()
            .next()
            .map_or(true, |c| !(c.is_ascii_alphanumeric() || c == '_'));
        if left_ok && right_ok {
            return Some((idx, end));
        }
    }
    None
}

fn preceded_by_number(prefix: &str) -> bool {
    let trimmed = prefix.trim_end_matches([' ', '-']);
    trimmed
        .chars()
        .next_back()
        .is_some_and(|c| c.is_ascii_digit())
}

/// 从候选周期字段推断窗口分钟数（明确分钟数优先，其次逐字段匹配独立周期标记）。
pub fn infer_duration_minutes(
    explicit_minutes: Option<u64>,
    candidate_fields: &[Option<&str>],
) -> Option<u64> {
    if let Some(m) = explicit_minutes {
        if m > 0 {
            return Some(m);
        }
    }
    for field in candidate_fields.iter().flatten() {
        if let Some(matched) = find_period_marker(field) {
            return matched.minutes;
        }
    }
    None
}

/// 待归一与去重的原始模型池/窗口读数输入。
#[derive(Debug, Clone, PartialEq)]
pub struct RawUsageWindowInput {
    pub group_id: Option<String>,
    pub group_name: Option<String>,
    pub bucket_id: Option<String>,
    pub raw_period: Option<String>,
    pub raw_window: Option<String>,
    pub duration_minutes: Option<u64>,
    pub used_percent: f64,
    pub resets_at: Option<i64>,
    pub label: Option<String>,
    pub value_text: Option<String>,
    pub detail: Option<String>,
}

fn format_pool_label(
    group_name: Option<&str>,
    bucket_id: Option<&str>,
    minutes: Option<u64>,
) -> Option<String> {
    let raw = group_name.or(bucket_id)?;
    let lower = raw.to_ascii_lowercase();
    if lower.contains("gemini") {
        return Some("Gemini".to_string());
    }
    if lower.starts_with("3p") || lower.contains("third party") || lower.contains("third-party") || lower.contains("third_party") {
        return Some("第三方模型".to_string());
    }
    if lower.contains("claude") || lower.contains("gpt") {
        let cleaned = sanitize_plain_text(raw, 32);
        return (!cleaned.is_empty()).then_some(cleaned);
    }
    if let Some(mins) = minutes {
        if let Some(marker) = find_period_marker(raw) {
            if marker.minutes == Some(mins)
                && marker.start > 1
                && marker.end == raw.len()
                && matches!(raw.as_bytes()[marker.start - 1], b'-' | b'_')
            {
                if let Some(prefix) = raw.get(..marker.start - 1) {
                    let stripped = sanitize_plain_text(prefix, 32);
                    if !stripped.is_empty() {
                        return Some(stripped);
                    }
                }
            }
        }
    }
    let cleaned = sanitize_plain_text(raw, 32);
    (!cleaned.is_empty()).then_some(cleaned)
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum PeriodDedupeKey {
    Minutes(u64),
    Raw(Option<String>, Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct BucketDedupeKey {
    group_id: Option<String>,
    source_id: Option<String>,
    period: PeriodDedupeKey,
    resets_at: Option<i64>,
    fallback_tenths: Option<u32>,
}

/// 归一并去重一组原始模型池/窗口读数：
/// - 即使时长未知，也按来源给出的 `raw_period` / `raw_window` 区分同一桶下不同窗口；
/// - 相同的池名与周期从第二项起附加 ` (2)`、` (3)` 序号。
pub fn normalize_and_dedupe_windows(inputs: &[RawUsageWindowInput]) -> Vec<AgentUsageWindow> {
    let mut windows = Vec::new();
    let mut seen_buckets: HashSet<BucketDedupeKey> = HashSet::new();
    let mut label_counts: HashMap<(String, Option<String>), usize> = HashMap::new();

    for raw in inputs {
        let used_percent = clamp_used_percent(raw.used_percent);
        let duration_minutes = infer_duration_minutes(
            raw.duration_minutes,
            &[
                raw.raw_period.as_deref(),
                raw.raw_window.as_deref(),
                raw.bucket_id.as_deref(),
                raw.label.as_deref(),
            ],
        );
        let resets_at = raw.resets_at.filter(|&ts| ts > 0);
        let src_id = raw
            .bucket_id
            .as_deref()
            .or(raw.label.as_deref())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());

        let period_key = match duration_minutes {
            Some(m) => PeriodDedupeKey::Minutes(m),
            None => PeriodDedupeKey::Raw(
                raw.raw_period.as_deref().map(|s| s.trim().to_string()),
                raw.raw_window.as_deref().map(|s| s.trim().to_string()),
            ),
        };
        let fallback_tenths = if src_id.is_none() {
            Some((used_percent * 10.0).round() as u32)
        } else {
            None
        };
        let dedupe_key = BucketDedupeKey {
            group_id: raw.group_id.clone(),
            source_id: src_id.clone(),
            period: period_key,
            resets_at,
            fallback_tenths,
        };
        if !seen_buckets.insert(dedupe_key) {
            continue;
        }

        let bucket_clean = raw
            .bucket_id
            .as_deref()
            .or(raw.label.as_deref())
            .map(|s| sanitize_plain_text(s, 48))
            .filter(|s| !s.is_empty());
        let group_clean = raw
            .group_name
            .as_deref()
            .map(|s| sanitize_plain_text(s, 36))
            .filter(|s| !s.is_empty());
        let period_text = antigravity_period_text(duration_minutes);
        let mut pool = format_pool_label(
            group_clean.as_deref(),
            bucket_clean.as_deref(),
            duration_minutes,
        );
        if let Some(ref mut pool_name) = pool {
            let counter = label_counts
                .entry((pool_name.clone(), period_text.clone()))
                .or_insert(0);
            *counter += 1;
            if *counter > 1 {
                pool_name.push_str(&format!(" ({counter})"));
            }
        }
        let label = match (pool, period_text) {
            (Some(p), Some(t)) => Some(format!("{p} · {t}")),
            (Some(p), None) => Some(p),
            (None, _) => bucket_clean,
        };

        windows.push(AgentUsageWindow {
            duration_minutes,
            used_percent,
            resets_at,
            label,
            value_text: raw.value_text.clone(),
            detail: raw.detail.clone(),
        });
    }
    windows
}

// ---------------------------------------------------------------------------
// Lowest-Remaining-First Sorting & Comparability (usage-model.ts parity)
// ---------------------------------------------------------------------------

/// 判断窗口是否具有可比较的剩余百分比语义（不虚构余额或无限额消费比例）。
pub fn has_quota_ratio(
    provider: UsageProviderId,
    balance_target_configured: Option<bool>,
    window: &AgentUsageWindow,
) -> bool {
    if provider == UsageProviderId::Deepseek || balance_target_configured == Some(false) {
        return balance_target_configured == Some(true);
    }
    !(provider == UsageProviderId::Openrouter
        && window.label.as_deref() == Some(OPENROUTER_SPEND_LABEL))
}

/// 判断窗口是否已过重置时刻。
pub fn is_window_expired(window: &AgentUsageWindow, now_ms: i64) -> bool {
    window.resets_at.is_some_and(|reset| reset <= now_ms)
}

/// 按剩余最少优先（`used_percent` 降序）排序可用窗口；全部重置时回退到历史全部窗口。
pub fn sort_windows_lowest_remaining_first(
    provider: UsageProviderId,
    balance_target_configured: Option<bool>,
    windows: &[AgentUsageWindow],
    now_ms: i64,
) -> Vec<AgentUsageWindow> {
    let live: Vec<AgentUsageWindow> = windows
        .iter()
        .filter(|w| !is_window_expired(w, now_ms))
        .cloned()
        .collect();
    let mut available = if live.is_empty() {
        windows.to_vec()
    } else {
        live
    };
    available.sort_by(|a, b| {
        let a_cmp = has_quota_ratio(provider, balance_target_configured, a);
        let b_cmp = has_quota_ratio(provider, balance_target_configured, b);
        b_cmp.cmp(&a_cmp).then_with(|| {
            if a_cmp && b_cmp {
                b.used_percent.total_cmp(&a.used_percent)
            } else {
                std::cmp::Ordering::Equal
            }
        })
    });
    available
}

/// 选取最紧张（剩余百分比最低）的主展示窗口。
pub fn select_tightest_window(
    provider: UsageProviderId,
    balance_target_configured: Option<bool>,
    windows: &[AgentUsageWindow],
    now_ms: i64,
) -> Option<AgentUsageWindow> {
    sort_windows_lowest_remaining_first(provider, balance_target_configured, windows, now_ms)
        .into_iter()
        .next()
}

// ---------------------------------------------------------------------------
// v3 Last-Known-Good ProviderReading & FreshnessState (§10.6)
// ---------------------------------------------------------------------------

/// v3 额度保鲜状态枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FreshnessState {
    Fresh,
    #[default]
    Stale,
    AuthExpired,
    RateLimited,
    Error,
}

/// v3 Last-Known-Good 内存额度状态机：瞬时失败绝不擦除上次有效快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderReading {
    pub provider: UsageProviderId,
    pub status: AgentUsageStatus,
    pub freshness: FreshnessState,
    pub snapshot: Option<AgentUsageSnapshot>,
    pub last_success_at: Option<i64>,
    pub last_attempt_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<AgentUsageReason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub balance_target_configured: Option<bool>,
}

impl ProviderReading {
    pub fn idle(provider: UsageProviderId) -> Self {
        Self {
            provider,
            status: AgentUsageStatus::Idle,
            freshness: FreshnessState::Stale,
            snapshot: None,
            last_success_at: None,
            last_attempt_at: None,
            reason: None,
            plan: None,
            source_tag: None,
            config_updated_at: None,
            balance_target_configured: None,
        }
    }

    /// 记录一次成功读取：更新快照与成功时间，状态置为 `Fresh`。
    pub fn record_success(
        &mut self,
        snapshot: AgentUsageSnapshot,
        now_ms: i64,
        plan: Option<String>,
        source_tag: Option<String>,
    ) {
        self.status = AgentUsageStatus::Ready;
        self.freshness = FreshnessState::Fresh;
        self.snapshot = Some(snapshot);
        self.last_success_at = Some(now_ms);
        self.last_attempt_at = Some(now_ms);
        self.reason = None;
        // 严禁将旧账号或旧读数的 plan / source_tag 拼接到新读数上（见 architecture §8）。
        self.plan = plan;
        self.source_tag = source_tag;
    }

    /// 记录一次采集失败：精准归类保鲜状态，但**完整保留**上次有效 `snapshot` 与 `last_success_at`。
    pub fn record_failure(&mut self, reason: AgentUsageReason, now_ms: i64) {
        self.status = AgentUsageStatus::Unavailable;
        self.freshness = match reason {
            AgentUsageReason::AuthRequired | AgentUsageReason::InvalidKey => {
                FreshnessState::AuthExpired
            }
            AgentUsageReason::RateLimited => FreshnessState::RateLimited,
            AgentUsageReason::NotInstalled
            | AgentUsageReason::NotConfigured
            | AgentUsageReason::NetworkError => FreshnessState::Error,
        };
        self.last_attempt_at = Some(now_ms);
        self.reason = Some(reason);
    }

    /// 计算在当前时刻 `now_ms` 下的有效保鲜状态（超过 5 分钟或所有窗口均已过重置时间时降为 `Stale`）。
    pub fn effective_freshness(&self, now_ms: i64, stale_after_ms: i64) -> FreshnessState {
        if self.freshness != FreshnessState::Fresh {
            return self.freshness;
        }
        let Some(snap) = &self.snapshot else {
            return FreshnessState::Stale;
        };
        if snap.windows.is_empty()
            || snap.observed_at > now_ms
            || now_ms >= snap.observed_at.saturating_add(stale_after_ms)
            || snap.windows.iter().all(|w| is_window_expired(w, now_ms))
        {
            return FreshnessState::Stale;
        }
        FreshnessState::Fresh
    }

    /// 投影为 v2 兼容的 `AgentUsageView`（保持既有 `/v1/usage/:provider` 顶层字段不变）。
    pub fn to_compat_view(&self) -> AgentUsageView {
        AgentUsageView {
            status: self.status,
            config_updated_at: self.config_updated_at.clone(),
            balance_target_configured: self.balance_target_configured,
            reason: self.reason,
            plan: self.plan.clone(),
            source_tag: self.source_tag.clone(),
            snapshot: self.snapshot.clone(),
        }
    }
}

// ---------------------------------------------------------------------------
// v3 Deterministic Pace Calculation (§10.6)
// ---------------------------------------------------------------------------

/// 窗口消耗速率语义状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PaceStatus {
    /// 消耗显著快于时间推进（`elapsed_ratio > 0.15 && used_ratio > elapsed_ratio + 0.20`）。
    Fast,
    /// 正常消耗节奏。
    OnTrack,
}

/// 确定性时间标尺与消耗速率计算结果。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceMetrics {
    /// 当前窗口时间已推进比例 `[0.0, 1.0]`。
    pub elapsed_ratio: f64,
    /// 当前已用比例 `[0.0, 1.0]`。
    pub used_ratio: f64,
    /// `used_ratio - elapsed_ratio`（正值表示快于均匀消耗）。
    pub pace_delta: f64,
    pub status: PaceStatus,
}

/// 确定性计算额度窗口时间推进与消耗速率（见 `docs/architecture.md §10.6`）。
///
/// 严格守则：
/// - 仅当 `has_ratio == true` 且上游同时真实提供正整数 `duration_minutes` 与有效 `resets_at` 且尚未重置时计算；
/// - 缺失周期、缺失重置时刻、已过期窗口或无比例余额来源一律返回 `None`，绝不虚构速率。
pub fn calculate_pace(
    window: &AgentUsageWindow,
    now_ms: i64,
    has_ratio: bool,
) -> Option<PaceMetrics> {
    if !has_ratio {
        return None;
    }
    let duration_minutes = window.duration_minutes?;
    if duration_minutes == 0 {
        return None;
    }
    let resets_at = window.resets_at?;
    if now_ms >= resets_at || !window.used_percent.is_finite() {
        return None;
    }
    let duration_ms = (duration_minutes as i64).checked_mul(60_000)?;
    if duration_ms <= 0 {
        return None;
    }
    let remaining_ms = resets_at - now_ms;
    let elapsed_ratio = ((duration_ms - remaining_ms) as f64 / duration_ms as f64).clamp(0.0, 1.0);
    let used_ratio = (window.used_percent / 100.0).clamp(0.0, 1.0);
    let pace_delta = used_ratio - elapsed_ratio;
    let status = if elapsed_ratio > 0.15 && used_ratio > elapsed_ratio + 0.20 {
        PaceStatus::Fast
    } else {
        PaceStatus::OnTrack
    };

    Some(PaceMetrics {
        elapsed_ratio,
        used_ratio,
        pace_delta,
        status,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_provider_order_and_supports_move_and_reorder() {
        let normalized = normalize_usage_provider_order(&[
            "openrouter",
            "unknown-provider",
            "codex",
            "openrouter",
        ]);
        assert_eq!(
            normalized,
            vec![
                UsageProviderId::Openrouter,
                UsageProviderId::Codex,
                UsageProviderId::ClaudeCode,
                UsageProviderId::Antigravity,
                UsageProviderId::KimiCode,
                UsageProviderId::Glm,
                UsageProviderId::Deepseek,
            ]
        );
        assert_eq!(builtin_usage_provider_specs().len(), 7);

        let moved = move_usage_provider(
            &normalized,
            UsageProviderId::Codex,
            true,
            Some(&[UsageProviderId::Openrouter, UsageProviderId::Codex]),
        );
        assert_eq!(moved[0], UsageProviderId::Codex);
        assert_eq!(moved[1], UsageProviderId::Openrouter);

        let reordered = reorder_usage_provider(
            &normalized,
            UsageProviderId::Deepseek,
            UsageProviderId::Openrouter,
        );
        assert_eq!(reordered[0], UsageProviderId::Deepseek);
    }

    #[test]
    fn preserves_unknown_period_windows_and_numbers_duplicate_pools() {
        let inputs = vec![
            RawUsageWindowInput {
                group_id: Some("g1".into()),
                group_name: Some("Gemini Pro".into()),
                bucket_id: Some("bucket-a".into()),
                raw_period: Some("2_week".into()),
                raw_window: None,
                duration_minutes: None,
                used_percent: 40.0,
                resets_at: Some(2_000_000),
                label: None,
                value_text: None,
                detail: None,
            },
            RawUsageWindowInput {
                group_id: Some("g1".into()),
                group_name: Some("Gemini Pro".into()),
                bucket_id: Some("bucket-a".into()),
                raw_period: Some("1.5h".into()),
                raw_window: None,
                duration_minutes: None,
                used_percent: 85.0,
                resets_at: Some(2_000_000),
                label: None,
                value_text: None,
                detail: None,
            },
            // 完全相同的重复项应被去重
            RawUsageWindowInput {
                group_id: Some("g1".into()),
                group_name: Some("Gemini Pro".into()),
                bucket_id: Some("bucket-a".into()),
                raw_period: Some("1.5h".into()),
                raw_window: None,
                duration_minutes: None,
                used_percent: 85.0,
                resets_at: Some(2_000_000),
                label: None,
                value_text: None,
                detail: None,
            },
        ];

        let windows = normalize_and_dedupe_windows(&inputs);
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].duration_minutes, None);
        assert_eq!(windows[1].duration_minutes, None);
        assert_eq!(windows[0].label.as_deref(), Some("Gemini"));
        assert_eq!(windows[1].label.as_deref(), Some("Gemini (2)"));

        // 合法周期识别
        assert_eq!(infer_duration_minutes(None, &[Some("5 小时")]), Some(300));
        assert_eq!(infer_duration_minutes(None, &[Some("quota-weekly")]), Some(10_080));
        assert_eq!(infer_duration_minutes(None, &[Some("pool_monthly")]), Some(43_200));
        assert_eq!(infer_duration_minutes(None, &[Some("2_week")]), None);
        assert_eq!(infer_duration_minutes(None, &[Some("1.5h")]), None);
    }

    #[test]
    fn sorts_lowest_remaining_first_and_keeps_last_known_good_on_error() {
        let mut reading = ProviderReading::idle(UsageProviderId::Codex);
        let snap = AgentUsageSnapshot {
            observed_at: 100_000,
            windows: vec![
                AgentUsageWindow {
                    duration_minutes: Some(10_080),
                    used_percent: 25.0,
                    resets_at: Some(500_000),
                    label: Some("每周".into()),
                    value_text: None,
                    detail: None,
                },
                AgentUsageWindow {
                    duration_minutes: Some(300),
                    used_percent: 88.0,
                    resets_at: Some(300_000),
                    label: Some("5 小时".into()),
                    value_text: None,
                    detail: None,
                },
            ],
        };
        reading.record_success(snap.clone(), 100_000, Some("Plus".into()), None);
        assert_eq!(
            reading.effective_freshness(110_000, USAGE_STALE_AFTER_MS),
            FreshnessState::Fresh
        );
        assert_eq!(
            reading.effective_freshness(100_000 + USAGE_STALE_AFTER_MS, USAGE_STALE_AFTER_MS),
            FreshnessState::Stale
        );

        let tightest =
            select_tightest_window(UsageProviderId::Codex, None, &snap.windows, 110_000).unwrap();
        assert_eq!(tightest.used_percent, 88.0);

        // 限流与认证过期均绝不擦除上次有效快照
        reading.record_failure(AgentUsageReason::RateLimited, 120_000);
        assert_eq!(reading.freshness, FreshnessState::RateLimited);
        assert_eq!(reading.snapshot, Some(snap.clone()));
        assert_eq!(reading.last_success_at, Some(100_000));

        reading.record_failure(AgentUsageReason::AuthRequired, 130_000);
        assert_eq!(reading.freshness, FreshnessState::AuthExpired);
        assert_eq!(reading.snapshot, Some(snap.clone()));
        assert_eq!(reading.plan.as_deref(), Some("Plus"));

        // 新成功读数不含 plan / source_tag 时必须清除旧值，避免跨账号串用
        reading.record_success(snap, 140_000, None, None);
        assert_eq!(reading.freshness, FreshnessState::Fresh);
        assert_eq!(reading.plan, None);
        assert_eq!(reading.source_tag, None);

        // 核验 v2 收紧的 Codex / Claude Code 规格上限
        let codex_spec = UsageProviderId::Codex.spec();
        assert_eq!(codex_spec.timeout_ms, 7_000);
        assert_eq!(codex_spec.max_response_bytes, 128 * 1024);
        assert_eq!(UsageProviderId::ClaudeCode.spec().max_response_bytes, 1024);
    }

    #[test]
    fn calculates_pace_strictly_when_duration_and_resets_at_are_present() {
        let duration_ms = 300 * 60_000_i64; // 5h = 18_000_000 ms
        let start = 1_000_000_000_i64;
        let resets_at = start + duration_ms;

        // 推进 30%，已用 65% -> delta = +0.35 > 0.20 且 elapsed > 0.15 => Fast
        let fast_window = AgentUsageWindow {
            duration_minutes: Some(300),
            used_percent: 65.0,
            resets_at: Some(resets_at),
            label: None,
            value_text: None,
            detail: None,
        };
        let now_30 = start + (duration_ms * 30 / 100);
        let pace = calculate_pace(&fast_window, now_30, true).unwrap();
        assert!((pace.elapsed_ratio - 0.30).abs() < 1e-6);
        assert!((pace.pace_delta - 0.35).abs() < 1e-6);
        assert_eq!(pace.status, PaceStatus::Fast);

        // 仅推进 10%（<= 0.15），即使已用 50% 也不误报 Fast
        let now_10 = start + (duration_ms * 10 / 100);
        let early = calculate_pace(&fast_window, now_10, true).unwrap();
        assert_eq!(early.status, PaceStatus::OnTrack);

        // 缺失 duration_minutes 或 resets_at 或无比例来源一律返回 None
        let no_duration = AgentUsageWindow {
            duration_minutes: None,
            ..fast_window.clone()
        };
        assert!(calculate_pace(&no_duration, now_30, true).is_none());

        let no_reset = AgentUsageWindow {
            resets_at: None,
            ..fast_window.clone()
        };
        assert!(calculate_pace(&no_reset, now_30, true).is_none());
        assert!(calculate_pace(&fast_window, now_30, false).is_none());
        assert!(calculate_pace(&fast_window, resets_at, true).is_none());

        // DeepSeek 未配置目标余额与 OpenRouter 无限额消费项不具备可比比例
        assert!(!has_quota_ratio(
            UsageProviderId::Deepseek,
            Some(false),
            &fast_window
        ));
        assert!(has_quota_ratio(
            UsageProviderId::Deepseek,
            Some(true),
            &fast_window
        ));
        let spend_win = AgentUsageWindow {
            duration_minutes: None,
            used_percent: 100.0,
            resets_at: None,
            label: Some(OPENROUTER_SPEND_LABEL.to_string()),
            value_text: Some("$12.00".to_string()),
            detail: None,
        };
        assert!(!has_quota_ratio(
            UsageProviderId::Openrouter,
            None,
            &spend_win
        ));
    }
}
