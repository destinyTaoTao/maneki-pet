//! 零 Tokio 超快同步 Hook 路径、`HookParser` 抽象、全部 6 个宿主解析器与 `maneki report`。
//!
//! 关键不变量：
//! - 全程同步执行（`maneki_protocol::SyncManekiClient` + `std::net::TcpStream`），**绝不启动 Tokio 运行时**；
//! - 有界读取 stdin（Hook 上限 1 MiB，`opencode-event` 上限 2 KiB），超限整条丢弃不解析前缀；
//! - 任何输入错误、凭证缺失、Runtime 离线或超时均记录无正文丢弃标记（`HookDiagnosticsStore`），
//!   按宿主约定输出 `{}`（Gemini CLI / Cursor），并静默退出 0，绝不阻塞 AI 宿主。

use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use chrono::DateTime;
use maneki_core::{
    infer_focus_hint, is_observation_project_name, is_observation_project_parent,
    is_valid_session_id, observation_project_parent, sanitize_plain_text, ObservationEventKind,
    ObservationHost, ObservationPhase, SessionFocusHint, SessionObservationEventInput, HOOK_HOSTS,
    OBSERVATION_HOSTS, OBSERVATION_PHASES,
};
use maneki_protocol::{
    format_loopback_base_url, LoopbackTransportConfig, PairedClientCredential, SyncLoopbackTransport,
    SyncManekiClient,
};
use maneki_storage::{HookDiagnosticsStore, HookDropReason};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::env::{
    is_absolute_path_str, parse_port_str, read_bounded_reader, read_bounded_stdin, BoundedRead,
    CliEnv, ExitWatchdogGuard,
};

/// Hook 快速路径硬超时（1.5 秒）。
pub const HOOK_TIMEOUT_MS: u64 = 1_500;
/// `maneki hook` 最大输入字节数（1 MiB）。
pub const HOOK_MAX_BYTES: usize = 1024 * 1024;
/// `maneki opencode-event` 最大输入字节数（2 KiB）。
pub const OPENCODE_EVENT_MAX_BYTES: usize = 2 * 1024;

/// Codex MCP 工具完成 Hook 常量名。
pub const CODEX_MCP_SERVER_NAME: &str = "maneki-watchdog";
pub const CODEX_MCP_TOOL_NAME: &str = "maneki_codex_tool_finished";
pub const CODEX_MCP_MANAGED_BY: &str = "maneki";

/// Hook 原始载荷解析结果（已过滤敏感提示词、工具结果与完整路径）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHookEvent {
    pub event: SessionObservationEventInput,
    /// 用于推导直接父目录名 `projectParent` 的可选路径（不离开本机、不上报完整路径）。
    pub cwd: Option<String>,
    /// 是否附加本机内存态 `focusHint`（OpenCode 共享服务不附加）。
    pub include_focus_hint: bool,
}

/// 统一 AI Agent Hook 载荷解析器抽象（每新增宿主只需实现 1 个解析器）。
pub trait HookParser: Send + Sync {
    fn host(&self) -> ObservationHost;

    /// 是否要求向 stdout 输出 `{}`（Gemini CLI / Cursor 协议要求）。
    fn requires_empty_json_stdout(&self) -> bool {
        false
    }

    /// 是否允许通过单个位置参数传入旧版 JSON（仅 Codex `notify`）。
    fn allows_positional_json(&self) -> bool {
        false
    }

    /// 将宿主 JSON 对象安全映射为受约束的 [`ParsedHookEvent`]；忽略无关或非法事件返回 `None`。
    fn parse(
        &self,
        raw: &Map<String, Value>,
        now_ms: i64,
        fallback_cwd: Option<&str>,
    ) -> Option<ParsedHookEvent>;
}

