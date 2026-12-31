//! 100% 兼容 `apps/dsh-plugin` 与安装器的 `--assistant <action> [--client <profileId>]` 控制协议。
//!
//! 精确契约（见 `docs/architecture.md §10.2` 与 `apps/dsh-plugin/src/assistant-control.ts`）：
//! - 所有输出严格为单行 JSON（≤ 16 KiB，零日志污染 `stdout`）；
//! - `register` / `unregister`：管理 `installation.json` v1（含卸载时清理自有自启项）；
//! - `status`：只读核验回环 Runtime（不拉起服务），返回 `{"state":"ready"}` 或 `{"state":"stopped"}`；
//! - `connect`：若服务未启自动拉起，复核 `dsh-client-<profile>.json` 返回 `{"state":"ready","token":...,"clientId":...}`（未配对返回 `{"error":"pairing_required"}`）；
//! - `pair`：原生对话框征得用户明确确认后配对 `dsh-<profile>`（仅 `observe,express` scope，不授予管理权限）；
//! - `show` / `assistant`：确保 Runtime 运行并唤醒/路由桌宠主窗（或进度看板），返回 `{"state":"ready"}`；
//! - `quit`：原生对话框征得用户确认后经同连接 HMAC 调用 `POST /v1/shutdown` 并通知桌面关闭，返回 `{"state":"stopped"}`。

use std::io::Write;
use std::path::Path;
use std::thread;
use std::time::{Duration, Instant};

use maneki_cli::admin::ensure_client_credential;
use maneki_platform_win::{set_autostart, AppRunMode};
use maneki_protocol::{
    AssistantControlAction, AssistantControlResponse, AssistantRuntimeState,
};
use maneki_storage::InstanceLock;

use crate::cli::{is_valid_assistant_client_id, AssistantCliRequest, DesktopPaths};
use crate::runtime_launcher::{
    ensure_runtime_running, probe_runtime_detailed, register_installation_at,
    shutdown_runtime_gracefully, spawn_detached_no_inherit, unregister_installation_at,
    RegistrationMode, RuntimeHealthProbe, RUNTIME_READY_TIMEOUT,
};
use crate::single_instance::{ipc_window_class_name, send_ipc_command, DesktopIpcCommand};

/// 执行 `--assistant` 控制命令，将精确单行 JSON 写入 `stdout` 并返回进程退出码（0 / 1）。
pub fn run_assistant_cli(
    req: &AssistantCliRequest,
    paths: &DesktopPaths,
    current_exe: &Path,
    stdout: &mut dyn Write,
) -> i32 {
    run_assistant_cli_with_hooks(
        req,
        paths,
        current_exe,
        stdout,
        confirm_dialog_native,
        |cmd| notify_or_launch_desktop(paths, current_exe, cmd),
    )
}

