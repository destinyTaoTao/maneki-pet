//! 声明式 `HookInstaller` 与配置管理器（由 `maneki_core::HostRegistry` 单一事实源驱动）。
//!
//! 支持全部 6 个托管守夜宿主与三种可复用策略：
//! - `GroupedJson`：Codex / Claude Code / Gemini CLI（含 Codex `--post-tool-use mcp` 与 Claude `--post-tool-use batch`）
//! - `DirectJson`：GitHub Copilot CLI（`exec` + `args`）/ Cursor（PowerShell 安全单引号）
//! - `PluginTemplate`：OpenCode 2 ESM 插件（输出原生 v3 模板，逐字节识别 v1/v2/v3 以支持安全升级与卸载）
//!
//! 关键安全保证：
//! - 变更前写入原子时间戳/UUID 备份（`*.maneki-<uuid>.bak`）并检测并发修改冲突；
//! - 保留全部第三方/用户 Hook 与匹配规则；
//! - 写入干净的原生 `maneki(.exe)` 调用，并完整识别、原位迁移与清理旧版 alpha.10 Node / `maneki-runtime.exe` / `cmd.exe` 条目；
//! - `--check --json` 纯只读且绝不泄漏配置路径、令牌或宿主配置原文。

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use maneki_core::{AgentHostSpec, HostRegistry, HostSetupSpec, ObservationHost, WATCHDOG_HOSTS};
use maneki_storage::{HookDiagnosticsStore, HookDropReason, HookDropRecord};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::admin::ensure_client_credential;
use crate::env::{is_absolute_path_str, is_windows_absolute_path, parse_port_str, CliEnv};
use crate::hooks::{
    CODEX_MCP_MANAGED_BY, CODEX_MCP_SERVER_NAME, CODEX_MCP_TOOL_NAME, HOOK_TIMEOUT_MS,
};

const WINDOWS_CMD_ARGS: &str = " /d /c call ";
const MAX_OPENCODE_PLUGIN_BYTES: u64 = 64 * 1024;

/// `maneki setup <host> --check --json` 精确输出模型（100% 兼容 v2 桌面连接页）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSetupCheckReport {
    pub configured: bool,
    pub installed_events: usize,
    pub total_events: usize,
    pub legacy_pre_tool_use: bool,
    pub mode: Option<String>,
    pub last_drop: Option<HookDropRecord>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stale_managed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub post_tool_event: Option<String>,
}

/// 供 `maneki doctor` 消费的扩展只读诊断摘要。
#[derive(Debug, Clone)]
pub struct HostDoctorInspection {
    pub report: HostSetupCheckReport,
    pub config_exists: bool,
    pub has_legacy_node_hooks: bool,
    pub uses_mcp_post_tool: bool,
}

/// 统一 `HookInstaller` 抽象（按 `HostSetupSpec` 分派至对应声明式实现）。
pub trait HookInstaller {
    fn check(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        port: u16,
    ) -> Result<HostDoctorInspection, String>;

    fn install(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        port: u16,
        post_tool_mode: Option<&str>,
        stdout: &mut dyn Write,
    ) -> Result<(), String>;

    fn uninstall(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        port: u16,
        stdout: &mut dyn Write,
    ) -> Result<(), String>;
}

/// 按 `AgentHostSpec.setup` 分派到具体声明式安装器。
pub fn installer_for_spec(spec: &AgentHostSpec) -> Option<Box<dyn HookInstaller>> {
    match &spec.setup {
        HostSetupSpec::GroupedJson { .. } => Some(Box::new(GroupedJsonInstaller)),
        HostSetupSpec::DirectJson { .. } => Some(Box::new(DirectJsonInstaller)),
        HostSetupSpec::PluginTemplate { .. } => Some(Box::new(OpenCodePluginInstaller)),
        HostSetupSpec::Manual { .. } => None,
    }
}

/// 解析宿主在当前运行环境下的配置文件绝对路径（完全由 `HostRegistry` 规格驱动）。
pub fn resolve_host_config_path(spec: &AgentHostSpec, env: &CliEnv) -> Result<PathBuf, String> {
    let is_win = env.is_windows();
    match &spec.setup {
        HostSetupSpec::GroupedJson {
            config_env_var,
            default_rel_path,
            ..
        } => {
            if let Some(env_name) = config_env_var.as_deref() {
                if let Some(raw) = env.non_empty_var(env_name) {
                    let sub_dir = spec
                        .detection
                        .as_ref()
                        .and_then(|d| d.env_sub_dir.as_deref());
                    if spec.id == "gemini-cli" && !is_absolute_path_str(raw, is_win) {
                        return Err(format!("{env_name} 必须使用绝对路径"));
                    }
                    let file_name = Path::new(default_rel_path)
                        .file_name()
                        .ok_or_else(|| "无效默认配置路径".to_string())?;
                    let base = PathBuf::from(raw);
                    return Ok(match sub_dir {
                        Some(sub) => base.join(sub).join(file_name),
                        None => base.join(file_name),
                    });
                }
            }
            let home = env
                .home_dir()
                .ok_or_else(|| format!("{} 用户目录必须使用绝对路径", spec.display_name))?;
            Ok(join_rel_path(home, default_rel_path))
        }
        HostSetupSpec::DirectJson {
            config_env_var,
            default_rel_path,
            ..
        } => {
            if let Some(env_name) = config_env_var.as_deref() {
                if let Some(raw) = env.non_empty_var(env_name) {
                    if !is_absolute_path_str(raw, is_win) {
                        return Err(format!("{env_name} 必须使用绝对路径"));
                    }
                    // 剥离默认相对路径首段（如 `.copilot/hooks/maneki.json` -> `hooks/maneki.json`）
                    let suffix = strip_first_path_segment(default_rel_path);
                    return Ok(join_rel_path(Path::new(raw), suffix));
                }
            }
            let home = env
                .home_dir()
                .filter(|h| is_absolute_path_str(&h.to_string_lossy(), is_win))
                .ok_or_else(|| format!("{} 用户目录必须使用绝对路径", spec.display_name))?;
            Ok(join_rel_path(home, default_rel_path))
        }
        HostSetupSpec::PluginTemplate {
            config_env_var,
            xdg_sub_dir,
            plugin_filename,
            default_rel_path,
            ..
        } => {
            let root = if let Some(env_name) = config_env_var.as_deref() {
                if let Some(raw) = env.non_empty_var(env_name) {
                    PathBuf::from(raw)
                } else {
                    resolve_xdg_plugin_root(env, xdg_sub_dir.as_deref(), default_rel_path)?
                }
            } else {
                resolve_xdg_plugin_root(env, xdg_sub_dir.as_deref(), default_rel_path)?
            };
            if !is_absolute_path_str(&root.to_string_lossy(), is_win) {
                return Err(format!("{} 配置目录必须是绝对路径", spec.display_name));
            }
            Ok(root.join("plugins").join(plugin_filename))
        }
        HostSetupSpec::Manual { .. } => {
            Err(format!("宿主 {} 仅支持手动接入", spec.display_name))
        }
    }
}

fn resolve_xdg_plugin_root(
    env: &CliEnv,
    xdg_sub_dir: Option<&str>,
    default_rel_path: &str,
) -> Result<PathBuf, String> {
    if let (Some(xdg), Some(sub)) = (env.non_empty_var("XDG_CONFIG_HOME"), xdg_sub_dir) {
        return Ok(PathBuf::from(xdg).join(sub));
    }
    let home = env
        .home_dir()
        .ok_or_else(|| "无法定位用户主目录".to_string())?;
    if let Some(sub) = xdg_sub_dir {
        return Ok(home.join(".config").join(sub));
    }
    let p = join_rel_path(home, default_rel_path);
    Ok(p.parent()
        .and_then(Path::parent)
        .unwrap_or(home)
        .to_path_buf())
}

fn join_rel_path(base: &Path, rel: &str) -> PathBuf {
    let mut out = base.to_path_buf();
    for seg in rel.split(['/', '\\']).filter(|s| !s.is_empty()) {
        out.push(seg);
    }
    out
}

fn strip_first_path_segment(rel: &str) -> &str {
    match rel.find(['/', '\\']) {
        Some(idx) => &rel[idx + 1..],
        None => rel,
    }
}

/// 只读检查单个宿主的托管状态（供 `setup --check` 与 `maneki doctor` 共用）。
pub fn inspect_host(
    spec: &AgentHostSpec,
    env: &CliEnv,
    config_dir: &Path,
    port: u16,
) -> Result<HostDoctorInspection, String> {
    let installer = installer_for_spec(spec)
        .ok_or_else(|| format!("宿主 {} 不支持自动托管配置", spec.display_name))?;
    installer.check(spec, env, config_dir, port)
}

// ---------------------------------------------------------------------------
// CLI Entrypoint: `maneki setup <host> [flags]`
// ---------------------------------------------------------------------------

pub fn run_setup_command(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let is_check_json =
        args.iter().any(|a| a == "--check") && args.iter().any(|a| a == "--json");
    match execute_setup(args, env, stdout) {
        Ok(code) => code,
        Err(msg) => {
            if is_check_json {
                // 与 v2 严格对齐：`--check --json` 失败时输出固定安全提示，绝不回显宿主文件内容。
                let _ = writeln!(stderr, "无法读取宿主 Hook 配置或诊断。");
            } else {
                let _ = writeln!(stderr, "{msg}");
            }
            1
        }
    }
}