/// 根据宿主枚举返回对应的 [`HookParser`] 实现。
pub fn parser_for_host(host: ObservationHost) -> Option<Box<dyn HookParser>> {
    match host {
        ObservationHost::ClaudeCode => Some(Box::new(ClaudeCodeHookParser)),
        ObservationHost::Codex => Some(Box::new(CodexHookParser)),
        ObservationHost::GeminiCli => Some(Box::new(GeminiCliHookParser)),
        ObservationHost::CopilotCli => Some(Box::new(CopilotCliHookParser)),
        ObservationHost::Cursor => Some(Box::new(CursorHookParser)),
        ObservationHost::Opencode => Some(Box::new(OpenCodeEventParser)),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// 1. Claude Code Hook Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct ClaudeCodeHookParser;

impl HookParser for ClaudeCodeHookParser {
    fn host(&self) -> ObservationHost {
        ObservationHost::ClaudeCode
    }

    fn parse(
        &self,
        raw: &Map<String, Value>,
        now_ms: i64,
        _fallback_cwd: Option<&str>,
    ) -> Option<ParsedHookEvent> {
        let event = map_lifecycle_hook(ObservationHost::ClaudeCode, raw, now_ms)?;
        let cwd = raw
            .get("cwd")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        Some(ParsedHookEvent {
            event,
            cwd,
            include_focus_hint: true,
        })
    }
}

// ---------------------------------------------------------------------------
// 2. Codex Hook Parser (Lifecycle stdin + Legacy `notify` argv JSON)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct CodexHookParser;

impl HookParser for CodexHookParser {
    fn host(&self) -> ObservationHost {
        ObservationHost::Codex
    }

    fn allows_positional_json(&self) -> bool {
        true
    }

    fn parse(
        &self,
        raw: &Map<String, Value>,
        now_ms: i64,
        fallback_cwd: Option<&str>,
    ) -> Option<ParsedHookEvent> {
        // 提问与解除必须原样关联，绝不为 Codex 随机捏造或改写 session_id。
        let is_lifecycle = raw.get("hook_event_name").is_some_and(Value::is_string);
        let id = if is_lifecycle {
            raw.get("session_id").and_then(Value::as_str)?
        } else {
            raw.get("thread-id")
                .or_else(|| raw.get("session_id"))
                .and_then(Value::as_str)?
        };
        if !is_valid_session_id(id) {
            return None;
        }

        if is_lifecycle {
            if raw.get("hook_event_name").and_then(Value::as_str) == Some("PermissionRequest")
                && raw.get("permission_mode").and_then(Value::as_str) == Some("bypassPermissions")
            {
                return None;
            }
            let event = map_lifecycle_hook(ObservationHost::Codex, raw, now_ms)?;
            let cwd = raw
                .get("cwd")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            return Some(ParsedHookEvent {
                event,
                cwd,
                include_focus_hint: true,
            });
        }

        if raw.get("type").and_then(Value::as_str) != Some("agent-turn-complete") {
            return None;
        }
        let cwd_str = raw.get("cwd").and_then(Value::as_str).or(fallback_cwd);
        Some(ParsedHookEvent {
            event: SessionObservationEventInput {
                event_kind: None,
                host: ObservationHost::Codex,
                source_id: None,
                profile_id: None,
                session_id: id.to_string(),
                project_name: project_from_cwd(cwd_str),
                project_parent: None,
                phase: ObservationPhase::Completed,
                summary: Some("Codex 回合已完成".to_string()),
                observed_at: Some(now_ms),
                focus_hint: None,
                test_ping: None,
            },
            cwd: raw
                .get("cwd")
                .and_then(Value::as_str)
                .map(ToString::to_string),
            include_focus_hint: true,
        })
    }
}

// ---------------------------------------------------------------------------
// 3. Gemini CLI Hook Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct GeminiCliHookParser;

impl HookParser for GeminiCliHookParser {
    fn host(&self) -> ObservationHost {
        ObservationHost::GeminiCli
    }

    fn requires_empty_json_stdout(&self) -> bool {
        true
    }

    fn parse(
        &self,
        raw: &Map<String, Value>,
        now_ms: i64,
        _fallback_cwd: Option<&str>,
    ) -> Option<ParsedHookEvent> {
        let session_id = raw.get("session_id").and_then(Value::as_str)?;
        if !is_valid_session_id(session_id) {
            return None;
        }
        let event_name = raw.get("hook_event_name").and_then(Value::as_str)?;
        let (phase, event_kind, summary) = match event_name {
            "BeforeAgent" => (ObservationPhase::Thinking, None, "开始处理请求"),
            "Notification" => {
                if raw.get("notification_type").and_then(Value::as_str) != Some("ToolPermission") {
                    return None;
                }
                (ObservationPhase::WaitingInput, None, "等待权限确认")
            }
            "AfterTool" => (ObservationPhase::Working, None, "工具执行结束，继续处理"),
            "AfterAgent" => (ObservationPhase::Completed, None, "本轮已回复"),
            "SessionEnd" => (
                ObservationPhase::Cancelled,
                Some(ObservationEventKind::SessionEnded),
                "会话已结束",
            ),
            _ => return None,
        };
        let cwd = raw
            .get("cwd")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        Some(ParsedHookEvent {
            event: SessionObservationEventInput {
                event_kind,
                host: ObservationHost::GeminiCli,
                source_id: None,
                profile_id: None,
                session_id: session_id.to_string(),
                project_name: project_from_cwd(cwd.as_deref()),
                project_parent: None,
                phase,
                summary: Some(summary.to_string()),
                observed_at: Some(now_ms),
                focus_hint: None,
                test_ping: None,
            },
            cwd,
            include_focus_hint: true,
        })
    }
}

// ---------------------------------------------------------------------------
// 4. GitHub Copilot CLI Hook Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct CopilotCliHookParser;

impl HookParser for CopilotCliHookParser {
    fn host(&self) -> ObservationHost {
        ObservationHost::CopilotCli
    }

    fn parse(
        &self,
        raw: &Map<String, Value>,
        now_ms: i64,
        _fallback_cwd: Option<&str>,
    ) -> Option<ParsedHookEvent> {
        if raw.contains_key("agent_id")
            || raw.contains_key("agent_type")
            || raw.contains_key("parent_agent_id")
        {
            return None;
        }
        let session_id = raw.get("session_id").and_then(Value::as_str)?;
        if !is_valid_session_id(session_id) {
            return None;
        }
        let ts_raw = raw.get("timestamp").and_then(Value::as_str)?;
        let observed_at = parse_strict_iso_timestamp_ms(ts_raw)?;
        if observed_at < 0 || observed_at > now_ms {
            return None;
        }

        let event_name = raw.get("hook_event_name").and_then(Value::as_str)?;
        let (phase, event_kind, summary) = match event_name {
            "UserPromptSubmit" => (ObservationPhase::Thinking, None, "开始处理请求"),
            "PostToolUse" => (ObservationPhase::Working, None, "工具执行结束，继续处理"),
            "Stop" => (ObservationPhase::Completed, None, "本轮已回复"),
            "SessionEnd" => match raw.get("reason").and_then(Value::as_str)? {
                "complete" => (ObservationPhase::Completed, None, "会话已完成"),
                "error" | "timeout" => (ObservationPhase::Failed, None, "会话异常结束"),
                "abort" | "user_exit" => (
                    ObservationPhase::Cancelled,
                    Some(ObservationEventKind::SessionEnded),
                    "会话已结束",
                ),
                _ => return None,
            },
            _ => return None,
        };
        let cwd = raw
            .get("cwd")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        Some(ParsedHookEvent {
            event: SessionObservationEventInput {
                event_kind,
                host: ObservationHost::CopilotCli,
                source_id: None,
                profile_id: None,
                session_id: session_id.to_string(),
                project_name: project_from_cwd(cwd.as_deref()),
                project_parent: None,
                phase,
                summary: Some(summary.to_string()),
                observed_at: Some(observed_at),
                focus_hint: None,
                test_ping: None,
            },
            cwd,
            include_focus_hint: true,
        })
    }
}

// ---------------------------------------------------------------------------
// 5. Cursor Hook Parser
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct CursorHookParser;

impl HookParser for CursorHookParser {
    fn host(&self) -> ObservationHost {
        ObservationHost::Cursor
    }

    fn requires_empty_json_stdout(&self) -> bool {
        true
    }

    fn parse(
        &self,
        raw: &Map<String, Value>,
        now_ms: i64,
        _fallback_cwd: Option<&str>,
    ) -> Option<ParsedHookEvent> {
        let conv_id = raw.get("conversation_id").and_then(Value::as_str)?;
        if !is_valid_session_id(conv_id) {
            return None;
        }
        if raw.get("subagent_id").is_some_and(|v| !v.is_null())
            || raw.get("subagent_type").is_some_and(|v| !v.is_null())
            || raw
                .get("parent_conversation_id")
                .is_some_and(|v| !v.is_null())
        {
            return None;
        }

        let root = cursor_workspace_root(raw);
        let project_name = match root.as_deref() {
            Some(r) => project_from_cwd(Some(r)),
            None => "Cursor 工作区".to_string(),
        };

        let event_name = raw.get("hook_event_name").and_then(Value::as_str)?;
        let (phase, summary) = match event_name {
            "postToolUse" => (ObservationPhase::Working, "工具执行结束，继续处理"),
            "stop" => match raw.get("status").and_then(Value::as_str)? {
                "completed" => (ObservationPhase::Completed, "本轮任务已完成"),
                "aborted" => (ObservationPhase::Cancelled, "本轮已中断"),
                "error" => (ObservationPhase::Failed, "本轮任务失败"),
                _ => return None,
            },
            _ => return None,
        };

        Some(ParsedHookEvent {
            event: SessionObservationEventInput {
                event_kind: None,
                host: ObservationHost::Cursor,
                source_id: None,
                profile_id: None,
                session_id: conv_id.to_string(),
                project_name,
                project_parent: None,
                phase,
                summary: Some(summary.to_string()),
                observed_at: Some(now_ms),
                focus_hint: None,
                test_ping: None,
            },
            cwd: root,
            include_focus_hint: true,
        })
    }
}

/// 提取 Cursor 唯一有效工作区根目录（多根、相对路径或含 `.`/`..`/控制字符均忽略）。
pub fn cursor_workspace_root(raw: &Map<String, Value>) -> Option<String> {
    let roots = raw.get("workspace_roots")?.as_array()?;
    if roots.len() != 1 {
        return None;
    }
    let raw_root = roots[0].as_str()?;
    let normalized = raw_root.replace('\\', "/");
    let stripped_lead = if normalized.len() >= 4
        && normalized.as_bytes()[0] == b'/'
        && normalized.as_bytes()[1].is_ascii_alphabetic()
        && normalized.as_bytes()[2] == b':'
        && normalized.as_bytes()[3] == b'/'
    {
        &normalized[1..]
    } else {
        normalized.as_str()
    };
    let root = stripped_lead.trim_end_matches('/');
    // 校验绝对路径且至少包含根目录后的一个有效路径段，拒绝 `C:` / `/` / `//server`
    let after_root = if root.len() >= 3
        && root.as_bytes()[0].is_ascii_alphabetic()
        && root.as_bytes()[1] == b':'
        && root.as_bytes()[2] == b'/'
    {
        &root[3..]
    } else {
        root.strip_prefix('/')?
    };
    if after_root.is_empty() || after_root.starts_with('/') {
        return None;
    }
    if root.chars().any(|c| {
        let code = c as u32;
        code <= 0x1F || (0x7F..=0x9F).contains(&code)
    }) {
        return None;
    }
    if root.split('/').any(|part| part == "." || part == "..") {
        return None;
    }
    Some(root.to_string())
}

// ---------------------------------------------------------------------------
// 6. OpenCode 2 Event Parser (`maneki opencode-event`)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Default)]
pub struct OpenCodeEventParser;

impl HookParser for OpenCodeEventParser {
    fn host(&self) -> ObservationHost {
        ObservationHost::Opencode
    }

    fn parse(
        &self,
        raw: &Map<String, Value>,
        now_ms: i64,
        _fallback_cwd: Option<&str>,
    ) -> Option<ParsedHookEvent> {
        let session_id = raw.get("sessionId").and_then(Value::as_str)?;
        if !is_valid_opencode_session_id(session_id) {
            return None;
        }
        let project_name = raw.get("projectName").and_then(Value::as_str)?;
        if !is_observation_project_name(project_name) {
            return None;
        }
        let project_parent = match raw.get("projectParent") {
            None => None,
            Some(Value::String(s)) if is_observation_project_parent(s) => Some(s.clone()),
            Some(_) => return None,
        };
        let phase_str = raw.get("phase").and_then(Value::as_str)?;
        let (phase, summary) = match phase_str {
            "thinking" => (ObservationPhase::Thinking, "开始处理请求"),
            "working" => (ObservationPhase::Working, "正在处理请求"),
            "completed" => (ObservationPhase::Completed, "本轮已完成"),
            "failed" => (ObservationPhase::Failed, "本轮任务失败"),
            "cancelled" => (ObservationPhase::Cancelled, "本轮已中断"),
            _ => return None,
        };
        let observed_at = json_exact_i64(raw.get("observedAt")?)?;
        if observed_at <= 0 || observed_at > now_ms {
            return None;
        }

        Some(ParsedHookEvent {
            event: SessionObservationEventInput {
                event_kind: None,
                host: ObservationHost::Opencode,
                source_id: None,
                profile_id: None,
                session_id: session_id.to_string(),
                project_name: project_name.to_string(),
                project_parent,
                phase,
                summary: Some(summary.to_string()),
                observed_at: Some(observed_at),
                focus_hint: None,
                test_ping: None,
            },
            cwd: None,
            include_focus_hint: false,
        })
    }
}

fn is_valid_opencode_session_id(id: &str) -> bool {
    id.starts_with("ses") && id.len() >= 4 && is_valid_session_id(id)
}

// ---------------------------------------------------------------------------
// Shared Lifecycle Mapping & Sanitization Helpers
// ---------------------------------------------------------------------------

fn map_lifecycle_hook(
    host: ObservationHost,
    raw: &Map<String, Value>,
    now_ms: i64,
) -> Option<SessionObservationEventInput> {
    let event_name = raw.get("hook_event_name").and_then(Value::as_str)?;
    let tool_name = clean_summary_text(raw.get("tool_name").and_then(Value::as_str));

    let (phase, summary, event_kind) = match event_name {
        "SessionStart" | "UserPromptSubmit" => {
            (ObservationPhase::Thinking, "开始处理请求".to_string(), None)
        }
        "PreToolUse" | "PostToolUse" => {
            let asks_user = tool_name.as_deref() == Some("AskUserQuestion")
                || (host == ObservationHost::Codex
                    && tool_name.as_deref() == Some("request_user_input"));
            if event_name == "PreToolUse" && asks_user {
                (
                    ObservationPhase::WaitingInput,
                    "等待你回答问题".to_string(),
                    None,
                )
            } else {
                let text = match tool_name {
                    Some(t) => format!("使用工具 {t}"),
                    None => "执行工具中".to_string(),
                };
                (ObservationPhase::Working, text, None)
            }
        }
        "PostToolBatch" => {
            if host != ObservationHost::ClaudeCode {
                return None;
            }
            (
                ObservationPhase::Working,
                "工具批次结束，继续处理".to_string(),
                None,
            )
        }
        "PermissionRequest" => {
            let text = match tool_name {
                Some(t) => format!("等待确认 {t}"),
                None => "等待权限确认".to_string(),
            };
            (ObservationPhase::WaitingInput, text, None)
        }
        "Notification" => {
            if host != ObservationHost::ClaudeCode {
                return None;
            }
            let notif_type = raw.get("notification_type").and_then(Value::as_str)?;
            if !matches!(
                notif_type,
                "permission_prompt" | "elicitation_dialog" | "elicitation_url_dialog"
            ) {
                return None;
            }
            (
                ObservationPhase::WaitingInput,
                "等待你关注".to_string(),
                None,
            )
        }
        "Interrupt" => (ObservationPhase::Cancelled, "本轮已中断".to_string(), None),
        "Stop" => (ObservationPhase::Completed, "本轮任务已完成".to_string(), None),
        "StopFailure" => {
            if host != ObservationHost::ClaudeCode {
                return None;
            }
            (ObservationPhase::Failed, "本轮任务失败".to_string(), None)
        }
        "SessionEnd" => (
            ObservationPhase::Cancelled,
            "会话已结束".to_string(),
            Some(ObservationEventKind::SessionEnded),
        ),
        _ => return None,
    };

    let session_id = safe_session_id(raw.get("session_id").and_then(Value::as_str), host.as_str());
    let project_name = project_from_cwd(raw.get("cwd").and_then(Value::as_str));

    Some(SessionObservationEventInput {
        event_kind,
        host,
        source_id: None,
        profile_id: None,
        session_id,
        project_name,
        project_parent: None,
        phase,
        summary: Some(summary),
        observed_at: Some(now_ms),
        focus_hint: None,
        test_ping: None,
    })
}

/// 从工作目录提取受限项目显示名（不含路径分隔符或控制字符，最长 80 字符）。
pub fn project_from_cwd(cwd: Option<&str>) -> String {
    let Some(raw) = cwd.map(str::trim).filter(|s| !s.is_empty()) else {
        return "unknown-project".to_string();
    };
    let trimmed = raw.trim_end_matches(['/', '\\']);
    let base = trimmed
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
        .trim();
    // 排除纯盘符（如 `C:`）
    if base.len() == 2 && base.as_bytes()[0].is_ascii_alphabetic() && base.as_bytes()[1] == b':' {
        return "unknown-project".to_string();
    }
    let cleaned = sanitize_plain_text(base, 80);
    if cleaned.is_empty() {
        "unknown-project".to_string()
    } else {
        cleaned
    }
}

fn safe_session_id(raw: Option<&str>, prefix: &str) -> String {
    if let Some(s) = raw {
        let clean: String = s
            .trim()
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-') {
                    c
                } else {
                    '-'
                }
            })
            .take(160)
            .collect();
        if !clean.is_empty() {
            return clean;
        }
    }
    let short = Uuid::new_v4().simple().to_string();
    format!("{prefix}-{}", &short[..8])
}

