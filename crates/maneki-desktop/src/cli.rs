//! 命令行参数解析、运行模式（Standard / Trial / Portable）与兼容路径布局解析。

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use maneki_platform_win::AppRunMode;
use maneki_protocol::{
    AssistantControlAction, DEFAULT_RUNTIME_PORT, TRIAL_RUNTIME_PORT,
};
use maneki_storage::{DataPaths, RunMode, STANDARD_APP_DIR_NAME, TRIAL_APP_DIR_NAME};

use crate::{DesktopError, DesktopResult};

/// `--assistant <action> [--client <profileId>]` 控制命令载荷。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssistantCliRequest {
    pub action: AssistantControlAction,
    pub client: String,
}

/// 第二实例或启动参数请求主窗口执行的初始动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LaunchAction {
    Show,
    OpenProgress,
    OpenMenu,
    CloseView,
}

/// 解析后的桌面主程序启动选项。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopCliArgs {
    pub help: bool,
    pub version: bool,
    pub trial: bool,
    pub portable: bool,
    pub config_dir: Option<PathBuf>,
    pub port: Option<u16>,
    pub character: Option<String>,
    pub roam: bool,
    pub launch_action: Option<LaunchAction>,
    pub assistant: Option<AssistantCliRequest>,
    pub smoke_test: bool,
    pub capture_live: Option<PathBuf>,
}

/// 解析后的桌面与 Runtime 路径布局（完全兼容 alpha.10、`dsh-plugin` 与便携模式）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopPaths {
    pub mode: RunMode,
    /// 应用数据根目录（标准模式：`%APPDATA%\com.manekipet.desktop`；试用模式：`.trial`；便携模式：`<exe_dir>\data`）。
    pub app_dir: PathBuf,
    /// Runtime 与客户端凭证目录（标准/试用模式：`<app_dir>\runtime`；便携或显式 `--config-dir`：直接使用该目录）。
    pub runtime_dir: PathBuf,
    /// `installation.json` 登记路径（与 `apps/dsh-plugin/src/assistant-control.ts` 精确对齐）。
    pub installation_json: PathBuf,
    /// 桌面单实例锁路径（独立于 `runtime.lock`）。
    pub desktop_lock: PathBuf,
    /// `native-preferences.json` 路径（保留在 `runtime_dir` 中，与 `maneki-storage` 一致）。
    pub preferences_dir: PathBuf,
    /// 有效回环端口（默认 18100 / 试用 18110，可被 `--port` 覆盖）。
    pub port: u16,
}

impl DesktopPaths {
    pub fn app_run_mode(&self) -> AppRunMode {
        match self.mode {
            RunMode::Standard => AppRunMode::Standard,
            RunMode::Trial => AppRunMode::Trial,
            RunMode::Portable => AppRunMode::Portable,
        }
    }

    pub fn data_paths(&self) -> DataPaths {
        DataPaths::from_config_dir(&self.runtime_dir, self.mode)
    }

    pub fn desktop_client_file(&self) -> PathBuf {
        self.runtime_dir.join("desktop-client.json")
    }

    pub fn root_token_file(&self) -> PathBuf {
        self.runtime_dir.join("root-token")
    }

    pub fn runtime_lock_file(&self) -> PathBuf {
        self.runtime_dir.join("runtime.lock")
    }

    pub fn clients_dir(&self) -> PathBuf {
        self.runtime_dir.join("clients")
    }