fn execute_setup(args: &[String], env: &CliEnv, stdout: &mut dyn Write) -> Result<i32, String> {
    let mut uninstall = false;
    let mut check = false;
    let mut json_flag = false;
    let mut post_tool_mode: Option<String> = None;
    let mut config_dir_override: Option<PathBuf> = None;
    let mut port_override: Option<u16> = None;
    let mut positionals: Vec<String> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--uninstall" => {
                uninstall = true;
                i += 1;
            }
            "--check" => {
                check = true;
                i += 1;
            }
            "--json" => {
                json_flag = true;
                i += 1;
            }
            "--post-tool-use" => {
                let val = args.get(i + 1).ok_or_else(setup_usage_error)?;
                post_tool_mode = Some(val.clone());
                i += 2;
            }
            "--config-dir" => {
                let val = args.get(i + 1).ok_or_else(setup_usage_error)?;
                config_dir_override = Some(PathBuf::from(val));
                i += 2;
            }
            "--port" => {
                let val = args.get(i + 1).ok_or_else(setup_usage_error)?;
                port_override = Some(
                    parse_port_str(val).ok_or_else(|| "无效端口（需为 1..=65535）".to_string())?,
                );
                i += 2;
            }
            s if s.starts_with('-') => return Err(setup_usage_error()),
            other => {
                positionals.push(other.to_string());
                i += 1;
            }
        }
    }

    if positionals.len() != 1 || (uninstall && check) || (json_flag && !check) {
        return Err(setup_usage_error());
    }
    let host_id = &positionals[0];
    let registry = HostRegistry::builtin();
    let Some(spec) = registry.get(host_id) else {
        return Err(setup_usage_error());
    };
    if !spec.capabilities.is_watchdog_host {
        return Err(setup_usage_error());
    }

    if let Some(mode) = post_tool_mode.as_deref() {
        let valid_mode = match &spec.setup {
            HostSetupSpec::GroupedJson {
                alternate_post_tool_modes,
                ..
            } => mode == "command" || alternate_post_tool_modes.iter().any(|m| m == mode),
            _ => false,
        };
        if !valid_mode || uninstall || check {
            return Err(setup_usage_error());
        }
    }

    let config_dir = config_dir_override.unwrap_or_else(|| env.default_config_dir());
    let port = port_override.unwrap_or_else(|| env.default_port());
    let installer = installer_for_spec(spec).ok_or_else(setup_usage_error)?;

    if check {
        let inspection = installer.check(spec, env, &config_dir, port)?;
        if json_flag {
            let encoded = serde_json::to_string(&inspection.report)
                .map_err(|_| "无法序列化检查结果".to_string())?;
            let _ = writeln!(stdout, "{encoded}");
            return Ok(0);
        }
        print_human_check_report(spec, env, &inspection, stdout)?;
        return Ok(if inspection.report.configured { 0 } else { 1 });
    }

    if uninstall {
        installer.uninstall(spec, env, &config_dir, port, stdout)?;
        return Ok(0);
    }

    installer.install(spec, env, &config_dir, port, post_tool_mode.as_deref(), stdout)?;
    Ok(0)
}

fn setup_usage_error() -> String {
    let hosts: Vec<&str> = WATCHDOG_HOSTS.iter().map(|h| h.as_str()).collect();
    format!(
        "用法：maneki setup <{}> [--uninstall|--check [--json]|--post-tool-use <command|mcp|batch>] [--config-dir <dir>] [--port <n>]",
        hosts.join("|")
    )
}

fn print_human_check_report(
    spec: &AgentHostSpec,
    env: &CliEnv,
    inspection: &HostDoctorInspection,
    stdout: &mut dyn Write,
) -> Result<(), String> {
    let report = &inspection.report;
    if spec.id == "opencode" {
        if report.configured {
            let _ = writeln!(stdout, "OpenCode 2 插件已配置。");
        } else if report.stale_managed == Some(true) {
            let _ = writeln!(
                stdout,
                "OpenCode 2 插件路径或端口已变，请重新执行 setup opencode。"
            );
        } else {
            let _ = writeln!(stdout, "OpenCode 2 插件尚未配置。");
        }
        return Ok(());
    }

    let path = resolve_host_config_path(spec, env)?;
    let _ = writeln!(
        stdout,
        "{}：已配置 {}/{} 个 Maneki Hook。",
        path.display(),
        report.installed_events,
        report.total_events
    );
    if let Some(drop) = &report.last_drop {
        let _ = writeln!(
            stdout,
            "最近一次丢弃（{}）：{}（{}）。",
            drop.at,
            drop_reason_label_zh(drop.reason),
            drop.reason.as_str()
        );
    }
    if report.post_tool_event.as_deref() == Some("PostToolBatch") {
        let _ = writeln!(stdout, "Claude Code 使用 PostToolBatch。");
    }
    if inspection.uses_mcp_post_tool {
        let _ = writeln!(stdout, "Codex PostToolUse 使用 maneki-watchdog MCP。");
    }
    if report.legacy_pre_tool_use {
        let _ = writeln!(
            stdout,
            "检测到旧版 Maneki PreToolUse，请重新执行 setup {}。",
            spec.id
        );
    }
    if report.stale_managed == Some(true) {
        let _ = writeln!(
            stdout,
            "检测到失效或重复的 Maneki Hook，请重新执行 setup {}。",
            spec.id
        );
    }
    Ok(())
}

pub fn drop_reason_label_zh(reason: HookDropReason) -> &'static str {
    match reason {
        HookDropReason::InputTooLarge => "输入超过 1 MiB",
        HookDropReason::InvalidInput => "输入格式无效",
        HookDropReason::MissingCredential => "未配置凭证路径",
        HookDropReason::ReportFailed => "凭证读取或 Runtime 上报失败",
    }
}

// ---------------------------------------------------------------------------
// Atomic File Read / Conflict-Checked Backup Write (`setup-config.ts` parity)
// ---------------------------------------------------------------------------

pub fn read_setup_file(path: &Path) -> Result<Option<Vec<u8>>, String> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(format!("无法读取配置文件：{err}")),
    }
}

/// 原子备份与冲突检查写入（幂等无变更时不写备份、不触碰磁盘）。
pub fn write_setup_file(
    path: &Path,
    original: Option<&[u8]>,
    next: &str,
) -> Result<Option<PathBuf>, String> {
    if original == Some(next.as_bytes()) {
        return Ok(None);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("无法创建配置目录：{e}"))?;
    }
    let suffix = Uuid::new_v4();
    let staged = PathBuf::from(format!("{}.maneki-{suffix}.tmp", path.display()));
    let backup_path = original.map(|_| PathBuf::from(format!("{}.maneki-{suffix}.bak", path.display())));

    let result = (|| -> Result<Option<PathBuf>, String> {
        write_exclusive_private(&staged, next.as_bytes())?;
        let current = read_setup_file(path)?;
        let matches = match (original, current.as_deref()) {
            (Some(orig), Some(cur)) => orig == cur,
            (None, None) => true,
            _ => false,
        };
        if !matches {
            return Err("配置已被其他程序更新，请重新执行".to_string());
        }
        if let (Some(bak), Some(orig)) = (&backup_path, original) {
            write_exclusive_private(bak, orig)?;
        }
        fs::rename(&staged, path).map_err(|e| format!("无法更新配置文件：{e}"))?;
        Ok(backup_path)
    })();

    if staged.exists() {
        let _ = fs::remove_file(&staged);
    }
    result
}

fn write_exclusive_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|e| format!("无法写入暂存/备份文件：{e}"))?;
    file.write_all(bytes)
        .map_err(|e| format!("无法写入文件内容：{e}"))?;
    file.sync_all()
        .map_err(|e| format!("无法同步文件内容：{e}"))?;
    Ok(())
}

fn parse_host_json_object(bytes: &[u8]) -> Result<Map<String, Value>, String> {
    let text = std::str::from_utf8(bytes)
        .map_err(|_| "宿主 Hook 配置不是有效 JSON".to_string())?
        .trim_start_matches('\u{FEFF}');
    let val: Value =
        serde_json::from_str(text).map_err(|_| "宿主 Hook 配置不是有效 JSON".to_string())?;
    match val {
        Value::Object(map) => Ok(map),
        _ => Err("Hook 配置必须是 JSON 对象".to_string()),
    }
}

fn latest_drop_for(config_dir: &Path, host_id: &str) -> Result<Option<HookDropRecord>, String> {
    let Some(host) = ObservationHost::parse(host_id) else {
        return Ok(None);
    };
    HookDiagnosticsStore::new(config_dir)
        .latest_drop(host)
        .map_err(|_| "无法读取 Hook 诊断。".to_string())
}

// ---------------------------------------------------------------------------
// 1. GroupedJsonInstaller (Codex / Claude Code / Gemini CLI)
// ---------------------------------------------------------------------------

struct MergeOutcome {
    original: Option<Vec<u8>>,
    config: Map<String, Value>,
    inspection: HostDoctorInspection,
    has_managed_handlers: bool,
}

struct GroupedJsonInstaller;

