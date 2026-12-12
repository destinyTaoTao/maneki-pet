//! 看板专用的点对点通道。标识由当次打开绑定，页面不能指定收件人、网址或待执行命令。
use crate::{interaction, ui_text, window_layout::WindowLayout, with_settings};
use serde_json::{json, Value};
use std::sync::Mutex;
use tauri::{
    ipc::Channel, AppHandle, Manager, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent,
};

const UNAVAILABLE: &str = "assistant_window_unavailable";

struct Panel {
    label: String,
    main: Channel<Value>,
    child: Option<Channel<Value>>,
    regions: interaction::InteractionState,
}

#[derive(Default)]
pub(super) struct AssistantWindow(Mutex<Option<Panel>>);

impl AssistantWindow {
    // 锁内只查找和复制句柄。窗口操作和 IPC 回调均可重入，须在解锁后执行。
    fn active(&self, label: &str) -> Result<std::sync::MutexGuard<'_, Option<Panel>>, String> {
        let guard = self.0.lock().map_err(|_| UNAVAILABLE)?;
        if guard.as_ref().is_some_and(|p| p.label == label) {
            Ok(guard)
        } else {
            Err(UNAVAILABLE.into())
        }
    }

    pub(super) fn current(&self, app: &AppHandle) -> Option<WebviewWindow> {
        let label = self.0.lock().ok()?.as_ref()?.label.clone();
        app.get_webview_window(&label)
    }
}

fn require_main(window: &WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err(UNAVAILABLE.into());
    }
    Ok(())
}

fn finish(app: &AppHandle, label: &str) {
    let state = app.state::<AssistantWindow>();
    let panel = state.active(label).ok().and_then(|mut slot| slot.take());
    if let Some(panel) = panel {
        if let Some(main) = app.get_webview_window("main") {
            let _ = app.state::<WindowLayout>().apply(&main, false, None);
        }
        let _ = panel.main.send(json!({ "kind": "destroyed" }));
    }
}

fn build(app: &AppHandle, label: &str) -> tauri::Result<WebviewWindow> {
    let directory = app.path().app_local_data_dir()?.join("assistant-webview");
    let builder = WebviewWindowBuilder::new(app, label, WebviewUrl::App("index.html".into()))
        .title(ui_text::ASSISTANT)
        .on_navigation(|url| {
            let local = url.origin().ascii_serialization();
            (local == "http://tauri.localhost"
                || (cfg!(debug_assertions) && local == "http://localhost:1420"))
                && matches!(url.path(), "/" | "/index.html")
        })
        .inner_size(760.0, 640.0)
        .always_on_top(with_settings(app, |s| s.always_on_top))
        .skip_taskbar(true)
        .decorations(false)
        .shadow(false)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .disable_drag_drop_handler()
        .visible(false)
        .focused(false)
        .data_directory(directory);
    #[cfg(windows)]
    let builder = builder.transparent(true);
    builder.build()
}

#[tauri::command]
pub(super) async fn create_panel(
    window: WebviewWindow,
    id: u32,
    messages: Channel<Value>,
) -> Result<bool, String> {
    require_main(&window)?;
    if !cfg!(windows) {
        return Ok(false);
    }
    let app = window.app_handle().clone();
    let label = format!("assistant-{id}");
    let state = app.state::<AssistantWindow>();
    let regions = interaction::InteractionState::default();
    {
        let mut slot = state.0.lock().map_err(|_| UNAVAILABLE)?;
        if slot.is_some() {
            return Err(UNAVAILABLE.into());
        }
        *slot = Some(Panel {
            label: label.clone(),
            main: messages,
            child: None,
            regions: regions.clone(),
        });
    }
    // WebView2 创建必须走异步命令，且不能在创建期间持有状态锁。
    let panel = match build(&app, &label) {
        Ok(panel) => panel,
        Err(_) => {
            let _ = state.active(&label).map(|mut slot| slot.take());
            return Err(UNAVAILABLE.into());
        }
    };
    if state.active(&label).is_err() {
        let _ = panel.destroy();
        return Err(UNAVAILABLE.into());
    }
    interaction::track_window(&panel, regions);
    let handle = app.clone();
    panel.on_window_event(move |event| match event {
        WindowEvent::CloseRequested { api, .. } => {
            // Alt+F4 和页面收起走同一路径，先等在途提交结束并交回草稿。
            api.prevent_close();
            let state = handle.state::<AssistantWindow>();
            let child = state
                .active(&label)
                .ok()
                .and_then(|p| p.as_ref()?.child.clone());
            if let Some(child) = child {
                let _ = child.send(json!({ "kind": "close" }));
            }
        }
        WindowEvent::Destroyed => finish(&handle, &label),
        _ => {}
    });
    Ok(true)
}

