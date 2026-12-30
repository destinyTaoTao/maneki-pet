//! AI Agent 宿主声明式注册表（Single Source of Truth，见 ADR-0009 §2 与 architecture §10.3）。
//!
//! 新增 AI Agent 宿主只需注册 1 份 `AgentHostSpec`，即可统一驱动：
//! - Runtime 观察校验与 UUID 跨源合并策略
//! - Windows 只读宿主探测规则
//! - L1 切窗聚焦进程白名单与标题后缀剥离规则
//! - CLI Hook/插件安装与卸载策略

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::observation::FocusHintApp;

/// 通用终端可执行文件白名单（小写文件名）。
pub const TERMINAL_EXES: &[&str] = &[
    "windowsterminal.exe",
    "pwsh.exe",
    "powershell.exe",
    "cmd.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
    "mintty.exe",
    "conemu64.exe",
    "hyper.exe",
    "tabby.exe",
];

/// IDE 与常见终端联合可执行文件白名单（小写文件名）。
pub const IDE_AND_TERMINAL_EXES: &[&str] = &[
    "windowsterminal.exe",
    "code.exe",
    "code - insiders.exe",
    "cursor.exe",
    "windsurf.exe",
    "codex.exe",
    "dsh.exe",
    "dsh-desktop.exe",
    "deepseek-harness.exe",
    "pwsh.exe",
    "powershell.exe",
    "cmd.exe",
    "wezterm-gui.exe",
    "alacritty.exe",
    "mintty.exe",
    "conemu64.exe",
    "hyper.exe",
    "tabby.exe",
];

/// 通用终端待剥离标题后缀（小写）。
pub const TERMINAL_TITLE_SUFFIXES: &[&str] = &[
    "windows terminal",
    "windows powershell",
    "powershell",
    "command prompt",
    "命令提示符",
    "终端",
    "wezterm",
    "conemu",
];

/// 宿主能力标志。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostCapabilities {
    /// 是否支持 `waiting_input` 待答事件。
    pub supports_waiting: bool,
    /// 是否允许 `eventKind: "session_ended"` 搭配 `cancelled` 保留已知终态。
    pub supports_session_ended: bool,
    /// 是否允许规范 UUID 会话在同一客户端+profile+宿主内跨来源合并。
    pub supports_uuid_merge: bool,
    /// 是否支持额度推送（如 Claude Code statusLine）。
    pub supports_usage_push: bool,
    /// 是否支持 `maneki hook <host>` 命令。
    pub is_hook_host: bool,
    /// 是否支持桌面「连接」页一键托管配置（含命令 Hook 与 OpenCode 插件）。
    pub is_watchdog_host: bool,
}

/// Windows/本机只读安装线索探测规则（不执行外部命令、不读取文件内容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDetectionSpec {
    /// PATH 中查找的可执行命令基名（不含扩展名）。
    pub commands: Vec<String>,
    /// 覆盖配置根目录的环境变量名（需为本机绝对路径）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config_env_var: Option<String>,
    /// 当 `config_env_var` 生效时是否还需拼接子目录（如 `GEMINI_CLI_HOME/.gemini`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub env_sub_dir: Option<String>,
    /// XDG 回退子目录（如 OpenCode 的 `XDG_CONFIG_HOME/opencode`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub xdg_sub_dir: Option<String>,
    /// 相对于用户主目录的默认配置目录（如 `.codex`、`.claude`、`.config/opencode`）。
    pub default_home_rel_dir: String,
    /// 特征配置文件名列表（仅查元数据是否存在）。
    pub config_files: Vec<String>,
}

/// Windows L1 只读切窗聚焦规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowFocusSpec {
    /// 首选进程名白名单（小写，含 `.exe`）。
    pub preferred_exes: Vec<String>,
    /// 允许匹配进程名白名单（小写，含 `.exe`）。
    pub allowed_exes: Vec<String>,
    /// 标题匹配前需剥离的宿主应用名后缀（小写）。
    pub title_suffixes: Vec<String>,
    /// 可选精确协议 URI 前缀（仅 Codex：`codex://threads/`）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_uri_prefix: Option<String>,
    /// 可选协议绑定的官方 Windows 包族名（仅 Codex）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub protocol_package_family: Option<String>,
}