impl GroupedJsonInstaller {
    fn run_merge(
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        post_tool_mode: Option<&str>,
        install: bool,
    ) -> Result<MergeOutcome, String> {
        let HostSetupSpec::GroupedJson {
            events,
            pre_tool_matcher,
            timeout_ms,
            default_client_name,
            ..
        } = &spec.setup
        else {
            unreachable!();
        };

        let path = resolve_host_config_path(spec, env)?;
        let original = read_setup_file(&path)?;
        let mut config = match &original {
            Some(bytes) => parse_host_json_object(bytes)?,
            None => Map::new(),
        };
        let hooks = match config.get("hooks") {
            None => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(_) => return Err("Hook 配置必须是 JSON 对象".to_string()),
        };

        let replacement = if install {
            if !is_absolute_path_str(&config_dir.to_string_lossy(), env.is_windows()) {
                return Err("Runtime 配置目录必须使用绝对路径".to_string());
            }
            let token_file = config_dir
                .join("clients")
                .join(format!("{default_client_name}.json"));
            Some(build_native_grouped_handler(
                &spec.id,
                &env.cli_executable(),
                &token_file,
                *timeout_ms,
                env,
            )?)
        } else {
            None
        };

        let current_exe = env.cli_executable();
        let matches_cmd = |handler: &Value| -> Option<ManagedMatchKind> {
            let obj = handler.as_object()?;
            if obj.get("type").and_then(Value::as_str) != Some("command") {
                return None;
            }
            let cmd = obj.get("command").and_then(Value::as_str)?;
            classify_grouped_hook_command(&spec.id, cmd, obj.get("args"), &current_exe, env)
        };

        // 仅由托管项决定 Claude Code 的上次模式（第三方 PostToolBatch 不会意外切模式）
        let claude_batch = spec.id == "claude-code"
            && (post_tool_mode == Some("batch")
                || (post_tool_mode.is_none()
                    && hooks
                        .get("PostToolBatch")
                        .and_then(Value::as_array)
                        .is_some_and(|groups| {
                            groups.iter().any(|group| {
                                group
                                    .as_object()
                                    .and_then(|g| g.get("hooks"))
                                    .and_then(Value::as_array)
                                    .is_some_and(|hs| hs.iter().any(|h| matches_cmd(h).is_some()))
                            })
                        })));

        let mut managed_events: Vec<String> = events.clone();
        if spec.id == "claude-code" && !managed_events.iter().any(|e| e == "PostToolBatch") {
            managed_events.push("PostToolBatch".to_string());
        }

        let mut claude_completions: usize = 0;
        let mut installed_events: usize = 0;
        let mut has_managed_handlers = false;
        let mut has_legacy_node_hooks = false;
        let mut stale_managed = false;
        let mut legacy_pre_tool_use = false;
        let mut uses_mcp_post_tool = false;
        let mut mode: Option<String> = None;
        let mut cleaned = hooks.clone();

        for event in &managed_events {
            let matcher = if event == "PreToolUse" {
                pre_tool_matcher.as_deref()
            } else {
                None
            };
            let groups = match hooks.get(event) {
                None => Vec::new(),
                Some(Value::Array(arr)) => arr.clone(),
                Some(_) => return Err(format!("无法合并 {event}，预期为数组")),
            };

            let is_codex_post_tool = spec.id == "codex" && event == "PostToolUse";
            if is_codex_post_tool {
                uses_mcp_post_tool = post_tool_mode == Some("mcp")
                    || (post_tool_mode.is_none()
                        && groups.iter().any(|group| {
                            group
                                .as_object()
                                .and_then(|g| g.get("hooks"))
                                .and_then(Value::as_array)
                                .is_some_and(|hs| hs.iter().any(is_managed_codex_mcp_hook))
                        }));
            }

            let claude_completion = spec.id == "claude-code"
                && (event == "PostToolUse" || event == "PostToolBatch");
            let inactive = claude_completion && (event == "PostToolBatch") != claude_batch;
            let event_replacement = if !install || inactive {
                None
            } else if is_codex_post_tool && uses_mcp_post_tool {
                Some(codex_mcp_hook_value())
            } else {
                replacement.clone()
            };

            let mut configured_event = false;
            let mut replaced = false;
            let mut remaining: Vec<Value> = Vec::new();

            for group in &groups {
                let entry = group
                    .as_object()
                    .ok_or_else(|| "Hook 配置必须是 JSON 对象".to_string())?;
                let handlers = entry
                    .get("hooks")
                    .and_then(Value::as_array)
                    .ok_or_else(|| format!("无法合并 {event}，缺少 hooks 数组"))?;

                let mut owned_flags = Vec::with_capacity(handlers.len());
                let mut owned_count = 0usize;
                for h in handlers {
                    let cmd_match = matches_cmd(h);
                    if cmd_match == Some(ManagedMatchKind::LegacyNode) {
                        has_legacy_node_hooks = true;
                    }
                    let is_owned =
                        cmd_match.is_some() || (is_codex_post_tool && is_managed_codex_mcp_hook(h));
                    if is_owned {
                        owned_count += 1;
                    }
                    owned_flags.push(is_owned);
                }

                if owned_count == 0 {
                    remaining.push(Value::Object(entry.clone()));
                    continue;
                }

                has_managed_handlers = true;
                if claude_completion {
                    claude_completions += owned_count;
                    if claude_completions > 1 {
                        stale_managed = true;
                    }
                }

                let other: Vec<Value> = handlers
                    .iter()
                    .zip(&owned_flags)
                    .filter(|&(_, &owned)| !owned)
                    .map(|(h, _)| h.clone())
                    .collect();

                let existing_matcher = entry.get("matcher").and_then(Value::as_str);
                let matcher_changed = matcher.is_some() && existing_matcher != matcher;
                let constrained_batch = event == "PostToolBatch" && entry.contains_key("matcher");
                if constrained_batch {
                    stale_managed = true;
                } else if matcher_changed {
                    legacy_pre_tool_use = true;
                } else if !inactive {
                    configured_event = true;
                }

                if event_replacement.is_none()
                    || replaced
                    || constrained_batch
                    || (matcher_changed && !other.is_empty())
                {
                    if !other.is_empty() {
                        let mut kept = entry.clone();
                        kept.insert("hooks".to_string(), Value::Array(other));
                        remaining.push(Value::Object(kept));
                    }
                    continue;
                }

                let mut merged_handlers = Vec::new();
                for (h, &owned) in handlers.iter().zip(&owned_flags) {
                    if !owned {
                        merged_handlers.push(h.clone());
                    } else if !replaced {
                        replaced = true;
                        if let Some(ref repl) = event_replacement {
                            merged_handlers.push(repl.clone());
                        }
                    }
                }
                let mut next_entry = entry.clone();
                if let Some(m) = matcher {
                    next_entry.insert("matcher".to_string(), Value::String(m.to_string()));
                }
                next_entry.insert("hooks".to_string(), Value::Array(merged_handlers));
                remaining.push(Value::Object(next_entry));
            }

            if configured_event {
                installed_events += 1;
                if matches!(
                    event.as_str(),
                    "PostToolUse" | "AfterTool" | "PostToolBatch"
                ) {
                    mode = Some(if uses_mcp_post_tool {
                        "mcp".to_string()
                    } else {
                        "command".to_string()
                    });
                }
            }

            if let Some(ref repl) = event_replacement {
                if !replaced {
                    let mut group_obj = Map::new();
                    if let Some(m) = matcher {
                        group_obj.insert("matcher".to_string(), Value::String(m.to_string()));
                    }
                    group_obj.insert("hooks".to_string(), Value::Array(vec![repl.clone()]));
                    remaining.push(Value::Object(group_obj));
                }
            }

            if !remaining.is_empty() {
                cleaned.insert(event.clone(), Value::Array(remaining));
            } else if !groups.is_empty() {
                cleaned.remove(event);
            }
        }

        if cleaned.is_empty() {
            config.remove("hooks");
        } else {
            config.insert("hooks".to_string(), Value::Object(cleaned));
        }

        let total_events = events.len();
        let configured = installed_events == total_events && !legacy_pre_tool_use && !stale_managed;
        let last_drop = latest_drop_for(config_dir, &spec.id)?;
        let report = HostSetupCheckReport {
            configured,
            installed_events,
            total_events,
            legacy_pre_tool_use,
            mode,
            last_drop,
            stale_managed: stale_managed.then_some(true),
            post_tool_event: claude_batch.then(|| "PostToolBatch".to_string()),
        };
        let inspection = HostDoctorInspection {
            report,
            config_exists: original.is_some(),
            has_legacy_node_hooks,
            uses_mcp_post_tool,
        };
        Ok(MergeOutcome {
            original,
            config,
            inspection,
            has_managed_handlers,
        })
    }
}

impl HookInstaller for GroupedJsonInstaller {
    fn check(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        _port: u16,
    ) -> Result<HostDoctorInspection, String> {
        let outcome = Self::run_merge(spec, env, config_dir, None, false)?;
        Ok(outcome.inspection)
    }

    fn install(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        port: u16,
        post_tool_mode: Option<&str>,
        stdout: &mut dyn Write,
    ) -> Result<(), String> {
        let HostSetupSpec::GroupedJson {
            default_client_name,
            ..
        } = &spec.setup
        else {
            unreachable!();
        };
        let path = resolve_host_config_path(spec, env)?;
        let MergeOutcome {
            original,
            config,
            inspection,
            ..
        } = Self::run_merge(spec, env, config_dir, post_tool_mode, true)?;

        let file_id = format!("clients/{default_client_name}");
        let (cred, _) = ensure_client_credential(
            config_dir,
            port,
            &file_id,
            default_client_name,
            "observe",
            true,
            false,
        )
        .map_err(|e| format!("配对失败（{}）", e.code()))?;
        if cred.scopes.len() != 1 || cred.scopes[0] != "observe" {
            return Err("已有同名凭证的授权与守夜预设不符".to_string());
        }

        let next = format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(config))
                .map_err(|_| "无法序列化宿主 Hook 配置".to_string())?
        );
        if let Some(backup) = write_setup_file(&path, original.as_deref(), &next)? {
            let _ = writeln!(stdout, "备份：{}", backup.display());
        }
        let _ = writeln!(
            stdout,
            "已配置：{}\n在本次 setup 命令末尾加 --check 可核对配置。",
            path.display()
        );
        if spec.id == "codex" {
            let _ = writeln!(stdout, "在 Codex /hooks 审阅并信任新增的 Hook。");
        }
        if inspection.report.post_tool_event.as_deref() == Some("PostToolBatch") {
            let _ = writeln!(
                stdout,
                "请确认 Claude Code 支持 PostToolBatch，旧版本可用 --post-tool-use command 切回。"
            );
        }
        if inspection.uses_mcp_post_tool {
            let _ = writeln!(
                stdout,
                "请确认 Codex 已连接 maneki-watchdog MCP，并在 Codex 配置中隐藏其模型工具。"
            );
        }
        Ok(())
    }

    fn uninstall(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        _port: u16,
        stdout: &mut dyn Write,
    ) -> Result<(), String> {
        let path = resolve_host_config_path(spec, env)?;
        let MergeOutcome {
            original,
            config,
            has_managed_handlers: has_managed,
            ..
        } = Self::run_merge(spec, env, config_dir, None, false)?;
        if !has_managed {
            let _ = writeln!(stdout, "当前没有 Maneki 管理的 Hook。");
            return Ok(());
        }
        let next = format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(config))
                .map_err(|_| "无法序列化宿主 Hook 配置".to_string())?
        );
        if let Some(backup) = write_setup_file(&path, original.as_deref(), &next)? {
            let _ = writeln!(stdout, "备份：{}", backup.display());
        }
        let _ = writeln!(stdout, "已移除 Maneki Hook：{}", path.display());
        Ok(())
    }
}

