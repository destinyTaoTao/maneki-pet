//! 原子 JSON 配置仓库、路径解析（标准 / 试用 / 便携模式）与 Hook 丢弃诊断标记。
//!
//! 完整兼容 v2：
//! - `config.json`（`schemaVersion: 1`）
//! - `usage-providers.json`（`version: 1`，密钥隔离与 `0o600` 原子替换）
//! - `native-preferences.json`（`version: 1`，≤ 64 KiB，白名单键 + v3 新增 3 键）
//! - `hook-diagnostics/<host>/<reason>`（零字节 mtime 标记文件，绝不记录路径或正文）

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use maneki_core::{
    contains_control_or_bidi, normalize_usage_provider_order, valid_date_only, AppearanceMode,
    DesktopMotionMode, ObservationHost, PetSize, UsageProviderConfigSummary, UsageProviderId,
    UsageRegion, API_USAGE_PROVIDERS, APPROVED_PACKS, DEFAULT_PACK_ID, DESKTOP_MOTION_MODES,
};

use crate::error::{StorageError, StorageResult};

/// 默认标准与便携模式回环端口。
pub const DEFAULT_PORT: u16 = 18100;

/// `--native-trial` 并行试用模式回环端口。
pub const TRIAL_PORT: u16 = 18110;

/// 标准模式应用目录标识。
pub const STANDARD_APP_DIR_NAME: &str = "com.manekipet.desktop";

/// 试用模式应用目录标识。
pub const TRIAL_APP_DIR_NAME: &str = "com.manekipet.desktop.trial";

/// 便携模式相邻标记文件名。
pub const PORTABLE_MARKER_FILE: &str = "maneki.portable";

/// `config.json` 文件体积上限（64 KiB）。
pub const MAX_RUNTIME_CONFIG_BYTES: u64 = 64 * 1024;

/// `usage-providers.json` 文件体积上限（64 KiB）。
pub const MAX_USAGE_PROVIDERS_BYTES: u64 = 64 * 1024;

/// `native-preferences.json` 文件体积上限（64 KiB，与 v2 `storage.mjs` 一致）。
pub const MAX_NATIVE_PREFERENCES_BYTES: u64 = 64 * 1024;

/// 单项桌面偏好值字符上限（8 KiB）。
pub const MAX_PREFERENCE_VALUE_BYTES: usize = 8192;

/// `maneki.position` 允许的绝对像素坐标上限。
const MAX_POSITION_COORD: i64 = 131_072;

/// JS `Number.MAX_SAFE_INTEGER`。
const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// `usageAlerts.shown` 单个来源保留的去重条目上限。
const MAX_ALERT_SHOWN_ENTRIES: usize = 64;

/// 当前 UTC 毫秒时间戳。
pub(crate) fn now_utc_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 将 UTC 毫秒时间戳格式化为 JS `toISOString()` 一致的 RFC3339 毫秒字符串。
pub(crate) fn format_utc_millis(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// 当前 UTC 时间的 RFC3339 毫秒字符串。
pub(crate) fn now_rfc3339() -> String {
    DateTime::<Utc>::from(SystemTime::now()).to_rfc3339_opts(SecondsFormat::Millis, true)
}

// ---------------------------------------------------------------------------
// 原子文件读写原语
// ---------------------------------------------------------------------------

/// 有界读取普通文件内容（拒绝目录与超限文件）。
pub fn read_bounded_file(path: &Path, max_bytes: u64) -> StorageResult<Vec<u8>> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() {
        return Err(StorageError::InvalidConfig(
            "expected a regular file".to_string(),
        ));
    }
    if meta.len() > max_bytes {
        return Err(StorageError::FileTooLarge {
            limit: max_bytes,
            actual: meta.len(),
        });
    }
    let file = File::open(path)?;
    let mut data = Vec::with_capacity((meta.len() as usize).min(max_bytes as usize));
    file.take(max_bytes + 1).read_to_end(&mut data)?;
    if data.len() as u64 > max_bytes {
        return Err(StorageError::FileTooLarge {
            limit: max_bytes,
            actual: data.len() as u64,
        });
    }
    Ok(data)
}

/// 原子写入文件：`独占创建临时文件 -> write_all -> sync_all -> 原子替换目标`。
///
/// - Windows：若目标已存在优先调用 `ReplaceFileW`（保留 ACL 并保证原子替换），回退 `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`。
/// - 非 Windows：以 `0o600` 创建私有临时文件后 `rename`。
/// - 任何错误均尽力清理本次创建的临时文件，不损坏既有目标文件。
pub fn atomic_write_bytes(path: &Path, bytes: &[u8], secret: bool) -> StorageResult<()> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    if !parent.as_os_str().is_empty() {
        ensure_dir(parent, secret)?;
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("maneki");
    let temp_path = parent.join(format!("{file_name}.tmp-{}", Uuid::new_v4()));

    let write_res = (|| -> StorageResult<()> {
        let mut temp_file = create_temp_file(&temp_path, secret)?;
        temp_file.write_all(bytes)?;
        temp_file.sync_all()?;
        drop(temp_file);
        replace_file_atomic(&temp_path, path)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_res
}

fn ensure_dir(dir: &Path, secret: bool) -> StorageResult<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = fs::DirBuilder::new();
        builder.recursive(true);
        if secret {
            builder.mode(0o700);
        }
        builder.create(dir)?;
    }
    #[cfg(not(unix))]
    {
        let _ = secret;
        fs::create_dir_all(dir)?;
    }
    Ok(())
}

fn create_temp_file(path: &Path, secret: bool) -> StorageResult<File> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(if secret { 0o600 } else { 0o644 });
    }
    #[cfg(not(unix))]
    {
        let _ = secret;
    }
    Ok(opts.open(path)?)
}

