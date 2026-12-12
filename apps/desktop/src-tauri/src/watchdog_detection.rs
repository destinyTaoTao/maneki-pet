use serde::Serialize;

#[derive(Default, Serialize)]
#[serde(rename_all = "lowercase")]
enum Hint {
    #[default]
    Unknown,
    Command,
    Settings,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) struct HostHints {
    codex: Hint,
    claude_code: Hint,
    gemini_cli: Hint,
    copilot_cli: Hint,
    cursor: Hint,
    opencode: Hint,
}

#[tauri::command]
pub(crate) async fn detect_watchdog_hosts() -> HostHints {
    #[cfg(windows)]
    {
        tauri::async_runtime::spawn_blocking(|| local::detect(|key| std::env::var_os(key)))
            .await
            .unwrap_or_default()
    }
    #[cfg(not(windows))]
    {
        HostHints::default()
    }
}

#[cfg(windows)]
mod local {
    use super::{Hint, HostHints};
    use std::ffi::OsString;
    use std::path::{Component, Path, PathBuf, Prefix};
    use windows::core::HSTRING;
    use windows::Win32::Storage::FileSystem::{
        GetDriveTypeW, GetFileAttributesW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        INVALID_FILE_ATTRIBUTES,
    };
    use windows::Win32::System::WindowsProgramming::DRIVE_FIXED;

    pub(super) fn detect(env: impl Fn(&str) -> Option<OsString>) -> HostHints {
        scan(
            env,
            |drive| {
                let root = HSTRING::from(format!("{}:\\", drive as char));
                unsafe { GetDriveTypeW(&root) == DRIVE_FIXED }
            },
            |path| unsafe { GetFileAttributesW(&HSTRING::from(path.as_os_str())) },
        )
    }

    // 逐级检查，避免直接对 UNC、映射盘或目录联接下的文件发起查询。
    fn local_dir(path: &Path, fixed: &impl Fn(u8) -> bool, attrs: &impl Fn(&Path) -> u32) -> bool {
        let mut parts = path.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            return false;
        };
        let Prefix::Disk(drive) = prefix.kind() else {
            return false;
        };
        if parts.next() != Some(Component::RootDir) || !fixed(drive) {
            return false;
        }
        let mut dir = PathBuf::from(prefix.as_os_str()).join(r"\");
        for part in parts {
            let Component::Normal(name) = part else {
                return false;
            };
            let bytes = name.as_encoded_bytes();
            if bytes.contains(&b':') || matches!(bytes.last(), Some(b'.' | b' ')) {
                return false;
            }
            dir.push(name);
            let flags = attrs(&dir);
            if flags == INVALID_FILE_ATTRIBUTES
                || flags & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
                || flags & FILE_ATTRIBUTE_DIRECTORY.0 == 0
            {
                return false;
            }
        }
        true
    }