/// 宿主 Hook/插件安装策略规格。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HostSetupSpec {
    /// 分组 JSON Hook（Claude Code / Codex / Gemini CLI）。
    GroupedJson {
        #[serde(skip_serializing_if = "Option::is_none")]
        config_env_var: Option<String>,
        default_rel_path: String,
        events: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        pre_tool_matcher: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        timeout_ms: Option<u32>,
        alternate_post_tool_modes: Vec<String>,
        default_client_name: String,
    },
    /// 直接处理器数组 JSON Hook（Copilot CLI / Cursor，version 1）。
    DirectJson {
        #[serde(skip_serializing_if = "Option::is_none")]
        config_env_var: Option<String>,
        default_rel_path: String,
        events: Vec<String>,
        timeout_sec: u32,
        /// `true` 表示使用 `exec` + `args`（Copilot CLI），`false` 表示 `command` 字符串（Cursor）。
        uses_exec_args: bool,
        default_client_name: String,
    },
    /// 托管插件模板（OpenCode 2 ESM 插件）。
    PluginTemplate {
        #[serde(skip_serializing_if = "Option::is_none")]
        config_env_var: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        xdg_sub_dir: Option<String>,
        default_rel_path: String,
        plugin_filename: String,
        default_client_name: String,
    },
    /// 手动或独立生态插件接入（dsh / ZCode / Orca / custom）。
    Manual { hint: String },
}

/// 单个 AI Agent 宿主的完整声明式定义。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentHostSpec {
    pub id: String,
    pub display_name: String,
    pub capabilities: HostCapabilities,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detection: Option<HostDetectionSpec>,
    pub window_focus: WindowFocusSpec,
    pub setup: HostSetupSpec,
}

impl AgentHostSpec {
    /// 返回需要托管配置的事件/插件总数（与 `setup --check --json` 的 `totalEvents` 一致）。
    pub fn total_managed_items(&self) -> usize {
        match &self.setup {
            HostSetupSpec::GroupedJson { events, .. }
            | HostSetupSpec::DirectJson { events, .. } => events.len(),
            HostSetupSpec::PluginTemplate { .. } => 1,
            HostSetupSpec::Manual { .. } => 0,
        }
    }
}

/// 所有受支持 AI Agent 宿主的统一注册表。
#[derive(Debug, Clone)]
pub struct HostRegistry {
    order: Vec<String>,
    specs: BTreeMap<String, AgentHostSpec>,
}

impl HostRegistry {
    /// 创建包含全部 10 个内置宿主的默认注册表。
    pub fn builtin() -> Self {
        let mut reg = Self {
            order: Vec::with_capacity(10),
            specs: BTreeMap::new(),
        };
        for spec in builtin_host_specs() {
            reg.register(spec);
        }
        reg
    }

    /// 注册或覆盖一个宿主定义；新增 Agent 仅需调用一次此方法。
    pub fn register(&mut self, spec: AgentHostSpec) {
        if !self.specs.contains_key(&spec.id) {
            self.order.push(spec.id.clone());
        }
        self.specs.insert(spec.id.clone(), spec);
    }

    /// 按宿主 ID 查找规格。
    pub fn get(&self, id: &str) -> Option<&AgentHostSpec> {
        self.specs.get(id)
    }

    /// 是否已注册该宿主。
    pub fn contains(&self, id: &str) -> bool {
        self.specs.contains_key(id)
    }

    /// 按注册顺序返回全部宿主规格。
    pub fn all(&self) -> Vec<&AgentHostSpec> {
        self.order
            .iter()
            .filter_map(|id| self.specs.get(id))
            .collect()
    }

    /// 返回全部支持 `maneki hook <host>` 的宿主。
    pub fn hook_hosts(&self) -> Vec<&AgentHostSpec> {
        self.all()
            .into_iter()
            .filter(|s| s.capabilities.is_hook_host)
            .collect()
    }

    /// 返回全部桌面可一键托管配置的守夜宿主（命令 Hook + OpenCode 插件）。
    pub fn watchdog_hosts(&self) -> Vec<&AgentHostSpec> {
        self.all()
            .into_iter()
            .filter(|s| s.capabilities.is_watchdog_host)
            .collect()
    }

    /// 宿主是否允许规范 UUID 会话跨来源合并。
    pub fn supports_uuid_merge(&self, id: &str) -> bool {
        self.get(id)
            .is_some_and(|s| s.capabilities.supports_uuid_merge)
    }

