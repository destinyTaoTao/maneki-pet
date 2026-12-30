//! 多 Agent 守夜协议模型、严格输入清洗、跨源合并、看板排序/消歧与测试招手限流。
//!
//! 完整对标 `packages/core/src/session-observation.ts`、`apps/desktop/src/session-board.ts`
//! 与 `docs/architecture.md §4、§10.5`。

use std::collections::{HashMap, VecDeque};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::host_registry::HostRegistry;
use crate::security::{contains_control_or_bidi, sanitize_plain_text};

pub const MAX_SESSION_ID_LENGTH: usize = 160;
pub const MAX_PROJECT_NAME_LENGTH: usize = 80;
pub const MAX_PROJECT_PARENT_LENGTH: usize = 64;
pub const MAX_SOURCE_ID_LENGTH: usize = 64;
pub const MAX_PROFILE_ID_LENGTH: usize = 64;
pub const MAX_SUMMARY_LENGTH: usize = 120;
pub const MAX_OBSERVED_AT_FUTURE_SKEW_MS: i64 = 60_000;
pub const MAX_SESSIONS_PER_SOURCE: usize = 64;
pub const MAX_SOURCES: usize = 64;
pub const BOARD_VISIBLE_LIMIT: usize = 20;

/// 事件驱动会话生命周期 TTL（见 architecture §4.1）。
pub const SNAPSHOT_TTL_MS: i64 = 15_000;
pub const EVENT_ACTIVE_TTL_MS: i64 = 30 * 60_000;
pub const EVENT_WAITING_TTL_MS: i64 = 8 * 60 * 60_000;
pub const EVENT_TERMINAL_TTL_MS: i64 = 10 * 60_000;

/// v3 测试招手前缀与每客户端每分钟限流规则（见 architecture §10.5）。
pub const TEST_PING_PREFIX: &str = "maneki-ping-";
pub const TEST_PING_MAX_PER_MINUTE: usize = 6;
pub const TEST_PING_WINDOW_MS: i64 = 60_000;

/// 全部 10 个内置宿主枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ObservationHost {
    Codex,
    ClaudeCode,
    GeminiCli,
    CopilotCli,
    Cursor,
    Opencode,
    Dsh,
    Zcode,
    Orca,
    Custom,
}

pub const HOOK_HOSTS: &[ObservationHost] = &[
    ObservationHost::Codex,
    ObservationHost::ClaudeCode,
    ObservationHost::GeminiCli,
    ObservationHost::CopilotCli,
    ObservationHost::Cursor,
];

pub const WATCHDOG_HOSTS: &[ObservationHost] = &[
    ObservationHost::Codex,
    ObservationHost::ClaudeCode,
    ObservationHost::GeminiCli,
    ObservationHost::CopilotCli,
    ObservationHost::Cursor,
    ObservationHost::Opencode,
];

pub const OBSERVATION_HOSTS: &[ObservationHost] = &[
    ObservationHost::Codex,
    ObservationHost::ClaudeCode,
    ObservationHost::GeminiCli,
    ObservationHost::CopilotCli,
    ObservationHost::Cursor,
    ObservationHost::Opencode,
    ObservationHost::Dsh,
    ObservationHost::Zcode,
    ObservationHost::Orca,
    ObservationHost::Custom,
];

impl ObservationHost {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Codex => "codex",
            Self::ClaudeCode => "claude-code",
            Self::GeminiCli => "gemini-cli",
            Self::CopilotCli => "copilot-cli",
            Self::Cursor => "cursor",
            Self::Opencode => "opencode",
            Self::Dsh => "dsh",
            Self::Zcode => "zcode",
            Self::Orca => "orca",
            Self::Custom => "custom",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "codex" => Some(Self::Codex),
            "claude-code" => Some(Self::ClaudeCode),
            "gemini-cli" => Some(Self::GeminiCli),
            "copilot-cli" => Some(Self::CopilotCli),
            "cursor" => Some(Self::Cursor),
            "opencode" => Some(Self::Opencode),
            "dsh" => Some(Self::Dsh),
            "zcode" => Some(Self::Zcode),
            "orca" => Some(Self::Orca),
            "custom" => Some(Self::Custom),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex",
            Self::GeminiCli => "Gemini CLI",
            Self::CopilotCli => "GitHub Copilot CLI",
            Self::Cursor => "Cursor",
            Self::Opencode => "OpenCode",
            Self::Dsh => "dsh",
            Self::Zcode => "ZCode",
            Self::Orca => "Orca",
            Self::Custom => "外部来源",
        }
    }

    pub const fn is_hook_host(self) -> bool {
        matches!(
            self,
            Self::Codex | Self::ClaudeCode | Self::GeminiCli | Self::CopilotCli | Self::Cursor
        )
    }

    pub const fn is_watchdog_host(self) -> bool {
        self.is_hook_host() || matches!(self, Self::Opencode)
    }
}

/// 全部 6 种会话观察阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationPhase {
    Thinking,
    Working,
    WaitingInput,
    Completed,
    Failed,
    Cancelled,
}

pub const OBSERVATION_PHASES: &[ObservationPhase] = &[
    ObservationPhase::Thinking,
    ObservationPhase::Working,
    ObservationPhase::WaitingInput,
    ObservationPhase::Completed,
    ObservationPhase::Failed,
    ObservationPhase::Cancelled,
];

