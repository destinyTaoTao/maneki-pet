//! v3 核心可扩展 Trait：时钟、隐私脱敏审计、系统通知、额度来源描述符与每日配额策略。
//!
//! 全部 Trait 均为纯 Rust 定义，不包含任何 IO、网络、SQLite 或平台依赖。

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::Mutex;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::security::{redact_for_audit, redact_json_value};

// ---------------------------------------------------------------------------
// Clock Trait & FakeClock
// ---------------------------------------------------------------------------

/// 统一墙钟与单调时钟接口，支撑确定性测试（暖机、夏令时、时钟回拨保护）。
pub trait Clock: Send + Sync {
    /// 当前 UTC Unix 毫秒时间戳。
    fn wall_utc_ms(&self) -> i64;
    /// 单调递增毫秒计数（不随系统校时回退）。
    fn monotonic_ms(&self) -> u64;
}

/// 线程安全的确定性测试时钟。
#[derive(Debug)]
pub struct FakeClock {
    wall_utc_ms: AtomicI64,
    monotonic_ms: AtomicU64,
}

impl FakeClock {
    /// 使用指定初始墙钟（UTC 毫秒）和单调毫秒创建测试时钟。
    pub const fn new(wall_utc_ms: i64, monotonic_ms: u64) -> Self {
        Self {
            wall_utc_ms: AtomicI64::new(wall_utc_ms),
            monotonic_ms: AtomicU64::new(monotonic_ms),
        }
    }

    /// 同时推进墙钟与单调时钟 `delta_ms` 毫秒。
    pub fn advance_ms(&self, delta_ms: u64) {
        self.wall_utc_ms
            .fetch_add(delta_ms as i64, Ordering::SeqCst);
        self.monotonic_ms.fetch_add(delta_ms, Ordering::SeqCst);
    }

    /// 独立设置墙钟时间戳（用于模拟系统时间跳变或回拨）。
    pub fn set_wall_utc_ms(&self, wall_utc_ms: i64) {
        self.wall_utc_ms.store(wall_utc_ms, Ordering::SeqCst);
    }

    /// 独立设置单调时钟毫秒数。
    pub fn set_monotonic_ms(&self, monotonic_ms: u64) {
        self.monotonic_ms.store(monotonic_ms, Ordering::SeqCst);
    }
}

impl Clock for FakeClock {
    fn wall_utc_ms(&self) -> i64 {
        self.wall_utc_ms.load(Ordering::SeqCst)
    }

    fn monotonic_ms(&self) -> u64 {
        self.monotonic_ms.load(Ordering::SeqCst)
    }
}

/// 将 UTC 毫秒时间戳转换为 `YYYY-MM-DD` 记账日键（与 `packages/core/src/day-key.ts` 一致）。
pub fn utc_day_key(utc_ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(utc_ms)
        .map(|dt| dt.format("%Y-%m-%d").to_string())
        .unwrap_or_else(|| "1970-01-01".to_string())
}

// ---------------------------------------------------------------------------
// AuditSink & Privacy-Scrubbed AuditEvent (§10.4)
// ---------------------------------------------------------------------------

/// 审计日志分类过滤枚举（与 `GET /v1/assistant/audit?kind=...` 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AuditCategory {
    Session,
    Drop,
    Auth,
    Reminder,
    System,
}

/// 隐私安全的结构化审计事件类型（与 SQLite v6 `audit_events.kind` 点分命名 100% 对齐）。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum AuditKind {
    #[serde(rename = "client.paired")]
    ClientPaired,
    #[serde(rename = "client.revoked")]
    ClientRevoked,
    #[serde(rename = "dnd.changed")]
    DndChanged,
    #[serde(rename = "runtime.started")]
    RuntimeStarted,
    #[serde(rename = "runtime.stopped")]
    RuntimeStopped,
    #[serde(rename = "runtime.shutdown_requested")]
    RuntimeShutdownRequested,
    #[serde(rename = "session.phase_changed")]
    SessionPhaseChanged,
    #[serde(rename = "hook.dropped")]
    HookDropped,
    #[serde(rename = "reminder.settled")]
    ReminderSettled,
    #[serde(rename = "observations.test_ping")]
    TestPingReceived,
    #[serde(rename = "usage.config_changed")]
    UsageConfigChanged,
    #[serde(untagged)]
    Other(String),
}

/// 单条脱敏审计记录（严禁包含 token、密钥、绝对路径、PID 或正文）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    pub id: String,
    pub occurred_at: i64,
    pub category: AuditCategory,
    pub kind: AuditKind,
    pub subject: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub latency_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<Value>,
}