    /// 宿主是否允许发送 `eventKind = session_ended` 搭配 `cancelled`。
    pub fn supports_session_ended(&self, id: &str) -> bool {
        self.get(id)
            .is_some_and(|s| s.capabilities.supports_session_ended)
    }

    /// 宿主展示名，未知宿主回退为“外部来源”。
    pub fn display_name<'a>(&'a self, id: &str) -> &'a str {
        self.get(id)
            .map(|s| s.display_name.as_str())
            .unwrap_or("外部来源")
    }

    /// 根据宿主与可选 `FocusHintApp` 返回对应的 L1 切窗白名单规则。
    pub fn focus_spec_for(&self, host_id: &str, app: Option<FocusHintApp>) -> WindowFocusSpec {
        if let Some(app) = app {
            return focus_spec_for_app(app);
        }
        self.get(host_id)
            .map(|s| s.window_focus.clone())
            .unwrap_or_else(default_terminal_focus_spec)
    }
}

impl Default for HostRegistry {
    fn default() -> Self {
        Self::builtin()
    }
}

/// 根据 `FocusHintApp` 返回对应的进程白名单与标题后缀（与 `session_return.rs` 保持一致）。
pub fn focus_spec_for_app(app: FocusHintApp) -> WindowFocusSpec {
    match app {
        FocusHintApp::Cursor => WindowFocusSpec {
            preferred_exes: vec_str(&["cursor.exe"]),
            allowed_exes: vec_str(&["cursor.exe"]),
            title_suffixes: vec_str(&["cursor"]),
            protocol_uri_prefix: None,
            protocol_package_family: None,
        },
        FocusHintApp::Vscode => WindowFocusSpec {
            preferred_exes: vec_str(&["code.exe", "code - insiders.exe"]),
            allowed_exes: vec_str(&["code.exe", "code - insiders.exe"]),
            title_suffixes: vec_str(&[
                "visual studio code - insiders",
                "visual studio code insiders",
                "visual studio code",
                "vs code",
            ]),
            protocol_uri_prefix: None,
            protocol_package_family: None,
        },
        FocusHintApp::Windsurf => WindowFocusSpec {
            preferred_exes: vec_str(&["windsurf.exe"]),
            allowed_exes: vec_str(&["windsurf.exe"]),
            title_suffixes: vec_str(&["windsurf"]),
            protocol_uri_prefix: None,
            protocol_package_family: None,
        },
        FocusHintApp::WindowsTerminal => WindowFocusSpec {
            preferred_exes: vec_str(&["windowsterminal.exe"]),
            allowed_exes: vec_str(TERMINAL_EXES),
            title_suffixes: vec_str(TERMINAL_TITLE_SUFFIXES),
            protocol_uri_prefix: None,
            protocol_package_family: None,
        },
        FocusHintApp::Codex => codex_focus_spec(),
        FocusHintApp::Dsh => dsh_focus_spec(),
        FocusHintApp::Terminal => default_terminal_focus_spec(),
    }
}

fn vec_str(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_string()).collect()
}

fn default_terminal_focus_spec() -> WindowFocusSpec {
    WindowFocusSpec {
        preferred_exes: vec_str(TERMINAL_EXES),
        allowed_exes: vec_str(IDE_AND_TERMINAL_EXES),
        title_suffixes: vec_str(TERMINAL_TITLE_SUFFIXES),
        protocol_uri_prefix: None,
        protocol_package_family: None,
    }
}

fn codex_focus_spec() -> WindowFocusSpec {
    WindowFocusSpec {
        preferred_exes: vec_str(&["codex.exe"]),
        allowed_exes: vec_str(&[
            "codex.exe",
            "windowsterminal.exe",
            "code.exe",
            "cursor.exe",
        ]),
        title_suffixes: vec_str(&["codex"]),
        protocol_uri_prefix: Some("codex://threads/".to_string()),
        protocol_package_family: Some("OpenAI.Codex_2p2nqsd0c76g0".to_string()),
    }
}

fn dsh_focus_spec() -> WindowFocusSpec {
    WindowFocusSpec {
        preferred_exes: vec_str(&["dsh.exe", "dsh-desktop.exe", "deepseek-harness.exe"]),
        allowed_exes: vec_str(&[
            "dsh.exe",
            "dsh-desktop.exe",
            "deepseek-harness.exe",
            "windowsterminal.exe",
        ]),
        title_suffixes: vec_str(&[
            "deepseek harness desktop",
            "deepseek harness",
            "dsh desktop",
            "dsh",
        ]),
        protocol_uri_prefix: None,
        protocol_package_family: None,
    }
}

