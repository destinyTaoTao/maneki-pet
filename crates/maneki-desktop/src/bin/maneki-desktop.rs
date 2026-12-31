#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! `maneki-desktop` — Maneki v3 纯 Rust Windows 原生桌宠主程序入口。
//!
//! 关键工程特性：
//! - 发行模式使用 `windows_subsystem = "windows"`，双击启动零控制台闪窗；
//! - 当通过重定向管道调用 `--assistant` / `--smoke-test` / `--capture-live` 时，
//!   直接写入继承的 `STD_OUTPUT_HANDLE` 管道句柄（100% 兼容 `apps/dsh-plugin` 与自动化测试）；
//! - 在交互式终端手工调用上述 CLI 模式时，仅在无有效标准输出句柄时附着父控制台。

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use maneki_desktop::assistant_cli::run_assistant_cli;
use maneki_desktop::capture::{run_capture_live, run_smoke_test};
use maneki_desktop::cli::{parse_cli_args, usage_text, DesktopPaths};
use maneki_desktop::windows_ui::run_desktop_app;

fn main() -> ExitCode {
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();

    let parsed = match parse_cli_args(&raw_args) {
        Ok(args) => args,
        Err(err) => {
            ensure_cli_console_if_needed();
            // 若参数来自 --assistant 契约失败，仍按单行 JSON 输出以兼容 dsh-plugin
            if raw_args
                .first()
                .and_then(|s| s.to_str())
                .is_some_and(|s| s == "--assistant")
            {
                let mut out = io::stdout();
                let _ = writeln!(out, r#"{{"error":"invalid_config"}}"#);
                let _ = out.flush();
                return ExitCode::from(1);
            }
            let _ = writeln!(io::stderr(), "{err}\n{}", usage_text());
            return ExitCode::from(2);
        }
    };

    if parsed.help {
        ensure_cli_console_if_needed();
        let mut out = io::stdout();
        let _ = write!(out, "{}", usage_text());
        let _ = out.flush();
        return ExitCode::SUCCESS;
    }

    if parsed.version {
        ensure_cli_console_if_needed();
        let mut out = io::stdout();
        let _ = writeln!(out, "maneki-desktop {}", env!("CARGO_PKG_VERSION"));
        let _ = out.flush();
        return ExitCode::SUCCESS;
    }

    let current_exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("maneki-desktop.exe"));
    let exe_dir = current_exe.parent();
    let paths = match DesktopPaths::resolve(&parsed, exe_dir) {
        Ok(p) => p,
        Err(err) => {
            ensure_cli_console_if_needed();
            if parsed.assistant.is_some() {
                let mut out = io::stdout();
                let _ = writeln!(out, r#"{{"error":"invalid_config"}}"#);
                let _ = out.flush();
                return ExitCode::from(1);
            }
            let _ = writeln!(io::stderr(), "{err}");
            return ExitCode::from(1);
        }
    };

    // 1. `--assistant` 单行 JSON 控制协议（零日志污染 stdout！）
    if let Some(ref req) = parsed.assistant {
        ensure_cli_console_if_needed();
        let mut out = io::stdout();
        let code = run_assistant_cli(req, &paths, &current_exe, &mut out);
        return ExitCode::from(code.clamp(0, 255) as u8);
    }

    // 2. `--smoke-test` 无头联调与内存采样
    if parsed.smoke_test {
        ensure_cli_console_if_needed();
        let mut out = io::stdout();
        return match run_smoke_test(&paths, &current_exe, &mut out) {
            Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
            Err(err) => {
                let _ = writeln!(io::stderr(), "smoke-test failed: {err}");
                ExitCode::from(1)
            }
        };
    }

    // 3. `--capture-live <dir>` 实机联调与 PNG 视觉快照导出
    if let Some(ref out_dir) = parsed.capture_live {
        ensure_cli_console_if_needed();
        let mut out = io::stdout();
        return match run_capture_live(&paths, &current_exe, out_dir, &mut out) {
            Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
            Err(err) => {
                let _ = writeln!(io::stderr(), "capture-live failed: {err}");
                ExitCode::from(1)
            }
        };
    }

    // 4. 原生 Windows 桌面主程序（日志写 stderr）
    let _ = tracing_subscriber::fmt()
        .with_writer(io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .with_target(false)
        .compact()
        .try_init();

    match run_desktop_app(&parsed, &paths, &current_exe) {
        Ok(code) => ExitCode::from(code.clamp(0, 255) as u8),
        Err(err) => {
            let _ = writeln!(io::stderr(), "maneki-desktop exited with error: {err}");
            ExitCode::from(1)
        }
    }
}

/// 在 `windows_subsystem = "windows"` 发行构建下：
/// 若标准输出已被管道/文件重定向（如 `dsh-plugin` 或测试），直接保留原句柄；
/// 若句柄为空且从交互式终端调用 CLI 参数，尝试附着父进程控制台以便可见输出。
fn ensure_cli_console_if_needed() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Console::{
            AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
        };
        unsafe {
            let has_stdout = GetStdHandle(STD_OUTPUT_HANDLE)
                .map(|h| !h.is_invalid() && !h.0.is_null())
                .unwrap_or(false);
            if !has_stdout {
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }
}
