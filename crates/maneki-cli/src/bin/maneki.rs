//! `maneki` 主原生 CLI 入口（严禁使用 `#[tokio::main]`，确保 Hook 快路径零 Tokio 零冷启动开销）。

use std::ffi::OsString;

fn main() {
    let full_args: Vec<OsString> = std::env::args_os().collect();
    if let Some(code) = maneki_cli::try_dispatch_legacy_runtime_bundle(&full_args) {
        std::process::exit(code);
    }
    let code = maneki_cli::run_cli(full_args.get(1..).unwrap_or(&[]));
    std::process::exit(code);
}
