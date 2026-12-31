//! `maneki-cli` — Maneki v3 统一原生 Rust CLI、超快同步 Hook 执行器、声明式配置管理器与原生 MCP stdio 桥。
//!
//! 关键架构不变量：
//! - `maneki hook` / `opencode-event` / `claude-usage` / `report` / `test-ping` 等快速路径全部采用零 Tokio 同步
//!   `maneki_protocol::SyncManekiClient`，绝不初始化异步运行时；
//! - `maneki mcp [--codex-hook]` 懒初始化单线程 Tokio 运行时与官方 `rmcp` stdio 桥，按凭证 scope 动态过滤工具；
//! - 暴露 [`try_dispatch_legacy_runtime_bundle`] 供 `maneki-runtime.exe` 无缝接管 alpha.10 旧版 `maneki-cli-bundle.mjs` 调用。

pub mod admin;
pub mod claude_usage;
pub mod commands;
pub mod doctor;
pub mod env;
pub mod hooks;
pub mod legacy_shim;
pub mod mcp;
pub mod setup;
pub mod test_ping;

use std::ffi::OsString;
use std::io::{self, Write};

pub use env::CliEnv;
pub use hooks::{
    ClaudeCodeHookParser, CodexHookParser, CopilotCliHookParser, CursorHookParser,
    GeminiCliHookParser, HookParser, OpenCodeEventParser, ParsedHookEvent,
};
pub use legacy_shim::{match_legacy_runtime_bundle_args, try_dispatch_legacy_runtime_bundle};
pub use mcp::{tools_for_credential, tools_for_scopes, validate_codex_hook_call, ManekiMcpServer};
pub use setup::{
    classify_grouped_hook_command, detect_managed_opencode_plugin_version, inspect_host,
    opencode_plugin_legacy, opencode_plugin_v3, HookInstaller, HostDoctorInspection,
    HostSetupCheckReport,
};

const USAGE_TEXT: &str = "\
Maneki v3 CLI
用法：
  maneki setup <codex|claude-code|gemini-cli|copilot-cli|cursor|opencode> [--uninstall|--check [--json]|--post-tool-use <command|mcp|batch>] [--config-dir <dir>] [--port <n>]
  maneki setup-claude-usage [--uninstall|--print-command|--wrap] [--config-dir <dir>] [--port <n>]
  maneki claude-usage [--token-file <path>] [--port <n>]
  maneki doctor [--host <id>] [--json] [--config-dir <dir>] [--port <n>]
  maneki test-ping --host <id> [--token-file <path>] [--config-dir <dir>] [--port <n>] [--json]
  maneki diagnostics [--output <file>] [--config-dir <dir>] [--port <n>] [--token-file <path>]
  maneki pair <name> [--preset watchdog|bot|full | --scopes ...] [--config-dir <dir>] [--port <n>] [--mcp-config] [--unique-name]
  maneki revoke <name|clientId> [--config-dir <dir>] [--port <n>]
  maneki mcp [--codex-hook]
  maneki hook <codex|claude-code|gemini-cli|copilot-cli|cursor> [--token-file <path>]
  maneki report --host <host> --session <id> [--project <name>] --phase <phase> [--summary <text>]
  maneki state get | set <state> [--source-id <uuid>]
  maneki say <text> [--ttl <ms>]
  maneki play <action>
  maneki briefing
  maneki remind --after-seconds <n> --message <text> [--request-id <id>]
  maneki reminders
  maneki graceful-stop [--config-dir <dir>] [--port <n>] [--timeout-ms <n>]
";

/// 统一 CLI 入口（接收不含 `argv[0]` 的子命令参数列表，返回进程退出码）。
///
/// 特别保证：`hook` / `opencode-event` / `claude-usage` / `report` / `test-ping` 等路径全程零 Tokio！
pub fn run_cli(args: &[OsString]) -> i32 {
    let env = CliEnv::from_process();
    let str_args: Vec<String> = args
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();

    // 快速路径优先分发，最小化启动开销
    match str_args.first().map(String::as_str) {
        Some("hook") => return hooks::run_hook_command(&str_args[1..], &env),
        Some("opencode-event") => return hooks::run_opencode_event_command(&str_args[1..], &env),
        Some("claude-usage") => return claude_usage::run_claude_usage_command(&str_args[1..], &env),
        Some("mcp") => {
            let mut stderr = io::stderr();
            return mcp::run_mcp_command(&str_args[1..], &env, &mut stderr);
        }
        _ => {}
    }

    let mut stdout = io::stdout();
    let mut stderr = io::stderr();
    run_cli_with_io(&str_args, &env, &mut stdout, &mut stderr)
}

/// 可注入环境与标准输出/错误流的 CLI 分发器（供单元测试和嵌入调用使用）。
pub fn run_cli_with_io(
    args: &[String],
    env: &CliEnv,
    stdout: &mut dyn Write,
    stderr: &mut dyn Write,
) -> i32 {
    let Some((command, rest)) = args.split_first() else {
        let _ = write!(stdout, "{USAGE_TEXT}");
        return 0;
    };

    match command.as_str() {
        "--help" | "-h" | "help" => {
            let _ = write!(stdout, "{USAGE_TEXT}");
            0
        }
        "--version" | "-V" => {
            let _ = writeln!(stdout, "maneki {}", env!("CARGO_PKG_VERSION"));
            0
        }
        "hook" => {
            let host_arg = rest.first().map(String::as_str).unwrap_or("");
            let Some(host) =
                maneki_core::ObservationHost::parse(host_arg).filter(|h| h.is_hook_host())
            else {
                let hosts: Vec<&str> = maneki_core::HOOK_HOSTS.iter().map(|h| h.as_str()).collect();
                let _ = writeln!(stderr, "用法：maneki hook <{}>", hosts.join("|"));
                return 2;
            };
            hooks::execute_hook_with_io(host, &rest[1..], env, None, stdout)
        }
        "opencode-event" => hooks::execute_opencode_event_with_io(rest, env, None),
        "claude-usage" => claude_usage::execute_claude_usage_with_io(rest, env, None),
        "report" => hooks::run_report_command(rest, env, stdout, stderr),
        "setup" => setup::run_setup_command(rest, env, stdout, stderr),
        "setup-claude-usage" => {
            claude_usage::run_setup_claude_usage_command(rest, env, stdout, stderr)
        }
        "doctor" => doctor::run_doctor_command(rest, env, stdout, stderr),
        "test-ping" => test_ping::run_test_ping_command(rest, env, stdout, stderr),
        "diagnostics" => doctor::run_diagnostics_command(rest, env, stdout, stderr),
        "pair" => commands::run_pair_command(rest, env, stdout, stderr),
        "revoke" => commands::run_revoke_command(rest, env, stdout, stderr),
        "state" => commands::run_state_command(rest, env, stdout, stderr),
        "say" => commands::run_say_command(rest, env, stdout, stderr),
        "play" => commands::run_play_command(rest, env, stdout, stderr),
        "briefing" => commands::run_briefing_command(env, stdout, stderr),
        "remind" => commands::run_remind_command(rest, env, stdout, stderr),
        "reminders" => commands::run_reminders_command(env, stdout, stderr),
        "graceful-stop" => commands::run_graceful_stop_command(rest, env, stdout, stderr),
        "mcp" => mcp::run_mcp_command(rest, env, stderr),
        unknown => {
            let _ = write!(stderr, "未知命令：{unknown}\n{USAGE_TEXT}");
            2
        }
    }
}