impl AuditEvent {
    /// 构造经严格隐私红线过滤器清洗的审计事件。
    #[allow(clippy::too_many_arguments)]
    pub fn new_redacted(
        id: impl Into<String>,
        occurred_at: i64,
        category: AuditCategory,
        kind: AuditKind,
        subject: &str,
        host: Option<&str>,
        phase: Option<&str>,
        reason: Option<&str>,
        latency_ms: Option<u64>,
        detail: Option<&Value>,
    ) -> Self {
        Self {
            id: redact_for_audit(&id.into()),
            occurred_at,
            category,
            kind,
            subject: redact_for_audit(subject),
            host: host.map(redact_for_audit),
            phase: phase.map(redact_for_audit),
            reason: reason.map(redact_for_audit),
            latency_ms,
            detail: detail.map(redact_json_value),
        }
    }
}

/// 结构化脱敏审计写入与查询端口。
pub trait AuditSink: Send + Sync {
    /// 记录一条审计事件（实现方应保证敏感字段不落盘）。
    fn record(&self, event: AuditEvent);

    /// 按时间倒序读取最近 `limit` 条记录，可选按分类过滤。
    fn recent(&self, limit: usize, category: Option<AuditCategory>) -> Vec<AuditEvent>;
}

/// 有界内存环形审计缓冲（默认容量 512 条，见 `docs/architecture.md §10.4`）。
#[derive(Debug)]
pub struct MemoryAuditSink {
    capacity: usize,
    entries: Mutex<VecDeque<AuditEvent>>,
}

impl MemoryAuditSink {
    /// 架构规定的默认内存环形缓冲容量。
    pub const DEFAULT_CAPACITY: usize = 512;

    /// 创建指定容量的内存审计缓冲。
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            entries: Mutex::new(VecDeque::with_capacity(cap)),
        }
    }
}

impl Default for MemoryAuditSink {
    fn default() -> Self {
        Self::new(Self::DEFAULT_CAPACITY)
    }
}

impl AuditSink for MemoryAuditSink {
    fn record(&self, event: AuditEvent) {
        let scrubbed = AuditEvent::new_redacted(
            event.id,
            event.occurred_at,
            event.category,
            event.kind,
            &event.subject,
            event.host.as_deref(),
            event.phase.as_deref(),
            event.reason.as_deref(),
            event.latency_ms,
            event.detail.as_ref(),
        );
        if let Ok(mut guard) = self.entries.lock() {
            if guard.len() >= self.capacity {
                guard.pop_front();
            }
            guard.push_back(scrubbed);
        }
    }

    fn recent(&self, limit: usize, category: Option<AuditCategory>) -> Vec<AuditEvent> {
        let Ok(guard) = self.entries.lock() else {
            return Vec::new();
        };
        guard
            .iter()
            .rev()
            .filter(|e| category.map_or(true, |cat| e.category == cat))
            .take(limit)
            .cloned()
            .collect()
    }
}

// ---------------------------------------------------------------------------
// SystemNotifier Trait
// ---------------------------------------------------------------------------

/// 系统通知投递载荷。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationPayload {
    pub id: String,
    pub title: String,
    pub body: String,
}

/// 系统通知投递状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NotificationStatus {
    Accepted,
    Failed,
}

/// 系统通知投递结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationOutcome {
    pub status: NotificationStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
}

impl NotificationOutcome {
    pub fn accepted() -> Self {
        Self {
            status: NotificationStatus::Accepted,
            code: None,
        }
    }

    pub fn failed(code: impl Into<String>) -> Self {
        Self {
            status: NotificationStatus::Failed,
            code: Some(code.into()),
        }
    }
}

/// 系统通知端口（Windows 生产环境由 WinRT Toast 实现，测试注入内存替身）。
pub trait SystemNotifier: Send + Sync {
    fn notify(&self, payload: &NotificationPayload) -> NotificationOutcome;
}

// ---------------------------------------------------------------------------
// UsageProviderSpec & ProviderKind
// ---------------------------------------------------------------------------

/// 订阅额度来源采集模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    /// 本机 CLI 只读查询（Codex、Antigravity）。
    LocalCli,
    /// 由宿主终端状态栏主动推送至本机内存缓存（Claude Code）。
    PushCache,
    /// 用户显式配置官方 API 密钥后按需 HTTPS 查询（Kimi Code、GLM、DeepSeek、OpenRouter）。
    ApiKey,
}