pub fn codex_mcp_hook_value() -> Value {
    json!({
        "type": "mcp_tool",
        "server": CODEX_MCP_SERVER_NAME,
        "tool": CODEX_MCP_TOOL_NAME,
        "input": {
            "sessionId": "${session_id}",
            "cwd": "${cwd}",
            "toolName": "${tool_name}",
            "managedBy": CODEX_MCP_MANAGED_BY
        },
        "timeout": 1
    })
}

fn is_managed_codex_mcp_hook(handler: &Value) -> bool {
    let Some(obj) = handler.as_object() else {
        return false;
    };
    obj.get("type").and_then(Value::as_str) == Some("mcp_tool")
        && obj.get("server").and_then(Value::as_str) == Some(CODEX_MCP_SERVER_NAME)
        && obj.get("tool").and_then(Value::as_str) == Some(CODEX_MCP_TOOL_NAME)
        && obj
            .get("input")
            .and_then(Value::as_object)
            .and_then(|i| i.get("managedBy"))
            .and_then(Value::as_str)
            == Some(CODEX_MCP_MANAGED_BY)
}

// ---------------------------------------------------------------------------
// Native & Legacy Command Formatting / Ownership Classification
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManagedMatchKind {
    NativeV3,
    LegacyNode,
}

/// 构造 v3 原生分组 JSON 处理器：路径干净时直接调用 `maneki.exe`，消除 `cmd.exe /d /c call` 嵌套。
pub fn build_native_grouped_handler(
    host_id: &str,
    exe: &Path,
    token_file: &Path,
    timeout_ms: Option<u32>,
    env: &CliEnv,
) -> Result<Value, String> {
    let exe_str = exe.to_string_lossy();
    let token_str = token_file.to_string_lossy();
    let command = if env.is_windows() {
        if is_simple_windows_path(&exe_str) {
            let token_arg = quote_grouped_arg(&token_str, true, false)?;
            format!("{exe_str} hook {host_id} --token-file {token_arg} --maneki-managed")
        } else {
            let interpreter = system_command_interpreter(env)
                .ok_or_else(|| "无法从 SystemRoot 安全定位 Windows 命令解释器".to_string())?;
            let exe_arg = quote_grouped_arg(&exe_str, true, true)?;
            let token_arg = quote_grouped_arg(&token_str, true, true)?;
            format!(
                "{interpreter}{WINDOWS_CMD_ARGS}{exe_arg} hook {host_id} --token-file {token_arg} --maneki-managed"
            )
        }
    } else {
        let exe_arg = quote_grouped_arg(&exe_str, false, false)?;
        let token_arg = quote_grouped_arg(&token_str, false, false)?;
        format!("{exe_arg} hook {host_id} --token-file {token_arg} --maneki-managed")
    };

    let mut obj = Map::new();
    obj.insert("type".to_string(), Value::String("command".to_string()));
    obj.insert("command".to_string(), Value::String(command));
    if let Some(ms) = timeout_ms {
        obj.insert("timeout".to_string(), Value::Number(ms.into()));
    }
    Ok(Value::Object(obj))
}

/// 校验简单无空白/无特殊字符的 Windows 盘符绝对路径（可在 cmd 与 PowerShell 直接作为首词执行）。
pub fn is_simple_windows_path(path: &str) -> bool {
    let bytes = path.as_bytes();
    if bytes.len() < 4 || !bytes[0].is_ascii_alphabetic() || bytes[1] != b':' || bytes[2] != b'\\' {
        return false;
    }
    let rest = &path[3..];
    if rest.is_empty() {
        return false;
    }
    for segment in rest.split('\\') {
        if segment.is_empty()
            || segment.ends_with('.')
            || !segment
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        {
            return false;
        }
    }
    true
}

fn system_command_interpreter(env: &CliEnv) -> Option<String> {
    let root = env.non_empty_var("SystemRoot")?;
    if !is_simple_windows_path(root) {
        return None;
    }
    Some(format!("{root}\\System32\\cmd.exe"))
}

fn quote_grouped_arg(path: &str, is_windows: bool, nested_cmd: bool) -> Result<String, String> {
    if path.chars().any(|c| {
        matches!(c, '"' | '\'' | '%' | '!' | '$' | '`') || (c as u32) <= 0x1F
    }) {
        return Err("Hook 路径含有不支持的命令字符".to_string());
    }
    if nested_cmd {
        let has_cmd_meta = path.chars().any(|c| matches!(c, '&' | '^' | '<' | '>' | '|'));
        let has_unspaced_paren =
            path.chars().any(|c| c == '(' || c == ')') && !path.contains(' ');
        if has_cmd_meta || has_unspaced_paren {
            return Err("Hook 路径含有不支持的命令字符".to_string());
        }
    }
    if is_windows {
        Ok(format!("\"{}\"", path.replace('\\', "/")))
    } else {
        Ok(format!("'{path}'"))
    }
}

/// 严格识别分组 JSON 命令归属：同时支持 v3 原生命令与全部旧版 alpha.10 / v2 Node / `cmd.exe` 托管命令，
/// 绝不误认携带额外参数、凭证错配或仅有 `--maneki-managed` 标记的第三方命令。
pub fn classify_grouped_hook_command(
    host_id: &str,
    command: &str,
    args: Option<&Value>,
    current_exe: &Path,
    env: &CliEnv,
) -> Option<ManagedMatchKind> {
    // 1. 结构化 `args` 数组（仅 Claude Code）
    if let Some(args_val) = args {
        if host_id != "claude-code" {
            return None;
        }
        let arr = args_val.as_array()?;
        // v3 原生结构化：["hook", "claude-code", "--token-file", token, "--maneki-managed"]
        if arr.len() == 5
            && arr[0].as_str() == Some("hook")
            && arr[1].as_str() == Some(host_id)
            && arr[2].as_str() == Some("--token-file")
            && arr[4].as_str() == Some("--maneki-managed")
        {
            let token = arr[3].as_str()?;
            if is_native_maneki_exe(command, current_exe) && is_watchdog_credential(host_id, token) {
                return Some(ManagedMatchKind::NativeV3);
            }
        }
        // alpha.10 旧版结构化：[bundle, "hook", "claude-code", "--token-file", token, "--maneki-managed"]
        if arr.len() == 6
            && arr[1].as_str() == Some("hook")
            && arr[2].as_str() == Some(host_id)
            && arr[3].as_str() == Some("--token-file")
            && arr[5].as_str() == Some("--maneki-managed")
        {
            let entry = arr[0].as_str()?;
            let token = arr[4].as_str()?;
            if is_legacy_installed_hook(host_id, command, entry, token) {
                return Some(ManagedMatchKind::LegacyNode);
            }
        }
        return None;
    }

    // 2. v3 原生直接调用：`<maneki.exe> hook <host> --token-file "<token>" --maneki-managed`
    //    或 Unix `'...' hook <host> --token-file '...' --maneki-managed`
    if is_native_direct_grouped_command(host_id, command, current_exe) {
        return Some(ManagedMatchKind::NativeV3);
    }

    // 3. alpha.10 旧版 Codex 直接调用：
    //    `<maneki-runtime.exe> "<adjacent>/resources/maneki-cli-bundle.mjs" hook codex --token-file "<token>" --maneki-managed`
    if host_id == "codex" && is_legacy_direct_codex_hook(command) {
        return Some(ManagedMatchKind::LegacyNode);
    }

    // 4. 旧版源码 `node "<entry>" hook <host> --token-file "<token>" --maneki-managed`
    if is_legacy_node_source_hook(host_id, command) {
        return Some(ManagedMatchKind::LegacyNode);
    }

    // 5. Windows `cmd.exe /d /c call`（同时覆盖 v3 原生含空格路径回退与 alpha.10 旧版）
    if let Some(marker) = command.find(WINDOWS_CMD_ARGS) {
        let interpreter = &command[..marker];
        let valid_interp = interpreter.eq_ignore_ascii_case("cmd.exe")
            || system_command_interpreter(env)
                .is_some_and(|sys| interpreter.eq_ignore_ascii_case(&sys));
        if !valid_interp {
            return None;
        }
        let tail = &command[marker + WINDOWS_CMD_ARGS.len()..];
        // 5a. v3 原生 cmd 回退：`"<exe>" hook <host> --token-file "<token>" --maneki-managed`
        if let Some((exe, token)) = parse_quoted_native_tail(host_id, tail, '"') {
            if is_native_maneki_exe(exe, current_exe) && is_watchdog_credential(host_id, token) {
                return Some(ManagedMatchKind::NativeV3);
            }
        }
        // 5b. alpha.10 旧版 cmd：`"<runtime.exe>" "<bundle.mjs>" hook <host> --token-file "<token>" --maneki-managed`
        if let Some((exe, entry, token)) = parse_quoted_two_arg_tail(host_id, tail, '"') {
            if is_legacy_installed_hook(host_id, exe, entry, token) {
                return Some(ManagedMatchKind::LegacyNode);
            }
        }
    }

    None
}