#[cfg(windows)]
pub(crate) fn replace_file_atomic(temp_path: &Path, target_path: &Path) -> StorageResult<()> {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        MoveFileExW, ReplaceFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
        REPLACEFILE_IGNORE_MERGE_ERRORS,
    };

    let to_wide = |p: &Path| -> Vec<u16> {
        OsStr::new(p)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };

    let temp_w = to_wide(temp_path);
    let target_w = to_wide(target_path);

    if target_path.exists() {
        // SAFETY: 两个路径均为以 NUL 结尾的合法 UTF-16 缓冲区，在调用期间有效。
        let replaced = unsafe {
            ReplaceFileW(
                PCWSTR::from_raw(target_w.as_ptr()),
                PCWSTR::from_raw(temp_w.as_ptr()),
                PCWSTR::null(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                None,
                None,
            )
        };
        if replaced.is_ok() {
            return Ok(());
        }
    }

    // SAFETY: 同上；`MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH` 在同卷上原子替换。
    unsafe {
        MoveFileExW(
            PCWSTR::from_raw(temp_w.as_ptr()),
            PCWSTR::from_raw(target_w.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    }
    .map_err(|err| StorageError::Io(std::io::Error::from_raw_os_error(err.code().0)))
}

#[cfg(not(windows))]
pub(crate) fn replace_file_atomic(temp_path: &Path, target_path: &Path) -> StorageResult<()> {
    fs::rename(temp_path, target_path)?;
    Ok(())
}

// ---------------------------------------------------------------------------
// DataPaths（标准 / 试用 / 便携模式路径解析）
// ---------------------------------------------------------------------------

/// 运行模式（对应 `/v1/assistant/diagnostics` 的 `mode` 字段）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunMode {
    Standard,
    Trial,
    Portable,
}

impl RunMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Trial => "trial",
            Self::Portable => "portable",
        }
    }
}

/// 统一数据目录与文件布局解析器。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPaths {
    pub mode: RunMode,
    pub config_dir: PathBuf,
    pub default_port: u16,
}

impl DataPaths {
    /// 检测可执行文件同目录是否存在 `maneki.portable` 便携标记文件。
    pub fn has_portable_marker(exe_dir: &Path) -> bool {
        exe_dir.join(PORTABLE_MARKER_FILE).is_file()
    }

    /// 按优先级解析配置目录与模式：
    /// 1. 显式 `override_config_dir`；
    /// 2. `--portable` 参数或同目录 `maneki.portable` 文件 -> `<exe_dir>/data`；
    /// 3. `--native-trial` -> `%APPDATA%/com.manekipet.desktop.trial`（端口 `18110`）；
    /// 4. 标准模式 -> `%APPDATA%/com.manekipet.desktop`（端口 `18100`）。
    pub fn resolve(
        exe_dir: Option<&Path>,
        portable_flag: bool,
        trial_flag: bool,
        override_config_dir: Option<&Path>,
    ) -> StorageResult<Self> {
        let is_portable =
            portable_flag || exe_dir.is_some_and(Self::has_portable_marker);

        if let Some(dir) = override_config_dir {
            let mode = if is_portable {
                RunMode::Portable
            } else if trial_flag {
                RunMode::Trial
            } else {
                RunMode::Standard
            };
            let default_port = if trial_flag && !is_portable {
                TRIAL_PORT
            } else {
                DEFAULT_PORT
            };
            return Ok(Self {
                mode,
                config_dir: dir.to_path_buf(),
                default_port,
            });
        }

        if is_portable {
            let base = exe_dir
                .map(Path::to_path_buf)
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from("."));
            return Ok(Self {
                mode: RunMode::Portable,
                config_dir: base.join("data"),
                default_port: DEFAULT_PORT,
            });
        }

        let app_root = default_app_data_root().ok_or_else(|| {
            StorageError::InvalidConfig("unable to resolve user app data directory".to_string())
        })?;

        if trial_flag {
            Ok(Self {
                mode: RunMode::Trial,
                config_dir: app_root.join(TRIAL_APP_DIR_NAME),
                default_port: TRIAL_PORT,
            })
        } else {
            Ok(Self {
                mode: RunMode::Standard,
                config_dir: app_root.join(STANDARD_APP_DIR_NAME),
                default_port: DEFAULT_PORT,
            })
        }
    }

    /// 以指定目录构造标准配置布局（便于测试与 CLI `--config-dir` 覆盖）。
    pub fn from_config_dir(config_dir: impl Into<PathBuf>, mode: RunMode) -> Self {
        let default_port = match mode {
            RunMode::Trial => TRIAL_PORT,
            RunMode::Standard | RunMode::Portable => DEFAULT_PORT,
        };
        Self {
            mode,
            config_dir: config_dir.into(),
            default_port,
        }
    }

    pub fn runtime_db(&self) -> PathBuf {
        self.config_dir.join("runtime.db")
    }

    pub fn runtime_lock(&self) -> PathBuf {
        self.config_dir.join("runtime.lock")
    }

    pub fn runtime_config(&self) -> PathBuf {
        self.config_dir.join("config.json")
    }

    pub fn usage_providers(&self) -> PathBuf {
        self.config_dir.join("usage-providers.json")
    }

    pub fn native_preferences(&self) -> PathBuf {
        self.config_dir.join("native-preferences.json")
    }

    pub fn root_token(&self) -> PathBuf {
        self.config_dir.join("root-token")
    }

    pub fn installation_json(&self) -> PathBuf {
        self.config_dir.join("installation.json")
    }

    pub fn clients_dir(&self) -> PathBuf {
        self.config_dir.join("clients")
    }

    pub fn client_credential(&self, name: &str) -> PathBuf {
        self.clients_dir().join(format!("{name}.json"))
    }

    pub fn hook_diagnostics_dir(&self) -> PathBuf {
        self.config_dir.join("hook-diagnostics")
    }

    /// 返回 alpha.8 WebView2 的只读 LevelDB 目录（仅标准模式有效；试用与便携模式跳过旧版导入）。
    pub fn legacy_webview_leveldb_dir(&self) -> Option<PathBuf> {
        if self.mode != RunMode::Standard {
            return None;
        }
        let local_app_data = std::env::var_os("LOCALAPPDATA")?;
        Some(
            PathBuf::from(local_app_data)
                .join(STANDARD_APP_DIR_NAME)
                .join("EBWebView")
                .join("Default")
                .join("Local Storage")
                .join("leveldb"),
        )
    }
}