    fn scan(
        env: impl Fn(&str) -> Option<OsString>,
        fixed: impl Fn(u8) -> bool,
        attrs: impl Fn(&Path) -> u32,
    ) -> HostHints {
        let dirs: Vec<_> = std::env::split_paths(&env("PATH").unwrap_or_default())
            .take(64)
            .filter(|dir| local_dir(dir, &fixed, &attrs))
            .collect();
        let file = |path: &Path| {
            let flags = attrs(path);
            flags != INVALID_FILE_ATTRIBUTES
                && flags & (FILE_ATTRIBUTE_REPARSE_POINT.0 | FILE_ATTRIBUTE_DIRECTORY.0) == 0
        };
        let directory = |key: &str| env(key).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = directory("USERPROFILE");
        let under_home = |folder: &str| home.as_ref().map(|dir| dir.join(folder));
        let base = |key, default| directory(key).or_else(|| under_home(default));
        let hint = |command: &str, dir: Option<PathBuf>, settings: &[&str]| {
            for dir in &dirs {
                for ext in ["exe", "cmd", "bat", "ps1"] {
                    if file(&dir.join(command).with_extension(ext)) {
                        return Hint::Command;
                    }
                }
            }
            if let Some(dir) = dir {
                if local_dir(&dir, &fixed, &attrs)
                    && settings.iter().any(|name| file(&dir.join(name)))
                {
                    return Hint::Settings;
                }
            }
            Hint::Unknown
        };
        let opencode = directory("OPENCODE_CONFIG_DIR")
            .or_else(|| base("XDG_CONFIG_HOME", ".config").map(|dir| dir.join("opencode")));
        HostHints {
            codex: hint("codex", base("CODEX_HOME", ".codex"), &["config.toml"]),
            claude_code: hint(
                "claude",
                base("CLAUDE_CONFIG_DIR", ".claude"),
                &["settings.json"],
            ),
            gemini_cli: hint(
                "gemini",
                base("GEMINI_CLI_HOME", "").map(|dir| dir.join(".gemini")),
                &["settings.json"],
            ),
            copilot_cli: hint(
                "copilot",
                base("COPILOT_HOME", ".copilot"),
                &["config.json"],
            ),
            cursor: hint("cursor", under_home(".cursor"), &["hooks.json"]),
            opencode: hint("opencode", opencode, &["opencode.json", "opencode.jsonc"]),
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use serde_json::json;

        #[test]
        fn reads_real_windows_attributes_in_an_isolated_directory() {
            let dir = std::env::temp_dir().join(format!("maneki 检测-{}", std::process::id()));
            std::fs::create_dir(&dir).unwrap();
            let command = dir.join("copilot.bat");
            let settings = dir.join("config.toml");
            std::fs::write(&command, []).unwrap();
            std::fs::write(&settings, []).unwrap();
            let hints = detect(|key| match key {
                "PATH" => Some(std::env::join_paths([&dir]).unwrap()),
                "CODEX_HOME" => Some(dir.as_os_str().to_owned()),
                _ => None,
            });
            std::fs::remove_file(command).unwrap();
            std::fs::remove_file(settings).unwrap();
            std::fs::remove_dir(dir).unwrap();
            assert_eq!(
                json!(hints),
                json!({"codex": "settings", "claude-code": "unknown", "gemini-cli": "unknown", "copilot-cli": "command", "cursor": "unknown", "opencode": "unknown"})
            );
        }

        #[test]
        fn returns_only_hints_and_prefers_commands_over_default_settings() {
            let hints = scan(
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
                    _ if path.extension().is_none() => FILE_ATTRIBUTE_DIRECTORY.0,
                    _ => INVALID_FILE_ATTRIBUTES,
                },
            );
            assert_eq!(
                json!(hints),
                json!({"codex": "command", "claude-code": "command", "gemini-cli": "settings", "copilot-cli": "command", "cursor": "settings", "opencode": "command"})
            );
        }

        #[test]
        fn uses_host_specific_config_directories() {
            let hints = scan(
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
                    _ if path.extension().is_none() => FILE_ATTRIBUTE_DIRECTORY.0,
                    _ => INVALID_FILE_ATTRIBUTES,
                },
            );
            assert_eq!(
                json!(hints),
                json!({"codex": "settings", "claude-code": "settings", "gemini-cli": "settings", "copilot-cli": "settings", "cursor": "unknown", "opencode": "settings"})
            );
        }

        #[test]
        fn skips_nonlocal_and_redirected_paths_and_stops_at_the_path_limit() {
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
            let hints = scan(
                |key| match key {
                    "PATH" => Some(path.clone().into()),
                    "CODEX_HOME" | "CLAUDE_CONFIG_DIR" | "GEMINI_CLI_HOME" | "COPILOT_HOME" => {
                        Some("relative".into())
                    }
                    _ => None,
                },
                |drive| drive == b'C',
                |path| match path.to_str().unwrap() {
                    r"C:\junction" => FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_REPARSE_POINT.0,
                    r"C:\tools" | r"C:\tools\gemini.cmd" => FILE_ATTRIBUTE_DIRECTORY.0,
                    r"C:\tools\codex.exe" => FILE_ATTRIBUTE_REPARSE_POINT.0,
                    _ if path.parent() == Some(Path::new(r"C:\tools")) => INVALID_FILE_ATTRIBUTES,
                    _ => panic!("unexpected metadata query: {}", path.display()),
                },
            );
            assert_eq!(
                json!(hints),
                json!({"codex": "unknown", "claude-code": "unknown", "gemini-cli": "unknown", "copilot-cli": "unknown", "cursor": "unknown", "opencode": "unknown"})
            );
        }
    }
}
