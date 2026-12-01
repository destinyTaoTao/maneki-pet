mod assistant_control;
mod autostart;
mod desktop_credential;
mod interaction;
mod session_return;
mod companion_power;
mod ui_text;

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem},
    tray::TrayIconBuilder,
    AppHandle, Emitter, Manager,
};

/// 共享 Runtime 固定端口：Shell 健康发现与 sidecar 启动共用。
const RUNTIME_PORT: u16 = 18100;
/// Windows：隐藏 sidecar 控制台窗口。
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Default)]
struct NativeSettings {
    do_not_disturb: bool,
    click_through: bool,
    always_on_top: bool,
}

struct SharedSettings(Mutex<NativeSettings>);
/// 保留启动进程句柄；后台模式不依赖 stdin，关闭桌宠不终止 Runtime。
struct RuntimeChild(Mutex<Option<Child>>);
struct TrayDndItem(Mutex<Option<CheckMenuItem<tauri::Wry>>>);

// MutexGuard 不能跨过 State 临时值返回，改为在闭包作用域内完成读写。
fn with_settings<R>(app: &AppHandle, apply: impl FnOnce(&mut NativeSettings) -> R) -> R {
    let state = app.state::<SharedSettings>();
    let mut guard = state.0.lock().expect("native settings mutex poisoned");
    apply(&mut guard)
}

fn runtime_config_dir(app: &AppHandle) -> Result<PathBuf, String> {
    #[cfg(windows)]
    let dir = {
        let _ = app;
        assistant_control::config_dir()?
    };
    #[cfg(not(windows))]
    let dir = app
        .path()
        .app_data_dir()
        .map_err(|e| e.to_string())?
        .join("runtime");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

/// 拉起共享 Runtime sidecar（不依赖系统 Node：二进制即运行时本身）。
/// 单实例由 Runtime 自身的实例锁与固定端口保证；重复拉起会立即退出。
fn spawn_runtime_child(app: &AppHandle) -> Result<(), String> {
    let exe_dir = std::env::current_exe()
        .map_err(|e| e.to_string())?
        .parent()
        .ok_or_else(|| "app exe has no parent dir".to_string())?
        .to_path_buf();
    let sidecar = exe_dir.join("maneki-runtime.exe");
    let bundle = exe_dir.join("resources").join("maneki-runtime-bundle.js");
    if !sidecar.exists() {
        return Err(ui_text::runtime_error("not_installed").to_string());
    }
    if !bundle.exists() {
        return Err(ui_text::runtime_error("not_installed").to_string());
    }
    let config_dir = runtime_config_dir(app)?;
    let mut cmd = Command::new(&sidecar);
    cmd.arg(&bundle)
        .arg("--config-dir")
        .arg(&config_dir)
        .arg("--port")
        .arg(RUNTIME_PORT.to_string())
        .arg("--origin-allowlist")
        .arg("http://tauri.localhost")
        .arg("--background")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("spawn runtime failed: {e}"))?;
    let runtime_state = app.state::<RuntimeChild>();
    let mut state = runtime_state
        .0
        .lock()
        .expect("runtime child mutex poisoned");
    if let Some(existing) = state.as_mut() {
        // 理论上不发生（锁保证单实例）；释放旧 stdin 管道防句柄泄漏。
        let _ = existing.stdin.take();
    }
    *state = Some(child);
    Ok(())
}

#[derive(serde::Serialize)]
struct RuntimeInfo {
    port: u16,
    config_dir: String,
}

#[tauri::command]
fn runtime_info(app: AppHandle) -> Result<RuntimeInfo, String> {
    Ok(RuntimeInfo {
        port: RUNTIME_PORT,
        config_dir: runtime_config_dir(&app)?.to_string_lossy().into_owned(),
    })
}

#[tauri::command]
fn companion_window_visible(window: tauri::WebviewWindow) -> Result<bool, String> {
    let visible = window.is_visible().map_err(|e| e.to_string())?;
    let minimized = window.is_minimized().map_err(|e| e.to_string())?;
    Ok(visible && !minimized)
}

#[tauri::command]
fn spawn_runtime(app: AppHandle) -> Result<(), String> {
    spawn_runtime_child(&app)
}

/// 运行时勿扰状态同步回托盘勾选（Shell 连接后对齐）。
#[tauri::command]
fn sync_tray_dnd(app: AppHandle, enabled: bool) -> Result<(), String> {
    let item = app
        .state::<TrayDndItem>()
        .0
        .lock()
        .expect("tray dnd mutex poisoned")
        .clone();
    if let Some(item) = item {
        item.set_checked(enabled).map_err(|e| e.to_string())?;
    }
    with_settings(&app, |settings| settings.do_not_disturb = enabled);
    Ok(())
}

