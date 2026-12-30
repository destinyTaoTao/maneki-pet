//! 本地协议文件编解码器与严格安全边界校验：
//! - `installation.json` v1（≤ 8 KiB）
//! - `clients/<name>.json` / `desktop-client.json` / `assistant-client.json` / `dsh-client-<profile>.json`（≤ 4 KiB）
//! - `root-token` 原始 32 字节 base64url 文件
//! - `dsh` `--assistant` CLI 单行 JSON 控制回执（≤ 16 KiB）

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use maneki_core::contains_control_or_bidi;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::dto::DEFAULT_RUNTIME_PORT;
use crate::error::ProtocolError;
use crate::hmac::{generate_token, is_valid_client_id, is_valid_instance_id, is_valid_token};

/// `installation.json` v1 架构版本。
pub const INSTALLATION_SCHEMA_VERSION: u32 = 1;
/// `installation.json` v1 控制协议版本。
pub const INSTALLATION_PROTOCOL_VERSION: u32 = 1;
/// `installation.json` 文件大小上限（8 KiB）。
pub const MAX_INSTALLATION_FILE_BYTES: usize = 8 * 1024;
/// 已配对客户端凭证 JSON 文件大小上限（4 KiB）。
pub const MAX_CREDENTIAL_FILE_BYTES: usize = 4 * 1024;
/// `root-token` 文件大小上限（512 字节）。
pub const MAX_ROOT_TOKEN_FILE_BYTES: usize = 512;
/// `dsh` `--assistant` 单行 JSON 控制回执上限（16 KiB）。
pub const MAX_ASSISTANT_CONTROL_JSON_BYTES: usize = 16 * 1024;

// ---------------------------------------------------------------------------
// Strict Loopback URL Validation (`http://127.0.0.1:<port>`)
// ---------------------------------------------------------------------------

/// 严格校验本机回环 Runtime 地址，仅接受 `http://127.0.0.1:<port>`（可选末尾 `/`），
/// 拒绝 `localhost`、`0.0.0.0`、`[::1]`、`https://`、路径、查询串及无效端口。
pub fn parse_loopback_base_url(url: &str) -> Result<u16, ProtocolError> {
    let trimmed = url
        .strip_prefix("http://127.0.0.1:")
        .ok_or_else(|| ProtocolError::InvalidLoopbackUrl(url.to_string()))?;
    let port_str = trimmed.strip_suffix('/').unwrap_or(trimmed);
    if port_str.is_empty()
        || port_str.len() > 5
        || port_str.starts_with('0')
        || !port_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(ProtocolError::InvalidLoopbackUrl(url.to_string()));
    }
    let port: u16 = port_str
        .parse()
        .map_err(|_| ProtocolError::InvalidLoopbackUrl(url.to_string()))?;
    if port == 0 {
        return Err(ProtocolError::InvalidLoopbackUrl(url.to_string()));
    }
    Ok(port)
}

/// 构造规范的本机回环基础地址。
pub fn format_loopback_base_url(port: u16) -> Result<String, ProtocolError> {
    if port == 0 {
        return Err(ProtocolError::InvalidLoopbackUrl(
            "port 0 is not a valid runtime endpoint".to_string(),
        ));
    }
    Ok(format!("http://127.0.0.1:{port}"))
}

// ---------------------------------------------------------------------------
// `installation.json` v1 (≤ 8 KiB)
// ---------------------------------------------------------------------------

/// `%APPDATA%\com.manekipet.desktop\installation.json` v1 登记记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallationRecord {
    pub schema_version: u32,
    pub protocol_version: u32,
    pub executable: String,
}

impl InstallationRecord {
    /// 构造并校验 v1 登记记录。
    pub fn new(executable: impl Into<String>) -> Result<Self, ProtocolError> {
        let record = Self {
            schema_version: INSTALLATION_SCHEMA_VERSION,
            protocol_version: INSTALLATION_PROTOCOL_VERSION,
            executable: executable.into(),
        };
        record.validate()?;
        Ok(record)
    }