impl ObservationPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Thinking => "thinking",
            Self::Working => "working",
            Self::WaitingInput => "waiting_input",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Thinking => "思考中",
            Self::Working => "工作中",
            Self::WaitingInput => "等待你回应",
            Self::Completed => "已完成",
            Self::Failed => "失败",
            Self::Cancelled => "已取消",
        }
    }

    pub const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub const fn is_active(self) -> bool {
        matches!(self, Self::Thinking | Self::Working)
    }

    pub const fn event_ttl_ms(self) -> i64 {
        match self {
            Self::WaitingInput => EVENT_WAITING_TTL_MS,
            Self::Completed | Self::Failed | Self::Cancelled => EVENT_TERMINAL_TTL_MS,
            Self::Thinking | Self::Working => EVENT_ACTIVE_TTL_MS,
        }
    }
}

/// 全部 7 种本机内存态切窗应用枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FocusHintApp {
    WindowsTerminal,
    Vscode,
    Cursor,
    Windsurf,
    Codex,
    Dsh,
    Terminal,
}

pub const FOCUS_HINT_APPS: &[FocusHintApp] = &[
    FocusHintApp::WindowsTerminal,
    FocusHintApp::Vscode,
    FocusHintApp::Cursor,
    FocusHintApp::Windsurf,
    FocusHintApp::Codex,
    FocusHintApp::Dsh,
    FocusHintApp::Terminal,
];

impl FocusHintApp {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::WindowsTerminal => "windows-terminal",
            Self::Vscode => "vscode",
            Self::Cursor => "cursor",
            Self::Windsurf => "windsurf",
            Self::Codex => "codex",
            Self::Dsh => "dsh",
            Self::Terminal => "terminal",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "windows-terminal" => Some(Self::WindowsTerminal),
            "vscode" => Some(Self::Vscode),
            "cursor" => Some(Self::Cursor),
            "windsurf" => Some(Self::Windsurf),
            "codex" => Some(Self::Codex),
            "dsh" => Some(Self::Dsh),
            "terminal" => Some(Self::Terminal),
            _ => None,
        }
    }
}

/// 本机内存态切窗线索（严禁落盘、严禁写入审计或简报）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionFocusHint {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<FocusHintApp>,
}

impl SessionFocusHint {
    pub fn is_valid(&self) -> bool {
        if self.pid.is_none() && self.app.is_none() {
            return false;
        }
        if self.pid == Some(0) {
            return false;
        }
        true
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationEventKind {
    SessionEnded,
}

/// 增量事件上报输入（`POST /v1/observations/event`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionObservationEventInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub event_kind: Option<ObservationEventKind>,
    pub host: ObservationHost,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
    pub session_id: String,
    pub project_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_parent: Option<String>,
    pub phase: ObservationPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_hint: Option<SessionFocusHint>,
    /// v3 临时通路验证标志（不写入活动会话表，每客户端每分钟限 6 次）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub test_ping: Option<bool>,
}

/// 全量快照单行上报输入。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionSnapshotRowInput {
    pub session_id: String,
    pub project_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_parent: Option<String>,
    pub phase: ObservationPhase,
    pub sequence: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_start_sequence: Option<u64>,
    pub observed_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_hint: Option<SessionFocusHint>,
}

/// 全量快照上报输入（`POST /v1/observations/sessions`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionSnapshotInput {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<ObservationHost>,
    pub source_id: String,
    pub report_sequence: u64,
    pub profile_id: String,
    pub connected: bool,
    pub truncated: bool,
    pub sessions: Vec<SessionSnapshotRowInput>,
}

/// 已归档/快照展示的单条观察会话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedSession {
    pub session_id: String,
    pub project_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_parent: Option<String>,
    pub phase: ObservationPhase,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub selection_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub acknowledged: Option<bool>,
    pub sequence: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wait_start_sequence: Option<u64>,
    pub observed_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<ObservationHost>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_hint: Option<SessionFocusHint>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub focus_pid_at: Option<i64>,
}

/// 单个来源的会话快照视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionObservationSource {
    pub client_id: String,
    pub source_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<ObservationHost>,
    pub profile_id: String,
    pub connected: bool,
    pub truncated: bool,
    pub last_seen_at: i64,
    pub sessions: Vec<ObservedSession>,
}

/// 输入校验失败原因。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ObservationValidationError {
    #[error("invalid session_id")]
    InvalidSessionId,
    #[error("invalid project_name")]
    InvalidProjectName,
    #[error("invalid project_parent")]
    InvalidProjectParent,
    #[error("invalid source_id")]
    InvalidSourceId,
    #[error("invalid profile_id")]
    InvalidProfileId,
    #[error("invalid focus_hint")]
    InvalidFocusHint,
    #[error("invalid observed_at timestamp or future skew")]
    InvalidObservedAt,
    #[error("event_kind session_ended is not permitted for this host or phase")]
    InvalidEventKind,
    #[error("invalid test_ping payload")]
    InvalidTestPing,
    #[error("invalid wait_start_sequence")]
    InvalidWaitStartSequence,
    #[error("too many sessions in snapshot")]
    TooManySessions,
    #[error("duplicate session_id in snapshot")]
    DuplicateSessionId,
}

// ---------------------------------------------------------------------------
// Validation & Sanitization
// ---------------------------------------------------------------------------

/// 校验会话 ID：`^[A-Za-z0-9_.:-]{1,160}$`。
pub fn is_valid_session_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SESSION_ID_LENGTH
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b':' | b'-'))
}