fn is_native_direct_grouped_command(host_id: &str, command: &str, current_exe: &Path) -> bool {
    let middle = format!(" hook {host_id} --token-file ");
    let suffix = " --maneki-managed";
    let Some(without_suffix) = command.strip_suffix(suffix) else {
        return false;
    };
    let Some((exe_part, token_part)) = without_suffix.split_once(&middle) else {
        return false;
    };
    // 形式 A（Windows 干净路径直接调用）：`C:\...\maneki.exe hook <host> --token-file "<token>" --maneki-managed`
    if let Some(token) = strip_matching_quotes(token_part, '"') {
        if !token.contains(['"', '\r', '\n'])
            && is_simple_windows_path(exe_part)
            && is_native_maneki_exe(exe_part, current_exe)
            && is_watchdog_credential(host_id, token)
        {
            return true;
        }
    }
    // 形式 B（Unix 单引号）：`'/.../maneki' hook <host> --token-file '/.../clients/<host>-watchdog.json' --maneki-managed`
    if let (Some(exe), Some(token)) = (
        strip_matching_quotes(exe_part, '\''),
        strip_matching_quotes(token_part, '\''),
    ) {
        if !exe.contains(['\'', '\r', '\n'])
            && !token.contains(['\'', '\r', '\n'])
            && is_native_maneki_exe(exe, current_exe)
            && is_watchdog_credential(host_id, token)
        {
            return true;
        }
    }
    false
}

fn parse_quoted_native_tail<'a>(
    host_id: &str,
    tail: &'a str,
    quote: char,
) -> Option<(&'a str, &'a str)> {
    let suffix = " --maneki-managed";
    let rest = tail.strip_suffix(suffix)?;
    let middle = format!(" hook {host_id} --token-file ");
    let (exe_q, token_q) = rest.split_once(&middle)?;
    let exe = strip_matching_quotes(exe_q, quote)?;
    let token = strip_matching_quotes(token_q, quote)?;
    if exe.contains([quote, '\r', '\n']) || token.contains([quote, '\r', '\n']) {
        return None;
    }
    Some((exe, token))
}

fn parse_quoted_two_arg_tail<'a>(
    host_id: &str,
    tail: &'a str,
    quote: char,
) -> Option<(&'a str, &'a str, &'a str)> {
    let suffix = " --maneki-managed";
    let rest = tail.strip_suffix(suffix)?;
    let middle = format!(" hook {host_id} --token-file ");
    let (head, token_q) = rest.split_once(&middle)?;
    let token = strip_matching_quotes(token_q, quote)?;
    if token.contains([quote, '\r', '\n']) {
        return None;
    }
    // head = `"<exe>" "<entry>"`
    let inner = head.strip_prefix(quote)?.strip_suffix(quote)?;
    let sep = format!("{quote} {quote}");
    let (exe, entry) = inner.split_once(&sep)?;
    if exe.contains([quote, '\r', '\n']) || entry.contains([quote, '\r', '\n']) {
        return None;
    }
    Some((exe, entry, token))
}

fn is_legacy_direct_codex_hook(command: &str) -> bool {
    let suffix = " --maneki-managed";
    let Some(rest) = command.strip_suffix(suffix) else {
        return false;
    };
    let Some((head, token_q)) = rest.split_once(" hook codex --token-file ") else {
        return false;
    };
    let Some(token) = strip_matching_quotes(token_q, '"') else {
        return false;
    };
    let Some((exe, entry_q)) = head.split_once(' ') else {
        return false;
    };
    let Some(entry) = strip_matching_quotes(entry_q, '"') else {
        return false;
    };
    if entry.contains(['"', '\r', '\n']) || token.contains(['"', '\r', '\n']) {
        return false;
    }
    let entry_bs = entry.replace('/', "\\");
    let token_bs = token.replace('/', "\\");
    is_simple_windows_path(exe)
        && is_simple_windows_path(&entry_bs)
        && is_simple_windows_path(&token_bs)
        && is_legacy_installed_hook("codex", exe, &entry_bs, &token_bs)
}

fn is_legacy_node_source_hook(host_id: &str, command: &str) -> bool {
    let Some(after_node) = command.strip_prefix("node ") else {
        return false;
    };
    let quote = match after_node.chars().next() {
        Some('"') => '"',
        Some('\'') => '\'',
        _ => return false,
    };
    let Some((entry, token)) = parse_quoted_native_tail(host_id, after_node, quote) else {
        return false;
    };
    if !is_any_absolute_path(entry) || !is_any_absolute_path(token) {
        return false;
    }
    if is_watchdog_credential(host_id, token) {
        return true;
    }
    let norm_token = token.replace('\\', "/");
    let lower_token = norm_token.to_ascii_lowercase();
    if lower_token.ends_with("-watchdog.json") {
        return false;
    }
    if let Some(parent_name) = norm_token
        .rsplit('/')
        .nth(1)
        .filter(|s| !s.is_empty())
    {
        if parent_name.eq_ignore_ascii_case("clients") {
            return false;
        }
    }
    let entry_base = path_basename_any(entry);
    matches!(entry_base, "main.js" | "main.ts" | "cli.js" | "maneki") && token.ends_with(".json")
}

fn is_native_maneki_exe(path: &str, current_exe: &Path) -> bool {
    if !is_any_absolute_path(path) {
        return false;
    }
    let norm = path.replace('\\', "/");
    let cur_norm = current_exe.to_string_lossy().replace('\\', "/");
    if norm.eq_ignore_ascii_case(&cur_norm) {
        return true;
    }
    let base = path_basename_any(path).to_ascii_lowercase();
    base == "maneki.exe" || base == "maneki"
}

fn is_legacy_installed_invocation(exe: &str, entry: &str) -> bool {
    is_windows_absolute_path(exe)
        && path_basename_any(exe).eq_ignore_ascii_case("maneki-runtime.exe")
        && is_windows_absolute_path(entry)
        && path_basename_any(entry).eq_ignore_ascii_case("maneki-cli-bundle.mjs")
}

fn is_legacy_installed_hook(host_id: &str, exe: &str, entry: &str, token: &str) -> bool {
    if !is_legacy_installed_invocation(exe, entry) || !is_watchdog_credential(host_id, token) {
        return false;
    }
    let exe_norm = exe.replace('/', "\\");
    let entry_norm = entry.replace('/', "\\");
    let Some(idx) = exe_norm.rfind('\\') else {
        return false;
    };
    let expected_adjacent = format!("{}\\resources\\maneki-cli-bundle.mjs", &exe_norm[..idx]);
    entry_norm.eq_ignore_ascii_case(&expected_adjacent)
}

fn is_watchdog_credential(host_id: &str, token: &str) -> bool {
    if !is_any_absolute_path(token) {
        return false;
    }
    let norm = token.replace('\\', "/");
    norm.ends_with(&format!("/clients/{host_id}-watchdog.json"))
}

fn is_any_absolute_path(path: &str) -> bool {
    is_windows_absolute_path(path) || path.starts_with('/')
}

fn path_basename_any(path: &str) -> &str {
    path.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("")
}

fn strip_matching_quotes(s: &str, q: char) -> Option<&str> {
    s.strip_prefix(q)?.strip_suffix(q)
}

// ---------------------------------------------------------------------------
// 2. DirectJsonInstaller (Copilot CLI / Cursor)
// ---------------------------------------------------------------------------

struct DirectJsonInstaller;

impl DirectJsonInstaller {
    fn run_merge(
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        install: bool,
    ) -> Result<MergeOutcome, String> {
        let HostSetupSpec::DirectJson {
            events,
            timeout_sec,
            uses_exec_args,
            default_client_name,
            ..
        } = &spec.setup
        else {
            unreachable!();
        };

        let path = resolve_host_config_path(spec, env)?;
        let original = read_setup_file(&path)?;
        let mut config = match &original {
            Some(bytes) => parse_host_json_object(bytes)?,
            None => Map::new(),
        };
        if original.is_some() && config.get("version").and_then(Value::as_u64) != Some(1) {
            return Err(format!("{} Hook 文件必须使用 version 1", spec.display_name));
        }
        config.insert("version".to_string(), Value::Number(1.into()));

        let hooks = match config.get("hooks") {
            None => Map::new(),
            Some(Value::Object(map)) => map.clone(),
            Some(_) => return Err("Hook 配置必须是 JSON 对象".to_string()),
        };

        if !is_absolute_path_str(&config_dir.to_string_lossy(), env.is_windows()) {
            return Err("Runtime 配置目录必须使用绝对路径".to_string());
        }
        let token_file = config_dir
            .join("clients")
            .join(format!("{default_client_name}.json"));
        let current_exe = env.cli_executable();
        let expected = build_native_direct_handler(
            &spec.id,
            &current_exe,
            &token_file,
            *timeout_sec,
            *uses_exec_args,
            env.is_windows(),
        )?;

        let mut installed_events = 0usize;
        let mut has_managed_handlers = false;
        let mut has_legacy_node_hooks = false;
        let mut stale_managed = false;
        let mut mode: Option<String> = None;
        let mut cleaned = hooks.clone();

        for event in events {
            let handlers = match hooks.get(event) {
                None => Vec::new(),
                Some(Value::Array(arr)) => arr.clone(),
                Some(_) => return Err(format!("无法合并 {event}，预期为数组")),
            };

            let mut owned_count = 0usize;
            let mut exact_match = false;
            let mut remaining = Vec::new();
            for h in &handlers {
                let obj = h
                    .as_object()
                    .ok_or_else(|| "Hook 配置必须是 JSON 对象".to_string())?;
                if let Some(kind) = classify_direct_handler(
                    &spec.id,
                    obj,
                    *uses_exec_args,
                    &current_exe,
                    env.is_windows(),
                ) {
                    if kind == ManagedMatchKind::LegacyNode {
                        has_legacy_node_hooks = true;
                    }
                    owned_count += 1;
                    exact_match = h == &expected;
                    if install && owned_count == 1 {
                        remaining.push(expected.clone());
                    }
                } else {
                    remaining.push(h.clone());
                }
            }
            if install && owned_count == 0 {
                remaining.push(expected.clone());
            }

            let owned = owned_count > 0;
            let configured_event = owned_count == 1 && exact_match;
            if owned {
                has_managed_handlers = true;
            }
            if owned && !configured_event {
                stale_managed = true;
            }
            if configured_event {
                installed_events += 1;
                if event == "PostToolUse" || event == "postToolUse" {
                    mode = Some("command".to_string());
                }
            }

            if !remaining.is_empty() {
                cleaned.insert(event.clone(), Value::Array(remaining));
            } else if owned {
                cleaned.remove(event);
            }
        }

        config.insert("hooks".to_string(), Value::Object(cleaned));
        let total_events = events.len();
        let configured = installed_events == total_events && !stale_managed;
        let last_drop = latest_drop_for(config_dir, &spec.id)?;
        let report = HostSetupCheckReport {
            configured,
            installed_events,
            total_events,
            legacy_pre_tool_use: false,
            mode,
            last_drop,
            stale_managed: stale_managed.then_some(true),
            post_tool_event: None,
        };
        let inspection = HostDoctorInspection {
            report,
            config_exists: original.is_some(),
            has_legacy_node_hooks,
            uses_mcp_post_tool: false,
        };
        Ok(MergeOutcome {
            original,
            config,
            inspection,
            has_managed_handlers,
        })
    }
}

