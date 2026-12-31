//! 由 `HostRegistry` 驱动的 Windows 只读宿主安装线索探测。
//!
//! 严格安全不变量（见 `docs/architecture.md §6`）：
//! - 宿主列表与探测规则 100% 来自 [`maneki_core::host_registry::HostRegistry`]，零重复硬编码；
//! - 仅检查 `PATH` 前 [`MAX_PATH_DIRS`]（64）项本地固定盘绝对目录与文档约定的用户配置目录；
//! - 逐级检查路径前缀，仅查文件元数据（`GetFileAttributesW`），跳过 UNC、扩展路径 `\\?\`、
//!   网络/映射/非固定盘、相对路径、含 `:` 的 ADS 路径、尾随点/空格以及任何重解析点/符号链接/目录联接；
//! - 绝不执行宿主二进制、绝不读取配置文件正文、绝不返回原始文件系统路径。

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Component, Path, PathBuf, Prefix};

use maneki_core::host_registry::{HostDetectionSpec, HostRegistry};
use serde::{Deserialize, Serialize};

/// 允许扫描的 `PATH` 目录数量硬上限。
pub const MAX_PATH_DIRS: usize = 64;

/// Windows 上视为可执行命令线索的固定扩展名列表。
pub const COMMAND_EXTENSIONS: &[&str] = &["exe", "cmd", "bat", "ps1"];

/// 单个宿主的只读安装线索等级。
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostDetectionHint {
    #[default]
    Unknown,
    Command,
    Settings,
}

/// 所有支持守夜探测宿主的线索映射（JSON 序列化为 `{"codex":"command","claude-code":"unknown",...}`）。
#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct HostDetectionMap(pub BTreeMap<String, HostDetectionHint>);

impl HostDetectionMap {
    /// 读取指定宿主 ID 的线索等级（未记录时返回 `Unknown`）。
    pub fn get(&self, host_id: &str) -> HostDetectionHint {
        self.0
            .get(host_id)
            .copied()
            .unwrap_or(HostDetectionHint::Unknown)
    }

    /// 返回内部有序映射引用。
    pub fn as_map(&self) -> &BTreeMap<String, HostDetectionHint> {
        &self.0
    }

    /// 消费封装并返回内部映射。
    pub fn into_inner(self) -> BTreeMap<String, HostDetectionHint> {
        self.0
    }

    /// 已包含的宿主数量。
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// 是否为空。
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// 使用内置 [`HostRegistry::builtin`] 执行只读守夜宿主探测。
pub fn detect_watchdog_hosts() -> HostDetectionMap {
    detect_watchdog_hosts_with_registry(&HostRegistry::builtin())
}

/// 使用指定 [`HostRegistry`] 执行只读守夜宿主探测（新增宿主无需修改本模块）。
pub fn detect_watchdog_hosts_with_registry(registry: &HostRegistry) -> HostDetectionMap {
    #[cfg(windows)]
    {
        native::detect_with_env(registry, |key| std::env::var_os(key))
    }
    #[cfg(not(windows))]
    {
        unknown_map(registry)
    }
}

#[cfg(not(windows))]
fn unknown_map(registry: &HostRegistry) -> HostDetectionMap {
    let mut map = BTreeMap::new();
    for spec in registry.watchdog_hosts() {
        if spec.detection.is_some() {
            map.insert(spec.id.clone(), HostDetectionHint::Unknown);
        }
    }
    HostDetectionMap(map)
}

/// 校验单个文件名（命令基名或配置文件名）不含路径分隔符、冒号、控制字符或相对穿越段。
fn is_safe_leaf_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && !name.ends_with(['.', ' '])
        && !name
            .chars()
            .any(|c| c.is_control() || matches!(c, '\\' | '/' | ':'))
}

/// 将相对路径字符串（使用 `/` 或 `\` 分隔）安全拼接到基础目录，拒绝穿越或非法段。
fn join_relative_segments(base: &Path, rel: &str) -> Option<PathBuf> {
    let mut path = base.to_path_buf();
    for segment in rel.split(['/', '\\']) {
        if segment.is_empty() {
            continue;
        }
        if !is_safe_leaf_name(segment) {
            return None;
        }
        path.push(segment);
    }
    Some(path)
}

/// 根据 `HostDetectionSpec` 解析该宿主约定的用户配置目录（仅构造路径，不访问磁盘）。
fn resolve_config_dir(
    spec: &HostDetectionSpec,
    env: &impl Fn(&str) -> Option<OsString>,
) -> Option<PathBuf> {
    let non_empty_dir = |key: &str| env(key).filter(|v| !v.is_empty()).map(PathBuf::from);
    let home = non_empty_dir("USERPROFILE");

    if let Some(env_var) = spec.config_env_var.as_deref() {
        if let Some(override_dir) = non_empty_dir(env_var) {
            return match spec.env_sub_dir.as_deref() {
                Some(sub) => join_relative_segments(&override_dir, sub),
                None => Some(override_dir),
            };
        }
    }

    if let Some(xdg_sub) = spec.xdg_sub_dir.as_deref() {
        if let Some(xdg_root) = non_empty_dir("XDG_CONFIG_HOME") {
            return join_relative_segments(&xdg_root, xdg_sub);
        }
    }

    let home_dir = home?;
    join_relative_segments(&home_dir, &spec.default_home_rel_dir)
}