    /// 构造与当前桌面实例完全一致的 `maneki_cli::CliEnv`（支持进程内无子进程直调 `setup` / `doctor` / `test-ping`）。
    pub fn to_cli_env(&self, exe_path: Option<&Path>) -> maneki_cli::CliEnv {
        let mut env = maneki_cli::CliEnv::from_process()
            .with_var(
                "MANEKI_CONFIG_DIR",
                self.runtime_dir.to_string_lossy().into_owned(),
            )
            .with_var("MANEKI_RUNTIME_PORT", self.port.to_string());
        if let Some(exe) = exe_path {
            // 若同目录存在原生 `maneki.exe`，优先指向 `maneki.exe` 作为写入宿主 Hook 的入口。
            if let Some(parent) = exe.parent() {
                let sibling_cli = parent.join(if cfg!(windows) { "maneki.exe" } else { "maneki" });
                if sibling_cli.is_file() {
                    env = env.with_var(
                        "MANEKI_CLI_PATH",
                        sibling_cli.to_string_lossy().into_owned(),
                    );
                }
            }
        }
        env
    }

    /// 解析当前运行环境下的完整路径布局。
    pub fn resolve(args: &DesktopCliArgs, exe_dir: Option<&Path>) -> DesktopResult<Self> {
        let is_portable = args.portable
            || exe_dir.is_some_and(DataPaths::has_portable_marker);

        let mode = if is_portable {
            RunMode::Portable
        } else if args.trial {
            RunMode::Trial
        } else {
            RunMode::Standard
        };

        let default_port = if mode == RunMode::Trial {
            TRIAL_RUNTIME_PORT
        } else {
            DEFAULT_RUNTIME_PORT
        };
        let port = args.port.unwrap_or(default_port);

        if let Some(override_dir) = &args.config_dir {
            let runtime_dir = override_dir.clone();
            let ends_with_runtime = runtime_dir
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s.eq_ignore_ascii_case("runtime"));
            let app_dir = if ends_with_runtime {
                runtime_dir
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| runtime_dir.clone())
            } else {
                runtime_dir.clone()
            };
            return Ok(Self {
                mode,
                installation_json: app_dir.join("installation.json"),
                desktop_lock: runtime_dir.join("desktop.lock"),
                preferences_dir: runtime_dir.clone(),
                app_dir,
                runtime_dir,
                port,
            });
        }

        if is_portable {
            let base = exe_dir
                .map(Path::to_path_buf)
                .or_else(|| std::env::current_dir().ok())
                .unwrap_or_else(|| PathBuf::from("."));
            let data_dir = base.join("data");
            return Ok(Self {
                mode: RunMode::Portable,
                installation_json: data_dir.join("installation.json"),
                desktop_lock: data_dir.join("desktop.lock"),
                preferences_dir: data_dir.clone(),
                app_dir: data_dir.clone(),
                runtime_dir: data_dir,
                port,
            });
        }

        let app_root = default_app_data_root()
            .ok_or_else(|| DesktopError::Config("unable to resolve APPDATA directory".into()))?;
        let app_dir_name = if mode == RunMode::Trial {
            TRIAL_APP_DIR_NAME
        } else {
            STANDARD_APP_DIR_NAME
        };
        let app_dir = app_root.join(app_dir_name);
        let runtime_dir = app_dir.join("runtime");

        Ok(Self {
            mode,
            installation_json: app_dir.join("installation.json"),
            desktop_lock: runtime_dir.join("desktop.lock"),
            preferences_dir: runtime_dir.clone(),
            app_dir,
            runtime_dir,
            port,
        })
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
    #[cfg(not(windows))]
    {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
    }
}