fn default_app_data_root() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var_os("USERPROFILE")
                    .map(|p| PathBuf::from(p).join("AppData").join("Roaming"))
            })
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library").join("Application Support"))
    }
    #[cfg(all(not(windows), not(target_os = "macos")))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
}

// ---------------------------------------------------------------------------
// RuntimeConfigStore (`config.json`, schemaVersion: 1)
// ---------------------------------------------------------------------------

/// `config.json` 限额配置段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeLimits {
    pub proactive_daily_token_limit: u64,
    #[serde(default)]
    pub interactive_daily_token_limit: Option<u64>,
    pub max_notifications_per_hour: u32,
}

impl Default for RuntimeLimits {
    fn default() -> Self {
        Self {
            proactive_daily_token_limit: 100_000,
            interactive_daily_token_limit: None,
            max_notifications_per_hour: 30,
        }
    }
}

/// 历史兼容可选字段：外挂记忆配置（保留只读反序列化兼容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ExternalMemoryConfig {
    pub command: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub args: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub write_tool: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
}

/// 历史兼容可选字段：dsh 网关配置（`Debug` 脱敏隐藏 token）。
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DshGatewayConfig {
    pub base_url: String,
    pub token: String,
}

impl fmt::Debug for DshGatewayConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DshGatewayConfig")
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .finish()
    }
}

/// 历史兼容可选字段：broker 并发限额。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct BrokerConfig {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_running_per_workdir: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_queued_per_workdir: Option<u32>,
}

/// `config.json` v1 结构（未知字段严格拒绝）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RuntimeConfig {
    pub schema_version: u32,
    pub limits: RuntimeLimits,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub external_memory: Option<ExternalMemoryConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dsh: Option<DshGatewayConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub broker: Option<BrokerConfig>,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            schema_version: 1,
            limits: RuntimeLimits::default(),
            external_memory: None,
            dsh: None,
            broker: None,
        }
    }
}