pub(crate) fn clean_summary_text(raw: Option<&str>) -> Option<String> {
    let text = sanitize_plain_text(raw?, 120);
    if text.is_empty() {
        None
    } else {
        Some(text)
    }
}

fn parse_strict_iso_timestamp_ms(raw: &str) -> Option<i64> {
    // 严格要求 `YYYY-MM-DDTHH:MM:SS(.frac)?(Z|[+-]HH:MM)`
    let b = raw.as_bytes();
    if b.len() < 20
        || b[4] != b'-'
        || b[7] != b'-'
        || b[10] != b'T'
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    DateTime::parse_from_rfc3339(raw)
        .ok()
        .map(|dt| dt.timestamp_millis())
}

fn json_exact_i64(value: &Value) -> Option<i64> {
    if let Some(i) = value.as_i64() {
        return Some(i);
    }
    if let Some(u) = value.as_u64() {
        return i64::try_from(u).ok();
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&f) {
            return Some(f as i64);
        }
    }
    None
}

/// 为已解析 Hook 事件补充 `projectParent` 与可选内存态 `focusHint`。
pub fn enrich_hook_event(
    parsed: ParsedHookEvent,
    env: &CliEnv,
) -> SessionObservationEventInput {
    let mut event = parsed.event;
    if event.project_parent.is_none() {
        if let Some(cwd) = parsed.cwd.as_deref() {
            event.project_parent = observation_project_parent(cwd);
        }
    }
    if parsed.include_focus_hint && event.focus_hint.is_none() {
        event.focus_hint = detect_focus_hint(event.host, env);
    }
    event
}

