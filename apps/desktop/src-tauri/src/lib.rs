mod assistant_control;
mod assistant_entry;
mod autostart;
mod companion_power;
mod desktop_credential;
mod desktop_scene;
mod hotkey;
mod interaction;
mod music;
#[cfg(windows)]
mod native_shell;
mod session_return;
mod ui_text;
mod watchdog_detection;

use assistant_entry::MenuTarget;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};

use tauri::{
    menu::{CheckMenuItem, Menu, MenuItem},
    tray::TrayIconBuilder,
    AppHandle, Emitter, Manager,
};

/// 共享 Runtime 固定端口：Shell 健康发现与 sidecar 启动共用。
const RUNTIME_PORT: u16 = 18100;

fn runtime_port() -> u16 {
    #[cfg(windows)]
    {
        native_shell::port()
    }
    #[cfg(not(windows))]
    {
        RUNTIME_PORT
    }
}

// 仅隔离测试和明确指定 WebView2 数据根目录的进程使用。
static ISOLATED_WEBVIEW_ROOT: OnceLock<PathBuf> = OnceLock::new();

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
struct TrayToggles {
    dnd: CheckMenuItem<tauri::Wry>,
    click_through: CheckMenuItem<tauri::Wry>,
    #[cfg(windows)]
    always_on_top: CheckMenuItem<tauri::Wry>,
}

impl RuntimeChild {
    /// 检查和启动必须在同一临界区内。存活只用于去重，就绪与身份仍由客户端核验。
    fn ensure_started(
        &self,
        config_dir: &Path,
        prewarm: bool,
        launch: impl FnOnce(&Path) -> Result<Child, String>,
    ) -> Result<(), String> {
        // 锁文件只用于跳过预热。残锁不阻止前端健康探测失败后的正常启动。
        if prewarm && !definitely_missing(&config_dir.join("runtime.lock")) {
            return Ok(());
        }
        let mut child = self
            .0
            .lock()
            .map_err(|_| ui_text::runtime_error("runtime_unavailable"))?;
        if let Some(existing) = child.as_mut() {
            match existing.try_wait() {
                Ok(None) => return Ok(()),
                Ok(Some(_)) => *child = None,
                Err(_) => return Err(ui_text::runtime_error("runtime_unavailable").to_string()),
            }
        }
        *child = Some(launch(config_dir)?);
        Ok(())
    }
}

/// 无法读取元数据、失效的符号链接均不视为确实缺失。
fn definitely_missing(path: &Path) -> bool {
    matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
}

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

fn spawn_runtime_child(app: &AppHandle, prewarm: bool) -> Result<(), String> {
    app.state::<RuntimeChild>()
        .ensure_started(&runtime_config_dir(app)?, prewarm, launch_runtime)
}

/// 跨进程单实例仍由 Runtime 自身的内核锁与固定端口保证。
fn launch_runtime(config_dir: &Path) -> Result<Child, String> {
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
    let mut cmd = Command::new(&sidecar);
    cmd.arg(&bundle)
        .arg("--config-dir")
        .arg(config_dir)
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
    cmd.spawn()
        .map_err(|e| format!("spawn runtime failed: {e}"))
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
    spawn_runtime_child(&app, false)
}

/// 运行时勿扰状态同步回托盘勾选（Shell 连接后对齐）。
#[tauri::command]
fn sync_tray_dnd(app: AppHandle, enabled: bool) -> Result<(), String> {
    if let Some(items) = app.try_state::<TrayToggles>() {
        items.dnd.set_checked(enabled).map_err(|e| e.to_string())?;
    }
    with_settings(&app, |settings| settings.do_not_disturb = enabled);
    Ok(())
}

fn restore_pointer(app: &AppHandle) {
    with_settings(app, |settings| settings.click_through = false);
    if let Some(items) = app.try_state::<TrayToggles>() {
        let _ = items.click_through.set_checked(false);
    }
}

fn show_desktop(app: &AppHandle, controls: bool) {
    restore_pointer(app);
    let Some(window) = app.get_webview_window("main") else {
        return;
    };
    let _ = window.show();
    // 托盘恢复穿透时即使光标没移动，也按最新菜单轮廓重新判断。
    let _ = window.set_ignore_cursor_events(false);
    app.state::<interaction::InteractionState>()
        .invalidate_cursor();
    let _ = window.set_focus();
    if controls {
        let _ = window.emit("maneki://show-controls", ());
    }
}