/// 逐级核验是否为本地固定盘常规目录（无 UNC、无 `\\?\`、无相对路径、无重解析点）。
fn is_safe_local_dir(
    path: &Path,
    is_fixed_drive: &impl Fn(u8) -> bool,
    file_attrs: &impl Fn(&Path) -> u32,
    dir_flag: u32,
    reparse_flag: u32,
    invalid_attrs: u32,
) -> bool {
    let mut parts = path.components();
    let Some(Component::Prefix(prefix)) = parts.next() else {
        return false;
    };
    let Prefix::Disk(drive) = prefix.kind() else {
        return false;
    };
    if parts.next() != Some(Component::RootDir) || !is_fixed_drive(drive.to_ascii_uppercase()) {
        return false;
    }

    let mut current = PathBuf::from(prefix.as_os_str());
    current.push(r"\");

    for part in parts {
        let Component::Normal(name) = part else {
            return false;
        };
        let bytes = name.as_encoded_bytes();
        if bytes.is_empty() || bytes.contains(&b':') || matches!(bytes.last(), Some(b'.' | b' ')) {
            return false;
        }
        current.push(name);
        let flags = file_attrs(&current);
        if flags == invalid_attrs || (flags & reparse_flag) != 0 || (flags & dir_flag) == 0 {
            return false;
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn scan_registry(
    registry: &HostRegistry,
    env: impl Fn(&str) -> Option<OsString>,
    is_fixed_drive: impl Fn(u8) -> bool,
    file_attrs: impl Fn(&Path) -> u32,
    dir_flag: u32,
    reparse_flag: u32,
    invalid_attrs: u32,
) -> HostDetectionMap {
    let path_dirs: Vec<PathBuf> = std::env::split_paths(&env("PATH").unwrap_or_default())
        .take(MAX_PATH_DIRS)
        .filter(|dir| {
            is_safe_local_dir(
                dir,
                &is_fixed_drive,
                &file_attrs,
                dir_flag,
                reparse_flag,
                invalid_attrs,
            )
        })
        .collect();

    let is_regular_file = |path: &Path| {
        let flags = file_attrs(path);
        flags != invalid_attrs && (flags & (reparse_flag | dir_flag)) == 0
    };

    let mut results = BTreeMap::new();
    for host_spec in registry.watchdog_hosts() {
        let Some(det) = host_spec.detection.as_ref() else {
            continue;
        };

        let mut hint = HostDetectionHint::Unknown;

        'cmd_search: for cmd in &det.commands {
            if !is_safe_leaf_name(cmd) {
                continue;
            }
            for dir in &path_dirs {
                for ext in COMMAND_EXTENSIONS {
                    let candidate = dir.join(format!("{cmd}.{ext}"));
                    if is_regular_file(&candidate) {
                        hint = HostDetectionHint::Command;
                        break 'cmd_search;
                    }
                }
            }
        }

        if hint == HostDetectionHint::Unknown {
            if let Some(config_dir) = resolve_config_dir(det, &env) {
                if is_safe_local_dir(
                    &config_dir,
                    &is_fixed_drive,
                    &file_attrs,
                    dir_flag,
                    reparse_flag,
                    invalid_attrs,
                ) && det
                    .config_files
                    .iter()
                    .filter(|name| is_safe_leaf_name(name))
                    .any(|name| is_regular_file(&config_dir.join(name)))
                {
                    hint = HostDetectionHint::Settings;
                }
            }
        }

        results.insert(host_spec.id.clone(), hint);
    }

    HostDetectionMap(results)
}

#[cfg(windows)]
mod native {
    use super::{scan_registry, HostDetectionMap};
    use maneki_core::host_registry::HostRegistry;
    use std::ffi::OsString;
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        INVALID_FILE_ATTRIBUTES,
    };
    use windows::Win32::System::WindowsProgramming::DRIVE_FIXED;

    pub(super) fn detect_with_env(
        registry: &HostRegistry,
        env: impl Fn(&str) -> Option<OsString>,
    ) -> HostDetectionMap {
        scan_registry(
            registry,
            env,
            |drive| {
                let root = HSTRING::from(format!("{}:\\", drive as char));
                // SAFETY: `root` 为以 NUL 结尾的盘符根路径 `X:\`，只读查询驱动器类型。
                unsafe { GetDriveTypeW(&root) == DRIVE_FIXED }
            },
            |path| {
                let wide = HSTRING::from(path.as_os_str());
                // SAFETY: 只读查询文件属性元数据，不打开文件内容，不解析重解析目标。
                unsafe { GetFileAttributesW(&wide) }
            },
            FILE_ATTRIBUTE_DIRECTORY.0,
            FILE_ATTRIBUTE_REPARSE_POINT.0,
            INVALID_FILE_ATTRIBUTES,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use maneki_core::host_registry::{
        focus_spec_for_app, AgentHostSpec, HostCapabilities, HostSetupSpec,
    };
    use maneki_core::observation::FocusHintApp;
    use serde_json::json;

    const DIR_FLAG: u32 = 0x10;
    const REPARSE_FLAG: u32 = 0x400;
    const INVALID_ATTR: u32 = u32::MAX;

    #[test]
    fn scans_all_six_builtin_hosts_and_prefers_command_over_settings() {
        let reg = HostRegistry::builtin();
        let hints = scan_registry(
            &reg,
            |key| match key {
                "USERPROFILE" => Some(r"C:\用户".into()),
                "PATH" => Some(r#""C:\Tools 中文";C:\npm"#.into()),
                _ => None,
            },
            |drive| drive == b'C',
            |path| match path.to_str().unwrap() {
                r"C:\Tools 中文\codex.cmd"
                | r"C:\npm\claude.exe"
                | r"C:\npm\copilot.ps1"
                | r"C:\npm\opencode.cmd"
                | r"C:\用户\.cursor\hooks.json"
                | r"C:\用户\.gemini\settings.json"
                | r"C:\用户\.codex\config.toml" => 0,
                _ if path.extension().is_none() => DIR_FLAG,
                _ => INVALID_ATTR,
            },
            DIR_FLAG,
            REPARSE_FLAG,
            INVALID_ATTR,
        );

        assert_eq!(
            json!(hints),
            json!({
                "codex": "command",
                "claude-code": "command",
                "gemini-cli": "settings",
                "copilot-cli": "command",
                "cursor": "settings",
                "opencode": "command",
            })
        );
    }

    #[test]
    fn honors_host_specific_config_env_overrides_and_xdg_fallback() {
        let reg = HostRegistry::builtin();
        let hints = scan_registry(
            &reg,
            |key| match key {
                "USERPROFILE" => Some(r"C:\ignored".into()),
                "CODEX_HOME" => Some(r"D:\codex".into()),
                "CLAUDE_CONFIG_DIR" => Some(r"D:\claude".into()),
                "GEMINI_CLI_HOME" => Some(r"D:\home".into()),
                "XDG_CONFIG_HOME" => Some(r"D:\config".into()),
                "COPILOT_HOME" => Some(r"D:\copilot".into()),
                _ => None,
            },
            |drive| drive == b'D',
            |path| match path.to_str().unwrap() {
                r"D:\codex\config.toml"
                | r"D:\claude\settings.json"
                | r"D:\home\.gemini\settings.json"
                | r"D:\config\opencode\opencode.jsonc"
                | r"D:\copilot\config.json" => 0,
                _ if path.extension().is_none() => DIR_FLAG,
                _ => INVALID_ATTR,
            },
            DIR_FLAG,
            REPARSE_FLAG,
            INVALID_ATTR,
        );

        assert_eq!(
            json!(hints),
            json!({
                "codex": "settings",
                "claude-code": "settings",
                "gemini-cli": "settings",
                "copilot-cli": "settings",
                "cursor": "unknown",
                "opencode": "settings",
            })
        );
    }

    #[test]
    fn enforces_path_cap_64_and_rejects_unc_network_verbatim_and_reparse_paths() {
        let reg = HostRegistry::builtin();
        // 8 个前置项 + 56 个 "." = 恰好 64 项，第 65 项 `C:\ignored` 绝不允许被元数据探测。
        let path = [
            r"\\server\share",
            r"\\?\C:\tools",
            r"Z:\network",
            "relative",
            r"C:relative",
            r"C:\junction\bin",
            r"C:\tools",
            r"C:\.. \tools",
        ]
        .join(";")
            + &";.".repeat(56)
            + r";C:\ignored";

        let hints = scan_registry(
            &reg,
            |key| match key {
                "PATH" => Some(path.clone().into()),
                "CODEX_HOME" | "CLAUDE_CONFIG_DIR" | "GEMINI_CLI_HOME" | "COPILOT_HOME" => {
                    Some("relative".into())
                }
                _ => None,
            },
            |drive| drive == b'C',
            |path| match path.to_str().unwrap() {
                r"C:\junction" => DIR_FLAG | REPARSE_FLAG,
                r"C:\tools" | r"C:\tools\gemini.cmd" => DIR_FLAG,
                r"C:\tools\codex.exe" => REPARSE_FLAG,
                _ if path.parent() == Some(Path::new(r"C:\tools")) => INVALID_ATTR,
                _ => panic!("unexpected metadata query: {}", path.display()),
            },
            DIR_FLAG,
            REPARSE_FLAG,
            INVALID_ATTR,
        );

        assert_eq!(
            json!(hints),
            json!({
                "codex": "unknown",
                "claude-code": "unknown",
                "gemini-cli": "unknown",
                "copilot-cli": "unknown",
                "cursor": "unknown",
                "opencode": "unknown",
            })
        );
    }

    #[test]
    fn custom_registered_host_is_detected_without_modifying_host_detect() {
        let mut reg = HostRegistry::builtin();
        reg.register(AgentHostSpec {
            id: "windsurf-cli".into(),
            display_name: "Windsurf CLI".into(),
            capabilities: HostCapabilities {
                supports_waiting: true,
                supports_session_ended: false,
                supports_uuid_merge: false,
                supports_usage_push: false,
                is_hook_host: true,
                is_watchdog_host: true,
            },
            detection: Some(HostDetectionSpec {
                commands: vec!["windsurf".into()],
                config_env_var: None,
                env_sub_dir: None,
                xdg_sub_dir: None,
                default_home_rel_dir: ".windsurf".into(),
                config_files: vec!["hooks.json".into()],
            }),
            window_focus: focus_spec_for_app(FocusHintApp::Windsurf),
            setup: HostSetupSpec::DirectJson {
                config_env_var: None,
                default_rel_path: ".windsurf/hooks.json".into(),
                events: vec!["stop".into()],
                timeout_sec: 2,
                uses_exec_args: false,
                default_client_name: "windsurf-cli-watchdog".into(),
            },
        });

        let hints = scan_registry(
            &reg,
            |key| match key {
                "PATH" => Some(r"C:\bin".into()),
                _ => None,
            },
            |drive| drive == b'C',
            |path| match path.to_str().unwrap() {
                r"C:\bin" => DIR_FLAG,
                r"C:\bin\windsurf.exe" => 0,
                _ => INVALID_ATTR,
            },
            DIR_FLAG,
            REPARSE_FLAG,
            INVALID_ATTR,
        );

        assert_eq!(hints.get("windsurf-cli"), HostDetectionHint::Command);
        assert_eq!(hints.get("codex"), HostDetectionHint::Unknown);
    }

    #[cfg(windows)]
    #[test]
    fn reads_real_windows_metadata_on_isolated_temp_fixture_dir() {
        let unique = format!(
            "maneki-host-detect-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir(&dir).unwrap();
        let command = dir.join("copilot.bat");
        let settings = dir.join("config.toml");
        std::fs::write(&command, []).unwrap();
        std::fs::write(&settings, []).unwrap();

        let reg = HostRegistry::builtin();
        let hints = native::detect_with_env(&reg, |key| match key {
            "PATH" => Some(std::env::join_paths([&dir]).unwrap()),
            "CODEX_HOME" => Some(dir.as_os_str().to_owned()),
            _ => None,
        });

        let _ = std::fs::remove_file(command);
        let _ = std::fs::remove_file(settings);
        let _ = std::fs::remove_dir(dir);

        assert_eq!(hints.get("codex"), HostDetectionHint::Settings);
        assert_eq!(hints.get("copilot-cli"), HostDetectionHint::Command);
        assert_eq!(hints.get("claude-code"), HostDetectionHint::Unknown);
        assert_eq!(hints.get("gemini-cli"), HostDetectionHint::Unknown);
        assert_eq!(hints.get("cursor"), HostDetectionHint::Unknown);
        assert_eq!(hints.get("opencode"), HostDetectionHint::Unknown);
    }

    #[cfg(windows)]
    #[test]
    fn real_windows_scan_rejects_unc_and_ignores_temp_dir_beyond_64_path_entries() {
        let unique = format!(
            "maneki-host-cap64-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir(&dir).unwrap();
        let cmd = dir.join("codex.exe");
        std::fs::write(&cmd, []).unwrap();

        let mut entries: Vec<PathBuf> = vec![PathBuf::from(r"\\nonexistent-unc-host\share")];
        entries.extend((0..63).map(|_| PathBuf::from(".")));
        entries.push(dir.clone()); // 第 65 项，应被 64 项上限截断

        let reg = HostRegistry::builtin();
        let hints = native::detect_with_env(&reg, |key| match key {
            "PATH" => Some(std::env::join_paths(&entries).unwrap()),
            _ => None,
        });

        let _ = std::fs::remove_file(cmd);
        let _ = std::fs::remove_dir(dir);

        assert_eq!(hints.get("codex"), HostDetectionHint::Unknown);
    }
}