/// 从本机环境变量与父进程 PID 推导内存态切窗线索（零子进程开销、不传路径）。
pub fn detect_focus_hint(host: ObservationHost, env: &CliEnv) -> Option<SessionFocusHint> {
    infer_focus_hint(host, |key| env.var(key), env.parent_pid())
}

// ---------------------------------------------------------------------------
// Command Entrypoints: `maneki hook`, `maneki opencode-event`, `maneki report`
// ---------------------------------------------------------------------------

/// `maneki hook <claude-code|codex|gemini-cli|copilot-cli|cursor> [--token-file <path>] [--maneki-managed] [notify-json]`
pub fn run_hook_command(args: &[String], env: &CliEnv) -> i32 {
    let host_arg = args.first().map(String::as_str).unwrap_or("");
    let Some(host) = ObservationHost::parse(host_arg).filter(|h| h.is_hook_host()) else {
        let hosts: Vec<&str> = HOOK_HOSTS.iter().map(|h| h.as_str()).collect();
        let _ = writeln!(io::stderr(), "用法：maneki hook <{}>", hosts.join("|"));
        return 2;
    };
    let parser = parser_for_host(host).expect("all HOOK_HOSTS have parsers");
    let _watchdog = ExitWatchdogGuard::arm(
        Duration::from_millis(HOOK_TIMEOUT_MS),
        parser.requires_empty_json_stdout(),
    );
    let mut stdout = io::stdout();
    execute_hook_with_io(host, &args[1..], env, None, &mut stdout)
}