    /// 校验版本号与可执行文件绝对路径约束（必须为绝对 `.exe` 路径，无控制/bidi 字符或 `..`）。
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if self.schema_version != INSTALLATION_SCHEMA_VERSION {
            return Err(ProtocolError::InvalidFile(format!(
                "unsupported installation schemaVersion: {}",
                self.schema_version
            )));
        }
        if self.protocol_version != INSTALLATION_PROTOCOL_VERSION {
            return Err(ProtocolError::InvalidFile(format!(
                "unsupported installation protocolVersion: {}",
                self.protocol_version
            )));
        }
        if !is_valid_installation_executable(&self.executable) {
            return Err(ProtocolError::InvalidFile(
                "installation executable must be an absolute .exe path without traversal"
                    .to_string(),
            ));
        }
        Ok(())
    }

    /// 从有界字节切片解析并校验 `installation.json`。
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() > MAX_INSTALLATION_FILE_BYTES {
            return Err(ProtocolError::FileTooLarge {
                actual: bytes.len(),
                max: MAX_INSTALLATION_FILE_BYTES,
            });
        }
        let record: Self = serde_json::from_slice(bytes)?;
        record.validate()?;
        Ok(record)
    }

    /// 编码为紧凑 JSON 字节并校验不超过 8 KiB 上限。
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, ProtocolError> {
        self.validate()?;
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_INSTALLATION_FILE_BYTES {
            return Err(ProtocolError::FileTooLarge {
                actual: bytes.len(),
                max: MAX_INSTALLATION_FILE_BYTES,
            });
        }
        Ok(bytes)
    }

    /// 从磁盘安全读取 `installation.json`（先验普通文件与 ≤ 8 KiB 上限再解析）。
    pub fn read_from_file(path: &Path) -> Result<Self, ProtocolError> {
        let bytes = read_bounded_regular_file(path, MAX_INSTALLATION_FILE_BYTES)?;
        Self::from_json_bytes(&bytes)
    }

    /// 原子覆盖写入 `installation.json`（用于安装器与含 `uninstall.exe` 的正式安装修复）。
    pub fn write_atomic(&self, path: &Path) -> Result<(), ProtocolError> {
        let bytes = self.to_json_bytes()?;
        write_atomic_file(path, &bytes, false, true)
    }

    /// 仅在目标文件尚不存在时原子发布 `installation.json`（用于预览版首次启动，绝不抢占既有安装登记）。
    pub fn write_if_absent(&self, path: &Path) -> Result<bool, ProtocolError> {
        let bytes = self.to_json_bytes()?;
        write_if_absent_file(path, &bytes)
    }

    /// 仅当已登记的 `executable` 精确匹配 `expected_exe` 时删除 `installation.json`。
    pub fn unregister_if_matches(path: &Path, expected_exe: &Path) -> Result<bool, ProtocolError> {
        if !path.exists() {
            return Ok(false);
        }
        let record = Self::read_from_file(path)?;
        if Path::new(&record.executable) != expected_exe {
            return Ok(false);
        }
        fs::remove_file(path)?;
        Ok(true)
    }
}

/// 校验安装登记中的可执行文件路径是否为安全的绝对 `.exe` 路径。
pub fn is_valid_installation_executable(path: &str) -> bool {
    if path.is_empty() || path.len() > 2048 || contains_control_or_bidi(path) {
        return false;
    }
    let lower = path.to_ascii_lowercase();
    if !lower.ends_with(".exe") {
        return false;
    }
    // 禁止路径段内出现 `.` 或 `..`
    if path
        .split(['\\', '/'])
        .any(|segment| segment == "." || segment == "..")
    {
        return false;
    }
    let bytes = path.as_bytes();
    let is_windows_drive = bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/');
    let is_unix_abs = path.starts_with('/') && !path.starts_with("//");
    is_windows_drive || is_unix_abs
}

// ---------------------------------------------------------------------------
// `PairedClientCredential` (`clients/<name>.json`, etc., ≤ 4 KiB)
// ---------------------------------------------------------------------------

