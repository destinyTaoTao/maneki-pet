//! 安全边界、客户端权限范围、纯文本清洗与审计脱敏规则。

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// 客户端授权范围（兼容 v2 全部内部与外部 scope）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientScope {
    Admin,
    Desktop,
    Assistant,
    Settings,
    Notify,
    Observe,
    Express,
    Briefing,
    Remind,
}

impl ClientScope {
    /// 返回协议线格式字符串。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Desktop => "desktop",
            Self::Assistant => "assistant",
            Self::Settings => "settings",
            Self::Notify => "notify",
            Self::Observe => "observe",
            Self::Express => "express",
            Self::Briefing => "briefing",
            Self::Remind => "remind",
        }
    }

    /// 从字符串解析 scope。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "admin" => Some(Self::Admin),
            "desktop" => Some(Self::Desktop),
            "assistant" => Some(Self::Assistant),
            "settings" => Some(Self::Settings),
            "notify" => Some(Self::Notify),
            "observe" => Some(Self::Observe),
            "express" => Some(Self::Express),
            "briefing" => Some(Self::Briefing),
            "remind" => Some(Self::Remind),
            _ => None,
        }
    }

    /// 是否属于外部客户端允许申请的最小权限集合。
    pub const fn is_external(self) -> bool {
        matches!(
            self,
            Self::Observe | Self::Express | Self::Briefing | Self::Remind
        )
    }
}

/// 全部受支持的 scope 列表。
pub const ALL_SCOPES: &[ClientScope] = &[
    ClientScope::Admin,
    ClientScope::Desktop,
    ClientScope::Assistant,
    ClientScope::Settings,
    ClientScope::Notify,
    ClientScope::Observe,
    ClientScope::Express,
    ClientScope::Briefing,
    ClientScope::Remind,
];

/// 外部客户端可申请与桌面可撤销的 scope 集合。
pub const EXTERNAL_SCOPES: &[ClientScope] = &[
    ClientScope::Observe,
    ClientScope::Express,
    ClientScope::Briefing,
    ClientScope::Remind,
];

/// `maneki pair --preset` 预设权限映射。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ClientPreset {
    Watchdog,
    Bot,
    Full,
}

impl ClientPreset {
    /// 返回预设对应的外部 scope 列表。
    pub const fn scopes(self) -> &'static [ClientScope] {
        match self {
            Self::Watchdog => &[ClientScope::Observe],
            Self::Bot => &[
                ClientScope::Express,
                ClientScope::Briefing,
                ClientScope::Remind,
            ],
            Self::Full => EXTERNAL_SCOPES,
        }
    }

    /// 返回预设线名称。
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Watchdog => "watchdog",
            Self::Bot => "bot",
            Self::Full => "full",
        }
    }

    /// 解析预设名。
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "watchdog" => Some(Self::Watchdog),
            "bot" => Some(Self::Bot),
            "full" => Some(Self::Full),
            _ => None,
        }
    }
}

/// 校验客户端名称是否符合 `^[a-z0-9][a-z0-9_-]{0,47}$`。
pub fn is_valid_client_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 48 {
        return false;
    }
    let first = bytes[0];
    if !(first.is_ascii_lowercase() || first.is_ascii_digit()) {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_' || *b == b'-')
}

/// 检查 scope 列表是否包含目标权限。
pub fn has_scope(scopes: &[ClientScope], needed: ClientScope) -> bool {
    scopes.contains(&needed)
}

/// 检查 scope 列表是否包含任意一个目标权限。
pub fn has_any_scope(scopes: &[ClientScope], allowed: &[ClientScope]) -> bool {
    allowed.iter().any(|s| scopes.contains(s))
}

/// 桌面端仅允许撤销非 root 且全部权限均属于外部 scope（observe/express/briefing/remind）的客户端。
pub fn can_desktop_revoke(is_root: bool, target_scopes: &[ClientScope]) -> bool {
    !is_root && !target_scopes.is_empty() && target_scopes.iter().all(|s| s.is_external())
}

/// 管理员可撤销除安装根身份外的任何客户端。
pub fn can_admin_revoke(is_root: bool) -> bool {
    !is_root
}

/// 判断字符是否为控制字符（Cc）或双向/不可见格式控制字符（Cf / bidi override）。
pub fn is_control_or_bidi_char(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00AD}'
                | '\u{061C}'
                | '\u{180E}'
                | '\u{200B}'..='\u{200F}'
                | '\u{2028}'..='\u{202F}'
                | '\u{2060}'..='\u{206F}'
                | '\u{FEFF}'
                | '\u{FFF9}'..='\u{FFFB}'
        )
}

