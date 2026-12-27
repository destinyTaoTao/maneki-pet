//! 来自随包控制器的系统操作。每个操作显式解码，禁止运行任意命令、打开任意地址或文件。
use super::*;
use crate::{
    assistant_control as manager, autostart, hotkey, music, session_return, watchdog_detection,
};
use serde::Deserialize;
use windows::core::w;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HINSTANCE};
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::Memory::*;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Deserialize)]
#[serde(
    tag = "op",
    content = "args",
    rename_all = "camelCase",
    deny_unknown_fields
)]
enum Operation {
    Autostart {},
    Startup {
        enabled: bool,
    },
    Shortcut {},
    Detect {},
    Status {
        host: manager::WatchdogHost,
    },
    Setup {
        host: manager::WatchdogHost,
    },
    Uninstall {
        host: manager::WatchdogHost,
    },
    Mcp {
        name: String,
    },
    Copy {
        text: String,
    },
    ClaudeUsage {},
    Music {},
    Scene {
        #[serde(rename = "readIdle")]
        read_idle: bool,
    },
    Focus(session_return::HostFocusRequest),
    Codex {
        #[serde(rename = "sessionId")]
        session_id: String,
    },
}

impl Operation {
    fn trial_safe(&self) -> bool {
        !matches!(
            self,
            Self::Startup { .. } | Self::Setup { .. } | Self::Uninstall { .. } | Self::Mcp { .. }
        )
    }
}

// 每次只在用户主动复制时短暂创建一个不可见的剪贴板所有者。所有失败路径均释放本地内存。
fn copy(value: &str) -> Option<Value> {
    if value.is_empty() || value.len() > 16384 || value.contains('\0') {
        return None;
    }
    let data: Vec<_> = value.encode_utf16().chain([0]).collect();
    let bytes = data.len() * 2;
    unsafe {
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            w!("STATIC"),
            None,
            WINDOW_STYLE::default(),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None::<HINSTANCE>,
            None,
        )
        .ok()?;
        let result = (|| {
            let buffer = GlobalAlloc(GMEM_MOVEABLE, bytes).ok()?;
            let ptr = GlobalLock(buffer);
            if ptr.is_null() {
                let _ = GlobalFree(Some(buffer));
                return None;
            }
            std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u16>(), data.len());
            let _ = GlobalUnlock(buffer);
            if OpenClipboard(Some(hwnd)).is_err() {
                let _ = GlobalFree(Some(buffer));
                return None;
            }
            // CF_UNICODETEXT = 13。成功后句柄归系统所有。
            let success =
                EmptyClipboard().is_ok() && SetClipboardData(13, Some(HANDLE(buffer.0))).is_ok();
            let _ = CloseClipboard();
            if !success {
                let _ = GlobalFree(Some(buffer));
            }
            success.then_some(Value::Bool(true))
        })();
        let _ = DestroyWindow(hwnd);
        result
    }
}

pub(super) async fn run(app: AppHandle, op: Value) -> Option<Value> {
    let op: Operation = serde_json::from_value(op).ok()?;
    if trial() && !op.trial_safe() {
        return None;
    }
    let ok = Some(Value::Bool(true));
    match op {
        Operation::Autostart {} => autostart::autostart_enabled().ok().map(Value::Bool),
        Operation::Startup { enabled } => autostart::set_autostart(enabled).ok().map(Value::Bool),
        Operation::Shortcut {} => {
            let key = app
                .try_state::<hotkey::GlobalHotkey>()
                .map(hotkey::session_hotkey);
            Some(json!(match key {
                Some(hotkey::SessionHotkey::Primary) => "Ctrl + Alt + M",
                Some(hotkey::SessionHotkey::Alternate) => "Ctrl + Alt + Shift + M",
                _ => "",
            }))
        }
        Operation::Detect {} => {
            serde_json::to_value(watchdog_detection::detect_watchdog_hosts().await).ok()
        }
        Operation::Status { host } => manager::watchdog_status(host).await.ok(),
        Operation::Setup { host } => manager::setup_watchdog(host).await.ok().and(ok),
        Operation::Uninstall { host } => manager::uninstall_watchdog(host).await.ok().and(ok),
        Operation::Mcp { name } => copy(&manager::bot_mcp_config(name).await.ok()?),
        Operation::Copy { text } if text.len() <= 3072 => copy(&text),
        Operation::Copy { .. } => None,
        Operation::ClaudeUsage {} => {
            let exe = std::env::current_exe().ok()?;
            let cmd = exe.parent()?.join("maneki.cmd");
            if !cmd.is_file() {
                return None;
            }
            let path = cmd.to_str()?.replace('\'', "''");
            copy(&format!("& '{path}' setup-claude-usage"))
        }
        Operation::Music {} => music::music_playing().await.ok().map(Value::Bool),
        Operation::Scene { read_idle } => {
            let seconds = if read_idle {
                crate::desktop_scene::idle_seconds()
            } else {
                None
            };
            Some(
                json!({"fullscreen":app.state::<Fullscreen>().0.load(Ordering::Acquire),"idleSeconds":seconds}),
            )
        }
        Operation::Focus(request) => session_return::focus_host_window(request)
            .await
            .ok()
            .map(Value::Bool),
        Operation::Codex { session_id } => session_return::return_to_codex(session_id)
            .await
            .ok()
            .and(ok),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_system_actions_have_no_generic_shell_or_trial_writes() {
        for op in [
            json!({"op":"shell","args":{"text":"start"}}),
            json!({"op":"setup","args":{"host":"../codex"}}),
            json!({"op":"autostart","args":{"enabled":true}}),
            json!({"op":"startup","args":{"enabled":"true"}}),
            json!({"op":"copy","args":{"text":"a","url":"file:"}}),
        ] {
            assert!(serde_json::from_value::<Operation>(op).is_err());
        }
        for op in [
            json!({"op":"startup","args":{"enabled":true}}),
            json!({"op":"setup","args":{"host":"codex"}}),
            json!({"op":"uninstall","args":{"host":"claude-code"}}),
            json!({"op":"mcp","args":{"name":"bot"}}),
        ] {
            assert!(!serde_json::from_value::<Operation>(op)
                .unwrap()
                .trial_safe());
        }
    }
}
