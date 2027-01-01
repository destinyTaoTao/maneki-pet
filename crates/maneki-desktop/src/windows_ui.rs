//! Windows 原生主事件循环、Unicode 剪贴板、原生保存文件对话框与系统集成装配。

use std::path::{Path, PathBuf};

use crate::cli::{DesktopCliArgs, DesktopPaths};
#[cfg(not(windows))]
use crate::DesktopError;
use crate::DesktopResult;

/// 将 UTF-8 文本写入 Windows Unicode 剪贴板（`CF_UNICODETEXT`）。
pub fn copy_text_to_clipboard(text: &str) -> DesktopResult<()> {
    #[cfg(windows)]
    {
        native::copy_unicode_clipboard(text)
    }
    #[cfg(not(windows))]
    {
        let _ = text;
        Err(DesktopError::Platform("unsupported platform".into()))
    }
}

/// 打开 Windows 原生保存对话框让用户选择脱敏诊断 JSON 保存路径（取消时返回 `Ok(None)`）。
pub fn save_diagnostics_file_dialog(default_name: &str) -> DesktopResult<Option<PathBuf>> {
    #[cfg(windows)]
    {
        native::save_json_dialog(default_name)
    }
    #[cfg(not(windows))]
    {
        let _ = default_name;
        Ok(None)
    }
}

/// 启动并运行完整的纯 Rust 原生 Windows 桌宠主程序消息循环。
pub fn run_desktop_app(
    args: &DesktopCliArgs,
    paths: &DesktopPaths,
    current_exe: &Path,
) -> DesktopResult<i32> {
    #[cfg(windows)]
    {
        native::run_win32_desktop(args, paths, current_exe)
    }
    #[cfg(not(windows))]
    {
        let _ = (args, paths, current_exe);
        Err(DesktopError::Platform(
            "maneki-desktop native GUI requires Windows".into(),
        ))
    }
}

#[cfg(windows)]
mod resources;

#[cfg(windows)]
mod native {
    use std::cell::RefCell;
    use std::path::{Path, PathBuf};
    use std::rc::Rc;
    use std::sync::mpsc;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use chrono::{Local, Timelike};
    use maneki_core::routine::DesktopMotionMode;
    use maneki_platform_win::{
        autostart_enabled, clamp_flyout_quadrant, clamp_rect_to_work_area,
        classify_power_broadcast, current_process_private_bytes, detect_windows_theme,
        enable_per_monitor_dpi_awareness, is_music_playing,
        is_reduce_motion_enabled, monitor_at_point, set_autostart,
        window_dpi, GlobalHotkey, HotkeyStatus, PixelPoint, PixelRect, PowerEvent, TrayAction,
        TrayCallbacks, TrayConfig, TrayDismissDebounce, TrayIcon, TrayIconSource,
    };
    use maneki_render::atlas::PortraitSet;
    use maneki_render::d2d::dip_to_px;
    use maneki_render::widgets::{HitAction, HitTarget, UiRenderOutput};
    use maneki_storage::{pref_keys, NativePreferencesStore, RunMode};
    use windows::Win32::Foundation::{GlobalFree, HGLOBAL, HWND, POINT};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
    use windows::Win32::UI::Controls::Dialogs::{
        GetSaveFileNameW, OFN_OVERWRITEPROMPT, OFN_PATHMUSTEXIST, OPENFILENAMEW,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetCursorPos, PeekMessageW, PostQuitMessage, TranslateMessage, MSG,
        PM_REMOVE, WM_QUIT,
    };

    use super::resources::{release_heap_cache, FrameWait, OverlayResources};
    use crate::assistant_cli::{confirm_dialog_native, QUIT_CONFIRM_PROMPT};
    use crate::bridge::{BackendEvent, RuntimeBridge, UiCommand};
    use crate::cli::{DesktopCliArgs, DesktopPaths, LaunchAction};
    use crate::controller::{DesktopController, DesktopEffect};
    use crate::flyout_window::{FlyoutWindow, LayeredOverlayWindow, SurfaceEvent};
    use crate::motion_engine::{
        can_auto_move, HoverGreetingGuard, IdleRhythmScheduler, InertiaMotion, MotionArea,
        MusicDancePlanner, PetPoint, PointerApproachGuard, SlideMotion,
    };
    use crate::pet_window::{
        locate_atlas_dir, locate_variants_dir, DragTracker, PetClipPlayer, PetWindow,
        PetWindowEvent, WM_APP_BACKEND, WM_APP_IPC,
    };
    use crate::stage::native::Stage;
    use crate::runtime_launcher::{
        ensure_desktop_credential, ensure_runtime_running, load_or_migrate_preferences,
        register_installation_at, RegistrationMode, RUNTIME_READY_TIMEOUT,
    };
    use crate::single_instance::{
        DesktopIpcCommand, IpcReceiverWindow, SingleInstanceAcquire, SingleInstanceGuard,
    };
    use crate::state::{ActiveFlyout, DesktopAppState};
    use crate::{DesktopError, DesktopResult};

    const CF_UNICODETEXT_FMT: u32 = 13;