impl HookInstaller for DirectJsonInstaller {
    fn check(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        _port: u16,
    ) -> Result<HostDoctorInspection, String> {
        let outcome = Self::run_merge(spec, env, config_dir, false)?;
        Ok(outcome.inspection)
    }

    fn install(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        port: u16,
        _post_tool_mode: Option<&str>,
        stdout: &mut dyn Write,
    ) -> Result<(), String> {
        let HostSetupSpec::DirectJson {
            default_client_name,
            ..
        } = &spec.setup
        else {
            unreachable!();
        };
        let path = resolve_host_config_path(spec, env)?;
        let MergeOutcome {
            original, config, ..
        } = Self::run_merge(spec, env, config_dir, true)?;

        let file_id = format!("clients/{default_client_name}");
        let (cred, _) = ensure_client_credential(
            config_dir,
            port,
            &file_id,
            default_client_name,
            "observe",
            true,
            false,
        )
        .map_err(|e| format!("配对失败（{}）", e.code()))?;
        if cred.scopes.len() != 1 || cred.scopes[0] != "observe" {
            return Err("已有同名凭证的授权与守夜预设不符".to_string());
        }

        let next = format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(config))
                .map_err(|_| "无法序列化宿主 Hook 配置".to_string())?
        );
        if let Some(backup) = write_setup_file(&path, original.as_deref(), &next)? {
            let _ = writeln!(stdout, "备份：{}", backup.display());
        }
        let _ = writeln!(
            stdout,
            "已配置：{}\n在本次 setup 命令末尾加 --check 可核对配置。",
            path.display()
        );
        if spec.id == "copilot-cli" {
            let _ = writeln!(stdout, "重启 GitHub Copilot CLI 后生效。");
        }
        Ok(())
    }

    fn uninstall(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        _port: u16,
        stdout: &mut dyn Write,
    ) -> Result<(), String> {
        let path = resolve_host_config_path(spec, env)?;
        let MergeOutcome {
            original,
            config,
            has_managed_handlers: has_managed,
            ..
        } = Self::run_merge(spec, env, config_dir, false)?;
        if !has_managed {
            let _ = writeln!(stdout, "当前没有 Maneki 管理的 Hook。");
            return Ok(());
        }
        let next = format!(
            "{}\n",
            serde_json::to_string_pretty(&Value::Object(config))
                .map_err(|_| "无法序列化宿主 Hook 配置".to_string())?
        );
        if let Some(backup) = write_setup_file(&path, original.as_deref(), &next)? {
            let _ = writeln!(stdout, "备份：{}", backup.display());
        }
        let _ = writeln!(stdout, "已移除 Maneki Hook：{}", path.display());
        if spec.id == "copilot-cli" {
            let _ = writeln!(stdout, "重启 GitHub Copilot CLI 后生效。");
        }
        Ok(())
    }
}

/// 构造原生 `DirectJson` 处理器（Copilot CLI `exec`+`args` 或 Cursor PowerShell 单引号字面量）。
pub fn build_native_direct_handler(
    host_id: &str,
    exe: &Path,
    token_file: &Path,
    timeout_sec: u32,
    uses_exec_args: bool,
    is_windows: bool,
) -> Result<Value, String> {
    let exe_str = exe.to_string_lossy();
    let token_str = token_file.to_string_lossy();
    let timeout = if timeout_sec > 0 {
        timeout_sec
    } else {
        (HOOK_TIMEOUT_MS.div_ceil(1000)) as u32
    };
    if !uses_exec_args {
        let prefix = if is_windows { "& " } else { "" };
        let command = format!(
            "{prefix}{} hook {host_id} --token-file {} --maneki-managed",
            cursor_literal(&exe_str, is_windows)?,
            cursor_literal(&token_str, is_windows)?
        );
        return Ok(json!({
            "type": "command",
            "command": command,
            "timeout": timeout,
            "failClosed": false
        }));
    }
    Ok(json!({
        "type": "command",
        "exec": exe_str,
        "timeoutSec": timeout,
        "args": ["hook", host_id, "--token-file", token_str, "--maneki-managed"]
    }))
}

fn has_unsafe_cursor_literal_char(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            '\u{2018}'..='\u{201B}' | '\u{007F}' | '\u{0085}' | '\u{2028}' | '\u{2029}'
        ) || (c as u32) <= 0x1F
    })
}

fn cursor_literal(path: &str, is_windows: bool) -> Result<String, String> {
    if !is_absolute_path_str(path, is_windows)
        || has_unsafe_cursor_literal_char(path)
        || (!is_windows && path.contains('\''))
    {
        return Err("Cursor Hook 路径含有不支持的字符".to_string());
    }
    Ok(format!("'{}'", path.replace('\'', "''")))
}

fn classify_direct_handler(
    host_id: &str,
    obj: &Map<String, Value>,
    uses_exec_args: bool,
    current_exe: &Path,
    is_windows: bool,
) -> Option<ManagedMatchKind> {
    if obj.get("type").and_then(Value::as_str) != Some("command") {
        return None;
    }
    let expected_token_name = format!("{host_id}-watchdog.json");

    if !uses_exec_args {
        // Cursor: command 字符串
        let cmd = obj.get("command").and_then(Value::as_str)?;
        if cmd.starts_with("& ") != is_windows || has_unsafe_cursor_literal_char(cmd) {
            return None;
        }
        let body = if is_windows { &cmd[2..] } else { cmd };
        let suffix = " --maneki-managed";
        let rest = body.strip_suffix(suffix)?;
        let middle = format!(" hook {host_id} --token-file ");
        let (head, token_lit) = rest.split_once(&middle)?;
        let token = unquote_ps_literal(token_lit)?;
        if !is_absolute_path_str(&token, is_windows)
            || path_basename_any(&token) != expected_token_name
        {
            return None;
        }
        // 形式 A（v3 原生）：`'<exe>'`
        if let Some(exe) = unquote_ps_literal(head) {
            if is_absolute_path_str(&exe, is_windows) && is_native_maneki_exe(&exe, current_exe) {
                return Some(ManagedMatchKind::NativeV3);
            }
        }
        // 形式 B（v2 / alpha.10 旧版）：`'<exec>' '<entry>'`
        if let Some((exec, entry)) = split_two_ps_literals(head) {
            if is_legacy_direct_invocation(&exec, &entry, is_windows) {
                return Some(ManagedMatchKind::LegacyNode);
            }
        }
        return None;
    }

    // Copilot CLI: exec + args
    let exec = obj.get("exec").and_then(Value::as_str)?;
    let args = obj.get("args").and_then(Value::as_array)?;
    if !is_absolute_path_str(exec, is_windows) {
        return None;
    }
    // 形式 A（v3 原生，5 项 args）：["hook", host_id, "--token-file", token, "--maneki-managed"]
    if args.len() == 5
        && args[0].as_str() == Some("hook")
        && args[1].as_str() == Some(host_id)
        && args[2].as_str() == Some("--token-file")
        && args[4].as_str() == Some("--maneki-managed")
    {
        let token = args[3].as_str()?;
        if is_absolute_path_str(token, is_windows)
            && path_basename_any(token) == expected_token_name
            && is_native_maneki_exe(exec, current_exe)
        {
            return Some(ManagedMatchKind::NativeV3);
        }
    }
    // 形式 B（v2 / alpha.10 旧版，6 项 args）：[entry, "hook", host_id, "--token-file", token, "--maneki-managed"]
    if args.len() == 6
        && args[1].as_str() == Some("hook")
        && args[2].as_str() == Some(host_id)
        && args[3].as_str() == Some("--token-file")
        && args[5].as_str() == Some("--maneki-managed")
    {
        let entry = args[0].as_str()?;
        let token = args[4].as_str()?;
        if is_absolute_path_str(token, is_windows)
            && path_basename_any(token) == expected_token_name
            && is_legacy_direct_invocation(exec, entry, is_windows)
        {
            return Some(ManagedMatchKind::LegacyNode);
        }
    }
    None
}

fn is_legacy_direct_invocation(exec: &str, entry: &str, is_windows: bool) -> bool {
    if !is_absolute_path_str(exec, is_windows) || !is_absolute_path_str(entry, is_windows) {
        return false;
    }
    if is_legacy_installed_invocation(exec, entry) {
        return true;
    }
    let exec_base = path_basename_any(exec).to_ascii_lowercase();
    let is_node = matches!(
        exec_base.as_str(),
        "node" | "node.exe" | "nodejs" | "nodejs.exe"
    );
    is_node && path_basename_any(entry) == "main.js"
}