impl RuntimeConfig {
    /// 严格校验版本与各项数值范围（对标 `packages/runtime/src/quota.ts`）。
    pub fn validate(&self) -> StorageResult<()> {
        if self.schema_version != 1 {
            return Err(StorageError::InvalidConfig(format!(
                "config schemaVersion {} is not supported (need 1); refusing to run",
                self.schema_version
            )));
        }
        if self.limits.proactive_daily_token_limit < 1 {
            return Err(StorageError::InvalidConfig(
                "limits.proactiveDailyTokenLimit must be >= 1".to_string(),
            ));
        }
        if let Some(interactive) = self.limits.interactive_daily_token_limit {
            if interactive < 1 {
                return Err(StorageError::InvalidConfig(
                    "limits.interactiveDailyTokenLimit must be >= 1".to_string(),
                ));
            }
        }
        if !(1..=1000).contains(&self.limits.max_notifications_per_hour) {
            return Err(StorageError::InvalidConfig(
                "limits.maxNotificationsPerHour must be between 1 and 1000".to_string(),
            ));
        }
        if let Some(ext) = &self.external_memory {
            if ext.command.trim().is_empty() || ext.command.len() > 2000 {
                return Err(StorageError::InvalidConfig(
                    "externalMemory.command must be non-empty (<= 2000 chars)".to_string(),
                ));
            }
            if let Some(args) = &ext.args {
                if args.iter().any(|a| a.len() > 2000) {
                    return Err(StorageError::InvalidConfig(
                        "externalMemory.args elements must be <= 2000 chars".to_string(),
                    ));
                }
            }
            for (name, field) in [
                ("searchTool", &ext.search_tool),
                ("writeTool", &ext.write_tool),
                ("providerId", &ext.provider_id),
            ] {
                if let Some(v) = field {
                    if v.is_empty() || v.len() > 100 {
                        return Err(StorageError::InvalidConfig(format!(
                            "externalMemory.{name} must be 1..=100 chars"
                        )));
                    }
                }
            }
        }
        if let Some(dsh) = &self.dsh {
            if !(dsh.base_url.starts_with("http://") || dsh.base_url.starts_with("https://"))
                || dsh.base_url.len() > 300
            {
                return Err(StorageError::InvalidConfig(
                    "dsh.baseUrl must be an http(s) URL (<= 300 chars)".to_string(),
                ));
            }
            if dsh.token.is_empty() || dsh.token.len() > 300 {
                return Err(StorageError::InvalidConfig(
                    "dsh.token must be a non-empty string (<= 300 chars)".to_string(),
                ));
            }
        }
        if let Some(broker) = &self.broker {
            if let Some(r) = broker.max_running_per_workdir {
                if !(1..=8).contains(&r) {
                    return Err(StorageError::InvalidConfig(
                        "broker.maxRunningPerWorkdir must be 1..=8".to_string(),
                    ));
                }
            }
            if let Some(q) = broker.max_queued_per_workdir {
                if !(1..=64).contains(&q) {
                    return Err(StorageError::InvalidConfig(
                        "broker.maxQueuedPerWorkdir must be 1..=64".to_string(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// `config.json` 原子仓库。
#[derive(Debug, Clone)]
pub struct RuntimeConfigStore {
    path: PathBuf,
}

impl RuntimeConfigStore {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            path: config_dir.as_ref().join("config.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 读取并严格校验 `config.json`；若不存在则原子写入默认配置并返回 `(config, true)`。
    pub fn load_or_create(&self) -> StorageResult<(RuntimeConfig, bool)> {
        if !self.path.exists() {
            let default = RuntimeConfig::default();
            self.save(&default)?;
            return Ok((default, true));
        }
        let cfg = self.load()?;
        Ok((cfg, false))
    }

    /// 读取并校验既有 `config.json`。
    pub fn load(&self) -> StorageResult<RuntimeConfig> {
        let bytes = read_bounded_file(&self.path, MAX_RUNTIME_CONFIG_BYTES)?;
        let config: RuntimeConfig = serde_json::from_slice(&bytes)
            .map_err(|e| StorageError::InvalidConfig(format!("invalid config.json: {e}")))?;
        config.validate()?;
        Ok(config)
    }

    /// 校验后原子落盘 `config.json`。
    pub fn save(&self, config: &RuntimeConfig) -> StorageResult<()> {
        config.validate()?;
        let mut encoded = serde_json::to_vec_pretty(config)?;
        encoded.push(b'\n');
        if encoded.len() as u64 > MAX_RUNTIME_CONFIG_BYTES {
            return Err(StorageError::FileTooLarge {
                limit: MAX_RUNTIME_CONFIG_BYTES,
                actual: encoded.len() as u64,
            });
        }
        atomic_write_bytes(&self.path, &encoded, true)
    }
}

// ---------------------------------------------------------------------------
// UsageProvidersStore (`usage-providers.json`, version: 1)
// ---------------------------------------------------------------------------

/// 持久化在 `usage-providers.json` 中的单个 API 平台密钥配置。
///
/// `Debug` 实现强制隐藏明文 `api_key`，避免意外进入日志。
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredUsageProviderConfig {
    pub api_key: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<UsageRegion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_balance: Option<f64>,
    pub updated_at: String,
}

impl fmt::Debug for StoredUsageProviderConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredUsageProviderConfig")
            .field("api_key", &"[REDACTED]")
            .field("region", &self.region)
            .field("target_balance", &self.target_balance)
            .field("updated_at", &self.updated_at)
            .finish()
    }
}

/// 更新 API 平台配置时的增量补丁。
#[derive(Clone, Default)]
pub struct UsageProviderConfigPatch {
    pub api_key: Option<String>,
    pub region: Option<UsageRegion>,
    /// `None` 表示不修改；`Some(None)` 表示清除目标余额；`Some(Some(v))` 表示设置目标余额。
    pub target_balance: Option<Option<f64>>,
}

impl fmt::Debug for UsageProviderConfigPatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageProviderConfigPatch")
            .field("api_key", &self.api_key.as_ref().map(|_| "[REDACTED]"))
            .field("region", &self.region)
            .field("target_balance", &self.target_balance)
            .finish()
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct UsageProvidersFile {
    version: u32,
    providers: BTreeMap<UsageProviderId, StoredUsageProviderConfig>,
}

/// 校验 API 密钥格式：`^[\x21-\x7e]{8,512}$`。
pub fn is_valid_api_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    (8..=512).contains(&bytes.len()) && bytes.iter().all(|&b| (0x21..=0x7e).contains(&b))
}

fn supports_region(provider: UsageProviderId) -> bool {
    matches!(provider, UsageProviderId::KimiCode | UsageProviderId::Glm)
}

fn supports_target_balance(provider: UsageProviderId) -> bool {
    matches!(provider, UsageProviderId::Deepseek)
}

fn usage_err(code: &'static str, status: u16) -> StorageError {
    StorageError::InvalidUsageConfig { code, status }
}

/// `usage-providers.json` 原子仓库（密钥隔离 + 单调 `updatedAt` + 损坏容错）。
#[derive(Debug)]
pub struct UsageProvidersStore {
    path: PathBuf,
    configs: BTreeMap<UsageProviderId, StoredUsageProviderConfig>,
    last_update_ms: i64,
    loaded_versions: HashSet<i64>,
}

impl UsageProvidersStore {
    /// 打开或初始化 `usage-providers.json`（损坏文件降级为空配置，不阻塞 Runtime 启动）。
    pub fn open(config_dir: impl AsRef<Path>) -> Self {
        let mut store = Self {
            path: config_dir.as_ref().join("usage-providers.json"),
            configs: BTreeMap::new(),
            last_update_ms: 0,
            loaded_versions: HashSet::new(),
        };
        store.load_best_effort(now_utc_ms());
        store
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 列出全部 4 个 API 平台的脱敏摘要（绝不含明文密钥）。
    pub fn list_summaries(&self) -> Vec<UsageProviderConfigSummary> {
        API_USAGE_PROVIDERS
            .iter()
            .map(|&p| self.summary(p))
            .collect()
    }

    /// 返回指定 API 平台的脱敏配置摘要。
    pub fn summary(&self, provider: UsageProviderId) -> UsageProviderConfigSummary {
        match self.configs.get(&provider) {
            None => UsageProviderConfigSummary {
                provider,
                configured: false,
                region: None,
                target_balance: None,
                updated_at: None,
            },
            Some(entry) => UsageProviderConfigSummary {
                provider,
                configured: true,
                region: entry.region,
                target_balance: entry.target_balance,
                updated_at: Some(entry.updated_at.clone()),
            },
        }
    }

    /// 仅限 Runtime 内部发起官方 HTTPS 查询时调用，绝不透传给桌面、审计或日志。
    pub fn get_secret(&self, provider: UsageProviderId) -> Option<StoredUsageProviderConfig> {
        self.configs.get(&provider).cloned()
    }

    /// 使用当前墙钟保存或更新指定 API 平台配置。
    pub fn set_config_now(
        &mut self,
        provider: UsageProviderId,
        patch: UsageProviderConfigPatch,
    ) -> StorageResult<UsageProviderConfigSummary> {
        self.set_config(provider, patch, now_utc_ms())
    }

    /// 保存或更新指定 API 平台配置（支持注入 `now_ms` 以实现确定性测试）。
    pub fn set_config(
        &mut self,
        provider: UsageProviderId,
        patch: UsageProviderConfigPatch,
        now_ms: i64,
    ) -> StorageResult<UsageProviderConfigSummary> {
        if !provider.is_api_provider() {
            return Err(usage_err("unsupported_provider", 400));
        }
        let existing = self.configs.get(&provider);

        let api_key = match patch.api_key {
            Some(raw) => {
                let trimmed = raw.trim();
                if !is_valid_api_key(trimmed) {
                    return Err(usage_err("invalid_api_key", 400));
                }
                trimmed.to_string()
            }
            None => existing
                .map(|e| e.api_key.clone())
                .ok_or_else(|| usage_err("api_key_required", 400))?,
        };

        let region = match patch.region {
            Some(r) => {
                if !supports_region(provider) {
                    return Err(usage_err("unsupported_region", 400));
                }
                Some(r)
            }
            None => {
                if let Some(prev) = existing.and_then(|e| e.region) {
                    Some(prev)
                } else if supports_region(provider) {
                    Some(UsageRegion::Auto)
                } else {
                    None
                }
            }
        };

        let target_balance = match patch.target_balance {
            Some(inner) => {
                if !supports_target_balance(provider) {
                    return Err(usage_err("unsupported_target_balance", 400));
                }
                match inner {
                    None => None,
                    Some(val) => {
                        if !val.is_finite() || val <= 0.0 || val > 1_000_000.0 {
                            return Err(usage_err("invalid_target_balance", 400));
                        }
                        let rounded = (val * 100.0).round() / 100.0;
                        Some(if rounded > 0.0 { rounded } else { val })
                    }
                }
            }
            None => existing.and_then(|e| e.target_balance),
        };

        if let Some(prev) = existing {
            if prev.api_key == api_key
                && prev.region == region
                && prev.target_balance == target_balance
            {
                // 同值提交仍须确认落盘成功，但不改变 updatedAt。
                self.save_map(&self.configs.clone())?;
                return Ok(self.summary(provider));
            }
        }

        let mut updated = now_ms.max(self.last_update_ms.saturating_add(1));
        while self.loaded_versions.contains(&updated) {
            updated = updated.saturating_add(1);
        }

        let next_entry = StoredUsageProviderConfig {
            api_key,
            region,
            target_balance,
            updated_at: format_utc_millis(updated),
        };
        let mut next_map = self.configs.clone();
        next_map.insert(provider, next_entry);
        self.save_map(&next_map)?;
        self.configs = next_map;
        self.last_update_ms = updated;
        Ok(self.summary(provider))
    }

    /// 原子移除指定 API 平台配置。
    pub fn delete_config(
        &mut self,
        provider: UsageProviderId,
    ) -> StorageResult<UsageProviderConfigSummary> {
        if !provider.is_api_provider() {
            return Err(usage_err("unsupported_provider", 400));
        }
        if self.configs.contains_key(&provider) {
            let mut next_map = self.configs.clone();
            next_map.remove(&provider);
            self.save_map(&next_map)?;
            self.configs = next_map;
        }
        Ok(self.summary(provider))
    }

    fn load_best_effort(&mut self, now_ms: i64) {
        if !self.path.exists() {
            return;
        }
        let Ok(bytes) = read_bounded_file(&self.path, MAX_USAGE_PROVIDERS_BYTES) else {
            return;
        };
        let Ok(raw_val) = serde_json::from_slice::<Value>(&bytes) else {
            return;
        };
        let Some(obj) = raw_val.as_object() else {
            return;
        };
        if obj.get("version").and_then(Value::as_u64) != Some(1) {
            return;
        }
        let Some(providers) = obj.get("providers").and_then(Value::as_object) else {
            return;
        };

        for (key, value) in providers {
            let Some(provider) = UsageProviderId::parse(key) else {
                continue;
            };
            if !provider.is_api_provider() {
                continue;
            }
            let Some(entry) = value.as_object() else {
                continue;
            };
            let Some(api_key) = entry.get("apiKey").and_then(Value::as_str) else {
                continue;
            };
            if !is_valid_api_key(api_key) {
                continue;
            }
            let region = if supports_region(provider) {
                let parsed = entry
                    .get("region")
                    .and_then(|v| serde_json::from_value::<UsageRegion>(v.clone()).ok())
                    .unwrap_or(UsageRegion::Auto);
                Some(parsed)
            } else {
                None
            };
            let target_balance = if supports_target_balance(provider) {
                entry
                    .get("targetBalance")
                    .and_then(Value::as_f64)
                    .filter(|&v| v.is_finite() && v > 0.0 && v <= 1_000_000.0)
            } else {
                None
            };
            let updated_ms = entry
                .get("updatedAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.timestamp_millis())
                .unwrap_or(now_ms);
            self.last_update_ms = self.last_update_ms.max(updated_ms.min(now_ms));
            self.loaded_versions.insert(updated_ms);
            self.configs.insert(
                provider,
                StoredUsageProviderConfig {
                    api_key: api_key.to_string(),
                    region,
                    target_balance,
                    updated_at: format_utc_millis(updated_ms),
                },
            );
        }
    }

    fn save_map(
        &self,
        providers: &BTreeMap<UsageProviderId, StoredUsageProviderConfig>,
    ) -> StorageResult<()> {
        let file = UsageProvidersFile {
            version: 1,
            providers: providers.clone(),
        };
        let mut encoded = serde_json::to_vec_pretty(&file)
            .map_err(|_| usage_err("usage_config_write_failed", 503))?;
        encoded.push(b'\n');
        if encoded.len() as u64 > MAX_USAGE_PROVIDERS_BYTES {
            return Err(usage_err("usage_config_write_failed", 503));
        }
        atomic_write_bytes(&self.path, &encoded, true)
            .map_err(|_| usage_err("usage_config_write_failed", 503))
    }
}

// ---------------------------------------------------------------------------
// NativePreferencesStore (`native-preferences.json`, version: 1, <= 64 KiB)
// ---------------------------------------------------------------------------

/// `native-preferences.json` 支持的全部白名单键常量。
pub mod pref_keys {
    pub const SELECTED_PACK: &str = "maneki.selectedPack";
    pub const DESKTOP_MOTION: &str = "maneki.desktopMotion";
    pub const MUSIC_DANCE: &str = "maneki.musicDance";
    pub const ALWAYS_ON_TOP: &str = "maneki.alwaysOnTop";
    pub const POSITION: &str = "maneki.position";
    pub const USAGE_PROVIDER_ORDER: &str = "maneki.usageProviderOrder";
    pub const LAST_HOUR: &str = "maneki.lastHour";
    pub const LAST_MORNING: &str = "maneki.lastMorning";

    // v3 新增 3 个规范化可选键（见 docs/architecture.md §10.2）
    pub const APPEARANCE_MODE: &str = "maneki.appearanceMode";
    pub const PET_SIZE: &str = "maneki.petSize";
    pub const ONBOARDING_COMPLETED: &str = "maneki.onboardingCompleted";

    /// 支持的用量告急偏好前缀（`maneki.<prefix>UsageAlerts` 与 `.shown`）。
    pub const USAGE_ALERT_PREFIXES: &[&str] = &[
        "codex",
        "claudeCode",
        "antigravity",
        "kimiCode",
        "glm",
        "deepseek",
        "openrouter",
    ];
}

/// 校验某个键名是否属于 `native-preferences.json` 白名单。
pub fn is_whitelisted_preference_key(key: &str) -> bool {
    if matches!(
        key,
        pref_keys::SELECTED_PACK
            | pref_keys::DESKTOP_MOTION
            | pref_keys::MUSIC_DANCE
            | pref_keys::ALWAYS_ON_TOP
            | pref_keys::POSITION
            | pref_keys::USAGE_PROVIDER_ORDER
            | pref_keys::LAST_HOUR
            | pref_keys::LAST_MORNING
            | pref_keys::APPEARANCE_MODE
            | pref_keys::PET_SIZE
            | pref_keys::ONBOARDING_COMPLETED
    ) {
        return true;
    }
    let Some(rest) = key.strip_prefix("maneki.") else {
        return false;
    };
    let base = rest.strip_suffix(".shown").unwrap_or(rest);
    let Some(provider_prefix) = base.strip_suffix("UsageAlerts") else {
        return false;
    };
    pref_keys::USAGE_ALERT_PREFIXES.contains(&provider_prefix)
}

/// 校验并规范化单项偏好值；非法键或非法值返回 `None`。
pub fn clean_preference_entry(key: &str, raw_value: &str) -> Option<String> {
    if raw_value.len() > MAX_PREFERENCE_VALUE_BYTES || !is_whitelisted_preference_key(key) {
        return None;
    }

    match key {
        pref_keys::SELECTED_PACK => {
            APPROVED_PACKS
                .contains(&raw_value)
                .then(|| raw_value.to_string())
        }
        pref_keys::DESKTOP_MOTION => DESKTOP_MOTION_MODES
            .iter()
            .any(|m| m.as_str() == raw_value)
            .then(|| raw_value.to_string()),
        pref_keys::MUSIC_DANCE
        | pref_keys::ALWAYS_ON_TOP
        | pref_keys::ONBOARDING_COMPLETED => {
            matches!(raw_value, "true" | "false").then(|| raw_value.to_string())
        }
        pref_keys::APPEARANCE_MODE => {
            matches!(raw_value, "auto" | "light" | "dark").then(|| raw_value.to_string())
        }
        pref_keys::PET_SIZE => {
            matches!(raw_value, "compact" | "standard" | "cozy").then(|| raw_value.to_string())
        }
        pref_keys::LAST_HOUR => is_valid_last_hour(raw_value).then(|| raw_value.to_string()),
        pref_keys::LAST_MORNING => valid_date_only(raw_value).then(|| raw_value.to_string()),
        pref_keys::USAGE_PROVIDER_ORDER => {
            let parsed: Value = serde_json::from_str(raw_value).ok()?;
            let arr = parsed.as_array()?;
            let items: Vec<String> = arr
                .iter()
                .filter_map(|v| v.as_str().map(ToString::to_string))
                .collect();
            let normalized = normalize_usage_provider_order(&items);
            let strs: Vec<&str> = normalized.iter().map(|p| p.as_str()).collect();
            serde_json::to_string(&strs).ok()
        }
        pref_keys::POSITION => {
            let parsed: Value = serde_json::from_str(raw_value).ok()?;
            let arr = parsed.as_array()?;
            if arr.len() != 2 {
                return None;
            }
            let x = json_exact_i64(&arr[0])?;
            let y = json_exact_i64(&arr[1])?;
            if x.abs() > MAX_POSITION_COORD || y.abs() > MAX_POSITION_COORD {
                return None;
            }
            serde_json::to_string(&[x, y]).ok()
        }
        other => {
            if other.ends_with(".shown") {
                clean_alert_shown_json(raw_value)
            } else {
                // `maneki.<provider>UsageAlerts`
                matches!(raw_value, "true" | "false").then(|| raw_value.to_string())
            }
        }
    }
}

fn is_valid_last_hour(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 13 || b[10] != b'-' {
        return false;
    }
    if !valid_date_only(&s[0..10]) {
        return false;
    }
    if !b[11].is_ascii_digit() || !b[12].is_ascii_digit() {
        return false;
    }
    let hour: u8 = s[11..13].parse().unwrap_or(99);
    hour <= 23
}

fn json_exact_i64(value: &Value) -> Option<i64> {
    if let Some(i) = value.as_i64() {
        return (-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&i).then_some(i);
    }
    if let Some(u) = value.as_u64() {
        return (u <= MAX_SAFE_INTEGER as u64).then_some(u as i64);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite()
            && f.fract() == 0.0
            && f >= -(MAX_SAFE_INTEGER as f64)
            && f <= MAX_SAFE_INTEGER as f64
        {
            return Some(f as i64);
        }
    }
    None
}

fn is_valid_alert_shown_key(key: &str) -> bool {
    let Some((prefix, suffix)) = key.rsplit_once(':') else {
        return false;
    };
    let prefix_chars = prefix.chars().count();
    if prefix_chars == 0 || prefix_chars > 180 || contains_control_or_bidi(prefix) {
        return false;
    }
    if suffix == "balance" {
        return true;
    }
    if let Some(period_num) = suffix.strip_prefix("period-") {
        return !period_num.is_empty() && period_num.bytes().all(|b| b.is_ascii_digit());
    }
    !suffix.is_empty() && suffix.bytes().all(|b| b.is_ascii_digit())
}

fn clean_alert_shown_json(raw: &str) -> Option<String> {
    let parsed: Value = serde_json::from_str(raw).ok()?;
    let arr = parsed.as_array()?;
    let mut valid: Vec<Value> = Vec::new();
    for entry in arr {
        let Some(pair) = entry.as_array() else {
            continue;
        };
        if pair.len() != 2 {
            continue;
        }
        let Some(k) = pair[0].as_str() else {
            continue;
        };
        if !is_valid_alert_shown_key(k) {
            continue;
        }
        let valid_ts = pair[1].is_null() || json_exact_i64(&pair[1]).is_some();
        if !valid_ts {
            continue;
        }
        valid.push(entry.clone());
    }
    if valid.len() > MAX_ALERT_SHOWN_ENTRIES {
        let drain = valid.len() - MAX_ALERT_SHOWN_ENTRIES;
        valid.drain(0..drain);
    }
    serde_json::to_string(&valid).ok()
}

/// 桌面白名单本地偏好模型（与 `native-preferences.json` v1 一一对应）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NativePreferences {
    pub version: u32,
    pub values: BTreeMap<String, String>,
}

impl Default for NativePreferences {
    fn default() -> Self {
        Self {
            version: 1,
            values: BTreeMap::new(),
        }
    }
}

impl NativePreferences {
    /// 从任意键值映射中按白名单过滤、校验并规范化构造 `NativePreferences`。
    pub fn from_raw_map<'a, I>(entries: I) -> Self
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let mut values = BTreeMap::new();
        for (k, v) in entries {
            if let Some(cleaned) = clean_preference_entry(k, v) {
                values.insert(k.to_string(), cleaned);
            }
        }
        Self { version: 1, values }
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// 校验并写入单个白名单偏好；若非法或值未改变则返回 `false`。
    pub fn set(&mut self, key: &str, raw_value: &str) -> bool {
        let Some(cleaned) = clean_preference_entry(key, raw_value) else {
            return false;
        };
        if self.values.get(key).map(String::as_str) == Some(cleaned.as_str()) {
            return false;
        }
        self.values.insert(key.to_string(), cleaned);
        true
    }

    pub fn remove(&mut self, key: &str) -> Option<String> {
        self.values.remove(key)
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn selected_pack(&self) -> &str {
        self.get(pref_keys::SELECTED_PACK)
            .filter(|v| APPROVED_PACKS.contains(v))
            .unwrap_or(DEFAULT_PACK_ID)
    }

    pub fn desktop_motion(&self) -> DesktopMotionMode {
        DesktopMotionMode::parse_or_default(self.get(pref_keys::DESKTOP_MOTION))
    }

    pub fn music_dance(&self) -> bool {
        self.get(pref_keys::MUSIC_DANCE) == Some("true")
    }

    pub fn always_on_top(&self) -> bool {
        self.get(pref_keys::ALWAYS_ON_TOP) != Some("false")
    }

    pub fn position(&self) -> Option<(i32, i32)> {
        let raw = self.get(pref_keys::POSITION)?;
        let arr: [i32; 2] = serde_json::from_str(raw).ok()?;
        Some((arr[0], arr[1]))
    }

    pub fn usage_provider_order(&self) -> Vec<UsageProviderId> {
        let empty: [&str; 0] = [];
        let Some(raw) = self.get(pref_keys::USAGE_PROVIDER_ORDER) else {
            return normalize_usage_provider_order(&empty);
        };
        let Ok(list) = serde_json::from_str::<Vec<String>>(raw) else {
            return normalize_usage_provider_order(&empty);
        };
        normalize_usage_provider_order(&list)
    }

    pub fn appearance_mode(&self) -> AppearanceMode {
        AppearanceMode::parse_or_default(self.get(pref_keys::APPEARANCE_MODE))
    }

    pub fn pet_size(&self) -> PetSize {
        PetSize::parse_or_default(self.get(pref_keys::PET_SIZE))
    }

    pub fn onboarding_completed(&self) -> Option<bool> {
        match self.get(pref_keys::ONBOARDING_COMPLETED) {
            Some("true") => Some(true),
            Some("false") => Some(false),
            _ => None,
        }
    }
}

/// `native-preferences.json` 原子仓库（强制 ≤ 64 KiB 上限与版本校验）。
#[derive(Debug, Clone)]
pub struct NativePreferencesStore {
    path: PathBuf,
}

impl NativePreferencesStore {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            path: config_dir.as_ref().join("native-preferences.json"),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 读取并按白名单清洗 `native-preferences.json`；文件不存在时返回 `Ok(None)`。
    pub fn load(&self) -> StorageResult<Option<NativePreferences>> {
        if !self.path.exists() {
            return Ok(None);
        }
        let bytes = read_bounded_file(&self.path, MAX_NATIVE_PREFERENCES_BYTES)?;
        let raw: Value = serde_json::from_slice(&bytes)
            .map_err(|e| StorageError::InvalidConfig(format!("invalid preferences json: {e}")))?;
        let Some(obj) = raw.as_object() else {
            return Err(StorageError::InvalidConfig(
                "native-preferences.json must be a JSON object".to_string(),
            ));
        };
        if obj.get("version").and_then(Value::as_u64) != Some(1) {
            return Err(StorageError::InvalidConfig(
                "unsupported native-preferences.json version".to_string(),
            ));
        }
        let Some(values_obj) = obj.get("values").and_then(Value::as_object) else {
            return Err(StorageError::InvalidConfig(
                "native-preferences.json missing object values".to_string(),
            ));
        };
        let mut cleaned = NativePreferences::default();
        for (k, v) in values_obj {
            if let Some(s) = v.as_str() {
                cleaned.set(k, s);
            }
        }
        Ok(Some(cleaned))
    }

    /// 按白名单清洗后校验 ≤ 64 KiB 并原子写回磁盘。
    pub fn save(&self, prefs: &NativePreferences) -> StorageResult<()> {
        let mut sanitized = NativePreferences::default();
        for (k, v) in &prefs.values {
            sanitized.set(k, v);
        }
        let encoded = serde_json::to_vec(&sanitized)?;
        if encoded.len() as u64 > MAX_NATIVE_PREFERENCES_BYTES {
            return Err(StorageError::FileTooLarge {
                limit: MAX_NATIVE_PREFERENCES_BYTES,
                actual: encoded.len() as u64,
            });
        }
        atomic_write_bytes(&self.path, &encoded, true)
    }
}

// ---------------------------------------------------------------------------
// HookDiagnosticsStore (`<configDir>/hook-diagnostics/<host>/<reason>`)
// ---------------------------------------------------------------------------

/// Hook 丢弃诊断原因枚举（与 `packages/cli/src/hook-diagnostics.ts` 一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookDropReason {
    InputTooLarge,
    InvalidInput,
    MissingCredential,
    ReportFailed,
}

impl HookDropReason {
    pub const ALL: &[Self] = &[
        Self::InputTooLarge,
        Self::InvalidInput,
        Self::MissingCredential,
        Self::ReportFailed,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InputTooLarge => "input_too_large",
            Self::InvalidInput => "invalid_input",
            Self::MissingCredential => "missing_credential",
            Self::ReportFailed => "report_failed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "input_too_large" => Some(Self::InputTooLarge),
            "invalid_input" => Some(Self::InvalidInput),
            "missing_credential" => Some(Self::MissingCredential),
            "report_failed" => Some(Self::ReportFailed),
            _ => None,
        }
    }
}

/// 最近一次 Hook 丢弃记录（对应 `--check --json` 与 `/v1/assistant/diagnostics` 的 `lastDrop`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HookDropRecord {
    pub at: String,
    pub reason: HookDropReason,
}

/// `<configDir>/hook-diagnostics/<host>/<reason>` 零字节标记文件仓库。
///
/// 并行 Hook 仅更新空文件的修改时间，无需锁或共享日志文件，也绝不写入路径或提示词正文。
#[derive(Debug, Clone)]
pub struct HookDiagnosticsStore {
    root: PathBuf,
}

impl HookDiagnosticsStore {
    pub fn new(config_dir: impl AsRef<Path>) -> Self {
        Self {
            root: config_dir.as_ref().join("hook-diagnostics"),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// 记录指定宿主与原因的丢弃标记（创建/刷新 0 字节文件 mtime）。
    pub fn record_drop(
        &self,
        host: ObservationHost,
        reason: HookDropReason,
    ) -> StorageResult<()> {
        self.record_drop_at(host, reason, SystemTime::now())
    }

    /// 记录指定时刻的丢弃标记（便于确定性测试）。
    pub fn record_drop_at(
        &self,
        host: ObservationHost,
        reason: HookDropReason,
        at: SystemTime,
    ) -> StorageResult<()> {
        let host_dir = self.root.join(host.as_str());
        ensure_dir(&host_dir, true)?;
        let marker_path = host_dir.join(reason.as_str());
        let mut opts = OpenOptions::new();
        opts.create(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(&marker_path)?;
        // 确保标记文件始终为 0 字节，绝不残留任何载荷。
        file.set_len(0)?;
        file.set_modified(at)?;
        Ok(())
    }

    /// 读取指定宿主最近一次 Hook 丢弃记录。
    pub fn latest_drop(&self, host: ObservationHost) -> StorageResult<Option<HookDropRecord>> {
        let host_dir = self.root.join(host.as_str());
        let mut latest: Option<(SystemTime, HookDropReason)> = None;
        for &reason in HookDropReason::ALL {
            let marker = host_dir.join(reason.as_str());
            match fs::metadata(&marker) {
                Ok(meta) => {
                    let modified = meta.modified()?;
                    if latest.map_or(true, |(prev, _)| modified > prev) {
                        latest = Some((modified, reason));
                    }
                }
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(StorageError::Io(err)),
            }
        }
        Ok(latest.map(|(at, reason)| HookDropRecord {
            at: DateTime::<Utc>::from(at).to_rfc3339_opts(SecondsFormat::Millis, true),
            reason,
        }))
    }

    /// 汇总多个宿主的最近丢弃记录（用于 `/v1/assistant/diagnostics`）。
    pub fn all_latest_drops(
        &self,
        hosts: &[ObservationHost],
    ) -> StorageResult<BTreeMap<String, Option<HookDropRecord>>> {
        let mut out = BTreeMap::new();
        for &host in hosts {
            out.insert(host.as_str().to_string(), self.latest_drop(host)?);
        }
        Ok(out)
    }
}