    pub(super) fn copy_unicode_clipboard(text: &str) -> DesktopResult<()> {
        let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
        let byte_len = wide.len() * std::mem::size_of::<u16>();

        // SAFETY: 标准 Win32 剪贴板写入流程；所有权在 `SetClipboardData` 成功后交由系统接管。
        unsafe {
            OpenClipboard(None)
                .map_err(|e| DesktopError::Platform(format!("OpenClipboard: {e}")))?;
            let result = (|| -> DesktopResult<()> {
                let _ = EmptyClipboard();
                let hmem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, byte_len)
                    .map_err(|e| DesktopError::Platform(format!("GlobalAlloc: {e}")))?;
                let ptr = GlobalLock(hmem);
                if ptr.is_null() {
                    let _ = GlobalFree(Some(hmem));
                    return Err(DesktopError::Platform("GlobalLock returned null".into()));
                }
                std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr.cast::<u16>(), wide.len());
                let _ = GlobalUnlock(hmem);
                if SetClipboardData(CF_UNICODETEXT_FMT, Some(windows::Win32::Foundation::HANDLE(hmem.0)))
                    .is_err()
                {
                    let _ = GlobalFree(Some(hmem));
                    return Err(DesktopError::Platform("SetClipboardData failed".into()));
                }
                Ok(())
            })();
            let _ = CloseClipboard();
            result
        }
    }

    pub(super) fn save_json_dialog(default_name: &str) -> DesktopResult<Option<PathBuf>> {
        let mut file_buf = vec![0u16; 1024];
        for (i, unit) in default_name.encode_utf16().take(file_buf.len() - 1).enumerate() {
            file_buf[i] = unit;
        }
        let filter: Vec<u16> = "JSON 诊断文件 (*.json)\0*.json\0所有文件 (*.*)\0*.*\0\0"
            .encode_utf16()
            .collect();
        let def_ext: Vec<u16> = "json\0".encode_utf16().collect();
        let title: Vec<u16> = "导出脱敏诊断包\0".encode_utf16().collect();

        let mut ofn = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            lpstrFilter: windows::core::PCWSTR::from_raw(filter.as_ptr()),
            lpstrFile: windows::core::PWSTR::from_raw(file_buf.as_mut_ptr()),
            nMaxFile: file_buf.len() as u32,
            lpstrDefExt: windows::core::PCWSTR::from_raw(def_ext.as_ptr()),
            lpstrTitle: windows::core::PCWSTR::from_raw(title.as_ptr()),
            Flags: OFN_OVERWRITEPROMPT | OFN_PATHMUSTEXIST,
            ..Default::default()
        };

        // SAFETY: `ofn` 引用的全部 UTF-16 缓冲均在本次同步调用期间存活。
        let ok = unsafe { GetSaveFileNameW(&mut ofn).as_bool() };
        if !ok {
            return Ok(None);
        }
        let nul_pos = file_buf.iter().position(|&c| c == 0).unwrap_or(file_buf.len());
        let path = String::from_utf16_lossy(&file_buf[..nul_pos]);
        if path.is_empty() {
            Ok(None)
        } else {
            Ok(Some(PathBuf::from(path)))
        }
    }

    pub(super) fn run_win32_desktop(
        args: &DesktopCliArgs,
        paths: &DesktopPaths,
        current_exe: &Path,
    ) -> DesktopResult<i32> {
        let _ = enable_per_monitor_dpi_awareness();
        std::fs::create_dir_all(&paths.runtime_dir)?;

        // 1. 单实例守卫：若同配置目录桌面已运行，通过 WM_COPYDATA 转发指令后退出
        let forward_cmd = args
            .launch_action
            .map(DesktopIpcCommand::from)
            .unwrap_or(DesktopIpcCommand::Show);
        let single_guard = match SingleInstanceGuard::acquire_or_forward(
            &paths.desktop_lock,
            &paths.runtime_dir,
            forward_cmd,
        )? {
            SingleInstanceAcquire::Primary(g) => g,
            SingleInstanceAcquire::SecondaryForwarded { .. } => return Ok(0),
        };
        if args.launch_action == Some(LaunchAction::CloseView) {
            return Ok(0);
        }

        // 2. 标准模式自动维护 installation.json（Trial / Portable 跳过）
        if paths.mode == RunMode::Standard {
            let _ = register_installation_at(
                &paths.installation_json,
                current_exe,
                RegistrationMode::Startup,
            );
        }

        // 3. 加载或纯 Rust Alpha.8 零 WebView2 迁移偏好
        let migration = load_or_migrate_preferences(paths, None)?;
        let mut prefs = migration.preferences;
        if let Some(ch) = &args.character {
            prefs.set(pref_keys::SELECTED_PACK, ch);
        }
        if args.roam {
            prefs.set(pref_keys::DESKTOP_MOTION, "roam");
        }
        let pref_store = NativePreferencesStore::new(&paths.preferences_dir);

        // 4. 启动/连接本机回环 Runtime 并自动配对 desktop-client.json
        let runtime_ready = ensure_runtime_running(paths, current_exe, RUNTIME_READY_TIMEOUT).is_ok();
        let desktop_cred = if runtime_ready {
            ensure_desktop_credential(paths).ok().map(|(c, _)| c)
        } else {
            None
        };

        // 5. 桌宠用独立 DIB 呈现，仅在浮层可见时持有 Direct2D 工厂。
        let mut overlays = OverlayResources::default();
        let frame_wait = FrameWait::new();
        let portraits = locate_variants_dir(current_exe)
            .map(|dir| PortraitSet::load_from_variants_dir(&dir, 136))
            .unwrap_or_default();

        // 6. 构建纯 Rust 状态机与控制器
        let system_theme = detect_windows_theme();
        let reduce_motion = is_reduce_motion_enabled();
        let mut app_state = DesktopAppState::new(
            paths.mode,
            paths.port,
            prefs,
            system_theme,
            reduce_motion,
        );
        app_state.autostart_enabled = autostart_enabled(current_exe, paths.app_run_mode()).unwrap_or(false);
        app_state.desktop_private_bytes = current_process_private_bytes().unwrap_or(0);
        let mut controller = DesktopController::new(app_state);

        // 7. 创建主桌宠分层窗口 + 隐藏 IPC 窗口 + 透明浮层 + DWM 浮出面板
        let mut pet_win = PetWindow::create(controller.state.preferences.always_on_top())?;
        let pet_hwnd = pet_win.raw_hwnd();
        let (ipc_tx, ipc_rx) = mpsc::channel::<DesktopIpcCommand>();
        let _ipc_win = IpcReceiverWindow::create(
            single_guard.ipc_class_name(),
            ipc_tx,
            Some(pet_hwnd),
            WM_APP_IPC,
        )?;

        let mut ambient_win = LayeredOverlayWindow::create(false)?;
        let mut bubble_win = LayeredOverlayWindow::create(false)?;
        let mut dock_win = LayeredOverlayWindow::create(true)?;
        let mut flyout_win = FlyoutWindow::create()?;

        // 8. 注册系统托盘与全局快捷键（Trial 模式跳过全局快捷键）
        let tray_events: Rc<RefCell<Vec<TrayUiEvent>>> = Rc::new(RefCell::new(Vec::new()));
        let tray_left = Rc::clone(&tray_events);
        let tray_act = Rc::clone(&tray_events);
        let mut tray = TrayIcon::new(
            TrayConfig {
                tooltip: if paths.mode == RunMode::Trial {
                    "小招 · Maneki (试用)".to_string()
                } else {
                    "小招 · Maneki".to_string()
                },
                icon: TrayIconSource::DefaultAppIcon,
                dnd_checked: controller.state.dnd_enabled,
                icon_id: 1,
            },
            TrayCallbacks {
                on_left_click: Box::new(move || {
                    tray_left.borrow_mut().push(TrayUiEvent::LeftClick);
                }),
                on_right_click: None,
                on_action: Box::new(move |act| {
                    tray_act.borrow_mut().push(TrayUiEvent::Menu(act));
                }),
            },
        )
        .ok();
        let mut tray_debounce = TrayDismissDebounce::new();

        let (hotkey_tx, hotkey_rx) = mpsc::channel::<()>();
        let _hotkey = if paths.mode == RunMode::Trial {
            controller.on_hotkey_status(HotkeyStatus::Unavailable);
            None
        } else {
            let wake = pet_hwnd;
            let hk = GlobalHotkey::register(move || {
                let _ = hotkey_tx.send(());
                unsafe {
                    let _ = windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                        Some(HWND(wake as *mut std::ffi::c_void)),
                        WM_APP_IPC,
                        windows::Win32::Foundation::WPARAM(0),
                        windows::Win32::Foundation::LPARAM(0),
                    );
                }
            });
            controller.on_hotkey_status(hk.status());
            Some(hk)
        };

        // 9. 启动异步回环桥
        let mut bridge = desktop_cred.map(|cred| {
            RuntimeBridge::start(
                paths.clone(),
                cred,
                current_exe.to_path_buf(),
                Some(pet_hwnd),
                WM_APP_BACKEND,
            )
        });

        // 10. 初始位置与动作播放器
        let mut dpi = window_dpi(pet_hwnd);
        controller.state.dpi_scale_percent = ((dpi * 100) / 96).max(100);
        let mut pet_edge = dip_to_px(controller.state.pet_size().logical_dip() as f32, dpi);
        let default_area = current_motion_area(PetPoint { x: 0, y: 0 }, pet_edge as i32);
        let mut pet_pos = controller
            .state
            .preferences
            .position()
            .map(|(x, y)| default_area.clamp(PetPoint { x, y }))
            .unwrap_or_else(|| {
                default_area.clamp(PetPoint {
                    x: default_area.right - (pet_edge as i32) / 3,
                    y: default_area.bottom - (pet_edge as i32) / 4,
                })
            });

        let atlas_dir = locate_atlas_dir(current_exe);
        let mut player = PetClipPlayer::new(
            atlas_dir,
            controller.state.selected_character().pack_id(),
            pet_edge,
            controller.state.reduce_motion,
        );
        let _ = pet_win.present_portrait_fallback(
            pet_pos,
            pet_edge,
            controller.state.selected_character(),
            &portraits,
        );
        pet_win.show_no_activate();

        // 11. 派发首启流程（迁移气泡 / 两步引导 / 参数直达）
        let now_ms = now_utc_ms();
        let startup_effects = controller.on_startup(
            migration.welcome_back_message,
            args.launch_action == Some(LaunchAction::OpenProgress),
            args.launch_action == Some(LaunchAction::OpenMenu),
            now_ms,
        );

        let mut drag: Option<DragTracker> = None;
        let mut slide: Option<SlideMotion> = None;
        let mut inertia: Option<InertiaMotion> = None;
        let mut next_run = false;
        let mut rest_until = Instant::now() + Duration::from_secs(2);
        let mut approach = PointerApproachGuard::default();
        let mut idle_rhythm = IdleRhythmScheduler::new(Instant::now());
        let mut hover_guard = HoverGreetingGuard::default();
        let mut music_planner = MusicDancePlanner::new();
        let mut music_query: Option<std::thread::JoinHandle<Option<bool>>> = None;
        let mut music_query_valid = false;
        let mut next_visibility_check = Instant::now();
        let mut last_tick = Instant::now();
        let mut last_mem_sample = Instant::now();
        let mut last_claude_poll = Instant::now();
        let mut should_exit = false;
        let mut stage: Option<Stage> = None;
        let mut activity_seq = 0u64;
        let mut last_display = controller.state.companion_display(activity_seq, false, false);
        if let Some(b) = &bridge {
            b.send(UiCommand::CompanionDisplay(last_display.clone()));
        }

        let mut pending_effects = startup_effects;

        // 主 Win32 消息与渲染驱动循环
        while !should_exit {
            // 执行累积的副作用
            for eff in pending_effects.drain(..) {
                match eff {
                    DesktopEffect::SavePreferences(ref p) => {
                        let _ = pref_store.save(p);
                    }
                    DesktopEffect::PlayPetAction(clip) => {
                        if stage.take().is_some() {
                            player.stop_active(Instant::now());
                            pet_win.move_to(pet_pos);
                        }
                        slide = None;
                        inertia = None;
                        player.play_action(&clip, None);
                    }
                    DesktopEffect::PlayShow(show) => {
                        if controller.state.important_bubble() || controller.state.waiting_count() > 0 {
                            continue;
                        }
                        if controller.state.reduce_motion {
                            controller.show_notice_bubble("已开启减少动态，暂不播放小剧场", 3_000);
                            continue;
                        }
                        slide = None;
                        inertia = None;
                        let area = current_motion_area(pet_pos, pet_edge as i32);
                        match Stage::start(show, area, pet_pos, &mut player,
                            controller.state.preferences.always_on_top()) {
                            Ok(s) if player.has_action() => stage = Some(s),
                            _ => controller.show_notice_bubble("动作素材暂不可用", 3_000),
                        }
                    }
                    DesktopEffect::SyncPetVisual => {
                        let new_edge =
                            dip_to_px(controller.state.pet_size().logical_dip() as f32, dpi);
                        if pet_edge != new_edge {
                            pet_edge = new_edge;
                            pet_pos = current_motion_area(pet_pos, pet_edge as i32).clamp(pet_pos);
                            slide = None;
                            inertia = None;
                            controller.dirty = true;
                        }
                        pet_win.set_always_on_top(controller.state.preferences.always_on_top());
                        let pack = controller.state.selected_character().pack_id();
                        let changed_canvas = player.character() != pack || player.edge() != pet_edge;
                        player.set_expression(
                            pack,
                            controller.state.active_pet_clip_name(),
                            pet_edge,
                        );
                        if !player.has_action() && stage.take().is_some() {
                            pet_win.move_to(pet_pos);
                            rest_until = Instant::now() + Duration::from_secs(3);
                        }
                        if changed_canvas && !player.has_clip_ready() {
                            let _ = pet_win.present_portrait_fallback(
                                pet_pos,
                                pet_edge,
                                controller.state.selected_character(),
                                &portraits,
                            );
                        }
                        if let Some(t) = tray.as_mut() {
                            t.set_dnd_checked(controller.state.dnd_enabled);
                        }
                    }
                    DesktopEffect::RestoreAndShowPet => {
                        let area = current_motion_area(pet_pos, pet_edge as i32);
                        pet_pos = area.clamp(pet_pos);
                        pet_win.move_to(pet_pos);
                        pet_win.show_no_activate();
                    }
                    DesktopEffect::FetchFullSnapshot => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::FetchFullSnapshot);
                        }
                    }
                    DesktopEffect::FetchSessionsSnapshot => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::FetchSessionsSnapshot);
                        }
                    }
                    DesktopEffect::VerifyAndFocusSession { .. } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::FetchSessionsSnapshot);
                        }
                    }
                    DesktopEffect::ExecuteHostFocus {
                        selection_id,
                        session_id,
                        request,
                    } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::ExecuteHostFocus {
                                selection_id,
                                session_id,
                                request,
                            });
                        }
                    }
                    DesktopEffect::AckObservation {
                        selection_id,
                        client_id,
                        source_id,
                        host,
                        session_id,
                        sequence,
                    } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::AckObservation {
                                selection_id,
                                client_id,
                                source_id,
                                host,
                                session_id,
                                sequence,
                            });
                        }
                    }
                    DesktopEffect::DismissObservation {
                        selection_id,
                        client_id,
                        source_id,
                        host,
                        session_id,
                        sequence,
                    } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::DismissObservation {
                                selection_id,
                                client_id,
                                source_id,
                                host,
                                session_id,
                                sequence,
                            });
                        }
                    }
                    DesktopEffect::RetryReminder {
                        reminder_id,
                        version,
                    } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::RetryReminder {
                                reminder_id,
                                version,
                            });
                        }
                    }
                    DesktopEffect::SetDnd(enabled) => {
                        if let Some(t) = tray.as_mut() {
                            t.set_dnd_checked(enabled);
                        }
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::SetDnd(enabled));
                        }
                    }
                    DesktopEffect::RequestCompanionSay => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::RequestCompanionSay { character: controller.state.companion_character() });
                        } else {
                            controller.show_notice_bubble("陪伴服务未连接", 3_000);
                        }
                    }
                    DesktopEffect::SetMurmurEnabled(enabled) =>
                        save_companion_setting(&bridge, &mut controller, UiCommand::SetMurmurEnabled(enabled)),
                    DesktopEffect::SnoozeCompanion2h =>
                        save_companion_setting(&bridge, &mut controller, UiCommand::SnoozeCompanion2h),
                    DesktopEffect::UpdateRoutine {
                        version,
                        frequency,
                        hourly,
                        break_minutes,
                    } => {
                        save_companion_setting(&bridge, &mut controller, UiCommand::UpdateRoutine {
                            version, frequency, hourly, break_minutes,
                        });
                    }
                    DesktopEffect::FetchUsageOverview { force_refresh } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::FetchUsageOverview { force_refresh });
                        }
                    }
                    DesktopEffect::PollClaudeUsageCache => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::PollClaudeUsageCache);
                        }
                    }
                    DesktopEffect::SaveAndTestUsageApiKey {
                        provider,
                        api_key,
                        region,
                        target_balance,
                    } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::SaveAndTestUsageApiKey {
                                provider,
                                api_key,
                                region,
                                target_balance,
                            });
                        }
                    }
                    DesktopEffect::CopyClaudeStatuslineCommand => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::CopyClaudeStatuslineCommand);
                        }
                    }
                    DesktopEffect::RefreshConnections => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::RefreshConnections);
                        }
                    }
                    DesktopEffect::InstallWatchdogHost { host_id } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::InstallWatchdogHost { host_id });
                        }
                    }
                    DesktopEffect::UninstallWatchdogHost { host_id } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::UninstallWatchdogHost { host_id });
                        }
                    }
                    DesktopEffect::RunTestPing {
                        host_id,
                        from_welcome,
                    } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::RunTestPing {
                                host_id,
                                from_welcome,
                            });
                        }
                    }
                    DesktopEffect::GenerateBotMcpConfig { name, preset } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::GenerateBotMcpConfig { name, preset });
                        }
                    }
                    DesktopEffect::RefreshDiagnostics { filter } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::RefreshDiagnostics { filter });
                        }
                    }
                    DesktopEffect::RevokeClient { client_id } => {
                        if let Some(b) = bridge.as_ref() {
                            b.send(UiCommand::RevokeClient { client_id });
                        }
                    }
                    DesktopEffect::ExportDiagnosticsDialog => {
                        let date_str = Local::now().format("%Y%m%d-%H%M").to_string();
                        let default_name = format!("maneki-diagnostics-{date_str}.json");
                        if let Ok(Some(dest)) = save_json_dialog(&default_name) {
                            let now_rfc = chrono::Utc::now().to_rfc3339();
                            let bundle = controller
                                .state
                                .build_privacy_safe_diagnostics_export(&now_rfc);
                            if let Ok(json_str) = bundle.to_redacted_json_string() {
                                if std::fs::write(&dest, json_str.as_bytes()).is_ok() {
                                    controller.show_notice_bubble(
                                        "✓ 已导出脱敏诊断包（不含密钥与路径）",
                                        3_500,
                                    );
                                }
                            }
                        }
                    }
                    DesktopEffect::CopyToClipboard(text) => {
                        let _ = copy_unicode_clipboard(&text);
                    }
                    DesktopEffect::SetAutostart(enabled) => {
                        if let Ok(actual) = set_autostart(current_exe, enabled, paths.app_run_mode())
                        {
                            controller.on_autostart_updated(actual);
                        }
                    }
                    DesktopEffect::RequestQuitAssistant => {
                        if confirm_dialog_native(QUIT_CONFIRM_PROMPT) {
                            if let Some(b) = bridge.as_ref() {
                                b.send(UiCommand::ShutdownRuntimeAndQuit);
                            } else {
                                should_exit = true;
                            }
                        }
                    }
                    DesktopEffect::CloseDesktopOnly => {
                        // 关闭桌宠窗口保留 maneki-runtime.exe 继续后台调度提醒
                        should_exit = true;
                    }
                }
            }

            // 泵送 Win32 消息队列
            let mut msg = MSG::default();
            while unsafe { PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE) }.as_bool() {
                if msg.message == WM_QUIT {
                    should_exit = true;
                    break;
                }
                unsafe {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if should_exit {
                break;
            }

            let now = Instant::now();
            let now_ms = now_utc_ms();
            if now >= next_visibility_check {
                next_visibility_check = now + Duration::from_secs(1);
                controller.state.pet_visible = pet_win.is_visible();
                let center = PixelPoint {
                    x: pet_pos.x + pet_edge as i32 / 2,
                    y: pet_pos.y + pet_edge as i32 / 2,
                };
                controller.state.pet_fullscreen_paused = fullscreen_or_presenting(center);
            }

            // 消费全局快捷键事件
            while hotkey_rx.try_recv().is_ok() {
                pending_effects.extend(controller.on_global_hotkey());
            }

            // 消费单实例 IPC 路由指令
            while let Ok(cmd) = ipc_rx.try_recv() {
                match cmd {
                    DesktopIpcCommand::Show => {
                        pending_effects.push(DesktopEffect::RestoreAndShowPet);
                    }
                    DesktopIpcCommand::OpenProgress => {
                        pending_effects.extend(controller.on_tray_action(TrayAction::Progress));
                    }
                    DesktopIpcCommand::OpenMenu => {
                        pending_effects.extend(controller.on_pet_context_menu());
                    }
                    DesktopIpcCommand::CloseView => {
                        should_exit = true;
                    }
                }
            }

            // 消费托盘点击与菜单动作（带 150 ms 轻关闭去抖）
            for tev in tray_events.borrow_mut().drain(..) {
                match tev {
                    TrayUiEvent::LeftClick => {
                        if !tray_debounce.should_suppress_reopen() {
                            if controller.state.active_flyout.is_some() {
                                pending_effects.extend(controller.on_escape());
                            } else {
                                pending_effects
                                    .extend(controller.on_tray_action(TrayAction::Progress));
                            }
                        }
                    }
                    TrayUiEvent::Menu(act) => {
                        pending_effects.extend(controller.on_tray_action(act));
                    }
                }
            }

            // 消费后台异步桥事件
            let mut candidate = None;
            if let Some(b) = bridge.as_ref() {
                while let Some(ev) = b.try_recv() {
                    match ev {
                        BackendEvent::ConnectionState {
                            runtime_connected,
                            ws_connected,
                        } => {
                            // 前一连接尚未展示的候选不能用新租约显示或回执。
                            candidate = None;
                            controller.on_runtime_connection_changed(runtime_connected, ws_connected);
                            if !ws_connected {
                                pending_effects.push(DesktopEffect::SyncPetVisual);
                            }
                        }
                        BackendEvent::FullSnapshot(snap) => {
                            pending_effects.extend(controller.on_full_snapshot(snap, now_ms));
                            pending_effects.push(DesktopEffect::SyncPetVisual);
                        }
                        BackendEvent::SessionsSnapshot(snap) => {
                            pending_effects.extend(controller.on_sessions_snapshot(snap, now_ms));
                            pending_effects.push(DesktopEffect::SyncPetVisual);
                        }
                        BackendEvent::WsEvent(typed) => {
                            pending_effects.extend(controller.on_ws_event(typed, now_ms));
                        }
                        BackendEvent::RoutineLoaded(r) => {
                            controller.on_routine_loaded(r);
                        }
                        BackendEvent::UsageConfigsLoaded(cfgs) => {
                            controller.on_usage_configs_loaded(cfgs);
                        }
                        BackendEvent::UsageReadingLoaded { provider, reading } => {
                            controller.on_usage_reading_loaded(provider, reading);
                        }
                        BackendEvent::UsageApiKeyTestResult { provider, result } => {
                            controller.on_usage_api_key_test_result(provider, result, now_ms);
                        }
                        BackendEvent::ClaudeStatuslineCommand(res) => match res {
                            Ok(cmd) => {
                                let _ = copy_unicode_clipboard(&cmd);
                                controller.show_notice_bubble(
                                    "✓ 已复制 Claude Code 状态栏上报命令",
                                    3_000,
                                );
                            }
                            Err(err) => {
                                controller.show_notice_bubble(format!("生成命令失败：{err}"), 3_500);
                            }
                        },
                        BackendEvent::ConnectionsRefreshed {
                            detection,
                            inspections,
                        } => {
                            controller.on_connections_refreshed(detection, inspections);
                        }
                        BackendEvent::HostSetupFinished {
                            host_id,
                            ok,
                            message,
                        } => {
                            pending_effects
                                .extend(controller.on_host_setup_finished(&host_id, ok, message));
                        }
                        BackendEvent::TestPingResult {
                            host_id,
                            from_welcome,
                            result,
                        } => {
                            controller.on_test_ping_cli_result(&host_id, from_welcome, result, now_ms);
                        }
                        BackendEvent::BotMcpGenerated(res) => {
                            pending_effects.extend(controller.on_bot_mcp_generated(res));
                        }
                        BackendEvent::DiagnosticsLoaded {
                            diagnostics,
                            clients,
                            audit_entries,
                        } => {
                            controller.on_diagnostics_loaded(diagnostics, clients, audit_entries);
                        }
                        BackendEvent::FocusOutcome {
                            selection_id,
                            outcome,
                        } => {
                            pending_effects
                                .extend(controller.on_focus_outcome(&selection_id, outcome, now_ms));
                        }
                        BackendEvent::CompanionUtterance(line) => {
                            if let Some(old) = candidate.replace(line) {
                                b.send(UiCommand::CompanionAck { utterance_id: old.utterance_id, displayed: false });
                            }
                        }
                        BackendEvent::CompanionPreferences(prefs) => {
                            controller.state.murmur_enabled = prefs.murmur_enabled;
                            controller.state.murmur_snoozed_until_ms = prefs.murmur_snoozed_until;
                            controller.dirty = true;
                        }
                        BackendEvent::CompanionNotice(text) => {
                            controller.show_notice_bubble(text, 3_000);
                        }
                        BackendEvent::RuntimeShutdownComplete(_) => {
                            should_exit = true;
                        }
                    }
                }
            }

            // 消费主桌宠窗口原生事件
            while let Some(ev) = pet_win.try_recv_event() {
                match ev {
                    PetWindowEvent::LeftDown { screen_x, screen_y } => {
                        slide = None;
                        inertia = None;
                        player.stop_active(now);
                        if stage.take().is_some() {
                            pet_win.move_to(pet_pos);
                            rest_until = now + Duration::from_secs(3);
                            controller.dirty = true;
                            continue;
                        }
                        pet_win.set_capture(true);
                        drag = Some(DragTracker::start(
                            pet_pos,
                            PetPoint {
                                x: screen_x,
                                y: screen_y,
                            },
                            now,
                        ));
                    }
                    PetWindowEvent::MouseMove { screen_x, screen_y } => {
                        if let Some(d) = drag.as_mut() {
                            let cur = PetPoint {
                                x: screen_x,
                                y: screen_y,
                            };
                            d.record(cur, now, pet_edge as i32);
                            if d.moved {
                                let wanted = PetPoint {
                                    x: d.origin.x + (cur.x - d.pressed.x),
                                    y: d.origin.y + (cur.y - d.pressed.y),
                                };
                                let area = current_motion_area(cur, pet_edge as i32);
                                pet_pos = area.clamp(wanted);
                                pet_win.move_to(pet_pos);
                                controller.dirty = true;
                            }
                        }
                    }
                    PetWindowEvent::LeftUp { .. } => {
                        pet_win.set_capture(false);
                        if let Some(d) = drag.take() {
                            rest_until = now + Duration::from_secs(3);
                            if !d.moved {
                                pending_effects.extend(controller.on_pet_clicked());
                            } else {
                                let pos_json = format!("[{},{}]", pet_pos.x, pet_pos.y);
                                controller
                                    .state
                                    .preferences
                                    .set(pref_keys::POSITION, &pos_json);
                                pending_effects.push(DesktopEffect::SavePreferences(
                                    controller.state.preferences.clone(),
                                ));
                                if !controller.state.reduce_motion {
                                    let area = current_motion_area(pet_pos, pet_edge as i32);
                                    let vel = d.velocity_px_per_ms();
                                    let bounce = controller.state.motion_mode()
                                        == DesktopMotionMode::Bounce;
                                    if bounce || vel.0.hypot(vel.1) > 0.36 {
                                        inertia = Some(InertiaMotion::new(pet_pos, vel, area, bounce));
                                    }
                                }
                            }
                        }
                    }
                    PetWindowEvent::CaptureLost => {
                        drag = None;
                    }
                    PetWindowEvent::RightClick | PetWindowEvent::ContextKey => {
                        drag = None;
                        pet_win.set_capture(false);
                        pending_effects.extend(controller.on_pet_context_menu());
                    }
                    PetWindowEvent::DpiChanged { dpi: new_dpi } => {
                        dpi = new_dpi;
                        controller.state.dpi_scale_percent = ((dpi * 100) / 96).max(100);
                        pending_effects.push(DesktopEffect::SyncPetVisual);
                        controller.dirty = true;
                    }
                    PetWindowEvent::ThemeOrMotionChanged => {
                        controller.on_system_theme_changed(detect_windows_theme());
                        let rm = is_reduce_motion_enabled();
                        controller.on_reduce_motion_changed(rm);
                        player.set_reduced_motion(rm);
                        if rm {
                            slide = None;
                            inertia = None;
                        }
                    }
                    PetWindowEvent::PowerBroadcast { wparam } => {
                        if matches!(
                            classify_power_broadcast(wparam),
                            Some(PowerEvent::ResumeAutomatic | PowerEvent::ResumeUser)
                        ) {
                            slide = None;
                            inertia = None;
                            pending_effects.push(DesktopEffect::FetchFullSnapshot);
                        }
                    }
                    PetWindowEvent::CloseRequested => {
                        // 关闭桌宠窗口不停止 Runtime，确保后台定时提醒继续工作
                        should_exit = true;
                    }
                    PetWindowEvent::BackendWake | PetWindowEvent::IpcWake => {}
                }
            }

            // 消费各浮层与浮出面板事件
            drain_surface_events(
                &ambient_win,
                &mut controller,
                &mut pending_effects,
                &mut tray_debounce,
                false,
                false,
                now_ms,
            );
            drain_surface_events(
                &bubble_win,
                &mut controller,
                &mut pending_effects,
                &mut tray_debounce,
                true,
                false,
                now_ms,
            );
            drain_surface_events(
                &dock_win,
                &mut controller,
                &mut pending_effects,
                &mut tray_debounce,
                false,
                true,
                now_ms,
            );
            drain_flyout_events(
                &flyout_win,
                &mut controller,
                &mut pending_effects,
                &mut tray_debounce,
                now_ms,
            );

            // 帧步进（游走物理、空闲节律、悬停 650ms、音乐起舞、气泡倒计时）
            let dt = now.saturating_duration_since(last_tick);
            last_tick = now;
            let dt_ms = dt.as_millis() as u64;
            pending_effects.extend(controller.tick(dt_ms, now_ms));

            // 优先处理同一批到达的提醒、待答、拖拽和换装，再判断轻陪伴能否真正显示。
            if stage.is_some() && (controller.state.reduce_motion || controller.state.important_bubble()
                || controller.state.waiting_count() > 0 || controller.state.arc_dock_open
                || controller.state.active_flyout.is_some() || !controller.state.pet_visible)
            {
                stage = None;
                player.stop_active(now);
                pet_win.move_to(pet_pos);
                rest_until = now + Duration::from_secs(3);
            }
            let mut offered_id = None;
            if let Some(b) = &bridge {
                let playing = stage.is_some() || player.has_action() || slide.is_some() || inertia.is_some()
                    || pending_effects.iter().any(|effect|
                        matches!(effect, DesktopEffect::PlayPetAction(_) | DesktopEffect::PlayShow(_)));
                let mut display = controller.state.companion_display(activity_seq, drag.is_some(), playing);
                if display != last_display {
                    if drag.is_some() || controller.state.active_flyout.is_some() || controller.state.arc_dock_open {
                        activity_seq = activity_seq.saturating_add(1);
                        display.activity_seq = activity_seq;
                    }
                    last_display = display;
                    b.send(UiCommand::CompanionDisplay(last_display.clone()));
                }
                if let Some(line) = &candidate {
                    offered_id = controller.offer_companion(line, now_ms, &last_display);
                }
            }

            if controller.state.arc_dock_open && controller.state.arc_dock_motion.is_active() {
                controller
                    .state
                    .arc_dock_motion
                    .advance(dt.as_secs_f32() * 1000.0, controller.state.reduce_motion);
                controller.dirty = true;
            }

            // 已开始的位移也必须在来任务、打开菜单或进入全屏时立即让位。
            let synced = controller.state.runtime_connected && controller.state.ws_connected
                && controller.state.sessions_synced;
            let popup_open = controller.state.arc_dock_open
                || controller.state.active_flyout.is_some()
                || controller.state.active_bubble.is_some();
            let is_idle_state = controller.state.active_pet_clip_name() == "idle";
            let can_travel = can_auto_move(
                controller.state.motion_mode(), synced, is_idle_state, controller.state.dnd_enabled,
                controller.state.reduce_motion, controller.state.pet_fullscreen_paused,
                popup_open, drag.is_some(), controller.state.pet_visible,
            );
            if !can_travel {
                slide = None;
                player.cancel_travel(now);
            }
            if popup_open || controller.state.pet_fullscreen_paused || !controller.state.pet_visible
                || controller.state.reduce_motion || !is_idle_state
            {
                inertia = None;
            }
            // 桌宠物理推进
            if let Some(s) = slide.as_mut() {
                let (next_p, done) = s.step(dt);
                pet_pos = next_p;
                pet_win.move_to(pet_pos);
                if done {
                    slide = None;
                    rest_until = now + Duration::from_secs(4);
                }
            }
            if let Some(inrt) = inertia.as_mut() {
                let (next_p, done) = inrt.step(dt);
                pet_pos = next_p;
                pet_win.move_to(pet_pos);
                if done {
                    inertia = None;
                    rest_until = now + Duration::from_secs(4);
                }
            }
            if let Some(leg) = player.active_leg() {
                pet_pos = leg.at(player.elapsed(now));
                pet_win.move_to(pet_pos);
            }

            // 自由漫游/巡逻/探头/栖息调度
            if can_travel
                && stage.is_none()
                && !player.has_action()
                && slide.is_none()
                && inertia.is_none()
                && now >= rest_until
            {
                let cursor = current_cursor_point();
                let center = PetPoint {
                    x: pet_pos.x + (pet_edge as i32) / 2,
                    y: pet_pos.y + (pet_edge as i32) / 2,
                };
                let near = cursor.filter(|p| {
                    (p.x - center.x).abs().max((p.y - center.y).abs()) < (pet_edge as i32) / 2
                });
                if !approach.blocks(near, now) {
                    let area = current_motion_area(center, pet_edge as i32);
                    match controller.state.motion_mode() {
                        DesktopMotionMode::Roam => {
                            if let Some(leg) = area.plan_roam(pet_pos, next_run, now_ms as u64) {
                                next_run = !next_run;
                                player.play_action(leg.clip(), Some(leg));
                                rest_until = now + Duration::from_secs(6);
                            }
                        }
                        DesktopMotionMode::Patrol => {
                            if let Some(leg) = area.plan_patrol(pet_pos, next_run) {
                                next_run = !leg.facing_left();
                                player.play_action(leg.clip(), Some(leg));
                                rest_until = now + Duration::from_secs(12);
                            }
                        }
                        DesktopMotionMode::Peek => {
                            let target = area.plan_peek(pet_pos, true, true);
                            if target != pet_pos {
                                slide = Some(SlideMotion::new(pet_pos, target, pet_edge as i32));
                            }
                        }
                        DesktopMotionMode::Perch => {
                            let target = area.plan_perch(pet_pos, None);
                            if target != pet_pos {
                                slide = Some(SlideMotion::new(pet_pos, target, pet_edge as i32));
                            }
                        }
                        DesktopMotionMode::Bounce | DesktopMotionMode::Off => {}
                    }
                }
            }

            // 悬停 650ms 问候 + 三角色空闲节律 + SMTC 音乐起舞
            let idle_eligible = synced && is_idle_state
                && inertia.is_none() && slide.is_none()
                && stage.is_none()
                && !player.has_action()
                && controller.state.pet_visible
                && !controller.state.pet_fullscreen_paused
                && !controller.state.dnd_enabled
                && !controller.state.reduce_motion
                && !popup_open
                && drag.is_none();
            if let Some(cur) = current_cursor_point() {
                let hovering = cur.x >= pet_pos.x
                    && cur.x < pet_pos.x + pet_edge as i32
                    && cur.y >= pet_pos.y
                    && cur.y < pet_pos.y + pet_edge as i32;
                if hover_guard.update(hovering, now, idle_eligible) {
                    player.play_action("wave", None);
                }
            }
            let local_hour = Local::now().hour();
            if let Some(clip) = idle_rhythm.poll(
                now,
                controller.state.selected_character().pack_id(),
                local_hour,
                idle_eligible && !player.has_action(),
            ) {
                player.play_action(clip, None);
            }
            // SMTC 的 RequestAsync().join() 可能阻塞；最多保留一次只读查询，不阻塞窗口消息。
            let music_enabled = controller.state.preferences.music_dance();
            let music_idle = idle_eligible && !player.has_action();
            // 调用期间有过任意一次让位，即使此刻已经恢复空闲也丢弃旧结果。
            music_query_valid &= music_enabled && music_idle;
            if music_query.as_ref().is_some_and(|q| q.is_finished()) {
                match music_query.take().and_then(|q| q.join().ok()).flatten() {
                    Some(true) if music_query_valid => {
                        player.play_action(music_planner.next_dance_clip(), None);
                    }
                    Some(_) => {}
                    None => music_planner.record_error_backoff(now),
                }
            } else if music_query.is_none() && music_planner.should_poll(now, music_enabled, music_idle) {
                music_planner.record_poll_started(now);
                music_query_valid = true;
                music_query = std::thread::Builder::new().name("maneki-smtc".into())
                    .spawn(|| is_music_playing().ok()).ok();
                if music_query.is_none() {
                    music_planner.record_error_backoff(now);
                }
            }

            // 每 5 秒采样一次进程私有内存（供「诊断」页展示）
            if now.saturating_duration_since(last_mem_sample) >= Duration::from_secs(5) {
                last_mem_sample = now;
                if let Ok(bytes) = current_process_private_bytes() {
                    controller.state.desktop_private_bytes = bytes;
                }
            }

            // 打开用量页时每 3 秒轻量轮询 Claude Code 推送缓存
            if controller.state.active_flyout == Some(ActiveFlyout::Usage)
                && now.saturating_duration_since(last_claude_poll) >= Duration::from_secs(3)
            {
                last_claude_poll = now;
                if let Some(b) = bridge.as_ref() {
                    b.send(UiCommand::PollClaudeUsageCache);
                }
            }

            // 推进桌宠动作帧提交
            let had_action = player.has_action();
            if player.update(now) && !player.has_clip_ready() {
                let _ = pet_win.present_portrait_fallback(
                    pet_pos, pet_edge, controller.state.selected_character(), &portraits,
                );
            }
            if stage.as_mut().is_some_and(|s| !s.advance(&mut player)) {
                stage = None;
                pet_win.move_to(pet_pos);
                rest_until = now + Duration::from_secs(3);
            }
            // 先让连续表演排入下一段，最后一段结束的同一帧就可开始补齐基础循环。
            if had_action && !player.has_action() {
                release_heap_cache();
                player.start_load(now);
            }
            if !player.has_action() && controller.state.active_preview_clip.is_none()
                && controller.state.active_action_id.is_some()
                && !pending_effects.iter().any(|e| matches!(e, DesktopEffect::PlayPetAction(_))) {
                controller.state.active_action_id = None;
                controller.dirty = true;
            }
            let mut displayed = false;
            let mut frame_presented = false;
            if stage.is_none() || player.active_action().is_some() {
                if let Some((clip, frame)) = player.next_frame_to_paint(now) {
                    let ready = clip.has_frame(frame);
                    if let Some(s) = &mut stage {
                        if s.paint(&mut pet_win, clip, frame).is_err() {
                            stage = None;
                            player.stop_active(now);
                            pet_win.move_to(pet_pos);
                        } else {
                            frame_presented = ready;
                        }
                    } else {
                        frame_presented = pet_win.present_clip(pet_pos, pet_edge, clip, frame).is_ok() && ready;
                    }
                }
            }

            // 按需重绘所有可见的 Tier 0 / 1 / 2 / 3 窗口（隐藏时立即释放 D2D 表面！）
            if controller.dirty {
                controller.dirty = false;
                let pet_rect = PixelRect {
                    x: pet_pos.x,
                    y: pet_pos.y,
                    width: pet_edge as i32,
                    height: pet_edge as i32,
                };
                let work_area = monitor_at_point(PixelPoint {
                    x: pet_rect.x + pet_rect.width / 2,
                    y: pet_rect.y + pet_rect.height / 2,
                })
                .map(|m| m.work_area)
                .unwrap_or(PixelRect {
                    x: 0,
                    y: 0,
                    width: 1920,
                    height: 1040,
                });

                // Tier 0: Ambient Pill
                let pulse = ((now_ms % 2000) as f32) / 2000.0;
                if let Some(amb_scene) = controller.state.build_ambient_pill_scene(now_ms, pulse) {
                    let (w_dip, h_dip) = amb_scene.logical_size();
                    let w_px = dip_to_px(w_dip, dpi) as i32;
                    let h_px = dip_to_px(h_dip, dpi) as i32;
                    let pos = clamp_rect_to_work_area(
                        PixelRect {
                            x: pet_rect.x + (pet_rect.width - w_px) / 2,
                            y: pet_rect.y - h_px - 6,
                            width: w_px,
                            height: h_px,
                        },
                        work_area,
                    );
                    if overlays.context().and_then(|ctx| {
                        ambient_win.render_and_show(ctx, &amb_scene, pos, dpi, None)
                    }).is_err() {
                        ambient_win.hide_and_release();
                    }
                } else {
                    ambient_win.hide_and_release();
                }

                // Tier 1: Bubble
                if let Some(mut bub_scene) = controller.state.build_bubble_scene() {
                    let (w_dip, h_dip) = bub_scene.logical_size();
                    let w_px = dip_to_px(w_dip, dpi) as i32;
                    let h_px = dip_to_px(h_dip, dpi) as i32;
                    let pos = clamp_rect_to_work_area(
                        PixelRect {
                            x: pet_rect.x + (pet_rect.width - w_px) / 2,
                            y: pet_rect.y - h_px - 8,
                            width: w_px,
                            height: h_px,
                        },
                        work_area,
                    );
                    // 屏幕两侧夹取后，气泡尖角仍尽量指向桌宠中心。
                    if let maneki_render::widgets::UiView::Bubble(m) = &mut bub_scene.view {
                        let padding = dip_to_px(bub_scene.outer_shadow_padding, dpi) as i32;
                        m.tail_ratio = (pet_rect.x + pet_rect.width / 2 - pos.x - padding) as f32
                            / (w_px - 2 * padding).max(1) as f32;
                    }
                    let shown = overlays.context().and_then(|ctx| {
                        bubble_win.render_and_show(ctx, &bub_scene, pos, dpi, Some(&portraits))
                    }).is_ok();
                    displayed = shown && offered_id.is_some()
                        && offered_id == controller.state.active_bubble.as_ref().map(|b| b.id);
                    if !shown {
                        bubble_win.hide_and_release();
                        controller.state.active_bubble = None;
                    }
                } else {
                    bubble_win.hide_and_release();
                }

                // Tier 2: Arc Dock
                if controller.state.arc_dock_open {
                    let dock_scene = controller.state.build_arc_dock_scene(now_ms);
                    let (w_dip, h_dip) = dock_scene.logical_size();
                    let w_px = dip_to_px(w_dip, dpi) as i32;
                    let h_px = dip_to_px(h_dip, dpi) as i32;
                    let pos = clamp_rect_to_work_area(
                        PixelRect {
                            x: pet_rect.x + (pet_rect.width - w_px) / 2,
                            y: pet_rect.y - h_px - 4,
                            width: w_px,
                            height: h_px,
                        },
                        work_area,
                    );
                    if overlays.context().and_then(|ctx| {
                        dock_win.render_and_show(ctx, &dock_scene, pos, dpi, None)
                    }).is_err() {
                        dock_win.hide_and_release();
                        controller.state.arc_dock_open = false;
                    }
                } else {
                    dock_win.hide_and_release();
                }

                // Tier 3: Flyout Panel（关闭立即释放 D2D HWND 表面！）
                if let Some(fly_scene) = controller.state.build_active_flyout_scene(now_ms) {
                    let (w_dip, h_dip) = fly_scene.logical_size();
                    let w_px = dip_to_px(w_dip, dpi) as i32;
                    let h_px = dip_to_px(h_dip, dpi) as i32;
                    let gap = dip_to_px(10.0, dpi) as i32;
                    let pos = clamp_flyout_quadrant(pet_rect, w_px, h_px, gap, work_area);
                    let edit_binding: Option<(&str, &str, bool)> =
                        if let Some(drawer) = &controller.state.usage_drawer {
                            Some((
                                "usage_api_key_edit",
                                drawer.key_input.as_str(),
                                drawer.show_secret,
                            ))
                        } else if controller.state.active_flyout == Some(ActiveFlyout::Settings)
                            && controller.state.settings_tab
                                == maneki_render::widgets::SettingsTab::Connections
                            && controller.state.open_host_detail_id.is_none()
                        {
                            Some((
                                "settings_bot_name_edit",
                                controller.state.bot_name_input.as_str(),
                                true,
                            ))
                        } else {
                            None
                        };
                    if overlays.context().and_then(|ctx| {
                        flyout_win.render_and_show(ctx, &fly_scene, pos, dpi, Some(&portraits), edit_binding)
                    }).is_err() {
                        flyout_win.close_and_release();
                        pending_effects.extend(controller.close_flyout());
                        controller.show_notice_bubble("面板暂时无法显示，请重新打开", 3_000);
                    }
                } else {
                    flyout_win.close_and_release();
                }
            }

            if let (Some(b), Some(line)) = (&bridge, candidate) {
                b.send(UiCommand::CompanionAck { utterance_id: line.utterance_id, displayed });
                if displayed && !controller.state.reduce_motion && !controller.state.has_busy_or_waiting()
                    && !player.has_action() {
                    if let Some(action @ ("wave" | "stretch")) = line.action_id.as_deref() {
                        player.play_action(action, None);
                    }
                }
            }

            let overlay_visible = ambient_win.is_visible() || bubble_win.is_visible()
                || dock_win.is_visible() || flyout_win.is_visible();
            let playing = player.has_action() || player.is_loading();
            let release = overlay_visible && overlays.can_release(now);
            if release {
                // 只释放绘图资源。保留窗口、命中区、原生按钮、IME 输入与键盘焦点。
                ambient_win.release_surface();
                bubble_win.release_surface();
                dock_win.release_surface();
                flyout_win.release_surface();
            }
            overlays.after_paint(overlay_visible && !release, playing);
            if paths.mode == RunMode::Trial {
                use crate::pet_window::TrialPhase;
                let phase = if !playing && !player.has_clip_ready() {
                    TrialPhase::Fallback
                } else if overlay_visible {
                    TrialPhase::Overlay
                } else if playing || slide.is_some() || inertia.is_some() || drag.is_some() {
                    TrialPhase::Action
                } else if synced && is_idle_state && controller.state.pet_visible
                    && !controller.state.pet_fullscreen_paused && !controller.state.reduce_motion {
                    TrialPhase::Idle
                } else {
                    TrialPhase::Other
                };
                pet_win.mark_trial_scene(
                    controller.state.selected_character(), pet_edge, phase, frame_presented,
                );
            }

            // 按下一源帧的绝对时刻唤醒。渲染、窗口消息或堆回收用掉的时间不重复计入等待。
            if !pending_effects.is_empty() {
                continue;
            }
            let moving = player.active_leg().is_some()
                || slide.is_some()
                || inertia.is_some()
                || (controller.state.arc_dock_open && controller.state.arc_dock_motion.is_active());
            frame_wait.wait(
                player.next_frame_deadline(now),
                player.is_loading(),
                moving,
                controller.state.active_bubble.is_some(),
            );
        }

        // 清理全部浮层与桥线程（绝不停止后台 Runtime，除非用户通过「退出助理」已发关机指令）
        flyout_win.close_and_release();
        dock_win.hide_and_release();
        bubble_win.hide_and_release();
        ambient_win.hide_and_release();
        if let Some(mut b) = bridge.take() {
            b.stop();
        }
        unsafe {
            PostQuitMessage(0);
        }
        let _ = single_guard.release();
        Ok(0)
    }

    enum TrayUiEvent {
        LeftClick,
        Menu(TrayAction),
    }

    fn drain_surface_events(
        win: &LayeredOverlayWindow,
        controller: &mut DesktopController,
        effects: &mut Vec<DesktopEffect>,
        debounce: &mut TrayDismissDebounce,
        is_bubble: bool,
        is_arc_dock: bool,
        now_ms: i64,
    ) {
        while let Some(ev) = win.try_recv() {
            match ev {
                SurfaceEvent::PointerMove(pt) => {
                    if is_bubble {
                        controller.set_bubble_reading_paused(true);
                    }
                    let hit_id = win.last_output().hit_test(pt).map(|h| h.id.clone());
                    if controller.state.interaction.hovered_id != hit_id {
                        controller.state.interaction.on_pointer_move(hit_id);
                        controller.dirty = true;
                    }
                }
                SurfaceEvent::PointerLeave => {
                    if is_bubble {
                        controller.set_bubble_reading_paused(focused_hit(win.last_output(), controller).is_some());
                    }
                    if controller.state.interaction.hovered_id.take().is_some() {
                        controller.dirty = true;
                    }
                }
                SurfaceEvent::Click(pt) => {
                    handle_control(win.last_output().hit_test(pt), true, is_bubble, controller, effects, now_ms);
                }
                SurfaceEvent::NativeControl { hwnd, invoke } => {
                    let hit = win.buttons.resolve(hwnd, win.last_output());
                    handle_control(hit, invoke, is_bubble, controller, effects, now_ms);
                }
                SurfaceEvent::KeyDigit(d) if is_arc_dock => {
                    let act = match d {
                        1 => Some(HitAction::OpenProgress),
                        2 => Some(HitAction::OpenUsage),
                        3 => Some(HitAction::TriggerCompanionSay),
                        4 => Some(HitAction::ToggleDnd),
                        5 => Some(HitAction::OpenSettings),
                        _ => None,
                    };
                    if let Some(act) = act {
                        effects.extend(controller.handle_hit_action(act, now_ms));
                    }
                }
                SurfaceEvent::KeyTab { shift } => {
                    advance_keyboard_focus(win.last_output(), controller, shift);
                }
                SurfaceEvent::KeyArrow { delta } => {
                    advance_keyboard_focus(win.last_output(), controller, delta < 0);
                }
                SurfaceEvent::KeyActivate => {
                    let hit = focused_hit(win.last_output(), controller);
                    handle_control(hit, true, is_bubble, controller, effects, now_ms);
                }
                SurfaceEvent::KeyEscape => {
                    effects.extend(controller.on_escape());
                }
                SurfaceEvent::LightDismiss if is_arc_dock && controller.state.arc_dock_open => {
                    debounce.record_light_dismiss();
                    controller.state.arc_dock_open = false;
                    controller.dirty = true;
                }
                _ => {}
            }
        }
    }

    fn drain_flyout_events(
        win: &FlyoutWindow,
        controller: &mut DesktopController,
        effects: &mut Vec<DesktopEffect>,
        debounce: &mut TrayDismissDebounce,
        now_ms: i64,
    ) {
        while let Some(ev) = win.try_recv() {
            match ev {
                SurfaceEvent::PointerMove(pt) => {
                    let hit_id = win.last_output().hit_test(pt).map(|h| h.id.clone());
                    if controller.state.interaction.hovered_id != hit_id {
                        controller.state.interaction.on_pointer_move(hit_id);
                        controller.dirty = true;
                    }
                }
                SurfaceEvent::PointerLeave => {
                    if controller.state.interaction.hovered_id.take().is_some() {
                        controller.dirty = true;
                    }
                }
                SurfaceEvent::Click(pt) => {
                    handle_control(win.last_output().hit_test(pt), true, false, controller, effects, now_ms);
                }
                SurfaceEvent::NativeControl { hwnd, invoke } => {
                    let hit = win.buttons.resolve(hwnd, win.last_output());
                    handle_control(hit, invoke, false, controller, effects, now_ms);
                }
                SurfaceEvent::Wheel { delta_dip } => {
                    let max_scroll = (win.last_output().scroll_content_height - 260.0).max(0.0);
                    match controller.state.active_flyout {
                        Some(ActiveFlyout::Progress) => {
                            controller.state.progress_scroll =
                                (controller.state.progress_scroll + delta_dip).clamp(0.0, max_scroll);
                            controller.dirty = true;
                        }
                        Some(ActiveFlyout::Usage) => {
                            controller.state.usage_scroll =
                                (controller.state.usage_scroll + delta_dip).clamp(0.0, max_scroll);
                            controller.dirty = true;
                        }
                        Some(ActiveFlyout::Settings) => {
                            controller.state.settings_scroll =
                                (controller.state.settings_scroll + delta_dip).clamp(0.0, max_scroll);
                            controller.dirty = true;
                        }
                        _ => {}
                    }
                }
                SurfaceEvent::KeyTab { shift } => {
                    controller.state.interaction.keyboard_focused_id =
                        win.cycle_focus(controller.state.interaction.keyboard_focused_id.as_deref(), shift);
                    controller.dirty = true;
                }
                SurfaceEvent::KeyArrow { delta } => {
                    controller.state.interaction.keyboard_focused_id =
                        win.cycle_focus(controller.state.interaction.keyboard_focused_id.as_deref(), delta < 0);
                    controller.dirty = true;
                }
                SurfaceEvent::KeyActivate => {
                    let hit = focused_hit(win.last_output(), controller);
                    handle_control(hit, true, false, controller, effects, now_ms);
                }
                SurfaceEvent::KeyEscape => {
                    effects.extend(controller.on_escape());
                }
                SurfaceEvent::EditChanged { edit_id, text } => {
                    controller.on_edit_text_changed(&edit_id, text);
                }
                SurfaceEvent::Repaint if win.is_visible() => controller.dirty = true,
                SurfaceEvent::LightDismiss => {
                    // 已隐藏面板的 WA_INACTIVE 可能在下次打开浮坞时才到达，不能关闭新浮层。
                    if controller.state.active_flyout.is_some_and(|f| f != ActiveFlyout::Welcome) {
                        debounce.record_light_dismiss();
                        effects.extend(controller.handle_hit_action(HitAction::Close, now_ms));
                    }
                }
                SurfaceEvent::KeyDigit(_) | SurfaceEvent::Repaint => {}
            }
        }
    }

    fn advance_keyboard_focus(
        output: &UiRenderOutput,
        controller: &mut DesktopController,
        backwards: bool,
    ) {
        let next = output.cycle_focus(
            controller.state.interaction.keyboard_focused_id.as_deref(),
            backwards,
        );
        controller.state.interaction.keyboard_focused_id = next;
        controller.dirty = true;
    }

    fn focused_hit<'a>(output: &'a UiRenderOutput, controller: &DesktopController) -> Option<&'a HitTarget> {
        let id = controller.state.interaction.keyboard_focused_id.as_deref()?;
        output.hits.iter().find(|h| h.focusable && h.id == id)
    }

    fn handle_control(
        hit: Option<&HitTarget>,
        invoke: bool,
        is_bubble: bool,
        controller: &mut DesktopController,
        effects: &mut Vec<DesktopEffect>,
        now_ms: i64,
    ) {
        let Some(hit) = hit else { return };
        if !invoke {
            if is_bubble {
                controller.set_bubble_reading_paused(true);
            }
            if controller.state.interaction.keyboard_focused_id.as_ref() != Some(&hit.id) {
                controller.state.interaction.keyboard_focused_id = Some(hit.id.clone());
                controller.dirty = true;
            }
        } else if is_bubble && hit.action == HitAction::Close {
            controller.state.active_bubble = None;
            controller.dirty = true;
        } else {
            effects.extend(controller.handle_hit_action(hit.action.clone(), now_ms));
        }
    }

    fn save_companion_setting(
        bridge: &Option<RuntimeBridge>, controller: &mut DesktopController, command: UiCommand,
    ) {
        if let Some(b) = bridge {
            b.send(command);
        } else {
            controller.show_notice_bubble("陪伴服务未连接，设置未保存", 3_000);
        }
    }

    fn fullscreen_or_presenting(center: PixelPoint) -> bool {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Gdi::ClientToScreen;
        use windows::Win32::UI::Shell::{
            SHQueryUserNotificationState, QUNS_BUSY, QUNS_PRESENTATION_MODE, QUNS_RUNNING_D3D_FULL_SCREEN,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            GetClientRect, GetDesktopWindow, GetForegroundWindow, GetShellWindow, IsWindowVisible,
        };
        // SAFETY: 只读取枚举与前台窗口的几何边界，不获取程序名、标题或屏幕内容。
        unsafe {
            match SHQueryUserNotificationState() {
                Ok(QUNS_PRESENTATION_MODE | QUNS_RUNNING_D3D_FULL_SCREEN) => return true,
                // 非活动桌面也可能返回 BUSY。只有前台客户区实际覆盖当前屏幕才暂停。
                Ok(QUNS_BUSY) => {}
                _ => return false,
            }
            let foreground = GetForegroundWindow();
            let mut rect = RECT::default();
            let mut origin = POINT::default();
            if foreground.is_invalid() || foreground == GetDesktopWindow() || foreground == GetShellWindow()
                || !IsWindowVisible(foreground).as_bool() || GetClientRect(foreground, &mut rect).is_err()
                || !ClientToScreen(foreground, &mut origin).as_bool()
            {
                return false;
            }
            monitor_at_point(center).is_ok_and(|m| {
                let screen = m.monitor_rect;
                origin.x <= screen.x && origin.y <= screen.y
                    && origin.x + rect.right >= screen.x + screen.width
                    && origin.y + rect.bottom >= screen.y + screen.height
            })
        }
    }

    fn current_cursor_point() -> Option<PetPoint> {
        let mut pt = POINT::default();
        unsafe {
            GetCursorPos(&mut pt).ok()?;
        }
        Some(PetPoint { x: pt.x, y: pt.y })
    }

    fn current_motion_area(point: PetPoint, edge: i32) -> MotionArea {
        let work = monitor_at_point(PixelPoint {
            x: point.x,
            y: point.y,
        })
        .map(|m| m.work_area)
        .unwrap_or(PixelRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1040,
        });
        MotionArea::new((work.x, work.y, work.right(), work.bottom()), edge)
    }

    fn now_utc_ms() -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }
}