#[tauri::command]
fn assistant_view(app: AppHandle, open: bool) -> Result<(), String> {
    with_settings(&app, |settings| settings.click_through = false);
    if let Some(window) = app.get_webview_window("main") {
        window
            .set_ignore_cursor_events(false)
            .map_err(|e| e.to_string())?;
        if open {
            let scale = window.scale_factor().map_err(|e| e.to_string())?;
            if let Some(monitor) = window.current_monitor().map_err(|e| e.to_string())? {
                let origin = window.outer_position().map_err(|e| e.to_string())?;
                let monitor_origin = monitor.position();
                let monitor_size = monitor.size();
                let width = (760.0 * scale).round() as i32;
                let height = (640.0 * scale).round() as i32;
                let max_x = (monitor_origin.x + monitor_size.width as i32 - width).max(monitor_origin.x);
                let max_y = (monitor_origin.y + monitor_size.height as i32 - height).max(monitor_origin.y);
                window
                    .set_position(tauri::PhysicalPosition::new(
                        origin.x.clamp(monitor_origin.x, max_x),
                        origin.y.clamp(monitor_origin.y, max_y),
                    ))
                    .map_err(|e| e.to_string())?;
            }
        }
        window
            .set_size(tauri::LogicalSize::new(
                if open { 760.0 } else { 300.0 },
                if open { 640.0 } else { 360.0 },
            ))
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn assistant_entry() -> bool {
    std::env::args().any(|arg| arg == "--assistant-view")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if assistant_control::dispatch_cli() {
        return;
    }
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|arg| arg == "--close-view") {
                app.exit(0);
                return;
            }
            with_settings(app, |settings| settings.click_through = false);
            if args.iter().any(|arg| arg == "--assistant-view") {
                let _ = app.emit("maneki://assistant-open", ());
            }
            if let Some(window) = app.get_webview_window("main") {
                let _ = window.show();
                let _ = window.set_focus();
                let _ = window.emit("maneki://show-controls", ());
            }
        }))
        .manage(SharedSettings(Mutex::new(NativeSettings {
            always_on_top: true,
            ..NativeSettings::default()
        })))
        .manage(RuntimeChild(Mutex::new(None)))
        .manage(TrayDndItem(Mutex::new(None)))
        .manage(interaction::InteractionState::default())
        .setup(|app| {
            if std::env::args().any(|arg| arg == "--close-view") {
                app.handle().exit(0);
                return Ok(());
            }
            companion_power::initialize();
            let _ = assistant_control::register_installation();
            let _ = spawn_runtime_child(app.handle());
            let show = MenuItem::with_id(app, "show", ui_text::SHOW, true, None::<&str>)?;
            let assistant =
                MenuItem::with_id(app, "assistant", ui_text::ASSISTANT, true, None::<&str>)?;
            let dnd = CheckMenuItem::with_id(
                app,
                "dnd",
                ui_text::DO_NOT_DISTURB,
                true,
                false,
                None::<&str>,
            )?;
            let always_on_top = CheckMenuItem::with_id(
                app,
                "always_on_top",
                ui_text::ALWAYS_ON_TOP,
                true,
                true,
                None::<&str>,
            )?;
            let click_through = CheckMenuItem::with_id(
                app,
                "click_through",
                ui_text::CLICK_THROUGH,
                true,
                false,
                None::<&str>,
            )?;
            let quit = MenuItem::with_id(app, "quit", ui_text::QUIT, true, None::<&str>)?;
            let close = MenuItem::with_id(app, "close", ui_text::CLOSE_VIEW, true, None::<&str>)?;
            let menu = Menu::with_items(
                app,
                &[
                    &show,
                    &assistant,
                    &dnd,
                    &always_on_top,
                    &click_through,
                    &close,
                    &quit,
                ],
            )?;
            let dnd_for_event = dnd.clone();
            let always_on_top_for_event = always_on_top.clone();
            let click_through_for_event = click_through.clone();
            app.manage(TrayDndItem(Mutex::new(Some(dnd.clone()))));
            TrayIconBuilder::new()
                .icon(
                    app.default_window_icon()
                        .expect("window icon missing")
                        .clone(),
                )
                .tooltip(ui_text::TOOLTIP)
                .menu(&menu)
                .on_menu_event(move |app, event| match event.id().as_ref() {
                    "assistant" => {
                        let _ = app.emit("maneki://assistant-open", ());
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                        }
                    }
                    "show" => {
                        with_settings(app, |settings| settings.click_through = false);
                        let _ = click_through_for_event.set_checked(false);
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.show();
                            let _ = window.set_focus();
                            let _ = window.emit("maneki://show-controls", ());
                        }
                    }
                    "dnd" => {
                        let enabled = with_settings(app, |settings| {
                            settings.do_not_disturb = !settings.do_not_disturb;
                            settings.do_not_disturb
                        });
                        let _ = dnd_for_event.set_checked(enabled);
                        // 托盘为用户开关的事实来源；Runtime 侧由 Shell 订阅后转写。
                        let _ = app.emit("maneki://dnd-changed", enabled);
                    }
                    "always_on_top" => {
                        let enabled = with_settings(app, |settings| {
                            settings.always_on_top = !settings.always_on_top;
                            settings.always_on_top
                        });
                        if let Some(window) = app.get_webview_window("main") {
                            let _ = window.set_always_on_top(enabled);
                        }
                        let _ = always_on_top_for_event.set_checked(enabled);
                    }
                    "click_through" => {
                        let enabled = with_settings(app, |settings| {
                            settings.click_through = !settings.click_through;
                            settings.click_through
                        });
                        let _ = click_through_for_event.set_checked(enabled);
                    }
                    "close" => app.exit(0),
                    "quit" => assistant_control::quit_from_tray(app.clone()),
                    _ => {}
                })
                .build(app)?;
            interaction::start(app.handle().clone());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            autostart::autostart_enabled,
            autostart::set_autostart,
            assistant_control::setup_watchdog,
            assistant_control::watchdog_status,
            assistant_control::uninstall_watchdog,
            assistant_control::bot_mcp_config,
            session_return::can_return_to_codex,
            session_return::return_to_codex,
            runtime_info,
            companion_window_visible,
            companion_power::companion_power_generation,
            desktop_credential::desktop_client_token,
            desktop_credential::assistant_client_token,
            assistant_view,
            assistant_entry,
            spawn_runtime,
            sync_tray_dnd,
            interaction::update_hit_map
        ])
        .run(tauri::generate_context!())
        .expect("error while running Maneki");
}