/// 校验 `--assistant --client <profileId>` 客户端名称格式（1..=64 ASCII 字母/数字/下划线/连字符）。
pub fn is_valid_assistant_client_id(client: &str) -> bool {
    !client.is_empty()
        && client.len() <= 64
        && client
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// 解析命令行参数（不含 `argv[0]`）。
pub fn parse_cli_args(raw: &[OsString]) -> DesktopResult<DesktopCliArgs> {
    let args: Vec<String> = raw
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    parse_cli_strings(&args)
}

/// 从字符串切片解析命令行参数（便于单元测试）。
pub fn parse_cli_strings(args: &[String]) -> DesktopResult<DesktopCliArgs> {
    let mut out = DesktopCliArgs::default();
    let mut assistant_action: Option<String> = None;
    let mut assistant_client: Option<String> = None;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--help" | "-h" => {
                out.help = true;
                i += 1;
            }
            "--version" | "-V" => {
                out.version = true;
                i += 1;
            }
            "--native-trial" | "--trial" => {
                out.trial = true;
                i += 1;
            }
            "--portable" => {
                out.portable = true;
                i += 1;
            }
            "--config-dir" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| DesktopError::InvalidArgs("--config-dir requires a path".into()))?;
                if val.is_empty() {
                    return Err(DesktopError::InvalidArgs("--config-dir cannot be empty".into()));
                }
                out.config_dir = Some(PathBuf::from(val));
                i += 2;
            }
            "--port" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| DesktopError::InvalidArgs("--port requires a port number".into()))?;
                let parsed: u16 = val
                    .parse()
                    .ok()
                    .filter(|&p| p >= 1)
                    .ok_or_else(|| DesktopError::InvalidArgs(format!("invalid --port: {val}")))?;
                out.port = Some(parsed);
                i += 2;
            }
            "--character" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| DesktopError::InvalidArgs("--character requires an id".into()))?;
                out.character = Some(val.clone());
                i += 2;
            }
            "--roam" => {
                out.roam = true;
                i += 1;
            }
            "--show" => {
                out.launch_action = Some(LaunchAction::Show);
                i += 1;
            }
            "--assistant-view" => {
                out.launch_action = Some(LaunchAction::OpenProgress);
                i += 1;
            }
            "--close-view" => {
                out.launch_action = Some(LaunchAction::CloseView);
                i += 1;
            }
            "--menu" => {
                out.launch_action = Some(LaunchAction::OpenMenu);
                i += 1;
            }
            "--assistant" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| DesktopError::InvalidArgs("--assistant requires an action".into()))?;
                assistant_action = Some(val.clone());
                i += 2;
            }
            "--client" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| DesktopError::InvalidArgs("--client requires a profileId".into()))?;
                assistant_client = Some(val.clone());
                i += 2;
            }
            "--smoke-test" => {
                out.smoke_test = true;
                i += 1;
            }
            "--capture-live" => {
                let val = args
                    .get(i + 1)
                    .ok_or_else(|| DesktopError::InvalidArgs("--capture-live requires an output directory".into()))?;
                if val.is_empty() {
                    return Err(DesktopError::InvalidArgs("--capture-live directory cannot be empty".into()));
                }
                out.capture_live = Some(PathBuf::from(val));
                i += 2;
            }
            other => {
                return Err(DesktopError::InvalidArgs(format!("unknown flag: {other}")));
            }
        }
    }

    if let Some(raw_action) = assistant_action {
        let action = AssistantControlAction::parse(&raw_action).ok_or_else(|| {
            DesktopError::InvalidArgs(format!("invalid --assistant action: {raw_action}"))
        })?;
        let client = assistant_client.unwrap_or_else(|| "web".to_string());
        if !is_valid_assistant_client_id(&client) {
            return Err(DesktopError::InvalidArgs(format!(
                "invalid --client profileId: {client}"
            )));
        }
        out.assistant = Some(AssistantCliRequest { action, client });
    } else if assistant_client.is_some() {
        return Err(DesktopError::InvalidArgs(
            "--client can only be used with --assistant".into(),
        ));
    }

    Ok(out)
}

/// 返回命令行帮助文本。
pub fn usage_text() -> &'static str {
    "\
Maneki v3 原生桌面宠主程序 (maneki-desktop)
用法：
  maneki-desktop [选项]