/// 校验 sourceId / profileId：`^[A-Za-z0-9_-]{1,64}$`。
pub fn is_valid_source_or_profile_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_SOURCE_ID_LENGTH
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// 校验 `projectName`：1–80 UTF-16 字符、非纯空白、不含路径分隔符、控制或 bidi 字符。
pub fn is_observation_project_name(value: &str) -> bool {
    let len = value.encode_utf16().count();
    len > 0
        && len <= MAX_PROJECT_NAME_LENGTH
        && !value.trim().is_empty()
        && !value
            .chars()
            .any(|c| c == '\\' || c == '/' || crate::security::is_control_or_bidi_char(c))
}

/// 校验 `projectParent`：1–64 UTF-16 字符、无首尾空白、非 `.`/`..`、不含路径分隔符、冒号、控制或 bidi 字符。
pub fn is_observation_project_parent(value: &str) -> bool {
    let len = value.encode_utf16().count();
    len > 0
        && len <= MAX_PROJECT_PARENT_LENGTH
        && value == value.trim()
        && value != "."
        && value != ".."
        && !value.chars().any(|c| {
            c == '\\' || c == '/' || c == ':' || crate::security::is_control_or_bidi_char(c)
        })
}

/// 清洗外部上报的摘要纯文本（剥离控制与 bidi 字符、合并空白、限长 120 字符；空串返回 `None`）。
pub fn sanitize_observation_summary(raw: Option<&str>) -> Option<String> {
    let raw = raw?;
    let clean = sanitize_plain_text(raw, MAX_SUMMARY_LENGTH);
    if clean.is_empty() {
        None
    } else {
        Some(clean)
    }
}

/// 仅提取项目目录的直接父目录名，排除相对路径、Windows 盘符、UNC 共享根与扩展路径 `\\?\`。
pub fn observation_project_parent(cwd: &str) -> Option<String> {
    let path = cwd.trim();
    let bytes = path.as_bytes();
    let root_parts = if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        1usize
    } else if bytes.len() >= 2
        && (bytes[0] == b'\\' || bytes[0] == b'/')
        && (bytes[1] == b'\\' || bytes[1] == b'/')
    {
        2usize
    } else if path.starts_with('/') {
        0usize
    } else {
        return None;
    };

    let parts: Vec<&str> = path
        .split(['\\', '/'])
        .filter(|segment| !segment.is_empty())
        .collect();
    if parts.len() < root_parts + 2
        || parts.first() == Some(&"?")
        || parts.iter().any(|&part| part == "." || part == "..")
    {
        return None;
    }
    let parent = parts[parts.len() - 2].trim();
    if is_observation_project_parent(parent) {
        Some(parent.to_string())
    } else {
        None
    }
}

/// 仅返回固定应用枚举与进程号，绝不转发环境变量原文（与 `session-observation.ts` 完全一致）。
pub fn infer_focus_hint<'a>(
    host: ObservationHost,
    env: impl Fn(&str) -> Option<&'a str>,
    process_id: Option<u32>,
) -> Option<SessionFocusHint> {
    let non_empty = |k: &str| env(k).is_some_and(|v| !v.is_empty());
    let term_program = env("TERM_PROGRAM")
        .map(|v| v.trim().to_ascii_lowercase())
        .unwrap_or_default();

    let app = if host == ObservationHost::Cursor
        || non_empty("CURSOR_TRACE_ID")
        || non_empty("CURSOR_CLI")
        || term_program == "cursor"
    {
        Some(FocusHintApp::Cursor)
    } else if non_empty("WINDSURF_PID") || term_program == "windsurf" {
        Some(FocusHintApp::Windsurf)
    } else if term_program == "vscode"
        || non_empty("VSCODE_PID")
        || non_empty("VSCODE_IPC_HOOK_CLI")
    {
        Some(FocusHintApp::Vscode)
    } else if non_empty("WT_SESSION") {
        Some(FocusHintApp::WindowsTerminal)
    } else if host == ObservationHost::Codex {
        Some(FocusHintApp::Codex)
    } else if host == ObservationHost::Dsh {
        Some(FocusHintApp::Dsh)
    } else if !term_program.is_empty()
        || non_empty("COMSPEC")
        || non_empty("PSModulePath")
        || non_empty("SHELL")
    {
        Some(FocusHintApp::Terminal)
    } else {
        None
    };

    let pid = process_id.filter(|&p| p >= 1);
    if app.is_none() && pid.is_none() {
        return None;
    }
    Some(SessionFocusHint { pid, app })
}

/// 校验小写规范 UUID（`^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$`）。
pub fn is_canonical_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &b)| match idx {
        8 | 13 | 18 | 23 => b == b'-',
        _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
    })
}