/// 可注入 stdin/stdout 的同步 Hook 执行体（供单元测试与真实 CLI 共用，零 Tokio）。
pub fn execute_hook_with_io(
    host: ObservationHost,
    rest: &[String],
    env: &CliEnv,
    stdin_override: Option<&mut dyn Read>,
    stdout: &mut dyn Write,
) -> i32 {
    let Some(parser) = parser_for_host(host) else {
        return 2;
    };
    let diag = HookDiagnosticsStore::new(env.default_config_dir());

    let run = || -> Result<(), HookDropReason> {
        let (token_file_opt, positionals) =
            parse_hook_flags(rest).map_err(|()| HookDropReason::InvalidInput)?;

        let token_file = token_file_opt
            .or_else(|| env.non_empty_var("MANEKI_TOKEN_FILE").map(ToString::to_string))
            .ok_or(HookDropReason::MissingCredential)?;

        let max_pos = usize::from(parser.allows_positional_json());
        if positionals.len() > max_pos {
            return Err(HookDropReason::InvalidInput);
        }

        let raw_text = if let Some(pos) = positionals.first() {
            if pos.len() > HOOK_MAX_BYTES {
                return Err(HookDropReason::InputTooLarge);
            }
            pos.trim().to_string()
        } else {
            let read_res = match stdin_override {
                Some(reader) => read_bounded_reader(reader, HOOK_MAX_BYTES),
                None => read_bounded_stdin(HOOK_MAX_BYTES),
            };
            match read_res {
                Ok(BoundedRead::Text(text)) => text,
                Ok(BoundedRead::TooLarge) => return Err(HookDropReason::InputTooLarge),
                Err(_) => return Err(HookDropReason::InvalidInput),
            }
        };

        let parsed_val: Value =
            serde_json::from_str(&raw_text).map_err(|_| HookDropReason::InvalidInput)?;
        let Some(raw_obj) = parsed_val.as_object() else {
            return Err(HookDropReason::InvalidInput);
        };

        let fallback_cwd = env.current_dir().to_string_lossy();
        let Some(parsed_event) = parser.parse(raw_obj, env.now_utc_ms(), Some(&fallback_cwd))
        else {
            // 合法但无需上报的事件（如普通通知、子代理、bypassPermissions）：静默成功，不记丢弃。
            return Ok(());
        };

        let event = enrich_hook_event(parsed_event, env);
        let transport = SyncLoopbackTransport::from_token_file(
            Path::new(&token_file),
            env.runtime_url_override(),
            LoopbackTransportConfig::for_hook(),
        )
        .map_err(|_| HookDropReason::ReportFailed)?;
        let client = SyncManekiClient::new(transport);
        client
            .report_observation_event(&event)
            .map_err(|_| HookDropReason::ReportFailed)?;
        Ok(())
    };

    if let Err(reason) = run() {
        let _ = diag.record_drop(host, reason);
    }

    if parser.requires_empty_json_stdout() {
        let _ = stdout.write_all(b"{}\n");
        let _ = stdout.flush();
    }
    0
}