/// 已配对客户端凭证文件模型（对应 `clients/<name>.json`、`desktop-client.json`、
/// `assistant-client.json`、`dsh-client-<profile>.json`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PairedClientCredential {
    pub instance_id: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    pub token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
}

impl fmt::Debug for PairedClientCredential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PairedClientCredential")
            .field("instance_id", &self.instance_id)
            .field("client_id", &self.client_id)
            .field("name", &self.name)
            .field("scopes", &self.scopes)
            .field("token", &"[REDACTED]")
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl PairedClientCredential {
    /// 校验全部字段格式与回环 `baseUrl` 红线。
    pub fn validate(&self) -> Result<(), ProtocolError> {
        if !is_valid_instance_id(&self.instance_id) {
            return Err(ProtocolError::InvalidFile(
                "invalid instanceId in paired client credential".to_string(),
            ));
        }
        if !is_valid_client_id(&self.client_id) {
            return Err(ProtocolError::InvalidFile(
                "invalid clientId in paired client credential".to_string(),
            ));
        }
        if !is_valid_token(&self.token) {
            return Err(ProtocolError::InvalidFile(
                "invalid token in paired client credential".to_string(),
            ));
        }
        if let Some(name) = &self.name {
            if name.is_empty() || name.len() > 64 || contains_control_or_bidi(name) {
                return Err(ProtocolError::InvalidFile(
                    "invalid client name in paired client credential".to_string(),
                ));
            }
        }
        if self
            .scopes
            .iter()
            .any(|s| s.is_empty() || s.len() > 32 || contains_control_or_bidi(s))
        {
            return Err(ProtocolError::InvalidFile(
                "invalid scope entry in paired client credential".to_string(),
            ));
        }
        if let Some(url) = &self.base_url {
            parse_loopback_base_url(url)?;
        }
        Ok(())
    }

    /// 按 `override_base_url -> self.base_url -> http://127.0.0.1:18100` 解析并校验回环端口。
    pub fn resolve_port(&self, override_base_url: Option<&str>) -> Result<u16, ProtocolError> {
        if let Some(explicit) = override_base_url {
            return parse_loopback_base_url(explicit);
        }
        if let Some(saved) = self.base_url.as_deref() {
            return parse_loopback_base_url(saved);
        }
        Ok(DEFAULT_RUNTIME_PORT)
    }

    /// 从有界字节切片解析并校验客户端凭证。
    pub fn from_json_bytes(bytes: &[u8]) -> Result<Self, ProtocolError> {
        if bytes.len() > MAX_CREDENTIAL_FILE_BYTES {
            return Err(ProtocolError::FileTooLarge {
                actual: bytes.len(),
                max: MAX_CREDENTIAL_FILE_BYTES,
            });
        }
        let cred: Self = serde_json::from_slice(bytes)?;
        cred.validate()?;
        Ok(cred)
    }

    /// 序列化为格式化 JSON 并校验不超过 4 KiB 上限。
    pub fn to_json_bytes(&self) -> Result<Vec<u8>, ProtocolError> {
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(self)?;
        if bytes.len() > MAX_CREDENTIAL_FILE_BYTES {
            return Err(ProtocolError::FileTooLarge {
                actual: bytes.len(),
                max: MAX_CREDENTIAL_FILE_BYTES,
            });
        }
        Ok(bytes)
    }

    /// 安全读取已配对客户端凭证文件：
    /// - 明确拒绝 `root-token`（含符号链接指向 `root-token` 的情形）；
    /// - 仅允许普通文件且上限 4 KiB；
    /// - 强制校验 `instanceId`、`clientId`、`token` 及回环 `baseUrl`。
    pub fn read_from_file(path: &Path) -> Result<Self, ProtocolError> {
        if is_root_token_path(path) {
            return Err(ProtocolError::RootTokenRefused);
        }
        let canonical = fs::canonicalize(path)?;
        if is_root_token_path(&canonical) {
            return Err(ProtocolError::RootTokenRefused);
        }
        let bytes = read_bounded_regular_file(&canonical, MAX_CREDENTIAL_FILE_BYTES)?;
        Self::from_json_bytes(&bytes)
    }

    /// 以受限权限（Unix `0o600`）原子写入客户端凭证文件。
    pub fn write_atomic(&self, path: &Path) -> Result<(), ProtocolError> {
        if is_root_token_path(path) {
            return Err(ProtocolError::RootTokenRefused);
        }
        let bytes = self.to_json_bytes()?;
        write_atomic_file(path, &bytes, true, true)
    }
}