/// 判断字符串是否包含控制字符或双向覆盖字符。
pub fn contains_control_or_bidi(input: &str) -> bool {
    input.chars().any(is_control_or_bidi_char)
}

/// 移除所有控制字符与双向覆盖字符（保留正常可读文本）。
pub fn strip_control_and_bidi(input: &str) -> String {
    input
        .chars()
        .filter(|&c| !is_control_or_bidi_char(c))
        .collect()
}

/// 将外部文本规范化为单行纯文本：替换控制字符为空格、剥离 bidi/格式控制字符、合并连续空白并按字符上限截断。
pub fn sanitize_plain_text(input: &str, max_chars: usize) -> String {
    let mut cleaned = String::with_capacity(input.len().min(max_chars.saturating_mul(4)));
    let mut prev_space = true;
    let mut count = 0usize;

    for c in input.chars() {
        if count >= max_chars {
            break;
        }
        if c.is_control() || c.is_whitespace() {
            if !prev_space {
                cleaned.push(' ');
                prev_space = true;
                count += 1;
            }
            continue;
        }
        if is_control_or_bidi_char(c) {
            continue;
        }
        cleaned.push(c);
        prev_space = false;
        count += 1;
    }

    if cleaned.ends_with(' ') {
        cleaned.pop();
    }
    cleaned
}

/// 隐私审计敏感字段名白名单检测（大小写不敏感）。
pub fn is_sensitive_audit_key(key: &str) -> bool {
    let lower = key.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "token"
            | "tokenhash"
            | "token_hash"
            | "roottoken"
            | "root_token"
            | "apikey"
            | "api_key"
            | "key"
            | "secret"
            | "password"
            | "authorization"
            | "cookie"
            | "credential"
            | "credentials"
            | "bearer"
            | "ticket"
            | "pid"
            | "focushint"
            | "focus_hint"
            | "focuspidat"
            | "focus_pid_at"
            | "cwd"
            | "path"
            | "filepath"
            | "file_path"
            | "tokenfile"
            | "token_file"
            | "configdir"
            | "config_dir"
            | "message"
            | "body"
            | "prompt"
            | "content"
            | "summary"
            | "notes"
            | "text"
            | "rawoutput"
            | "raw_output"
            | "stdout"
            | "stderr"
            | "coordinates"
            | "lat"
            | "lon"
            | "latitude"
            | "longitude"
    )
}

/// 脱敏审计/诊断文本：剥离控制与 bidi 字符，屏蔽 Bearer 令牌、常见 API 密钥前缀及本地绝对路径。
pub fn redact_for_audit(input: &str) -> String {
    let clean = sanitize_plain_text(input, 256);
    if clean.is_empty() {
        return clean;
    }
    let tokens: Vec<&str> = clean.split(' ').collect();
    let mut out = Vec::with_capacity(tokens.len());
    let mut redact_next = false;

    for tok in tokens {
        if redact_next {
            out.push("[REDACTED]");
            redact_next = false;
            continue;
        }
        let lower = tok.to_ascii_lowercase();
        if lower == "bearer" {
            out.push("Bearer");
            redact_next = true;
            continue;
        }
        if looks_like_secret_token(tok) || looks_like_absolute_path(tok) {
            out.push("[REDACTED]");
        } else {
            out.push(tok);
        }
    }
    out.join(" ")
}

fn looks_like_secret_token(tok: &str) -> bool {
    let trimmed = tok.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']'));
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("sk-")
        || lower.starts_with("sk_")
        || lower.starts_with("or-")
        || lower.starts_with("ghp_")
        || lower.starts_with("gho_")
        || lower.starts_with("xoxb-")
        || lower.starts_with("aiza")
    {
        return trimmed.len() >= 12;
    }
    // 含 `key=` / `token=` / `secret=` 等键值对
    if let Some((k, v)) = trimmed.split_once('=') {
        let kl = k.to_ascii_lowercase();
        if (kl.contains("token") || kl.contains("secret") || kl.contains("key") || kl.contains("pass"))
            && !v.is_empty()
        {
            return true;
        }
    }
    // 极长纯 hex 或高熵 base64url 令牌（>= 32 字符且不含常见句读）
    if trimmed.len() >= 32
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && trimmed.bytes().any(|b| b.is_ascii_digit())
        && trimmed.bytes().any(|b| b.is_ascii_alphabetic())
        && !lower.starts_with("client-")
        && !lower.starts_with("maneki-ping-")
    {
        // 排除标准 UUID（允许保留会话或事件 UUID 标识本身时由调用方区分；审计文本中长高熵串脱敏）
        if !is_uuid_shape(trimmed) {
            return true;
        }
    }
    false
}