/// 订阅额度来源的静态声明式规格（驱动 Runtime 管理器与桌面设置面板）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageProviderSpec {
    pub id: String,
    pub label: String,
    pub kind: ProviderKind,
    /// 是否支持主动触发 `POST /v1/usage/:provider/refresh`。
    pub supports_refresh: bool,
    /// 是否支持 `region` (`auto | cn | global`) 选择。
    pub supports_region: bool,
    /// 是否支持用户自定义目标余额刻度（如 DeepSeek）。
    pub supports_target_balance: bool,
    /// 允许访问的固定官方 HTTPS 域名白名单（仅 `ApiKey` 类型非空；禁止重定向）。
    pub allowed_hosts: Vec<String>,
    /// 最短刷新冷却间隔（毫秒，默认 30 秒）。
    pub min_refresh_interval_ms: u64,
    /// 单次采集硬超时（毫秒）。
    pub timeout_ms: u64,
    /// 响应正文硬上限（字节）。
    pub max_response_bytes: usize,
}

// ---------------------------------------------------------------------------
// DailyQuotaPolicy (ported from packages/core/src/daily-quota.ts)
// ---------------------------------------------------------------------------

/// 每日配额调用类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum QuotaKind {
    Interactive,
    Proactive,
}

/// 每日总额限额配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyQuotaConfig {
    pub proactive_daily_token_limit: u64,
    /// `None` 表示交互调用总额关闭（出厂默认）。
    pub interactive_daily_token_limit: Option<u64>,
}

impl Default for DailyQuotaConfig {
    fn default() -> Self {
        Self {
            proactive_daily_token_limit: 100_000,
            interactive_daily_token_limit: None,
        }
    }
}

/// 记账存储端口：Core 无 IO，由 Runtime/测试注入实现。
pub trait QuotaLedger {
    fn total_for_day(&self, day_key: &str) -> u64;
    fn record(&mut self, day_key: &str, tokens: u64);
}

/// 内存记账实现（用于测试或轻量场景）。
#[derive(Debug, Default)]
pub struct MemoryQuotaLedger {
    days: HashMap<String, u64>,
}

impl QuotaLedger for MemoryQuotaLedger {
    fn total_for_day(&self, day_key: &str) -> u64 {
        self.days.get(day_key).copied().unwrap_or(0)
    }

    fn record(&mut self, day_key: &str, tokens: u64) {
        *self.days.entry(day_key.to_string()).or_insert(0) += tokens;
    }
}

/// 每日配额准入裁决。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuotaDecision {
    Allowed,
    Denied { reason: String },
}

impl QuotaDecision {
    pub const fn is_allowed(&self) -> bool {
        matches!(self, Self::Allowed)
    }
}

/// 每日总额限额策略：计量失效即停，跨类型共享同一 UTC 日桶。
#[derive(Debug)]
pub struct DailyQuotaPolicy<L: QuotaLedger> {
    config: DailyQuotaConfig,
    ledger: L,
    unhealthy_reason: Option<String>,
}

impl<L: QuotaLedger> DailyQuotaPolicy<L> {
    pub fn new(config: DailyQuotaConfig, ledger: L) -> Self {
        Self {
            config,
            ledger,
            unhealthy_reason: None,
        }
    }

    /// 根据注入时钟返回当前 UTC 记账日键。
    pub fn day_key(&self, clock: &dyn Clock) -> String {
        utc_day_key(clock.wall_utc_ms())
    }

    /// 检查本次估算消耗是否允许放行。
    pub fn admit(&self, clock: &dyn Clock, kind: QuotaKind, estimated_tokens: u64) -> QuotaDecision {
        if let Some(reason) = &self.unhealthy_reason {
            return QuotaDecision::Denied {
                reason: format!("usage metering unhealthy, all provider calls stopped: {reason}"),
            };
        }
        let limit = match kind {
            QuotaKind::Proactive => Some(self.config.proactive_daily_token_limit),
            QuotaKind::Interactive => self.config.interactive_daily_token_limit,
        };
        let Some(limit) = limit else {
            return QuotaDecision::Allowed;
        };
        let day = self.day_key(clock);
        let used = self.ledger.total_for_day(&day);
        if used.saturating_add(estimated_tokens) > limit {
            let kind_str = match kind {
                QuotaKind::Proactive => "proactive",
                QuotaKind::Interactive => "interactive",
            };
            return QuotaDecision::Denied {
                reason: format!(
                    "daily token budget exceeded for {kind_str} call: {used}+{estimated_tokens} > {limit} tokens on {day}"
                ),
            };
        }
        QuotaDecision::Allowed
    }

    /// 调用后记账（所有调用类型共享同一 UTC 日桶）。
    pub fn record(&mut self, clock: &dyn Clock, tokens: u64) {
        if tokens == 0 {
            return;
        }
        let day = self.day_key(clock);
        self.ledger.record(&day, tokens);
    }

    /// 计量失效即停止后续调用。
    pub fn mark_metering_unhealthy(&mut self, reason: impl Into<String>) {
        self.unhealthy_reason = Some(reason.into());
    }