fn is_root_token_path(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("root-token"))
}

// ---------------------------------------------------------------------------
// `RootToken` & `RootTokenFile` (`root-token`)
// ---------------------------------------------------------------------------

/// 安装期随机根令牌封装（`Debug` 始终脱敏，防止误写入日志）。
#[derive(Clone, PartialEq, Eq)]
pub struct RootToken(String);

impl RootToken {
    /// 校验并构造根令牌。
    pub fn new(token: impl Into<String>) -> Result<Self, ProtocolError> {
        let token = token.into();
        if !is_valid_token(&token) {
            return Err(ProtocolError::InvalidFile(
                "root token must be 32..=256 base64url characters".to_string(),
            ));
        }
        Ok(Self(token))
    }

    /// 生成新的 32 字节密码学安全随机根令牌。
    pub fn generate() -> Self {
        Self(generate_token())
    }

    /// 借用明文令牌字符串（仅限鉴权与 HMAC 证明计算）。
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for RootToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RootToken(\"[REDACTED]\")")
    }
}

/// `root-token` 私有文件读写器（原始 32 字节 base64url + 换行，Unix `0o600` 原子替换）。
pub struct RootTokenFile;

impl RootTokenFile {
    /// 读取并校验 `root-token` 文件。
    pub fn read(path: &Path) -> Result<RootToken, ProtocolError> {
        let bytes = read_bounded_regular_file(path, MAX_ROOT_TOKEN_FILE_BYTES)?;
        let text = std::str::from_utf8(&bytes).map_err(|_| {
            ProtocolError::InvalidFile("root-token file is not valid UTF-8".to_string())
        })?;
        RootToken::new(text.trim())
    }

    /// 以受限权限（Unix `0o600`）原子写入 `root-token` 文件。
    pub fn write_atomic(path: &Path, token: &RootToken) -> Result<(), ProtocolError> {
        let payload = format!("{}\n", token.as_str());
        write_atomic_file(path, payload.as_bytes(), true, true)
    }
}

// ---------------------------------------------------------------------------
// `dsh` `--assistant` CLI Single-Line JSON Control Protocol
// ---------------------------------------------------------------------------

/// `maneki-desktop.exe --assistant <action> --client <profileId>` 控制动作枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssistantControlAction {
    Connect,
    Pair,
    Status,
    Show,
    Assistant,
    Quit,
    Register,
    Unregister,
}

impl AssistantControlAction {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Connect => "connect",
            Self::Pair => "pair",
            Self::Status => "status",
            Self::Show => "show",
            Self::Assistant => "assistant",
            Self::Quit => "quit",
            Self::Register => "register",
            Self::Unregister => "unregister",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "connect" => Some(Self::Connect),
            "pair" => Some(Self::Pair),
            "status" => Some(Self::Status),
            "show" => Some(Self::Show),
            "assistant" => Some(Self::Assistant),
            "quit" => Some(Self::Quit),
            "register" => Some(Self::Register),
            "unregister" => Some(Self::Unregister),
            _ => None,
        }
    }
}

/// `--assistant` 返回的 Runtime 运行态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AssistantRuntimeState {
    Ready,
    Stopped,
}

/// `dsh` `--assistant` 单行 JSON 控制回执（兼容 `assistant-control.ts` 与 `assistant_control.rs`）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AssistantControlResponse {
    State {
        state: AssistantRuntimeState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        token: Option<String>,
        #[serde(default, rename = "clientId", skip_serializing_if = "Option::is_none")]
        client_id: Option<String>,
    },
    Registered {
        registered: bool,
    },
    Unregistered {
        unregistered: bool,
    },
    Error {
        error: String,
    },
}