fn parse_hook_flags(args: &[String]) -> Result<(Option<String>, Vec<String>), ()> {
    let mut token_file: Option<String> = None;
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--token-file" => {
                let val = args.get(i + 1).ok_or(())?;
                token_file = Some(val.clone());
                i += 2;
            }
            "--maneki-managed" => {
                i += 1;
            }
            s if s.starts_with("--token-file=") => {
                token_file = Some(s["--token-file=".len()..].to_string());
                i += 1;
            }
            s if s.starts_with('-') => {
                // Codex notify JSON 参数绝不以 `-` 开头，未知开关视为非法输入
                return Err(());
            }
            other => {
                positionals.push(other.to_string());
                i += 1;
            }
        }
    }
    Ok((token_file, positionals))
}

/// `maneki opencode-event <token-file> <port>`（同步零 Tokio，静默退出 0）。
pub fn run_opencode_event_command(args: &[String], env: &CliEnv) -> i32 {
    let _watchdog = ExitWatchdogGuard::arm(Duration::from_millis(HOOK_TIMEOUT_MS), false);
    execute_opencode_event_with_io(args, env, None)
}

/// 可注入 stdin 的 `opencode-event` 执行体。
pub fn execute_opencode_event_with_io(
    args: &[String],
    env: &CliEnv,
    stdin_override: Option<&mut dyn Read>,
) -> i32 {
    let _ = (|| -> Option<()> {
        if args.len() != 2 {
            return None;
        }
        let token_file = &args[0];
        let port = parse_port_str(&args[1])?;
        if !is_absolute_path_str(token_file, env.is_windows()) {
            return None;
        }
        let file_name = Path::new(token_file).file_name()?.to_str()?;
        if !file_name.eq_ignore_ascii_case("opencode-watchdog.json") {
            return None;
        }

        let read_res = match stdin_override {
            Some(reader) => read_bounded_reader(reader, OPENCODE_EVENT_MAX_BYTES),
            None => read_bounded_stdin(OPENCODE_EVENT_MAX_BYTES),
        };
        let raw_text = match read_res {
            Ok(BoundedRead::Text(s)) if !s.is_empty() => s,
            _ => return None,
        };
        let parsed_val: Value = serde_json::from_str(&raw_text).ok()?;
        let raw_obj = parsed_val.as_object()?;
        let parsed_event = OpenCodeEventParser.parse(raw_obj, env.now_utc_ms(), None)?;

        let cred = PairedClientCredential::read_from_file(Path::new(token_file)).ok()?;
        if cred.name.as_deref() != Some("opencode-watchdog")
            || cred.scopes.len() != 1
            || cred.scopes[0] != "observe"
        {
            return None;
        }
        let base_url = format_loopback_base_url(port).ok()?;
        let transport = SyncLoopbackTransport::new(
            cred,
            Some(&base_url),
            LoopbackTransportConfig::for_hook(),
        )
        .ok()?;
        let client = SyncManekiClient::new(transport);
        let _ = client.report_observation_event(&parsed_event.event);
        Some(())
    })();
    0
}