    pub fn metering_unhealthy_reason(&self) -> Option<&str> {
        self.unhealthy_reason.as_deref()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn fake_clock_advances_and_supports_rollback() {
        let clock = FakeClock::new(1_760_000_000_000, 100);
        assert_eq!(clock.wall_utc_ms(), 1_760_000_000_000);
        assert_eq!(clock.monotonic_ms(), 100);

        clock.advance_ms(5_000);
        assert_eq!(clock.wall_utc_ms(), 1_760_000_005_000);
        assert_eq!(clock.monotonic_ms(), 5_100);

        // 模拟墙钟回拨但单调时钟不回退
        clock.set_wall_utc_ms(1_759_999_000_000);
        assert_eq!(clock.wall_utc_ms(), 1_759_999_000_000);
        assert_eq!(clock.monotonic_ms(), 5_100);
    }

    #[test]
    fn memory_audit_sink_enforces_capacity_and_redaction() {
        let sink = MemoryAuditSink::new(2);
        sink.record(AuditEvent::new_redacted(
            "1",
            1000,
            AuditCategory::Auth,
            AuditKind::ClientPaired,
            "Bearer secret_token_value",
            Some("codex"),
            None,
            None,
            Some(5),
            Some(&json!({"token": "leak", "scopeCount": 1})),
        ));
        sink.record(AuditEvent::new_redacted(
            "2",
            2000,
            AuditCategory::Session,
            AuditKind::SessionPhaseChanged,
            "codex",
            Some("codex"),
            Some("waiting_input"),
            None,
            Some(8),
            None,
        ));
        sink.record(AuditEvent::new_redacted(
            "3",
            3000,
            AuditCategory::Drop,
            AuditKind::HookDropped,
            "claude-code",
            Some("claude-code"),
            None,
            Some("input_too_large"),
            None,
            None,
        ));

        let all = sink.recent(10, None);
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, "3");
        assert_eq!(all[1].id, "2");

        let drops = sink.recent(10, Some(AuditCategory::Drop));
        assert_eq!(drops.len(), 1);
        assert_eq!(drops[0].reason.as_deref(), Some("input_too_large"));
    }

    #[test]
    fn audit_kind_serializes_with_sqlite_v6_dotted_names() {
        let cases = [
            (AuditKind::ClientPaired, "\"client.paired\""),
            (AuditKind::ClientRevoked, "\"client.revoked\""),
            (AuditKind::DndChanged, "\"dnd.changed\""),
            (AuditKind::RuntimeStarted, "\"runtime.started\""),
            (AuditKind::RuntimeStopped, "\"runtime.stopped\""),
            (
                AuditKind::RuntimeShutdownRequested,
                "\"runtime.shutdown_requested\"",
            ),
            (AuditKind::SessionPhaseChanged, "\"session.phase_changed\""),
            (AuditKind::HookDropped, "\"hook.dropped\""),
            (AuditKind::ReminderSettled, "\"reminder.settled\""),
            (AuditKind::TestPingReceived, "\"observations.test_ping\""),
            (AuditKind::UsageConfigChanged, "\"usage.config_changed\""),
            (AuditKind::Other("custom.kind".into()), "\"custom.kind\""),
        ];
        for (kind, expected_json) in cases {
            let encoded = serde_json::to_string(&kind).unwrap();
            assert_eq!(encoded, expected_json);
            let decoded: AuditKind = serde_json::from_str(&encoded).unwrap();
            assert_eq!(decoded, kind);
        }
    }

    #[test]
    fn daily_quota_policy_parity_with_v2() {
        let clock = FakeClock::new(1_793_440_800_000, 0); // 2026-10-31T10:00:00Z
        let mut policy = DailyQuotaPolicy::new(
            DailyQuotaConfig {
                proactive_daily_token_limit: 100,
                interactive_daily_token_limit: None,
            },
            MemoryQuotaLedger::default(),
        );
        assert!(policy.admit(&clock, QuotaKind::Proactive, 60).is_allowed());
        policy.record(&clock, 60);
        assert!(!policy.admit(&clock, QuotaKind::Proactive, 50).is_allowed());
        assert!(policy.admit(&clock, QuotaKind::Interactive, 999_999).is_allowed());

        // 翻页次日恢复
        clock.advance_ms(86_400_000);
        assert!(policy.admit(&clock, QuotaKind::Proactive, 50).is_allowed());

        // 计量失效立即阻断全部调用
        policy.mark_metering_unhealthy("meter unreachable");
        assert!(!policy.admit(&clock, QuotaKind::Interactive, 1).is_allowed());
        assert!(!policy.admit(&clock, QuotaKind::Proactive, 1).is_allowed());
    }
}
