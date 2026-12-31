//! `maneki-runtime` 独立本机回环后台进程入口。
//!
//! 关键不变量：
//! - 使用单线程 `#[tokio::main(flavor = "current_thread")]` 保证 ≤ 12 MiB 常驻内存目标；
//! - 入口优先检测 §10.2 旧版 alpha.10 `maneki-cli-bundle.mjs` 兼容调用钩子（Phase 4B 接入原生 CLI 分发）；
//! - 日志一律输出至 `stderr`，绝不污染 `stdout` 或打印令牌/路径正文；
//! - 支持 `--config-dir`、`--port`、`--trial` / `--native-trial`、`--portable`、`--origin-allowlist` 及优雅停机。

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use maneki_runtime::{
    detect_legacy_bundle_invocation, resolve_runtime_paths, start_runtime, LegacyCompatHandler,
    RuntimeOptions,
};
use tracing::{error, info, warn};

/// Phase 4B 已接入 `maneki_cli::try_dispatch_legacy_runtime_bundle` 统一兼容分发钩子（零 Tokio 快路径）。
const LEGACY_COMPAT_HANDLER: Option<LegacyCompatHandler> =
    Some(maneki_cli::try_dispatch_legacy_runtime_bundle);

fn main() -> ExitCode {
    let raw_args: Vec<OsString> = std::env::args_os().collect();

    // §10.2 alpha.10 原位升级兼容分发：在初始化 Tokio 运行时之前检测并零开销分发
    if let Some(inv) = detect_legacy_bundle_invocation(&raw_args) {
        if let Some(handler) = LEGACY_COMPAT_HANDLER {
            if let Some(code) = handler(&raw_args) {
                return ExitCode::from(code.clamp(0, 255) as u8);
            }
        }
        eprintln!(
            "legacy maneki-cli-bundle.mjs compat invocation detected (subcommand={}); install unified native CLI binary",
            inv.subcommand
        );
        return ExitCode::from(0);
    }

    run_tokio_runtime(raw_args)
}

#[tokio::main(flavor = "current_thread")]
async fn run_tokio_runtime(raw_args: Vec<OsString>) -> ExitCode {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .with_target(false)
        .compact()
        .init();

    let parsed = match parse_args(&raw_args[1..]) {
        Ok(Some(cfg)) => cfg,
        Ok(None) => return ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            return ExitCode::from(2);
        }
    };

    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(PathBuf::from));
    let paths = match resolve_runtime_paths(
        exe_dir.as_deref(),
        parsed.portable,
        parsed.trial,
        parsed.config_dir.as_deref(),
    ) {
        Ok(p) => p,
        Err(err) => {
            error!("failed to resolve runtime data paths: {err}");
            return ExitCode::from(1);
        }
    };

    let port = parsed.port.unwrap_or(paths.default_port);
    let mut opts = RuntimeOptions::new(paths.config_dir);
    opts.port = port;
    opts.mode = paths.mode;
    opts.origin_allowlist = parsed.origin_allowlist;
    #[cfg(windows)]
    {
        let notifier: std::sync::Arc<dyn maneki_runtime::core::SystemNotifier> =
            if matches!(paths.mode, maneki_runtime::storage::RunMode::Trial) {
                std::sync::Arc::new(maneki_platform_win::WinRtSystemNotifier::trial())
            } else {
                std::sync::Arc::new(maneki_platform_win::WinRtSystemNotifier::new())
            };
        opts.notifier = Some(notifier);
    }

    let runtime = match start_runtime(opts).await {
        Ok(rt) => rt,
        Err(err) => {
            error!("maneki-runtime startup failed: {err}");
            return ExitCode::from(1);
        }
    };

    info!(
        port = runtime.port,
        mode = paths.mode.as_str(),
        "maneki runtime ready"
    );

    let mut shutdown_rx = runtime.shutdown_receiver();
    tokio::select! {
        _ = wait_for_os_signal() => {
            info!("received OS termination signal, stopping gracefully");
        }
        _ = shutdown_rx.wait_for(|&v| v) => {
            info!("received authenticated /v1/shutdown request, stopping gracefully");
        }
    }

    match runtime.stop().await {
        Ok(()) => {
            info!("maneki runtime stopped cleanly");
            ExitCode::SUCCESS
        }
        Err(err) => {
            warn!("maneki runtime cleanup error: {err}");
            ExitCode::from(1)
        }
    }
}

struct CliArgs {
    config_dir: Option<PathBuf>,
    port: Option<u16>,
    trial: bool,
    portable: bool,
    origin_allowlist: Vec<String>,
}

fn parse_args(args: &[OsString]) -> Result<Option<CliArgs>, String> {
    let mut config_dir: Option<PathBuf> = None;
    let mut port: Option<u16> = None;
    let mut trial = false;
    let mut portable = false;
    let mut origin_allowlist = Vec::new();

    let mut idx = 0;
    while idx < args.len() {
        let arg = args[idx].to_string_lossy();
        match arg.as_ref() {
            "--help" | "-h" => {
                eprintln!(
                    "usage: maneki-runtime [--config-dir <dir>] [--port <n>] [--trial] [--portable] [--origin-allowlist <csv>]"
                );
                return Ok(None);
            }
            "--version" | "-V" => {
                println!("{}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--trial" | "--native-trial" => {
                trial = true;
            }
            "--portable" => {
                portable = true;
            }
            "--config-dir" => {
                idx += 1;
                let val = args
                    .get(idx)
                    .ok_or_else(|| "--config-dir requires a path value".to_string())?;
                config_dir = Some(PathBuf::from(val));
            }
            "--port" => {
                idx += 1;
                let val = args
                    .get(idx)
                    .ok_or_else(|| "--port requires a port number".to_string())?
                    .to_string_lossy();
                let parsed: u16 = val
                    .parse()
                    .map_err(|_| format!("invalid --port value: {val}"))?;
                port = Some(parsed);
            }
            "--origin-allowlist" => {
                idx += 1;
                let val = args
                    .get(idx)
                    .ok_or_else(|| "--origin-allowlist requires a value".to_string())?
                    .to_string_lossy();
                for item in val.split(',') {
                    let trimmed = item.trim();
                    if !trimmed.is_empty() {
                        origin_allowlist.push(trimmed.to_string());
                    }
                }
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
        idx += 1;
    }

    Ok(Some(CliArgs {
        config_dir,
        port,
        trial,
        portable,
        origin_allowlist,
    }))
}

async fn wait_for_os_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = async {
                if let Some(ref mut s) = sigterm {
                    s.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