/// 校验 Codex 协议直达线程 UUID（RFC 4122/9562 版本 1..8 与变体 8/9/a/b，允许大小写输入）。
pub fn is_codex_thread_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    matches!(bytes[14], b'1'..=b'8')
        && matches!(bytes[19].to_ascii_lowercase(), b'8' | b'9' | b'a' | b'b')
        && bytes.iter().enumerate().all(|(idx, &b)| match idx {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

/// 校验 `testPing: true` 合成会话 ID：`maneki-ping-<canonical-uuid>`。
pub fn is_valid_test_ping_session_id(session_id: &str) -> bool {
    session_id
        .strip_prefix(TEST_PING_PREFIX)
        .is_some_and(is_canonical_uuid)
}

/// 由 `HostRegistry` 驱动判断该宿主与会话 ID 是否允许跨来源合并。
pub fn can_cross_source_merge(
    registry: &HostRegistry,
    host: ObservationHost,
    session_id: &str,
) -> bool {
    registry.supports_uuid_merge(host.as_str()) && is_canonical_uuid(session_id)
}

/// 计算逻辑会话去重键（严格遵循 `HostRegistry` 的 `supports_uuid_merge` 策略）。
pub fn logical_observation_key(
    registry: &HostRegistry,
    client_id: &str,
    source_id: &str,
    profile_id: &str,
    host: ObservationHost,
    session_id: &str,
) -> String {
    let shared = can_cross_source_merge(registry, host, session_id);
    serde_json::json!([
        client_id,
        if shared { "profile" } else { "source" },
        if shared { profile_id } else { source_id },
        host.as_str(),
        session_id
    ])
    .to_string()
}

/// 校验并规范化增量会话事件（支持 v3 `testPing` 与 `HostRegistry` 驱动校验）。
pub fn validate_and_sanitize_event(
    input: &SessionObservationEventInput,
    registry: &HostRegistry,
    now_ms: i64,
) -> Result<SessionObservationEventInput, ObservationValidationError> {
    if !is_valid_session_id(&input.session_id) {
        return Err(ObservationValidationError::InvalidSessionId);
    }
    let is_ping = input.test_ping == Some(true);
    if is_ping
        && (!is_valid_test_ping_session_id(&input.session_id)
            || input.project_parent.is_some()
            || input.focus_hint.is_some()
            || input.summary.is_some()
            || input.event_kind.is_some())
    {
        return Err(ObservationValidationError::InvalidTestPing);
    }

    if !is_observation_project_name(&input.project_name) {
        return Err(ObservationValidationError::InvalidProjectName);
    }
    if let Some(parent) = input.project_parent.as_deref() {
        if !is_observation_project_parent(parent) {
            return Err(ObservationValidationError::InvalidProjectParent);
        }
    }
    if let Some(source_id) = input.source_id.as_deref() {
        if !is_valid_source_or_profile_id(source_id) {
            return Err(ObservationValidationError::InvalidSourceId);
        }
    }
    if let Some(profile_id) = input.profile_id.as_deref() {
        if !is_valid_source_or_profile_id(profile_id) {
            return Err(ObservationValidationError::InvalidProfileId);
        }
    }
    if let Some(hint) = &input.focus_hint {
        if !hint.is_valid() {
            return Err(ObservationValidationError::InvalidFocusHint);
        }
    }
    if let Some(event_kind) = input.event_kind {
        match event_kind {
            ObservationEventKind::SessionEnded => {
                if input.phase != ObservationPhase::Cancelled
                    || !registry.supports_session_ended(input.host.as_str())
                {
                    return Err(ObservationValidationError::InvalidEventKind);
                }
            }
        }
    }
    let observed_at = input.observed_at.unwrap_or(now_ms);
    if observed_at < 0 || observed_at > now_ms.saturating_add(MAX_OBSERVED_AT_FUTURE_SKEW_MS) {
        return Err(ObservationValidationError::InvalidObservedAt);
    }

    let clean_summary = sanitize_observation_summary(input.summary.as_deref());
    let clean_project = input.project_name.trim().to_string();
    if contains_control_or_bidi(&clean_project) {
        return Err(ObservationValidationError::InvalidProjectName);
    }

    Ok(SessionObservationEventInput {
        event_kind: input.event_kind,
        host: input.host,
        source_id: Some(
            input
                .source_id
                .clone()
                .unwrap_or_else(|| format!("hook-{}", input.host.as_str())),
        ),
        profile_id: Some(
            input
                .profile_id
                .clone()
                .unwrap_or_else(|| input.host.as_str().to_string()),
        ),
        session_id: input.session_id.clone(),
        project_name: clean_project,
        project_parent: input.project_parent.clone(),
        phase: input.phase,
        summary: clean_summary,
        observed_at: Some(observed_at),
        focus_hint: input.focus_hint.clone(),
        test_ping: input.test_ping,
    })
}

/// 校验全量快照上报输入结构与行字段约束。
pub fn validate_snapshot_input(
    input: &SessionSnapshotInput,
    now_ms: i64,
) -> Result<(), ObservationValidationError> {
    let host = input.host.unwrap_or(ObservationHost::Dsh);
    if !is_canonical_uuid(&input.source_id) {
        return Err(ObservationValidationError::InvalidSourceId);
    }
    if !is_valid_source_or_profile_id(&input.profile_id) {
        return Err(ObservationValidationError::InvalidProfileId);
    }
    if input.sessions.len() > MAX_SESSIONS_PER_SOURCE {
        return Err(ObservationValidationError::TooManySessions);
    }
    let latest_allowed = now_ms.saturating_add(MAX_OBSERVED_AT_FUTURE_SKEW_MS);
    let mut seen_ids = std::collections::HashSet::with_capacity(input.sessions.len());
    for row in &input.sessions {
        if !is_valid_session_id(&row.session_id) {
            return Err(ObservationValidationError::InvalidSessionId);
        }
        if !seen_ids.insert(row.session_id.as_str()) {
            return Err(ObservationValidationError::DuplicateSessionId);
        }
        let allow_empty_dsh = host == ObservationHost::Dsh && row.project_name.is_empty();
        if !allow_empty_dsh && !is_observation_project_name(&row.project_name) {
            return Err(ObservationValidationError::InvalidProjectName);
        }
        if let Some(parent) = row.project_parent.as_deref() {
            if !is_observation_project_parent(parent) {
                return Err(ObservationValidationError::InvalidProjectParent);
            }
        }
        if let Some(hint) = &row.focus_hint {
            if !hint.is_valid() {
                return Err(ObservationValidationError::InvalidFocusHint);
            }
        }
        if let Some(wait_start) = row.wait_start_sequence {
            if host != ObservationHost::Dsh
                || row.phase != ObservationPhase::WaitingInput
                || wait_start > row.sequence
            {
                return Err(ObservationValidationError::InvalidWaitStartSequence);
            }
        }
        if row.observed_at < 0 || row.observed_at > latest_allowed {
            return Err(ObservationValidationError::InvalidObservedAt);
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Test-Ping Rate Limiter (6/min per client, §10.5)
// ---------------------------------------------------------------------------

/// `testPing: true` 逐客户端滑动窗口限流器（每分钟最多 6 次）。
#[derive(Debug, Default)]
pub struct TestPingRateLimiter {
    per_client: HashMap<String, VecDeque<i64>>,
}

impl TestPingRateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// 检查并记录一次 `testPing` 请求；超限时返回 `false`（对应 `429 test_ping_rate_limited`）。
    pub fn check_and_record(&mut self, client_id: &str, now_ms: i64) -> bool {
        let queue = self.per_client.entry(client_id.to_string()).or_default();
        let cutoff = now_ms.saturating_sub(TEST_PING_WINDOW_MS);
        while queue.front().is_some_and(|&ts| ts <= cutoff) {
            queue.pop_front();
        }
        if queue.len() >= TEST_PING_MAX_PER_MINUTE {
            return false;
        }
        queue.push_back(now_ms);
        true
    }

    /// 撤销客户端时清理限流状态。
    pub fn remove_client(&mut self, client_id: &str) {
        self.per_client.remove(client_id);
    }
}

// ---------------------------------------------------------------------------
// Board Sorting, Grouping & Same-Name Disambiguation (session-board.ts parity)
// ---------------------------------------------------------------------------

/// 看板分组模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SessionGrouping {
    Phase,
    Host,
}

/// 看板排序后的会话行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBoardRow {
    pub client_id: String,
    pub source_id: String,
    pub profile_id: String,
    pub connected: bool,
    pub host: ObservationHost,
    pub session: ObservedSession,
    /// 优先级桶：0=在线待答，1=在线进行中，2=其余在线，3=离线。
    pub rank: u8,
}

/// 排序并截断后的守夜看板视图。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionBoardView {
    pub rows: Vec<SessionBoardRow>,
    pub visible: Vec<SessionBoardRow>,
    pub waiting: usize,
    pub active: usize,
    pub partial: bool,
}

/// 计算单条会话的看板优先级桶（0=在线待答, 1=在线进行中, 2=在线其他, 3=离线）。
pub const fn board_priority_rank(connected: bool, phase: ObservationPhase) -> u8 {
    if !connected {
        return 3;
    }
    match phase {
        ObservationPhase::WaitingInput => 0,
        ObservationPhase::Thinking | ObservationPhase::Working => 1,
        ObservationPhase::Completed | ObservationPhase::Failed | ObservationPhase::Cancelled => 2,
    }
}

/// 构筑守夜看板：先全量排序再按 20 条上限截断，支持可选明确置顶会话。
pub fn build_session_board(
    sources: &[SessionObservationSource],
    selected_session_key: Option<(&str, &str, &str)>,
) -> SessionBoardView {
    let mut rows: Vec<SessionBoardRow> = Vec::new();
    for source in sources {
        for session in &source.sessions {
            let host = session.host.or(source.host).unwrap_or(ObservationHost::Dsh);
            let rank = board_priority_rank(source.connected, session.phase);
            rows.push(SessionBoardRow {
                client_id: source.client_id.clone(),
                source_id: source.source_id.clone(),
                profile_id: source.profile_id.clone(),
                connected: source.connected,
                host,
                session: session.clone(),
                rank,
            });
        }
    }

    rows.sort_by(|a, b| {
        a.rank
            .cmp(&b.rank)
            .then_with(|| {
                if a.rank == 0 {
                    let a_ack = a.session.acknowledged == Some(true);
                    let b_ack = b.session.acknowledged == Some(true);
                    a_ack.cmp(&b_ack)
                } else {
                    std::cmp::Ordering::Equal
                }
            })
            .then_with(|| b.session.observed_at.cmp(&a.session.observed_at))
    });

    if let Some((sel_client, sel_source, sel_session)) = selected_session_key {
        if let Some(idx) = rows.iter().position(|r| {
            r.client_id == sel_client
                && r.source_id == sel_source
                && r.session.session_id == sel_session
        }) {
            if idx > 0 {
                let pinned = rows.remove(idx);
                rows.insert(0, pinned);
            }
        }
    }

    let waiting = rows.iter().filter(|r| r.rank == 0).count();
    let active = rows.iter().filter(|r| r.rank == 1).count();
    let partial = rows.len() > BOARD_VISIBLE_LIMIT || sources.iter().any(|s| s.truncated);
    let visible = rows.iter().take(BOARD_VISIBLE_LIMIT).cloned().collect();

    SessionBoardView {
        rows,
        visible,
        waiting,
        active,
        partial,
    }
}

/// 同名项目消歧展示结果（与 `sessionLocation` 行为一致）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionLocationDisplay {
    pub project: String,
    pub identifier: String,
    pub origin: String,
}