fn builtin_host_specs() -> Vec<AgentHostSpec> {
    vec![
        AgentHostSpec {
            id: "codex".to_string(),
            display_name: "Codex".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: true,
                supports_session_ended: true,
                supports_uuid_merge: true,
                supports_usage_push: false,
                is_hook_host: true,
                is_watchdog_host: true,
            },
            detection: Some(HostDetectionSpec {
                commands: vec_str(&["codex"]),
                config_env_var: Some("CODEX_HOME".to_string()),
                env_sub_dir: None,
                xdg_sub_dir: None,
                default_home_rel_dir: ".codex".to_string(),
                config_files: vec_str(&["config.toml"]),
            }),
            window_focus: codex_focus_spec(),
            setup: HostSetupSpec::GroupedJson {
                config_env_var: Some("CODEX_HOME".to_string()),
                default_rel_path: ".codex/hooks.json".to_string(),
                events: vec_str(&[
                    "UserPromptSubmit",
                    "PreToolUse",
                    "PermissionRequest",
                    "PostToolUse",
                    "Stop",
                    "SessionEnd",
                    "Interrupt",
                ]),
                pre_tool_matcher: Some("^(request_user_input|AskUserQuestion)$".to_string()),
                timeout_ms: None,
                alternate_post_tool_modes: vec_str(&["mcp"]),
                default_client_name: "codex-watchdog".to_string(),
            },
        },
        AgentHostSpec {
            id: "claude-code".to_string(),
            display_name: "Claude Code".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: true,
                supports_session_ended: true,
                supports_uuid_merge: true,
                supports_usage_push: true,
                is_hook_host: true,
                is_watchdog_host: true,
            },
            detection: Some(HostDetectionSpec {
                commands: vec_str(&["claude"]),
                config_env_var: Some("CLAUDE_CONFIG_DIR".to_string()),
                env_sub_dir: None,
                xdg_sub_dir: None,
                default_home_rel_dir: ".claude".to_string(),
                config_files: vec_str(&["settings.json"]),
            }),
            window_focus: default_terminal_focus_spec(),
            setup: HostSetupSpec::GroupedJson {
                config_env_var: Some("CLAUDE_CONFIG_DIR".to_string()),
                default_rel_path: ".claude/settings.json".to_string(),
                events: vec_str(&[
                    "UserPromptSubmit",
                    "PreToolUse",
                    "PermissionRequest",
                    "PostToolUse",
                    "Stop",
                    "SessionEnd",
                    "Notification",
                    "StopFailure",
                ]),
                pre_tool_matcher: Some("^AskUserQuestion$".to_string()),
                timeout_ms: None,
                alternate_post_tool_modes: vec_str(&["batch"]),
                default_client_name: "claude-code-watchdog".to_string(),
            },
        },
        AgentHostSpec {
            id: "gemini-cli".to_string(),
            display_name: "Gemini CLI".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: true,
                supports_session_ended: true,
                supports_uuid_merge: false,
                supports_usage_push: false,
                is_hook_host: true,
                is_watchdog_host: true,
            },
            detection: Some(HostDetectionSpec {
                commands: vec_str(&["gemini"]),
                config_env_var: Some("GEMINI_CLI_HOME".to_string()),
                env_sub_dir: Some(".gemini".to_string()),
                xdg_sub_dir: None,
                default_home_rel_dir: ".gemini".to_string(),
                config_files: vec_str(&["settings.json"]),
            }),
            window_focus: default_terminal_focus_spec(),
            setup: HostSetupSpec::GroupedJson {
                config_env_var: Some("GEMINI_CLI_HOME".to_string()),
                default_rel_path: ".gemini/settings.json".to_string(),
                events: vec_str(&[
                    "BeforeAgent",
                    "Notification",
                    "AfterTool",
                    "AfterAgent",
                    "SessionEnd",
                ]),
                pre_tool_matcher: None,
                timeout_ms: Some(1500),
                alternate_post_tool_modes: Vec::new(),
                default_client_name: "gemini-cli-watchdog".to_string(),
            },
        },
        AgentHostSpec {
            id: "copilot-cli".to_string(),
            display_name: "GitHub Copilot CLI".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: false,
                supports_session_ended: true,
                supports_uuid_merge: false,
                supports_usage_push: false,
                is_hook_host: true,
                is_watchdog_host: true,
            },
            detection: Some(HostDetectionSpec {
                commands: vec_str(&["copilot"]),
                config_env_var: Some("COPILOT_HOME".to_string()),
                env_sub_dir: None,
                xdg_sub_dir: None,
                default_home_rel_dir: ".copilot".to_string(),
                config_files: vec_str(&["config.json"]),
            }),
            window_focus: default_terminal_focus_spec(),
            setup: HostSetupSpec::DirectJson {
                config_env_var: Some("COPILOT_HOME".to_string()),
                default_rel_path: ".copilot/hooks/maneki.json".to_string(),
                events: vec_str(&["UserPromptSubmit", "PostToolUse", "Stop", "SessionEnd"]),
                timeout_sec: 2,
                uses_exec_args: true,
                default_client_name: "copilot-cli-watchdog".to_string(),
            },
        },
        AgentHostSpec {
            id: "cursor".to_string(),
            display_name: "Cursor".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: false,
                supports_session_ended: false,
                supports_uuid_merge: false,
                supports_usage_push: false,
                is_hook_host: true,
                is_watchdog_host: true,
            },
            detection: Some(HostDetectionSpec {
                commands: vec_str(&["cursor"]),
                config_env_var: None,
                env_sub_dir: None,
                xdg_sub_dir: None,
                default_home_rel_dir: ".cursor".to_string(),
                config_files: vec_str(&["hooks.json"]),
            }),
            window_focus: focus_spec_for_app(FocusHintApp::Cursor),
            setup: HostSetupSpec::DirectJson {
                config_env_var: None,
                default_rel_path: ".cursor/hooks.json".to_string(),
                events: vec_str(&["postToolUse", "stop"]),
                timeout_sec: 2,
                uses_exec_args: false,
                default_client_name: "cursor-watchdog".to_string(),
            },
        },
        AgentHostSpec {
            id: "opencode".to_string(),
            display_name: "OpenCode".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: false,
                supports_session_ended: false,
                supports_uuid_merge: false,
                supports_usage_push: false,
                is_hook_host: false,
                is_watchdog_host: true,
            },
            detection: Some(HostDetectionSpec {
                commands: vec_str(&["opencode"]),
                config_env_var: Some("OPENCODE_CONFIG_DIR".to_string()),
                env_sub_dir: None,
                xdg_sub_dir: Some("opencode".to_string()),
                default_home_rel_dir: ".config/opencode".to_string(),
                config_files: vec_str(&["opencode.json", "opencode.jsonc"]),
            }),
            window_focus: default_terminal_focus_spec(),
            setup: HostSetupSpec::PluginTemplate {
                config_env_var: Some("OPENCODE_CONFIG_DIR".to_string()),
                xdg_sub_dir: Some("opencode".to_string()),
                default_rel_path: ".config/opencode/plugins/maneki-watchdog.js".to_string(),
                plugin_filename: "maneki-watchdog.js".to_string(),
                default_client_name: "opencode-watchdog".to_string(),
            },
        },
        AgentHostSpec {
            id: "dsh".to_string(),
            display_name: "dsh".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: true,
                supports_session_ended: false,
                supports_uuid_merge: true,
                supports_usage_push: false,
                is_hook_host: false,
                is_watchdog_host: false,
            },
            detection: None,
            window_focus: dsh_focus_spec(),
            setup: HostSetupSpec::Manual {
                hint: "通过 dsh 插件 @maneki-pet/dsh-plugin 接入".to_string(),
            },
        },
        AgentHostSpec {
            id: "zcode".to_string(),
            display_name: "ZCode".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: true,
                supports_session_ended: false,
                supports_uuid_merge: false,
                supports_usage_push: false,
                is_hook_host: false,
                is_watchdog_host: false,
            },
            detection: None,
            window_focus: default_terminal_focus_spec(),
            setup: HostSetupSpec::Manual {
                hint: "通过 maneki report 或 MCP 上报会话进度".to_string(),
            },
        },
        AgentHostSpec {
            id: "orca".to_string(),
            display_name: "Orca".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: true,
                supports_session_ended: false,
                supports_uuid_merge: false,
                supports_usage_push: false,
                is_hook_host: false,
                is_watchdog_host: false,
            },
            detection: None,
            window_focus: default_terminal_focus_spec(),
            setup: HostSetupSpec::Manual {
                hint: "通过 maneki pair --preset bot --mcp-config 接入 MCP".to_string(),
            },
        },
        AgentHostSpec {
            id: "custom".to_string(),
            display_name: "外部来源".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: true,
                supports_session_ended: false,
                supports_uuid_merge: false,
                supports_usage_push: false,
                is_hook_host: false,
                is_watchdog_host: false,
            },
            detection: None,
            window_focus: default_terminal_focus_spec(),
            setup: HostSetupSpec::Manual {
                hint: "通过 maneki report 或本机 HTTP/MCP 接口上报".to_string(),
            },
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_registry_contains_all_ten_hosts_with_exact_v2_metadata() {
        let reg = HostRegistry::builtin();
        assert_eq!(reg.all().len(), 10);

        let expected_ids = [
            "codex",
            "claude-code",
            "gemini-cli",
            "copilot-cli",
            "cursor",
            "opencode",
            "dsh",
            "zcode",
            "orca",
            "custom",
        ];
        for id in expected_ids {
            assert!(reg.contains(id), "missing host {id}");
        }

        // Hook 与 Watchdog 集合检查
        assert_eq!(reg.hook_hosts().len(), 5);
        assert_eq!(reg.watchdog_hosts().len(), 6);

        // 托管事件计数与 docs/architecture.md §6 一致
        assert_eq!(reg.get("codex").unwrap().total_managed_items(), 7);
        assert_eq!(reg.get("claude-code").unwrap().total_managed_items(), 8);
        assert_eq!(reg.get("gemini-cli").unwrap().total_managed_items(), 5);
        assert_eq!(reg.get("copilot-cli").unwrap().total_managed_items(), 4);
        assert_eq!(reg.get("cursor").unwrap().total_managed_items(), 2);
        assert_eq!(reg.get("opencode").unwrap().total_managed_items(), 1);

        // 跨源 UUID 合并仅限 claude-code、codex、dsh
        for id in expected_ids {
            let expected_merge = matches!(id, "claude-code" | "codex" | "dsh");
            assert_eq!(
                reg.supports_uuid_merge(id),
                expected_merge,
                "uuid merge mismatch for {id}"
            );
        }

        // session_ended 仅限 codex、claude-code、gemini-cli、copilot-cli
        for id in expected_ids {
            let expected_ended = matches!(id, "codex" | "claude-code" | "gemini-cli" | "copilot-cli");
            assert_eq!(
                reg.supports_session_ended(id),
                expected_ended,
                "session_ended mismatch for {id}"
            );
        }

        // Claude Code 额度推送标志
        assert!(reg.get("claude-code").unwrap().capabilities.supports_usage_push);
        assert!(!reg.get("codex").unwrap().capabilities.supports_usage_push);
    }

    #[test]
    fn registering_a_new_host_requires_only_one_spec() {
        let mut reg = HostRegistry::builtin();
        reg.register(AgentHostSpec {
            id: "windsurf-cli".to_string(),
            display_name: "Windsurf CLI".to_string(),
            capabilities: HostCapabilities {
                supports_waiting: true,
                supports_session_ended: true,
                supports_uuid_merge: true,
                supports_usage_push: false,
                is_hook_host: true,
                is_watchdog_host: true,
            },
            detection: Some(HostDetectionSpec {
                commands: vec!["windsurf".to_string()],
                config_env_var: None,
                env_sub_dir: None,
                xdg_sub_dir: None,
                default_home_rel_dir: ".windsurf".to_string(),
                config_files: vec!["hooks.json".to_string()],
            }),
            window_focus: focus_spec_for_app(FocusHintApp::Windsurf),
            setup: HostSetupSpec::DirectJson {
                config_env_var: None,
                default_rel_path: ".windsurf/hooks.json".to_string(),
                events: vec!["stop".to_string()],
                timeout_sec: 2,
                uses_exec_args: false,
                default_client_name: "windsurf-cli-watchdog".to_string(),
            },
        });
        assert_eq!(reg.all().len(), 11);
        assert!(reg.supports_uuid_merge("windsurf-cli"));
        assert_eq!(reg.display_name("windsurf-cli"), "Windsurf CLI");
        assert_eq!(reg.watchdog_hosts().len(), 7);
    }
}