#[tauri::command]
pub(super) fn attach_panel(window: WebviewWindow, messages: Channel<Value>) -> Result<(), String> {
    let state = window.state::<AssistantWindow>();
    let main = {
        let mut slot = state.active(window.label())?;
        let panel = slot.as_mut().ok_or(UNAVAILABLE)?;
        if panel.child.is_some() {
            return Err(UNAVAILABLE.into());
        }
        panel.child = Some(messages);
        panel.main.clone()
    };
    main.send(json!({ "kind": "ready" }))
        .map_err(|_| UNAVAILABLE.into())
}

fn permitted(from_main: bool, kind: &str) -> bool {
    if from_main {
        matches!(
            kind,
            "init" | "open" | "sync" | "change" | "stop" | "back" | "close" | "result"
        )
    } else {
        matches!(
            kind,
            "shown"
                | "closing"
                | "closed"
                | "error"
                | "access"
                | "say"
                | "choose"
                | "preview"
                | "restore"
                | "setting"
        )
    }
}

#[tauri::command]
pub(super) fn panel_message(window: WebviewWindow, id: u32, message: Value) -> Result<(), String> {
    let from_main = window.label() == "main";
    let label = format!("assistant-{id}");
    if (!from_main && window.label() != label)
        || !message["kind"]
            .as_str()
            .is_some_and(|kind| permitted(from_main, kind))
        || message.to_string().len() > 64 * 1024
    {
        return Err(UNAVAILABLE.into());
    }
    let state = window.state::<AssistantWindow>();
    let recipient = {
        let slot = state.active(&label)?;
        let panel = slot.as_ref().ok_or(UNAVAILABLE)?;
        if from_main {
            panel.child.clone().ok_or(UNAVAILABLE)?
        } else {
            panel.main.clone()
        }
    };
    recipient.send(message).map_err(|_| UNAVAILABLE.into())
}

#[tauri::command]
pub(super) fn panel_controls(
    window: WebviewWindow,
    controls: Vec<interaction::Rect>,
    pressed: bool,
) -> Result<(), String> {
    let state = window.state::<AssistantWindow>();
    let regions = state
        .active(window.label())?
        .as_ref()
        .ok_or(UNAVAILABLE)?
        .regions
        .clone();
    regions.update_controls(controls, pressed)
}

#[tauri::command]
pub(super) fn present_panel(
    window: WebviewWindow,
    compact: bool,
    activate: bool,
) -> Result<(), String> {
    let app = window.app_handle();
    let state = app.state::<AssistantWindow>();
    drop(state.active(window.label())?);
    let main = app.get_webview_window("main").ok_or(UNAVAILABLE)?;
    app.state::<WindowLayout>()
        .show_panel(&main, &window, compact)?;
    if activate {
        crate::restore_pointer(app);
        window.show().map_err(|_| UNAVAILABLE)?;
        window.set_focus().map_err(|_| UNAVAILABLE)?;
    }
    Ok(())
}

#[tauri::command]
pub(super) async fn destroy_panel(window: WebviewWindow, id: u32) -> Result<(), String> {
    require_main(&window)?;
    let app = window.app_handle();
    let label = format!("assistant-{id}");
    drop(app.state::<AssistantWindow>().active(&label)?);
    if let Some(panel) = app.get_webview_window(&label) {
        panel.destroy().map_err(|_| UNAVAILABLE)?;
    } else {
        // 取消尚未创建完毕的窗口。构建完成后再次核对标识并丢弃迟到的窗口。
        finish(app, &label);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn late_close_or_registration_cannot_claim_a_different_window() {
        let state = AssistantWindow::default();
        assert!(state.active("assistant-2").is_err());
        *state.0.lock().unwrap() = Some(Panel {
            label: "assistant-2".into(),
            main: Channel::new(|_| Ok(())),
            child: None,
            regions: interaction::InteractionState::default(),
        });
        assert!(state.active("assistant-1").is_err());
        assert!(state.active("main").is_err());
        assert!(state.active("assistant-2").unwrap().take().is_some());
        assert!(state.active("assistant-2").is_err());
    }

    #[test]
    fn message_routes_are_directional_and_do_not_forward_native_operations() {
        for kind in [
            "ready",
            "destroyed",
            "invoke",
            "spawn_runtime",
            "assistant_client_token",
            "eval",
        ] {
            assert!(!permitted(true, kind));
            assert!(!permitted(false, kind));
        }
        for kind in ["closed", "say", "preview", "setting"] {
            assert!(permitted(false, kind));
            assert!(!permitted(true, kind));
        }
        for kind in ["init", "result", "close", "change"] {
            assert!(permitted(true, kind));
            assert!(!permitted(false, kind));
        }
    }
}