fn last_n_chars(s: &str, n: usize) -> &str {
    let total = s.chars().count();
    if total <= n {
        return s;
    }
    let byte_idx = s
        .char_indices()
        .nth(total - n)
        .map(|(i, _)| i)
        .unwrap_or(0);
    &s[byte_idx..]
}

/// 使用完整看板集合对当前会话行执行同名消歧（`parent/project`、短 ID `…suffix`、来源区分）。
pub fn session_location(row_index: usize, rows: &[SessionBoardRow]) -> SessionLocationDisplay {
    let row = &rows[row_index];
    let session = &row.session;

    let same_name: Vec<&SessionBoardRow> = rows
        .iter()
        .enumerate()
        .filter(|&(idx, other)| idx != row_index && other.session.project_name == session.project_name)
        .map(|(_, other)| other)
        .collect();

    let base_name = if session.project_name.is_empty() {
        "目录未知"
    } else {
        session.project_name.as_str()
    };
    let project = match (same_name.is_empty(), session.project_parent.as_deref()) {
        (false, Some(parent)) => format!("{parent}/{base_name}"),
        _ => base_name.to_string(),
    };

    let same_host: Vec<&SessionBoardRow> = same_name
        .iter()
        .copied()
        .filter(|other| other.host == row.host)
        .collect();
    let same_location: Vec<&SessionBoardRow> = same_host
        .iter()
        .copied()
        .filter(|other| other.session.project_parent == session.project_parent)
        .collect();

    let identifier = if !same_location.is_empty()
        || (!same_host.is_empty() && session.project_parent.is_none())
    {
        let suffix = last_n_chars(&session.session_id, 8);
        let unique = same_location
            .iter()
            .all(|other| last_n_chars(&other.session.session_id, 8) != suffix);
        if session.session_id.chars().count() > 8 && unique {
            format!("…{suffix}")
        } else {
            session.session_id.clone()
        }
    } else {
        String::new()
    };

    let origin = if same_location
        .iter()
        .any(|other| other.session.session_id == session.session_id)
    {
        format!("{} / {} / {}", row.profile_id, row.client_id, row.source_id)
    } else {
        String::new()
    };

    SessionLocationDisplay {
        project,
        identifier,
        origin,
    }
}