fn unquote_ps_literal(s: &str) -> Option<String> {
    let inner = s.strip_prefix('\'')?.strip_suffix('\'')?;
    if inner.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\'' {
            if chars.next() == Some('\'') {
                out.push('\'');
            } else {
                return None;
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

fn split_two_ps_literals(s: &str) -> Option<(String, String)> {
    let bytes = s.as_bytes();
    if bytes.first() != Some(&b'\'') {
        return None;
    }
    let mut i = 1;
    let mut first = String::new();
    while i < bytes.len() {
        if bytes[i] == b'\'' {
            if i + 1 < bytes.len() && bytes[i + 1] == b'\'' {
                first.push('\'');
                i += 2;
                continue;
            }
            // 结束第一个单引号字面量
            let rest = &s[i + 1..];
            let second_lit = rest.strip_prefix(' ')?;
            let second = unquote_ps_literal(second_lit)?;
            if first.is_empty() {
                return None;
            }
            return Some((first, second));
        }
        let ch = s[i..].chars().next()?;
        first.push(ch);
        i += ch.len_utf8();
    }
    None
}

// ---------------------------------------------------------------------------
// 3. OpenCodePluginInstaller (Template v3 + Byte-Exact v1/v2/v3 Recognition)
// ---------------------------------------------------------------------------

struct OpenCodePluginInstaller;

impl HookInstaller for OpenCodePluginInstaller {
    fn check(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        port: u16,
    ) -> Result<HostDoctorInspection, String> {
        let HostSetupSpec::PluginTemplate {
            default_client_name,
            ..
        } = &spec.setup
        else {
            unreachable!();
        };
        let path = resolve_host_config_path(spec, env)?;
        let original = read_managed_opencode_file(&path)?;
        if !is_absolute_path_str(&config_dir.to_string_lossy(), env.is_windows()) {
            return Err("Runtime 配置目录必须使用绝对路径".to_string());
        }
        let token_file = config_dir
            .join("clients")
            .join(format!("{default_client_name}.json"));
        let expected = opencode_plugin_v3(
            &env.cli_executable().to_string_lossy(),
            &token_file.to_string_lossy(),
            port,
        );
        let configured = original
            .as_ref()
            .is_some_and(|(bytes, _)| bytes.as_slice() == expected.as_bytes());
        let stale = original.is_some() && !configured;
        let has_legacy_node_hooks = original
            .as_ref()
            .is_some_and(|(_, ver)| *ver == 1 || *ver == 2);

        let report = HostSetupCheckReport {
            configured,
            installed_events: usize::from(configured),
            total_events: 1,
            legacy_pre_tool_use: false,
            mode: original.as_ref().map(|_| "plugin".to_string()),
            last_drop: None,
            stale_managed: stale.then_some(true),
            post_tool_event: None,
        };
        Ok(HostDoctorInspection {
            report,
            config_exists: original.is_some(),
            has_legacy_node_hooks,
            uses_mcp_post_tool: false,
        })
    }

    fn install(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        config_dir: &Path,
        port: u16,
        _post_tool_mode: Option<&str>,
        stdout: &mut dyn Write,
    ) -> Result<(), String> {
        let HostSetupSpec::PluginTemplate {
            default_client_name,
            ..
        } = &spec.setup
        else {
            unreachable!();
        };
        let path = resolve_host_config_path(spec, env)?;
        let original = read_managed_opencode_file(&path)?;
        if !is_absolute_path_str(&config_dir.to_string_lossy(), env.is_windows()) {
            return Err("Runtime 配置目录必须使用绝对路径".to_string());
        }
        let file_id = format!("clients/{default_client_name}");
        let (cred, token_file) = ensure_client_credential(
            config_dir,
            port,
            &file_id,
            default_client_name,
            "observe",
            true,
            false,
        )
        .map_err(|e| format!("配对失败（{}）", e.code()))?;
        if cred.name.as_deref() != Some(default_client_name.as_str())
            || cred.scopes.len() != 1
            || cred.scopes[0] != "observe"
        {
            return Err("已有 OpenCode 凭证的身份或授权与守夜预设不符".to_string());
        }
        let next = opencode_plugin_v3(
            &env.cli_executable().to_string_lossy(),
            &token_file.to_string_lossy(),
            port,
        );
        if let Some(backup) = write_setup_file(
            &path,
            original.as_ref().map(|(b, _)| b.as_slice()),
            &next,
        )? {
            let _ = writeln!(stdout, "备份：{}", backup.display());
        }
        let _ = writeln!(
            stdout,
            "已配置 OpenCode 2 插件。若未自动加载，请重启 OpenCode 服务。"
        );
        Ok(())
    }

    fn uninstall(
        &self,
        spec: &AgentHostSpec,
        env: &CliEnv,
        _config_dir: &Path,
        _port: u16,
        stdout: &mut dyn Write,
    ) -> Result<(), String> {
        let path = resolve_host_config_path(spec, env)?;
        let Some((original, _)) = read_managed_opencode_file(&path)? else {
            let _ = writeln!(stdout, "当前没有小招管理的 OpenCode 2 插件。");
            return Ok(());
        };
        let backup = PathBuf::from(format!("{}.maneki-{}.bak", path.display(), Uuid::new_v4()));
        // 再次核对文件内容未被并发篡改
        let current = read_managed_opencode_file(&path)?;
        if current.as_ref().map(|(b, _)| b.as_slice()) != Some(original.as_slice()) {
            return Err("插件已被其他程序更新，请重新执行".to_string());
        }
        fs::rename(&path, &backup).map_err(|e| format!("无法移除插件文件：{e}"))?;
        let _ = writeln!(stdout, "OpenCode 2 插件已移除。备份：{}", backup.display());
        Ok(())
    }
}

fn read_managed_opencode_file(path: &Path) -> Result<Option<(Vec<u8>, u8)>, String> {
    let meta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("无法读取 OpenCode 插件：{err}")),
    };
    if meta.file_type().is_file() && meta.len() <= MAX_OPENCODE_PLUGIN_BYTES {
        if let Some(content) = read_setup_file(path)? {
            if let Some(version) = detect_managed_opencode_plugin_version(&content) {
                return Ok(Some((content, version)));
            }
        }
    }
    Err("OpenCode 同名插件不属于小招或已被修改，请先核对文件。".to_string())
}

const OPENCODE_PARENT_HINT_JS: &str = r#"
    const folder = dirname(location.directory);
    const label = basename(folder).trim();
    const projectParent = folder !== parse(folder).root && label && label.length <= 64 &&
      !/[\\/:\x00-\x1f\x7f-\x9f]/.test(label) && label !== "." && label !== ".." &&
      !/^[\\/]{2}[?.][\\/]|[\\/]\.{1,2}(?:[\\/]|$)/.test(location.directory) ? label : undefined;"#;

fn opencode_body_legacy(version: u8) -> String {
    let extra_imports = if version == 2 { ", dirname, parse" } else { "" };
    let parent_code = if version == 2 {
        OPENCODE_PARENT_HINT_JS
    } else {
        ""
    };
    let parent_field = if version == 2 { ", projectParent" } else { "" };
    format!(
        r#";
import {{ execFile }} from "node:child_process";
import {{ basename, isAbsolute{extra_imports} }} from "node:path";

const phases = {{
  "session.execution.started": "thinking",
  "session.step.first-token": "working",
  "session.execution.succeeded": "completed",
  "session.execution.failed": "failed",
  "session.execution.interrupted": "cancelled",
}};

export default {{
  id: "maneki.watchdog",
  async server() {{ return {{}}; }},
  setup(ctx) {{
    if (!ctx.app?.version?.startsWith("2.") || !ctx.event?.subscribe) return;
    const location = ctx.location;
    if (typeof location?.directory !== "string" || !isAbsolute(location.directory)) return;
    const projectName = basename(location.directory).trim().slice(0, 80);
    if (!projectName || /[\\/\x00-\x1f\x7f-\x9f]/.test(projectName)) return;{parent_code}
    const controller = new AbortController();
    const {{ signal }} = controller;
    const recent = new Map();
    const pending = [];
    let sending = false;

    function owns(ref) {{
      return ref?.directory === location.directory && ref.workspaceID === location.workspaceID;
    }}

    async function belongsToSession(item) {{
      // 执行事件可能没有 location，子会话也可沿用父会话位置。仅校验当前会话元数据。
      const query = new AbortController();
      const abort = () => query.abort();
      signal.addEventListener("abort", abort, {{ once: true }});
      const timer = setTimeout(abort, 500);
      try {{
        const info = await Promise.race([
          ctx.session.get({{ sessionID: item.sessionId }}, {{ signal: query.signal }}),
          new Promise(resolve => query.signal.addEventListener("abort", () => resolve(null), {{ once: true }})),
        ]);
        return info?.id === item.sessionId && !info.parentID && owns(info.location);
      }} finally {{
        clearTimeout(timer);
        signal.removeEventListener("abort", abort);
      }}
    }}

    function report({{ sessionId, phase, observedAt }}) {{
      const [node, cli, tokenFile, port] = target;
      return new Promise(resolve => {{
        const child = execFile(node, [cli, "opencode-event", tokenFile, String(port)], {{
          signal, shell: false, windowsHide: true, timeout: 1500, maxBuffer: 4096,
          env: {{ SystemRoot: process.env.SystemRoot }},
        }}, () => resolve());
        child.stdin?.on("error", () => {{}});
        child.stdin?.end(JSON.stringify({{ sessionId, phase, observedAt, projectName{parent_field} }}));
      }});
    }}

    async function drain() {{
      if (sending) return;
      sending = true;
      try {{
        while (!signal.aborted && pending.length) {{
          const item = pending.shift();
          try {{
            const previous = recent.get(item.sessionId);
            if (previous && (item.seq <= previous.seq || item.observedAt < previous.observedAt)) continue;
            if (!await belongsToSession(item) || signal.aborted) continue;
            recent.delete(item.sessionId);
            if (recent.size >= 64) recent.delete(recent.keys().next().value);
            // 去重水位始终前进，工作续期则只参考上次实际尝试上报的事件时间。
            const send = previous?.phase !== item.phase ||
              (item.phase === "working" && item.observedAt - previous.reportedAt >= 60_000);
            recent.set(item.sessionId, {{ ...item, reportedAt: send ? item.observedAt : previous.reportedAt }});
            if (!send) continue;
            await report(item);
          }} catch {{ /* 单次失败不影响后续事件。 */ }}
        }}
      }} finally {{ sending = false; }}
    }}

    function enqueue(item) {{
      const index = pending.findLastIndex(entry => entry.sessionId === item.sessionId);
      if (index >= 0) {{
        const previous = pending[index];
        if (item.seq <= previous.seq || item.observedAt < previous.observedAt) return;
        if (item.phase === previous.phase) pending.splice(index, 1);
      }}
      if (pending.length >= 32) {{
        // 优先丢弃进行中的阶段，保留已经排队的终态。
        const active = entry => entry.phase === "thinking" || entry.phase === "working";
        const expendable = pending.findIndex(active);
        if (expendable < 0 && active(item)) return;
        pending.splice(Math.max(0, expendable), 1);
      }}
      pending.push(item);
      void drain();
    }}

    async function watch() {{
      for await (const event of ctx.event.subscribe({{ types: Object.keys(phases), signal }})) {{
        if (signal.aborted) break;
        const sessionId = event?.data?.sessionID;
        const seq = event?.durable?.seq;
        const observedAt = event?.created;
        if (!Object.hasOwn(phases, event?.type) || event.data?.parentID ||
            typeof sessionId !== "string" || !/^ses[A-Za-z0-9_.:-]{{1,157}}$/.test(sessionId) ||
            !Number.isSafeInteger(seq) || seq < 0 || event.durable.aggregateID !== sessionId ||
            !Number.isSafeInteger(observedAt) || observedAt <= 0 || observedAt > Date.now() ||
            (event.location !== undefined && !owns(event.location))) continue;
        enqueue({{ sessionId, seq, phase: phases[event.type], observedAt }});
      }}
    }}

    const close = () => {{
      controller.abort();
      pending.length = 0;
      recent.clear();
    }};
    void watch().then(close, close);
    return close;
  }},
}};
"#
    )
}

fn opencode_body_v3() -> String {
    format!(
        r#";
import {{ execFile }} from "node:child_process";
import {{ basename, isAbsolute, dirname, parse }} from "node:path";

const phases = {{
  "session.execution.started": "thinking",
  "session.step.first-token": "working",
  "session.execution.succeeded": "completed",
  "session.execution.failed": "failed",
  "session.execution.interrupted": "cancelled",
}};

export default {{
  id: "maneki.watchdog",
  async server() {{ return {{}}; }},
  setup(ctx) {{
    if (!ctx.app?.version?.startsWith("2.") || !ctx.event?.subscribe) return;
    const location = ctx.location;
    if (typeof location?.directory !== "string" || !isAbsolute(location.directory)) return;
    const projectName = basename(location.directory).trim().slice(0, 80);
    if (!projectName || /[\\/\x00-\x1f\x7f-\x9f]/.test(projectName)) return;{OPENCODE_PARENT_HINT_JS}
    const controller = new AbortController();
    const {{ signal }} = controller;
    const recent = new Map();
    const pending = [];
    let sending = false;

    function owns(ref) {{
      return ref?.directory === location.directory && ref.workspaceID === location.workspaceID;
    }}

    async function belongsToSession(item) {{
      // 执行事件可能没有 location，子会话也可沿用父会话位置。仅校验当前会话元数据。
      const query = new AbortController();
      const abort = () => query.abort();
      signal.addEventListener("abort", abort, {{ once: true }});
      const timer = setTimeout(abort, 500);
      try {{
        const info = await Promise.race([
          ctx.session.get({{ sessionID: item.sessionId }}, {{ signal: query.signal }}),
          new Promise(resolve => query.signal.addEventListener("abort", () => resolve(null), {{ once: true }})),
        ]);
        return info?.id === item.sessionId && !info.parentID && owns(info.location);
      }} finally {{
        clearTimeout(timer);
        signal.removeEventListener("abort", abort);
      }}
    }}

    function report({{ sessionId, phase, observedAt }}) {{
      const [cli, tokenFile, port] = target;
      return new Promise(resolve => {{
        const child = execFile(cli, ["opencode-event", tokenFile, String(port)], {{
          signal, shell: false, windowsHide: true, timeout: 1500, maxBuffer: 4096,
          env: {{ SystemRoot: process.env.SystemRoot }},
        }}, () => resolve());
        child.stdin?.on("error", () => {{}});
        child.stdin?.end(JSON.stringify({{ sessionId, phase, observedAt, projectName, projectParent }}));
      }});
    }}

    async function drain() {{
      if (sending) return;
      sending = true;
      try {{
        while (!signal.aborted && pending.length) {{
          const item = pending.shift();
          try {{
            const previous = recent.get(item.sessionId);
            if (previous && (item.seq <= previous.seq || item.observedAt < previous.observedAt)) continue;
            if (!await belongsToSession(item) || signal.aborted) continue;
            recent.delete(item.sessionId);
            if (recent.size >= 64) recent.delete(recent.keys().next().value);
            // 去重水位始终前进，工作续期则只参考上次实际尝试上报的事件时间。
            const send = previous?.phase !== item.phase ||
              (item.phase === "working" && item.observedAt - previous.reportedAt >= 60_000);
            recent.set(item.sessionId, {{ ...item, reportedAt: send ? item.observedAt : previous.reportedAt }});
            if (!send) continue;
            await report(item);
          }} catch {{ /* 单次失败不影响后续事件。 */ }}
        }}
      }} finally {{ sending = false; }}
    }}

    function enqueue(item) {{
      const index = pending.findLastIndex(entry => entry.sessionId === item.sessionId);
      if (index >= 0) {{
        const previous = pending[index];
        if (item.seq <= previous.seq || item.observedAt < previous.observedAt) return;
        if (item.phase === previous.phase) pending.splice(index, 1);
      }}
      if (pending.length >= 32) {{
        // 优先丢弃进行中的阶段，保留已经排队的终态。
        const active = entry => entry.phase === "thinking" || entry.phase === "working";
        const expendable = pending.findIndex(active);
        if (expendable < 0 && active(item)) return;
        pending.splice(Math.max(0, expendable), 1);
      }}
      pending.push(item);
      void drain();
    }}

    async function watch() {{
      for await (const event of ctx.event.subscribe({{ types: Object.keys(phases), signal }})) {{
        if (signal.aborted) break;
        const sessionId = event?.data?.sessionID;
        const seq = event?.durable?.seq;
        const observedAt = event?.created;
        if (!Object.hasOwn(phases, event?.type) || event.data?.parentID ||
            typeof sessionId !== "string" || !/^ses[A-Za-z0-9_.:-]{{1,157}}$/.test(sessionId) ||
            !Number.isSafeInteger(seq) || seq < 0 || event.durable.aggregateID !== sessionId ||
            !Number.isSafeInteger(observedAt) || observedAt <= 0 || observedAt > Date.now() ||
            (event.location !== undefined && !owns(event.location))) continue;
        enqueue({{ sessionId, seq, phase: phases[event.type], observedAt }});
      }}
    }}

    const close = () => {{
      controller.abort();
      pending.length = 0;
      recent.clear();
    }};
    void watch().then(close, close);
    return close;
  }},
}};
"#
    )
}

/// 生成旧版 OpenCode 2 插件模板 v1 或 v2（仅用于逐字节升级/卸载识别与测试对照）。
pub fn opencode_plugin_legacy(
    node: &str,
    cli: &str,
    token_file: &str,
    port: u16,
    version: u8,
) -> String {
    let target = serde_json::to_string(&json!([node, cli, token_file, port]))
        .expect("serializing target tuple");
    format!(
        "// Maneki OpenCode 2 watchdog v{version}\nconst target = {target}{}",
        opencode_body_legacy(version)
    )
}

/// 生成 v3 原生 OpenCode 2 插件模板（无 shell `execFile` 直接调用 `maneki(.exe) opencode-event`，绝不嵌入令牌值）。
pub fn opencode_plugin_v3(cli_exe: &str, token_file: &str, port: u16) -> String {
    let target = serde_json::to_string(&json!([cli_exe, token_file, port]))
        .expect("serializing target tuple");
    format!(
        "// Maneki OpenCode 2 watchdog v3\nconst target = {target}{}",
        opencode_body_v3()
    )
}

/// 逐字节识别 OpenCode 2 托管插件版本（1 / 2 / 3）；凡经用户修改均返回 `None`。
pub fn detect_managed_opencode_plugin_version(bytes: &[u8]) -> Option<u8> {
    let text = std::str::from_utf8(bytes).ok()?;
    for version in [3_u8, 2_u8, 1_u8] {
        let prefix = format!("// Maneki OpenCode 2 watchdog v{version}\nconst target = ");
        if !text.starts_with(&prefix) {
            continue;
        }
        let suffix = if version == 3 {
            opencode_body_v3()
        } else {
            opencode_body_legacy(version)
        };
        if !text.ends_with(&suffix) || text.len() <= prefix.len() + suffix.len() {
            return None;
        }
        let json_slice = &text[prefix.len()..text.len() - suffix.len()];
        let arr: Vec<Value> = serde_json::from_str(json_slice).ok()?;
        if version == 3 {
            if arr.len() != 3 {
                return None;
            }
            let cli = arr[0].as_str()?;
            let token_file = arr[1].as_str()?;
            let port = arr[2].as_u64().and_then(|p| u16::try_from(p).ok())?;
            if port == 0
                || !is_any_absolute_path(cli)
                || !is_any_absolute_path(token_file)
                || path_basename_any(token_file) != "opencode-watchdog.json"
            {
                return None;
            }
            let rebuilt = opencode_plugin_v3(cli, token_file, port);
            return (rebuilt.as_bytes() == bytes).then_some(3);
        }
        if arr.len() != 4 {
            return None;
        }
        let node = arr[0].as_str()?;
        let cli = arr[1].as_str()?;
        let token_file = arr[2].as_str()?;
        let port = arr[3].as_u64().and_then(|p| u16::try_from(p).ok())?;
        if port == 0
            || !is_any_absolute_path(node)
            || !is_any_absolute_path(cli)
            || !is_any_absolute_path(token_file)
            || path_basename_any(token_file) != "opencode-watchdog.json"
        {
            return None;
        }
        let rebuilt = opencode_plugin_legacy(node, cli, token_file, port, version);
        return (rebuilt.as_bytes() == bytes).then_some(version);
    }
    None
}