/// `maneki report --host <host> --session <id> [--project <name>] --phase <phase> [--summary <text>] [--token-file <path>]`
pub fn run_report_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let mut host_str = "custom".to_string();
    let mut session: Option<String> = None;
    let mut project: Option<String> = None;
    let mut phase_str: Option<String> = None;
    let mut summary: Option<String> = None;
    let mut token_file: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let next = || args.get(i + 1).cloned();
        match flag {
            "--host" => {
                let Some(v) = next() else {
                    return report_usage(stderr);
                };
                host_str = v;
                i += 2;
            }
            "--session" => {
                let Some(v) = next() else {
                    return report_usage(stderr);
                };
                session = Some(v);
                i += 2;
            }
            "--project" => {
                let Some(v) = next() else {
                    return report_usage(stderr);
                };
                project = Some(v);
                i += 2;
            }
            "--phase" => {
                let Some(v) = next() else {
                    return report_usage(stderr);
                };
                phase_str = Some(v);
                i += 2;
            }
            "--summary" => {
                let Some(v) = next() else {
                    return report_usage(stderr);
                };
                summary = Some(v);
                i += 2;
            }
            "--token-file" => {
                let Some(v) = next() else {
                    return report_usage(stderr);
                };
                token_file = Some(v);
                i += 2;
            }
            _ => return report_usage(stderr),
        }
    }

    let Some(host) = ObservationHost::parse(&host_str) else {
        return report_usage(stderr);
    };
    let Some(session_id) = session.filter(|s| !s.is_empty()) else {
        return report_usage(stderr);
    };
    let Some(phase) = phase_str.as_deref().and_then(parse_phase) else {
        return report_usage(stderr);
    };

    let token_path = match token_file.or_else(|| {
        env.non_empty_var("MANEKI_TOKEN_FILE")
            .map(ToString::to_string)
    }) {
        Some(p) => p,
        None => {
            let _ = writeln!(
                stderr,
                "缺少环境变量 MANEKI_TOKEN_FILE（请先运行 maneki pair 获取凭证文件）"
            );
            return 1;
        }
    };

    let cwd_str = env.current_dir().to_string_lossy();
    let project_name = project
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| project_from_cwd(Some(&cwd_str)));

    let event = SessionObservationEventInput {
        event_kind: None,
        host,
        source_id: None,
        profile_id: None,
        session_id,
        project_name,
        project_parent: None,
        phase,
        summary: clean_summary_text(summary.as_deref()),
        observed_at: Some(env.now_utc_ms()),
        focus_hint: detect_focus_hint(host, env),
        test_ping: None,
    };

    let transport = match SyncLoopbackTransport::from_token_file(
        Path::new(&token_path),
        env.runtime_url_override(),
        LoopbackTransportConfig::default(),
    ) {
        Ok(t) => t,
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            return 1;
        }
    };
    let client = SyncManekiClient::new(transport);
    match client.report_observation_event(&event) {
        Ok(receipt) => {
            let out = serde_json::json!({
                "accepted": receipt.accepted,
                "session": receipt.session,
            });
            let _ = writeln!(stdout, "{out}");
            0
        }
        Err(err) => {
            let _ = writeln!(stderr, "{err}");
            1
        }
    }
}

fn parse_phase(s: &str) -> Option<ObservationPhase> {
    match s {
        "thinking" => Some(ObservationPhase::Thinking),
        "working" => Some(ObservationPhase::Working),
        "waiting_input" => Some(ObservationPhase::WaitingInput),
        "completed" => Some(ObservationPhase::Completed),
        "failed" => Some(ObservationPhase::Failed),
        "cancelled" => Some(ObservationPhase::Cancelled),
        _ => None,
    }
}

fn report_usage(stderr: &mut dyn Write) -> i32 {
    let hosts: Vec<&str> = OBSERVATION_HOSTS.iter().map(|h| h.as_str()).collect();
    let phases: Vec<&str> = OBSERVATION_PHASES.iter().map(|p| p.as_str()).collect();
    let _ = writeln!(
        stderr,
        "用法：maneki report --host <{}> --session <id> [--project <name>] --phase <{}> [--summary <text>]",
        hosts.join("|"),
        phases.join("|")
    );
    2
}