// ---------------------------------------------------------------------------
// Text Description & Progress Quick-Query (session-observation.ts parity)
// ---------------------------------------------------------------------------

fn format_iso_utc(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .map(|dt| dt.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string())
        .unwrap_or_else(|| "1970-01-01T00:00:00.000Z".to_string())
}

fn json_quote(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

/// 跨宿主只读进度纯文本摘要（与 `describeObservedSessions` 一致）。
pub fn describe_observed_sessions(
    sources: &[SessionObservationSource],
    waiting_only: bool,
) -> String {
    if sources.is_empty() {
        return "尚未观察到任何本地 Agent 来源。请配置 Hook 或连接插件。".to_string();
    }
    let mut lines = Vec::new();
    for source in sources {
        let host_tag = source.host.unwrap_or(ObservationHost::Dsh).label();
        let origin = format!("[{host_tag}] {}", json_quote(&source.profile_id));
        if !source.connected {
            lines.push(format!(
                "{origin}：来源已失联，当前进度不可用，最后联系 {}。",
                format_iso_utc(source.last_seen_at)
            ));
            if !waiting_only {
                for row in &source.sessions {
                    let pname = if row.project_name.is_empty() {
                        "目录未知"
                    } else {
                        row.project_name.as_str()
                    };
                    lines.push(format!(
                        "{origin} / {} / {}：上次观测为{}，{}，当前状态未知。",
                        json_quote(pname),
                        row.session_id,
                        row.phase.label_zh(),
                        format_iso_utc(row.observed_at)
                    ));
                }
            }
            continue;
        }
        if source.sessions.is_empty() && !waiting_only {
            lines.push(format!("{origin}：已连接，尚未观察到会话。"));
        }
        for row in &source.sessions {
            if waiting_only && row.phase != ObservationPhase::WaitingInput {
                continue;
            }
            let row_host = match row.host {
                Some(h) => format!("[{}] ", h.label()),
                None => format!("{origin} / "),
            };
            let note = match row.summary.as_deref() {
                Some(s) if !s.is_empty() => format!("（{}）", json_quote(s)),
                _ => String::new(),
            };
            let pname = if row.project_name.is_empty() {
                "目录未知"
            } else {
                row.project_name.as_str()
            };
            lines.push(format!(
                "{row_host}{} / {}：{}{}，最后观测 {}。",
                json_quote(pname),
                row.session_id,
                row.phase.label_zh(),
                note,
                format_iso_utc(row.observed_at)
            ));
        }
        if source.truncated {
            lines.push(format!("{origin}：会话超过观察上限，部分未展示。"));
        }
    }
    if lines.is_empty() {
        return "当前没有已确认正在等待你回应的会话。".to_string();
    }
    let truncated = lines.len() > 20;
    let joined = lines.into_iter().take(20).collect::<Vec<_>>().join("\n");
    if truncated {
        format!("{joined}\n仅显示前 20 项，请在对应宿主核查其余会话。")
    } else {
        joined
    }
}

/// 简短会话进度查询回复（兼容繁简体，拒绝无关指令）。
pub fn session_progress_reply(
    input: &str,
    sources: &[SessionObservationSource],
) -> Option<String> {
    let trimmed = input
        .trim()
        .trim_end_matches(['？', '?', '。', '！', '!']);
    let normalized: String = trimmed
        .chars()
        .map(|c| match c {
            '會' => '会',
            '話' => '话',
            '進' => '进',
            '個' => '个',
            '輸' => '输',
            other => other,
        })
        .collect();
    match normalized.as_str() {
        "查看会话进度" | "查看会话" | "查看进度" => {
            Some(describe_observed_sessions(sources, false))
        }
        "哪个会话在等我" | "哪个会话在等输入" => {
            Some(describe_observed_sessions(sources, true))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_only_direct_project_parent_safely() {
        assert_eq!(
            observation_project_parent(r"C:\work\my-org\maneki-pet").as_deref(),
            Some("my-org")
        );
        assert_eq!(
            observation_project_parent("/Users/alice/projects/maneki-pet").as_deref(),
            Some("projects")
        );
        assert_eq!(
            observation_project_parent(r"\\server\share\team\repo").as_deref(),
            Some("team")
        );
        // 排除盘符根、UNC 根、扩展路径、相对路径与含点段
        assert_eq!(observation_project_parent(r"C:\maneki-pet"), None);
        assert_eq!(observation_project_parent(r"\\server\share\repo"), None);
        assert_eq!(observation_project_parent(r"\\?\C:\work\repo"), None);
        assert_eq!(observation_project_parent("relative/path/repo"), None);
        assert_eq!(observation_project_parent("/work/../repo/sub"), None);
    }

    #[test]
    fn infers_focus_hint_without_leaking_env_values() {
        let hint = infer_focus_hint(
            ObservationHost::ClaudeCode,
            |k| match k {
                "WT_SESSION" => Some("guid-1"),
                _ => None,
            },
            Some(1234),
        )
        .unwrap();
        assert_eq!(hint.app, Some(FocusHintApp::WindowsTerminal));
        assert_eq!(hint.pid, Some(1234));

        let cursor = infer_focus_hint(ObservationHost::Cursor, |_| None, Some(0)).unwrap();
        assert_eq!(cursor.app, Some(FocusHintApp::Cursor));
        assert_eq!(cursor.pid, None);
    }

    #[test]
    fn validates_events_uuid_merge_and_test_ping_rate_limit() {
        let reg = HostRegistry::builtin();
        let uuid = "123e4567-e89b-12d3-a456-426614174000";
        assert!(can_cross_source_merge(&reg, ObservationHost::Codex, uuid));
        assert!(can_cross_source_merge(&reg, ObservationHost::ClaudeCode, uuid));
        assert!(can_cross_source_merge(&reg, ObservationHost::Dsh, uuid));
        assert!(!can_cross_source_merge(&reg, ObservationHost::GeminiCli, uuid));
        assert!(!can_cross_source_merge(&reg, ObservationHost::Codex, "not-a-uuid"));

        // 合法 testPing
        let ping = SessionObservationEventInput {
            event_kind: None,
            host: ObservationHost::Codex,
            source_id: None,
            profile_id: None,
            session_id: format!("{TEST_PING_PREFIX}{uuid}"),
            project_name: "maneki-ping".to_string(),
            project_parent: None,
            phase: ObservationPhase::Working,
            summary: None,
            observed_at: Some(1_000_000),
            focus_hint: None,
            test_ping: Some(true),
        };
        assert!(validate_and_sanitize_event(&ping, &reg, 1_000_000).is_ok());

        // 非法 testPing（携带路径或非合成 ID）
        let mut bad_ping = ping.clone();
        bad_ping.session_id = "custom-id".to_string();
        assert!(validate_and_sanitize_event(&bad_ping, &reg, 1_000_000).is_err());

        // 6 次/分钟限流
        let mut limiter = TestPingRateLimiter::new();
        for i in 0..6 {
            assert!(limiter.check_and_record("client-a", 10_000 + i * 1_000));
        }
        assert!(!limiter.check_and_record("client-a", 20_000));
        // 超过 60 秒窗口后恢复
        assert!(limiter.check_and_record("client-a", 70_001));
    }

    #[test]
    fn sorts_board_and_disambiguates_same_name_projects() {
        let make_row = |sid: &str, parent: Option<&str>, phase: ObservationPhase, ts: i64, ack: bool| {
            ObservedSession {
                session_id: sid.to_string(),
                project_name: "app".to_string(),
                project_parent: parent.map(str::to_string),
                phase,
                selection_id: None,
                acknowledged: ack.then_some(true),
                sequence: 1,
                wait_start_sequence: None,
                observed_at: ts,
                host: Some(ObservationHost::Codex),
                summary: None,
                focus_hint: None,
                focus_pid_at: None,
            }
        };
        let sources = vec![SessionObservationSource {
            client_id: "c1".to_string(),
            source_id: "hook-codex".to_string(),
            host: Some(ObservationHost::Codex),
            profile_id: "codex".to_string(),
            connected: true,
            truncated: false,
            last_seen_at: 5000,
            sessions: vec![
                make_row("session-aaaa1111", Some("work"), ObservationPhase::WaitingInput, 2000, true),
                make_row("session-bbbb2222", Some("work"), ObservationPhase::WaitingInput, 1000, false),
                make_row("session-cccc3333", Some("play"), ObservationPhase::Working, 3000, false),
            ],
        }];

        let board = build_session_board(&sources, None);
        // 未看见待答排在已看见待答之前，进行中在后
        assert_eq!(board.rows[0].session.session_id, "session-bbbb2222");
        assert_eq!(board.rows[1].session.session_id, "session-aaaa1111");
        assert_eq!(board.rows[2].session.session_id, "session-cccc3333");

        // 同名不同父目录显示 parent/project；同宿主同父目录附加短 ID 后缀
        let loc0 = session_location(0, &board.rows);
        assert_eq!(loc0.project, "work/app");
        assert_eq!(loc0.identifier, "…bbbb2222");
        let loc2 = session_location(2, &board.rows);
        assert_eq!(loc2.project, "play/app");
        assert_eq!(loc2.identifier, "");
    }

    #[test]
    fn validates_snapshot_constraints_and_sanitizes_control_and_bidi_inputs() {
        let reg = HostRegistry::builtin();
        let uuid = "123e4567-e89b-12d3-a456-426614174000";

        // 拒绝非法路径分隔符与 bidi 字符
        assert!(!is_observation_project_name("bad/name"));
        assert!(!is_observation_project_name("bad\\name"));
        assert!(!is_observation_project_name("bad\u{202E}name"));
        assert!(!is_observation_project_parent(".."));
        assert!(!is_observation_project_parent("a:b"));
        assert!(!is_valid_session_id("bad session id with spaces"));
        assert!(!is_valid_session_id(&"a".repeat(161)));

        // 超前超过 60 秒的 observedAt 被拒绝
        let future_event = SessionObservationEventInput {
            event_kind: None,
            host: ObservationHost::ClaudeCode,
            source_id: None,
            profile_id: None,
            session_id: "sess-1".to_string(),
            project_name: "maneki-pet".to_string(),
            project_parent: Some("myProject".to_string()),
            phase: ObservationPhase::Working,
            summary: Some("  hello\u{202E}\nworld  ".to_string()),
            observed_at: Some(1_060_001),
            focus_hint: None,
            test_ping: None,
        };
        assert_eq!(
            validate_and_sanitize_event(&future_event, &reg, 1_000_000),
            Err(ObservationValidationError::InvalidObservedAt)
        );
        let mut ok_event = future_event.clone();
        ok_event.observed_at = Some(1_060_000);
        let cleaned = validate_and_sanitize_event(&ok_event, &reg, 1_000_000).unwrap();
        assert_eq!(cleaned.summary.as_deref(), Some("hello world"));
        assert_eq!(cleaned.source_id.as_deref(), Some("hook-claude-code"));

        // session_ended 仅允许支持该能力的宿主 + cancelled 阶段
        let mut bad_ended = ok_event.clone();
        bad_ended.event_kind = Some(ObservationEventKind::SessionEnded);
        assert_eq!(
            validate_and_sanitize_event(&bad_ended, &reg, 1_000_000),
            Err(ObservationValidationError::InvalidEventKind)
        );
        bad_ended.phase = ObservationPhase::Cancelled;
        assert!(validate_and_sanitize_event(&bad_ended, &reg, 1_000_000).is_ok());
        bad_ended.host = ObservationHost::Cursor;
        assert_eq!(
            validate_and_sanitize_event(&bad_ended, &reg, 1_000_000),
            Err(ObservationValidationError::InvalidEventKind)
        );

        // Snapshot waitStartSequence 规则与重复 sessionId 拒绝
        let bad_snap = SessionSnapshotInput {
            host: Some(ObservationHost::Dsh),
            source_id: uuid.to_string(),
            report_sequence: 1,
            profile_id: "default".to_string(),
            connected: true,
            truncated: false,
            sessions: vec![SessionSnapshotRowInput {
                session_id: "s1".to_string(),
                project_name: String::new(),
                project_parent: None,
                phase: ObservationPhase::WaitingInput,
                sequence: 5,
                wait_start_sequence: Some(6), // > sequence 非法
                observed_at: 1_000_000,
                summary: None,
                focus_hint: None,
            }],
        };
        assert_eq!(
            validate_snapshot_input(&bad_snap, 1_000_000),
            Err(ObservationValidationError::InvalidWaitStartSequence)
        );
    }

    #[test]
    fn session_progress_reply_handles_simplified_and_traditional_chinese() {
        let sources = vec![SessionObservationSource {
            client_id: "client".to_string(),
            source_id: "source".to_string(),
            host: None,
            profile_id: "test".to_string(),
            connected: true,
            truncated: false,
            last_seen_at: 1,
            sessions: vec![
                ObservedSession {
                    session_id: "A".to_string(),
                    project_name: "project-a".to_string(),
                    project_parent: None,
                    phase: ObservationPhase::WaitingInput,
                    selection_id: None,
                    acknowledged: None,
                    sequence: 1,
                    wait_start_sequence: None,
                    observed_at: 1,
                    host: None,
                    summary: None,
                    focus_hint: None,
                    focus_pid_at: None,
                },
                ObservedSession {
                    session_id: "B".to_string(),
                    project_name: "project-b".to_string(),
                    project_parent: None,
                    phase: ObservationPhase::Completed,
                    selection_id: None,
                    acknowledged: None,
                    sequence: 1,
                    wait_start_sequence: None,
                    observed_at: 1,
                    host: None,
                    summary: None,
                    focus_hint: None,
                    focus_pid_at: None,
                },
            ],
        }];

        let all = session_progress_reply("查看会话进度", &sources).unwrap();
        assert!(all.contains("A：等待你回应"));
        assert!(all.contains("B：已完成"));
        assert_eq!(session_progress_reply("查看會話進度", &sources).as_deref(), Some(all.as_str()));
        let waiting = session_progress_reply("哪個會話在等我？", &sources).unwrap();
        assert!(waiting.contains("A：等待你回应"));
        assert!(!waiting.contains("B：已完成"));
        assert!(session_progress_reply("查看绘画进度", &sources).is_none());
    }
}
