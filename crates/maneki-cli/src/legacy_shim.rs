//! Alpha.10 原位升级兼容分发层（见 `docs/architecture.md §10.2`）。
//!
//! 当纯 Rust 版 `maneki-runtime.exe` 收到既有宿主配置发来的旧版调用：
//! `maneki-runtime.exe <...>/maneki-cli-bundle.mjs <hook|opencode-event|claude-usage|mcp> ...`
//! 本模块在无需 `.mjs` 文件存在的情况下，零开销直接分发至原生 Rust CLI 对应路径，
//! 保障既有 Codex `/hooks` 信任、各宿主 Hook 与 Bot MCP 配置原位升级零中断。

use std::ffi::OsString;

use maneki_core::contains_control_or_bidi;

const LEGACY_BUNDLE_FILENAME: &str = "maneki-cli-bundle.mjs";
const SUPPORTED_LEGACY_SUBCOMMANDS: &[&str] = &["hook", "opencode-event", "claude-usage", "mcp"];

/// 检测完整 `argv`（含 `argv[0]`）是否命中 alpha.10 `maneki-cli-bundle.mjs` 兼容分发规则；
/// 命中时返回应传递给 `run_cli` 的子命令参数切片（即 `&args[2..]`）。
pub fn match_legacy_runtime_bundle_args(args: &[OsString]) -> Option<&[OsString]> {
    if args.len() < 3 {
        return None;
    }
    let script_arg = args[1].to_str()?;
    if !is_legacy_bundle_path(script_arg) {
        return None;
    }
    let subcmd = args[2].to_str()?;
    if !SUPPORTED_LEGACY_SUBCOMMANDS.contains(&subcmd) {
        return None;
    }
    Some(&args[2..])
}

/// 供 `maneki-runtime.exe` 启动入口最先调用的零开销兼容分发器：
/// - 命中 `argv[1]` 以 `maneki-cli-bundle.mjs` 结尾且 `argv[2]` 为 `hook | opencode-event | claude-usage | mcp` 时，
///   直接分发至原生 Rust CLI 处理并返回 `Some(exit_code)`（不启动 Runtime 服务、不要求 `.mjs` 文件存在）；
/// - 未命中时返回 `None`，由调用方继续正常启动 Runtime。
pub fn try_dispatch_legacy_runtime_bundle(args: &[OsString]) -> Option<i32> {
    let cli_args = match_legacy_runtime_bundle_args(args)?;
    Some(crate::run_cli(cli_args))
}

fn is_legacy_bundle_path(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > 2048 || contains_control_or_bidi(raw) {
        return false;
    }
    if raw.split(['/', '\\']).any(|seg| seg == "..") {
        return false;
    }
    let basename = raw
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or("");
    basename.eq_ignore_ascii_case(LEGACY_BUNDLE_FILENAME)
}