/// 可注入用户确认弹窗与桌面视图唤起钩子的实现（供单元测试与自动化集成测试精确验证）。
pub fn run_assistant_cli_with_hooks(
    req: &AssistantCliRequest,
    paths: &DesktopPaths,
    current_exe: &Path,
    stdout: &mut dyn Write,
    confirm: impl FnOnce(&str) -> bool,
    dispatch_view: impl FnOnce(DesktopIpcCommand) -> Result<(), &'static str>,
) -> i32 {
    let outcome = execute_assistant_action(req, paths, current_exe, confirm, dispatch_view);
    let (resp, exit_code) = match outcome {
        Ok(resp) => (resp, 0),
        Err(code) => (
            AssistantControlResponse::Error {
                error: code.to_string(),
            },
            1,
        ),
    };
    let line = resp
        .to_single_line_json()
        .unwrap_or_else(|_| r#"{"error":"protocol_mismatch"}"#.to_string());
    let _ = writeln!(stdout, "{line}");
    let _ = stdout.flush();
    exit_code
}

fn execute_assistant_action(
    req: &AssistantCliRequest,
    paths: &DesktopPaths,
    current_exe: &Path,
    confirm: impl FnOnce(&str) -> bool,
    dispatch_view: impl FnOnce(DesktopIpcCommand) -> Result<(), &'static str>,
) -> Result<AssistantControlResponse, &'static str> {
    if !is_valid_assistant_client_id(&req.client) || paths.port == 0 {
        return Err("invalid_config");
    }

    match req.action {
        AssistantControlAction::Register => {
            register_installation_at(
                &paths.installation_json,
                current_exe,
                RegistrationMode::Installer,
            )?;
            return Ok(AssistantControlResponse::Registered { registered: true });
        }
        AssistantControlAction::Unregister => {
            let _ = set_autostart(current_exe, false, AppRunMode::Standard);
            let removed = unregister_installation_at(&paths.installation_json, current_exe)?;
            return Ok(AssistantControlResponse::Unregistered {
                unregistered: removed,
            });
        }
        _ => {}
    }

    // `pair` 与 `quit` 必须先经由本机原生交互确认，拒绝则绝不触及特权路径。
    match req.action {
        AssistantControlAction::Pair => {
            let prompt = pair_confirm_prompt(&req.client);
            if !confirm(&prompt) {
                return Err("user_denied");
            }
        }
        AssistantControlAction::Quit if !confirm(QUIT_CONFIRM_PROMPT) => {
            return Err("user_denied");
        }
        _ => {}
    }

    std::fs::create_dir_all(&paths.runtime_dir).map_err(|_| "invalid_config")?;
    let _lock = acquire_manager_lock(&paths.runtime_dir)?;

    match req.action {
        AssistantControlAction::Status => match probe_runtime_detailed(paths) {
            RuntimeHealthProbe::Ready(_) => Ok(AssistantControlResponse::State {
                state: AssistantRuntimeState::Ready,
                token: None,
                client_id: None,
            }),
            RuntimeHealthProbe::Stopped => Ok(AssistantControlResponse::State {
                state: AssistantRuntimeState::Stopped,
                token: None,
                client_id: None,
            }),
            RuntimeHealthProbe::IdentityMismatch => Err("identity_mismatch"),
            RuntimeHealthProbe::Unavailable => Err("runtime_unavailable"),
        },

        AssistantControlAction::Quit => {
            match probe_runtime_detailed(paths) {
                RuntimeHealthProbe::Stopped => {
                    let _ = dispatch_view(DesktopIpcCommand::CloseView);
                    Ok(AssistantControlResponse::State {
                        state: AssistantRuntimeState::Stopped,
                        token: None,
                        client_id: None,
                    })
                }
                RuntimeHealthProbe::IdentityMismatch => Err("identity_mismatch"),
                RuntimeHealthProbe::Unavailable => Err("runtime_unavailable"),
                RuntimeHealthProbe::Ready(_) => {
                    let stopped = shutdown_runtime_gracefully(paths, Duration::from_secs(10))
                        .map_err(|_| "runtime_unavailable")?;
                    if !stopped {
                        return Err("timeout");
                    }
                    let _ = dispatch_view(DesktopIpcCommand::CloseView);
                    Ok(AssistantControlResponse::State {
                        state: AssistantRuntimeState::Stopped,
                        token: None,
                        client_id: None,
                    })
                }
            }
        }

        AssistantControlAction::Show | AssistantControlAction::Assistant => {
            ensure_ready_for_action(paths, current_exe)?;
            let cmd = if req.action == AssistantControlAction::Assistant {
                DesktopIpcCommand::OpenProgress
            } else {
                DesktopIpcCommand::Show
            };
            dispatch_view(cmd)?;
            Ok(AssistantControlResponse::State {
                state: AssistantRuntimeState::Ready,
                token: None,
                client_id: None,
            })
        }

        AssistantControlAction::Connect | AssistantControlAction::Pair => {
            ensure_ready_for_action(paths, current_exe)?;
            let file_id = format!("dsh-client-{}", req.client);
            let client_name = format!("dsh-{}", req.client);
            let allow_pair = req.action == AssistantControlAction::Pair;
            let (cred, _) = ensure_client_credential(
                &paths.runtime_dir,
                paths.port,
                &file_id,
                &client_name,
                "observe,express",
                allow_pair,
                false,
            )
            .map_err(|e| e.code())?;
            Ok(AssistantControlResponse::State {
                state: AssistantRuntimeState::Ready,
                token: Some(cred.token),
                client_id: Some(cred.client_id),
            })
        }

        AssistantControlAction::Register | AssistantControlAction::Unregister => unreachable!(),
    }
}

fn ensure_ready_for_action(paths: &DesktopPaths, current_exe: &Path) -> Result<(), &'static str> {
    match probe_runtime_detailed(paths) {
        RuntimeHealthProbe::Ready(_) => Ok(()),
        RuntimeHealthProbe::IdentityMismatch => Err("identity_mismatch"),
        RuntimeHealthProbe::Stopped | RuntimeHealthProbe::Unavailable => {
            ensure_runtime_running(paths, current_exe, RUNTIME_READY_TIMEOUT)
                .map(|_| ())
                .map_err(|_| "runtime_unavailable")
        }
    }
}