/// 全局快捷键不能直达宿主时，恢复桌宠焦点和轮廓命中。禁止指定其他目标窗口。
#[tauri::command]
fn activate_pet_menu(window: tauri::WebviewWindow) -> Result<(), String> {
    if window.label() != "main" {
        return Err("not the pet window".into());
    }
    show_desktop(window.app_handle(), false);
    Ok(())
}

fn request_assistant(app: &AppHandle, target: MenuTarget) {
    show_desktop(app, false);
    if app
        .state::<assistant_entry::AssistantEntry>()
        .request(target)
    {
        let _ = app.emit("maneki://assistant-open", target);
    }
}

#[tauri::command]
fn assistant_entry(
    window: tauri::WebviewWindow,
    entry: tauri::State<'_, assistant_entry::AssistantEntry>,
) -> Option<MenuTarget> {
    if window.label() != "main" {
        return None;
    }
    entry.listener_ready()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    if assistant_control::dispatch_cli() {
        return;
    }
    if let Some(folder) = std::env::var_os("WEBVIEW2_USER_DATA_FOLDER") {
        let path = PathBuf::from(folder);
        if !path.as_os_str().is_empty() {
            let _ = ISOLATED_WEBVIEW_ROOT.set(path);
            // SAFETY: 此处位于进程入口单线程阶段，尚未创建任何后台线程或 WebView2 环境。
            std::env::remove_var("WEBVIEW2_USER_DATA_FOLDER");
        }
    }
    let context = tauri::generate_context!();
    #[cfg(windows)]
    let context = {
        let mut context = context;
        if native_shell::trial() {
            context.config_mut().identifier.push_str(".trial");
        } else if std::env::args().any(|arg| arg == "--read-web-settings") {
            return native_shell::legacy::export(context);
        }
        context
    };
    tauri::Builder::default()
        .manage(assistant_entry::AssistantEntry::new(
            std::env::args().any(|arg| arg == "--assistant-view"),
        ))
        .plugin(tauri_plugin_single_instance::init(|app, args, _| {
            if args.iter().any(|arg| arg == "--close-view") {
                app.exit(0);
                return;
            }
            #[cfg(windows)]
            if args.iter().any(|arg| arg == "--assistant-view") {
                native_shell::open(app, "progress");
            } else if let Some(control) = app.try_state::<maneki_native::desktop::Control>() {
                control.post(maneki_native::desktop::Command::Show);
            }
            #[cfg(not(windows))]
            if args.iter().any(|arg| arg == "--assistant-view") {
                request_assistant(app, MenuTarget::Sessions);
            } else {
                show_desktop(app, true);
            }
        }))
        .manage(SharedSettings(Mutex::new(NativeSettings {
            always_on_top: true,
            ..NativeSettings::default()
        })))
        .manage(RuntimeChild(Mutex::new(None)))
        .manage(interaction::InteractionState::default())
        .setup(|app| {
            if std::env::args().any(|arg| arg == "--close-view") {
                app.handle().exit(0);
                return Ok(());
            }
            if let Some(main_cfg) = app.config().app.windows.first().filter(|_| !cfg!(windows)) {
                let mut main_builder =
                    tauri::WebviewWindowBuilder::from_config(app.handle(), main_cfg)?;
                if let Some(root) = ISOLATED_WEBVIEW_ROOT.get() {
                    let main_dir = root.join("main");
                    std::fs::create_dir_all(&main_dir)?;
                    main_builder = main_builder.data_directory(main_dir);
                }
                main_builder.build()?;
            }
            companion_power::initialize();
            #[cfg(windows)]
            if !native_shell::trial() {
                let _ = assistant_control::register_installation(
                    assistant_control::Registration::Startup,
                );
            }
            if !cfg!(windows) {
                let _ = spawn_runtime_child(app.handle(), true);
            }
            let show = MenuItem::with_id(app, "show", ui_text::SHOW, true, None::<&str>)?;
            let assistant =
                MenuItem::with_id(app, "assistant", ui_text::ASSISTANT, true, None::<&str>)?;
            let usage = MenuItem::with_id(app, "usage", ui_text::USAGE, true, None::<&str>)?;
            let settings =
                MenuItem::with_id(app, "settings", ui_text::SETTINGS, true, None::<&str>)?;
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
                    &usage,
                    &settings,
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
            // Tauri 同类型状态只接受首次注册，因此等两个真实菜单项都创建好后再注册。
            app.manage(TrayToggles {
                dnd,
                click_through,
                #[cfg(windows)]
                always_on_top,
            });
            let tooltip = ui_text::TOOLTIP;
            #[cfg(windows)]
            let tooltip = if native_shell::trial() {
                ui_text::TRIAL_TOOLTIP
            } else {
                tooltip
            };
            TrayIconBuilder::new()
                .icon(
                    app.default_window_icon()
                        .expect("window icon missing")
                        .clone(),
                )
                .tooltip(tooltip)
                .menu(&menu)
                .on_menu_event(move |app, event| {
                    #[cfg(windows)]
                    if app.try_state::<maneki_native::desktop::Control>().is_some() {
                        return native_shell::tray(app, event.id().as_ref());
                    }
                    match event.id().as_ref() {
                        "assistant" => request_assistant(app, MenuTarget::Sessions),
                        "usage" => request_assistant(app, MenuTarget::Usage),
                        "settings" => request_assistant(app, MenuTarget::Settings),
                        "show" => show_desktop(app, true),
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
                    }
                })
                .build(app)?;
            #[cfg(windows)]
            {
                native_shell::start(app.handle())?;
                if !native_shell::trial() {
                    app.manage(hotkey::GlobalHotkey::start(app.handle().clone()));
                }
            }
            if !cfg!(windows) {
                interaction::start(app.handle().clone());
                app.manage(hotkey::GlobalHotkey::start(app.handle().clone()));
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            autostart::autostart_enabled,
            autostart::set_autostart,
            assistant_control::setup_watchdog,
            assistant_control::watchdog_status,
            watchdog_detection::detect_watchdog_hosts,
            assistant_control::uninstall_watchdog,
            assistant_control::bot_mcp_config,
            hotkey::session_hotkey,
            session_return::can_return_to_codex,
            session_return::return_to_codex,
            session_return::can_focus_host_window,
            session_return::focus_host_window,
            runtime_info,
            companion_window_visible,
            desktop_scene::desktop_scene,
            desktop_scene::move_pet,
            companion_power::companion_power_generation,
            music::music_playing,
            desktop_credential::desktop_client_token,
            desktop_credential::assistant_client_token,
            assistant_entry,
            activate_pet_menu,
            spawn_runtime,
            sync_tray_dnd,
            interaction::update_hit_map
        ])
        .run(context)
        .expect("error while running Maneki");
}

#[cfg(test)]
mod runtime_startup_tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// 只等待 stdin 关闭的替身。wait() 先关管道，再回收子进程，不启动真实 Runtime。
    fn fixture_child(_: &Path) -> Result<Child, String> {
        #[cfg(windows)]
        let mut command = {
            use std::os::windows::process::CommandExt;
            let windows = PathBuf::from(std::env::var_os("SystemRoot").unwrap());
            let mut command = Command::new(windows.join("System32").join("cmd.exe"));
            command.args(["/D", "/Q"]).creation_flags(CREATE_NO_WINDOW);
            command
        };
        #[cfg(not(windows))]
        let mut command = Command::new("/bin/cat");
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())
    }

    #[test]
    fn concurrent_wakeups_share_a_live_child_and_retry_after_exit() {
        let dir = std::env::temp_dir().join(format!("maneki-wake-{}", std::process::id()));
        let state = RuntimeChild(Mutex::new(None));
        let starts = AtomicUsize::new(0);
        let launch = |path: &Path| {
            starts.fetch_add(1, Ordering::SeqCst);
            fixture_child(path)
        };
        let wake = |prewarm| state.ensure_started(&dir, prewarm, launch).unwrap();
        std::thread::scope(|scope| {
            for prewarm in [true, false, false, true] {
                scope.spawn(move || wake(prewarm));
            }
        });
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        let wait = || state.0.lock().unwrap().as_mut().unwrap().wait().unwrap();
        wait();
        state.ensure_started(&dir, false, launch).unwrap();
        assert_eq!(starts.load(Ordering::SeqCst), 2);
        wait();
    }

    #[test]
    fn lock_skips_only_prewarm_and_failed_launch_can_retry() {
        let dir = std::env::temp_dir().join(format!("maneki-lock-{}", std::process::id()));
        let lock = dir.join("runtime.lock");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(&lock, b"fixture").unwrap();
        let state = RuntimeChild(Mutex::new(None));
        state
            .ensure_started(&dir, true, |_| panic!("prewarm"))
            .unwrap();
        let failure = state.ensure_started(&dir, false, |_| Err("fixture".into()));
        assert_eq!(failure.unwrap_err(), "fixture");
        assert!(state.0.lock().unwrap().is_none());
        std::fs::remove_file(lock).unwrap();
        state.ensure_started(&dir, true, fixture_child).unwrap();
        state.0.lock().unwrap().as_mut().unwrap().wait().unwrap();
        std::fs::remove_dir(dir).unwrap();
    }
}