fn is_uuid_shape(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => true,
            _ => c.is_ascii_hexdigit(),
        })
}

fn looks_like_absolute_path(tok: &str) -> bool {
    let trimmed = tok.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | '(' | ')' | '[' | ']'));
    let bytes = trimmed.as_bytes();
    // Windows 盘符路径 C:\... 或 C:/...
    if bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/')
    {
        return true;
    }
    // UNC 路径 \\server\share
    if trimmed.starts_with(r"\\") && trimmed.len() > 2 {
        return true;
    }
    // Unix 用户或系统绝对路径（排除 URL 路径 /v1/...）
    if trimmed.starts_with("/Users/")
        || trimmed.starts_with("/home/")
        || trimmed.starts_with("/etc/")
        || trimmed.starts_with("/var/")
        || trimmed.starts_with("/tmp/")
        || trimmed.starts_with("/root/")
    {
        return true;
    }
    false
}

/// 递归脱敏 JSON 值：移除所有敏感字段键，并对保留字符串执行审计脱敏。
pub fn redact_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut clean = Map::new();
            for (k, v) in map {
                if is_sensitive_audit_key(k) {
                    continue;
                }
                clean.insert(k.clone(), redact_json_value(v));
            }
            Value::Object(clean)
        }
        Value::Array(items) => Value::Array(items.iter().map(redact_json_value).collect()),
        Value::String(s) => Value::String(redact_for_audit(s)),
        other => other.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn validates_scopes_presets_and_client_names() {
        assert_eq!(ClientPreset::Watchdog.scopes(), &[ClientScope::Observe]);
        assert_eq!(
            ClientPreset::Bot.scopes(),
            &[ClientScope::Express, ClientScope::Briefing, ClientScope::Remind]
        );
        assert_eq!(ClientPreset::Full.scopes(), EXTERNAL_SCOPES);

        assert!(is_valid_client_name("codex-watchdog"));
        assert!(is_valid_client_name("a"));
        assert!(is_valid_client_name("bot_01-local"));
        assert!(!is_valid_client_name(""));
        assert!(!is_valid_client_name("-bad"));
        assert!(!is_valid_client_name("UpperCase"));
        assert!(!is_valid_client_name(&"a".repeat(49)));
    }

    #[test]
    fn enforces_desktop_vs_admin_revocability() {
        assert!(can_desktop_revoke(false, &[ClientScope::Observe]));
        assert!(can_desktop_revoke(false, EXTERNAL_SCOPES));
        assert!(!can_desktop_revoke(true, &[ClientScope::Observe]));
        assert!(!can_desktop_revoke(false, &[]));
        assert!(!can_desktop_revoke(false, &[ClientScope::Desktop]));
        assert!(!can_desktop_revoke(false, &[ClientScope::Admin]));
        assert!(!can_desktop_revoke(
            false,
            &[ClientScope::Observe, ClientScope::Assistant]
        ));
        assert!(can_admin_revoke(false));
        assert!(!can_admin_revoke(true));
    }

    #[test]
    fn sanitizes_control_and_bidi_characters() {
        let dirty = "hello\u{202E}world\u{0000}\n\t  next\u{200B}line";
        assert!(contains_control_or_bidi(dirty));
        assert_eq!(sanitize_plain_text(dirty, 80), "helloworld nextline");
        assert_eq!(sanitize_plain_text("  你好\r\n世界  ", 3), "你好");
    }

    #[test]
    fn redacts_tokens_keys_paths_and_sensitive_json_fields() {
        let msg = r#"Bearer secret12345 failed for sk-ant-api03-abcdef123456 at C:\Users\alice\secret.json"#;
        let redacted = redact_for_audit(msg);
        assert!(!redacted.contains("secret12345"));
        assert!(!redacted.contains("sk-ant"));
        assert!(!redacted.contains("alice"));
        assert!(redacted.contains("[REDACTED]"));

        let payload = json!({
            "clientId": "client-abcdef012345",
            "token": "top-secret-token",
            "apiKey": "sk-1234567890123456",
            "focusHint": { "pid": 4242, "app": "vscode" },
            "message": "private reminder body",
            "host": "codex",
            "latencyMs": 12
        });
        let scrubbed = redact_json_value(&payload);
        assert_eq!(scrubbed.get("host"), Some(&json!("codex")));
        assert_eq!(scrubbed.get("latencyMs"), Some(&json!(12)));
        assert!(scrubbed.get("token").is_none());
        assert!(scrubbed.get("apiKey").is_none());
        assert!(scrubbed.get("focusHint").is_none());
        assert!(scrubbed.get("message").is_none());
    }
}