fn acquire_manager_lock(runtime_dir: &Path) -> Result<InstanceLock, &'static str> {
    let lock_path = runtime_dir.join("assistant-manager.lock");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match InstanceLock::acquire(&lock_path) {
            Ok(lock) => return Ok(lock),
            Err(maneki_storage::StorageError::LockBusy { .. }) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(_) => return Err("pairing_busy"),
        }
    }
}

fn notify_or_launch_desktop(
    paths: &DesktopPaths,
    current_exe: &Path,
    cmd: DesktopIpcCommand,
) -> Result<(), &'static str> {
    let class_name = ipc_window_class_name(&paths.runtime_dir);
    if send_ipc_command(&class_name, cmd) {
        return Ok(());
    }
    if cmd == DesktopIpcCommand::CloseView {
        // 桌面未运行则无需新拉起
        return Ok(());
    }
    let flag = match cmd {
        DesktopIpcCommand::Show => "--show",
        DesktopIpcCommand::OpenProgress => "--assistant-view",
        DesktopIpcCommand::OpenMenu => "--menu",
        DesktopIpcCommand::CloseView => "--close-view",
    };
    let args = vec![
        flag.to_string(),
        "--config-dir".to_string(),
        paths.runtime_dir.to_string_lossy().into_owned(),
        "--port".to_string(),
        paths.port.to_string(),
    ];
    spawn_detached_no_inherit(current_exe, &args, false).map_err(|_| "runtime_unavailable")?;
    Ok(())
}

pub const QUIT_CONFIRM_PROMPT: &str =
    "确定要完全退出小招助理吗？\n\n退出将停止本机共享 Runtime 与后台提醒调度（正在运行的 AI Agent 不会受影响）。";

pub fn pair_confirm_prompt(client: &str) -> String {
    format!(
        "允许 dsh 配置档「{client}」连接本机小招吗？\n\n本次仅授予观察与状态表达权限（observe, express），不包含管理或设置权限。"
    )
}

#[cfg(windows)]
pub fn confirm_dialog_native(text: &str) -> bool {
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONQUESTION, MB_YESNO,
    };
    let body: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = "小招 · Maneki"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // SAFETY: 合法 NUL 结尾 UTF-16 字符串传入标准同步 Win32 确认弹窗。
    unsafe {
        MessageBoxW(
            None,
            PCWSTR::from_raw(body.as_ptr()),
            PCWSTR::from_raw(title.as_ptr()),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDYES
    }
}

#[cfg(not(windows))]
pub fn confirm_dialog_native(_text: &str) -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::DesktopCliArgs;
    use uuid::Uuid;

    fn temp_paths(tag: &str, port: u16) -> (std::path::PathBuf, DesktopPaths) {
        let dir = std::env::temp_dir().join(format!("maneki-acli-{tag}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let args = DesktopCliArgs {
            config_dir: Some(dir.join("runtime")),
            port: Some(port),
            ..Default::default()
        };
        let paths = DesktopPaths::resolve(&args, None).unwrap();
        (dir, paths)
    }

    #[test]
    fn status_reports_stopped_as_single_line_json_when_runtime_offline() {
        let (dir, paths) = temp_paths("stopped", 19301);
        let exe = dir.join("maneki-desktop.exe");
        let mut out = Vec::new();
        let code = run_assistant_cli_with_hooks(
            &AssistantCliRequest {
                action: AssistantControlAction::Status,
                client: "web".to_string(),
            },
            &paths,
            &exe,
            &mut out,
            |_| panic!("status must not prompt"),
            |_| Ok(()),
        );
        assert_eq!(code, 0);
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text.lines().count(), 1);
        let parsed = AssistantControlResponse::from_single_line_json(&text).unwrap();
        assert_eq!(
            parsed,
            AssistantControlResponse::State {
                state: AssistantRuntimeState::Stopped,
                token: None,
                client_id: None,
            }
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn denying_pair_or_quit_returns_user_denied_before_touching_runtime() {
        let (dir, paths) = temp_paths("deny", 19302);
        let exe = dir.join("maneki-desktop.exe");

        for action in [AssistantControlAction::Pair, AssistantControlAction::Quit] {
            let mut out = Vec::new();
            let code = run_assistant_cli_with_hooks(
                &AssistantCliRequest {
                    action,
                    client: "work".to_string(),
                },
                &paths,
                &exe,
                &mut out,
                |_| false,
                |_| panic!("denied action must not dispatch view"),
            );
            assert_eq!(code, 1);
            let parsed =
                AssistantControlResponse::from_single_line_json(&String::from_utf8(out).unwrap())
                    .unwrap();
            assert_eq!(
                parsed,
                AssistantControlResponse::Error {
                    error: "user_denied".to_string()
                }
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