选项：
  --native-trial | --trial           并行试用模式（端口 18110，独立数据目录，跳过登记与自启）
  --portable                         便携模式（数据存于 ./data/，跳过登记与自启）
  --config-dir <dir>                 指定配置与数据库目录
  --port <port>                      指定本机回环 Runtime 端口（1..=65535）
  --character <id>                   指定初始展示角色（starlight-neko|momo-monkey|taro-dragon）
  --roam                             启动时开启自由漫游
  --show                             唤起并显示桌宠主窗
  --assistant-view                   展开进度守夜浮窗
  --close-view                       通知已运行桌宠主窗关闭
  --menu                             展开星弧浮坞快捷菜单
  --assistant <action> [--client id] 供 dsh 插件与安装器调用的单行 JSON 控制协议
                                     (connect|pair|status|show|assistant|quit|register|unregister)
  --smoke-test                       无头启动校验并输出运行与内存 JSON 报告
  --capture-live <dir>               联调实时 Runtime 并导出多场景 Direct2D PNG 快照
  -h, --help                         显示本帮助
  -V, --version                      显示版本号
"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(items: &[&str]) -> Vec<String> {
        items.iter().map(|v| (*v).to_string()).collect()
    }

    #[test]
    fn parses_all_desktop_flags_and_assistant_contract() {
        let parsed = parse_cli_strings(&s(&[
            "--native-trial",
            "--port",
            "18120",
            "--character",
            "momo-monkey",
            "--roam",
            "--assistant-view",
        ]))
        .unwrap();
        assert!(parsed.trial);
        assert_eq!(parsed.port, Some(18120));
        assert_eq!(parsed.character.as_deref(), Some("momo-monkey"));
        assert!(parsed.roam);
        assert_eq!(parsed.launch_action, Some(LaunchAction::OpenProgress));

        let ctrl = parse_cli_strings(&s(&[
            "--assistant",
            "status",
            "--client",
            "work_profile-1",
        ]))
        .unwrap();
        assert_eq!(
            ctrl.assistant,
            Some(AssistantCliRequest {
                action: AssistantControlAction::Status,
                client: "work_profile-1".to_string(),
            })
        );

        let default_client = parse_cli_strings(&s(&["--assistant", "register"])).unwrap();
        assert_eq!(
            default_client.assistant.unwrap().client,
            "web"
        );
    }

    #[test]
    fn rejects_malformed_flags_and_invalid_client_ids() {
        assert!(parse_cli_strings(&s(&["--port", "0"])).is_err());
        assert!(parse_cli_strings(&s(&["--assistant", "evil"])).is_err());
        assert!(parse_cli_strings(&s(&["--assistant", "status", "--client", "../bad"])).is_err());
        assert!(parse_cli_strings(&s(&["--client", "orphan"])).is_err());
    }

    #[test]
    fn resolves_portable_trial_and_override_paths_cleanly() {
        let temp = std::env::temp_dir().join(format!("maneki-paths-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&temp).unwrap();

        let args = DesktopCliArgs {
            config_dir: Some(temp.join("runtime")),
            ..Default::default()
        };
        let p = DesktopPaths::resolve(&args, None).unwrap();
        assert_eq!(p.runtime_dir, temp.join("runtime"));
        assert_eq!(p.installation_json, temp.join("installation.json"));
        assert_eq!(p.port, DEFAULT_RUNTIME_PORT);

        let trial_args = DesktopCliArgs {
            trial: true,
            config_dir: Some(temp.join("trial-rt")),
            ..Default::default()
        };
        let tp = DesktopPaths::resolve(&trial_args, None).unwrap();
        assert_eq!(tp.mode, RunMode::Trial);
        assert_eq!(tp.port, TRIAL_RUNTIME_PORT);

        // Adjacent maneki.portable marker forces Portable mode
        std::fs::write(temp.join("maneki.portable"), b"").unwrap();
        let port_p = DesktopPaths::resolve(&DesktopCliArgs::default(), Some(&temp)).unwrap();
        assert_eq!(port_p.mode, RunMode::Portable);
        assert_eq!(port_p.runtime_dir, temp.join("data"));

        let _ = std::fs::remove_dir_all(&temp);
    }
}