impl fmt::Debug for AssistantControlResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::State {
                state,
                token,
                client_id,
            } => f
                .debug_struct("State")
                .field("state", state)
                .field("token", &token.as_ref().map(|_| "[REDACTED]"))
                .field("client_id", client_id)
                .finish(),
            Self::Registered { registered } => f
                .debug_struct("Registered")
                .field("registered", registered)
                .finish(),
            Self::Unregistered { unregistered } => f
                .debug_struct("Unregistered")
                .field("unregistered", unregistered)
                .finish(),
            Self::Error { error } => f.debug_struct("Error").field("error", error).finish(),
        }
    }
}

impl AssistantControlResponse {
    /// 编码为单行 JSON 字符串（无换行符且 ≤ 16 KiB）。
    pub fn to_single_line_json(&self) -> Result<String, ProtocolError> {
        let json = serde_json::to_string(self)?;
        if json.len() > MAX_ASSISTANT_CONTROL_JSON_BYTES {
            return Err(ProtocolError::FileTooLarge {
                actual: json.len(),
                max: MAX_ASSISTANT_CONTROL_JSON_BYTES,
            });
        }
        if json.contains('\n') || json.contains('\r') {
            return Err(ProtocolError::InvalidFile(
                "control response must be a single line".to_string(),
            ));
        }
        Ok(json)
    }

    /// 解析单行 JSON 控制回执（上限 16 KiB）。
    pub fn from_single_line_json(raw: &str) -> Result<Self, ProtocolError> {
        let trimmed = raw.trim();
        if trimmed.len() > MAX_ASSISTANT_CONTROL_JSON_BYTES {
            return Err(ProtocolError::FileTooLarge {
                actual: trimmed.len(),
                max: MAX_ASSISTANT_CONTROL_JSON_BYTES,
            });
        }
        if trimmed.contains('\n') || trimmed.contains('\r') {
            return Err(ProtocolError::InvalidFile(
                "control response contains multiple lines".to_string(),
            ));
        }
        let parsed: Self = serde_json::from_str(trimmed)?;
        if let Self::State {
            token: Some(tok), ..
        } = &parsed
        {
            if !is_valid_token(tok) {
                return Err(ProtocolError::InvalidFile(
                    "invalid token in assistant control response".to_string(),
                ));
            }
        }
        if let Self::State {
            client_id: Some(cid),
            ..
        } = &parsed
        {
            if !is_valid_client_id(cid) {
                return Err(ProtocolError::InvalidFile(
                    "invalid clientId in assistant control response".to_string(),
                ));
            }
        }
        Ok(parsed)
    }
}

// ---------------------------------------------------------------------------
// Bounded & Atomic File Helpers
// ---------------------------------------------------------------------------

fn read_bounded_regular_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, ProtocolError> {
    let file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(ProtocolError::InvalidFile(
            "expected a regular file".to_string(),
        ));
    }
    if meta.len() > max_bytes as u64 {
        return Err(ProtocolError::FileTooLarge {
            actual: usize::try_from(meta.len()).unwrap_or(usize::MAX),
            max: max_bytes,
        });
    }
    let mut buf = Vec::with_capacity(meta.len() as usize);
    file.take((max_bytes as u64) + 1).read_to_end(&mut buf)?;
    if buf.len() > max_bytes {
        return Err(ProtocolError::FileTooLarge {
            actual: buf.len(),
            max: max_bytes,
        });
    }
    Ok(buf)
}

fn pending_sibling_path(path: &Path) -> Result<PathBuf, ProtocolError> {
    let parent = path.parent().ok_or_else(|| {
        ProtocolError::InvalidFile("target file path has no parent directory".to_string())
    })?;
    let file_name = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| ProtocolError::InvalidFile("invalid target file name".to_string()))?;
    Ok(parent.join(format!("{file_name}.{}.pending", Uuid::new_v4().simple())))
}

fn create_pending_file(
    pending: &Path,
    bytes: &[u8],
    restrictive_mode: bool,
) -> Result<(), ProtocolError> {
    if let Some(parent) = pending.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    if restrictive_mode {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = restrictive_mode;

    let mut file = opts.open(pending)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    Ok(())
}

fn write_atomic_file(
    path: &Path,
    bytes: &[u8],
    restrictive_mode: bool,
    replace: bool,
) -> Result<(), ProtocolError> {
    let pending = pending_sibling_path(path)?;
    create_pending_file(&pending, bytes, restrictive_mode)?;
    let rename_res = if replace {
        fs::rename(&pending, path)
    } else {
        fs::hard_link(&pending, path)
    };
    if let Err(err) = rename_res {
        let _ = fs::remove_file(&pending);
        return Err(ProtocolError::Io(err));
    }
    if !replace {
        let _ = fs::remove_file(&pending);
    }
    Ok(())
}

fn write_if_absent_file(path: &Path, bytes: &[u8]) -> Result<bool, ProtocolError> {
    let pending = pending_sibling_path(path)?;
    create_pending_file(&pending, bytes, false)?;
    let result = match fs::hard_link(&pending, path) {
        Ok(()) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(ProtocolError::Io(err)),
    };
    let _ = fs::remove_file(&pending);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_test_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("maneki-proto-{tag}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn loopback_url_strictly_allows_only_127_0_0_1_with_valid_port() {
        assert_eq!(parse_loopback_base_url("http://127.0.0.1:18100").unwrap(), 18100);
        assert_eq!(parse_loopback_base_url("http://127.0.0.1:18110/").unwrap(), 18110);
        assert_eq!(parse_loopback_base_url("http://127.0.0.1:1").unwrap(), 1);
        assert_eq!(parse_loopback_base_url("http://127.0.0.1:65535").unwrap(), 65535);

        for bad in [
            "http://localhost:18100",
            "http://0.0.0.0:18100",
            "http://[::1]:18100",
            "https://127.0.0.1:18100",
            "http://127.0.0.1:0",
            "http://127.0.0.1:65536",
            "http://127.0.0.1:018100",
            "http://127.0.0.1:18100/v1/health",
            "http://127.0.0.1:18100?x=1",
            "http://user@127.0.0.1:18100",
            "http://192.168.1.2:18100",
            "http://127.0.0.2:18100",
            "ws://127.0.0.1:18100",
        ] {
            assert!(
                matches!(
                    parse_loopback_base_url(bad),
                    Err(ProtocolError::InvalidLoopbackUrl(_))
                ),
                "expected rejection for {bad}"
            );
        }
    }

    #[test]
    fn installation_record_enforces_schema_size_and_atomic_registration() {
        let dir = temp_test_dir("install");
        let path = dir.join("installation.json");

        let rec = InstallationRecord::new(r"C:\Users\alice\AppData\Local\Maneki\maneki-desktop.exe")
            .unwrap();
        rec.write_atomic(&path).unwrap();
        let loaded = InstallationRecord::read_from_file(&path).unwrap();
        assert_eq!(loaded, rec);

        // write_if_absent 不抢占既有登记
        let preview = InstallationRecord::new(r"C:\Preview\maneki-desktop.exe").unwrap();
        assert!(!preview.write_if_absent(&path).unwrap());
        assert_eq!(InstallationRecord::read_from_file(&path).unwrap(), rec);

        // unregister_if_matches 只删除自身登记
        assert!(!InstallationRecord::unregister_if_matches(
            &path,
            Path::new(r"C:\Preview\maneki-desktop.exe")
        )
        .unwrap());
        assert!(path.exists());
        assert!(InstallationRecord::unregister_if_matches(
            &path,
            Path::new(r"C:\Users\alice\AppData\Local\Maneki\maneki-desktop.exe")
        )
        .unwrap());
        assert!(!path.exists());

        // 校验非法路径、版本号与 8 KiB 超限
        assert!(InstallationRecord::new("relative\\maneki.exe").is_err());
        assert!(InstallationRecord::new(r"C:\Maneki\..\evil\maneki.exe").is_err());
        assert!(InstallationRecord::new(r"C:\Maneki\maneki.bat").is_err());
        assert!(InstallationRecord::from_json_bytes(
            br#"{"schemaVersion":2,"protocolVersion":1,"executable":"C:\\a.exe"}"#
        )
        .is_err());
        assert!(InstallationRecord::from_json_bytes(
            br#"{"schemaVersion":1,"protocolVersion":2,"executable":"C:\\a.exe"}"#
        )
        .is_err());
        let oversized = vec![b' '; MAX_INSTALLATION_FILE_BYTES + 1];
        assert!(matches!(
            InstallationRecord::from_json_bytes(&oversized),
            Err(ProtocolError::FileTooLarge { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn paired_credential_enforces_size_loopback_and_refuses_root_token() {
        let dir = temp_test_dir("cred");
        let root_path = dir.join("root-token");
        let root = RootToken::generate();
        RootTokenFile::write_atomic(&root_path, &root).unwrap();
        assert_eq!(RootTokenFile::read(&root_path).unwrap(), root);
        assert_eq!(format!("{root:?}"), "RootToken(\"[REDACTED]\")");

        // 拒绝将 root-token 作为已配对客户端凭证读取
        assert!(matches!(
            PairedClientCredential::read_from_file(&root_path),
            Err(ProtocolError::RootTokenRefused)
        ));

        let cred_path = dir.join("clients").join("codex-watchdog.json");
        let cred = PairedClientCredential {
            instance_id: "rt-AbCdEf012345".to_string(),
            client_id: "client-0123456789ab".to_string(),
            name: Some("codex-watchdog".to_string()),
            scopes: vec!["observe".to_string()],
            token: "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string(),
            base_url: Some("http://127.0.0.1:18100".to_string()),
        };
        assert!(!format!("{cred:?}").contains("AAAAAAAA"));
        cred.write_atomic(&cred_path).unwrap();
        let loaded = PairedClientCredential::read_from_file(&cred_path).unwrap();
        assert_eq!(loaded, cred);
        assert_eq!(loaded.resolve_port(None).unwrap(), 18100);
        assert_eq!(loaded.resolve_port(Some("http://127.0.0.1:18110")).unwrap(), 18110);

        // 非回环 URL 拒绝
        let mut bad_url = cred.clone();
        bad_url.base_url = Some("http://0.0.0.0:18100".to_string());
        assert!(matches!(
            bad_url.validate(),
            Err(ProtocolError::InvalidLoopbackUrl(_))
        ));

        // 超过 4 KiB 拒绝
        let big_path = dir.join("clients").join("oversized.json");
        fs::write(&big_path, vec![b'a'; MAX_CREDENTIAL_FILE_BYTES + 1]).unwrap();
        assert!(matches!(
            PairedClientCredential::read_from_file(&big_path),
            Err(ProtocolError::FileTooLarge { .. })
        ));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn assistant_control_single_line_json_roundtrip() {
        let ready = AssistantControlResponse::State {
            state: AssistantRuntimeState::Ready,
            token: Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string()),
            client_id: Some("client-0123456789ab".to_string()),
        };
        assert!(!format!("{ready:?}").contains("AAAAAAAA"));
        let line = ready.to_single_line_json().unwrap();
        assert!(!line.contains('\n'));
        assert_eq!(
            AssistantControlResponse::from_single_line_json(&line).unwrap(),
            ready
        );

        let err = AssistantControlResponse::Error {
            error: "pairing_required".to_string(),
        };
        assert_eq!(
            err.to_single_line_json().unwrap(),
            r#"{"error":"pairing_required"}"#
        );
        assert_eq!(
            AssistantControlResponse::from_single_line_json(r#"{"state":"stopped"}"#).unwrap(),
            AssistantControlResponse::State {
                state: AssistantRuntimeState::Stopped,
                token: None,
                client_id: None,
            }
        );
        assert!(AssistantControlResponse::from_single_line_json("{\"state\":\"ready\"}\n{\"x\":1}")
            .is_err());
    }
}
