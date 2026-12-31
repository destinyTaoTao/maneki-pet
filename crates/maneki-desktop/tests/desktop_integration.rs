//! `maneki-desktop` 端到端实机二进制、实时 Runtime 与全闭环集成测试。

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use maneki_core::routine::{AppearanceMode, DesktopMotionMode};
use maneki_core::{ObservationHost, ObservationPhase, SessionObservationEventInput};
use maneki_desktop::bridge::{BackendEvent, RuntimeBridge, UiCommand};
use maneki_desktop::capture::{LiveCaptureReport, SmokeTestReport};
use maneki_desktop::cli::{DesktopCliArgs, DesktopPaths};
use maneki_desktop::controller::{DesktopController, DesktopEffect};
use maneki_desktop::runtime_launcher::ensure_desktop_credential;
use maneki_desktop::state::{ActiveFlyout, DesktopAppState};
use maneki_platform_win::SystemTheme;
use maneki_protocol::{
    format_loopback_base_url, AssistantControlResponse, AssistantRuntimeState,
    LoopbackTransportConfig, SyncLoopbackTransport, SyncManekiClient, TypedWsEvent,
};
use maneki_render::widgets::HitAction;
use maneki_runtime::{start_runtime, RuntimeOptions};
use maneki_storage::{pref_keys, NativePreferences, RunMode};
use uuid::Uuid;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("maneki-desk-it-{tag}-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn desktop_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_maneki-desktop"))
}

/// 测试 1：拉起真实 `maneki-desktop.exe --assistant status`（重定向 stdout 管道），
/// 验证在离线和在线实时 Runtime 两种情况下均输出严格单行 JSON 且退出码准确。
#[tokio::test]
async fn live_binary_assistant_status_piped_stdout_offline_and_online() {
    let dir = temp_dir("assistant-status");
    let runtime_dir = dir.join("runtime");
    std::fs::create_dir_all(&runtime_dir).unwrap();

    // 1. 离线状态：指定未监听的临时端口，验证精确输出 {"state":"stopped"}
    let offline_out = Command::new(desktop_bin())
        .args([
            "--config-dir",
            runtime_dir.to_str().unwrap(),
            "--port",
            "19411",
            "--assistant",
            "status",
            "--client",
            "work_profile",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("spawn maneki-desktop --assistant status");
    assert!(
        offline_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&offline_out.stderr)
    );
    let offline_stdout = String::from_utf8(offline_out.stdout).unwrap();
    assert_eq!(offline_stdout.lines().count(), 1, "must be single-line JSON: {offline_stdout:?}");
    let parsed = AssistantControlResponse::from_single_line_json(&offline_stdout).unwrap();
    assert_eq!(
        parsed,
        AssistantControlResponse::State {
            state: AssistantRuntimeState::Stopped,
            token: None,
            client_id: None,
        }
    );

    // 2. 启动真实临时 maneki-runtime（port=0 零冲突）
    let mut opts = RuntimeOptions::new(&runtime_dir);
    opts.port = 0;
    let runtime = start_runtime(opts).await.expect("start ephemeral runtime");
    let port = runtime.port;

    // 3. 在线状态：验证通过同连接 HMAC 证明并返回 {"state":"ready"}
    let rt_dir_str = runtime_dir.to_str().unwrap().to_string();
    let port_str = port.to_string();
    let online_out = tokio::task::spawn_blocking(move || {
        Command::new(desktop_bin())
            .args([
                "--config-dir",
                &rt_dir_str,
                "--port",
                &port_str,
                "--assistant",
                "status",
                "--client",
                "work_profile",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("spawn maneki-desktop --assistant status (online)")
    })
    .await
    .unwrap();
    assert!(
        online_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&online_out.stderr)
    );
    let online_stdout = String::from_utf8(online_out.stdout).unwrap();
    assert_eq!(online_stdout.lines().count(), 1);
    let parsed_on = AssistantControlResponse::from_single_line_json(&online_stdout).unwrap();
    assert_eq!(
        parsed_on,
        AssistantControlResponse::State {
            state: AssistantRuntimeState::Ready,
            token: None,
            client_id: None,
        }
    );

    // 4. 非法 --assistant 参数在管道 stdout 上返回单行 {"error":"invalid_config"} 且退出码 1
    let bad_out = Command::new(desktop_bin())
        .args(["--assistant", "bad_action"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("spawn bad --assistant");
    assert!(!bad_out.status.success());
    let bad_stdout = String::from_utf8(bad_out.stdout).unwrap();
    assert_eq!(bad_stdout.lines().count(), 1);
    assert_eq!(
        AssistantControlResponse::from_single_line_json(&bad_stdout).unwrap(),
        AssistantControlResponse::Error {
            error: "invalid_config".to_string()
        }
    );

    runtime.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 测试 2：拉起真实 `maneki-desktop.exe --smoke-test` 与 `--capture-live <dir>`，
/// 对接实时临时 `maneki-runtime`，核验单行 JSON、实测私有内存及 4 张真实 D2D PNG 截图。
#[tokio::test]
async fn live_binary_smoke_test_and_capture_live_against_ephemeral_runtime() {
    let dir = temp_dir("capture-live");
    let runtime_dir = dir.join("runtime");
    let capture_dir = dir.join("shots");
    std::fs::create_dir_all(&runtime_dir).unwrap();

    let mut opts = RuntimeOptions::new(&runtime_dir);
    opts.port = 0;
    let runtime = start_runtime(opts).await.expect("start ephemeral runtime");
    let port = runtime.port;

    // A. `--smoke-test`
    let rt_dir_s1 = runtime_dir.to_str().unwrap().to_string();
    let port_s1 = port.to_string();
    let smoke_out = tokio::task::spawn_blocking(move || {
        Command::new(desktop_bin())
            .args([
                "--config-dir",
                &rt_dir_s1,
                "--port",
                &port_s1,
                "--smoke-test",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("spawn maneki-desktop --smoke-test")
    })
    .await
    .unwrap();
    assert!(
        smoke_out.status.success(),
        "smoke-test failed: {}",
        String::from_utf8_lossy(&smoke_out.stderr)
    );
    let smoke_json = String::from_utf8(smoke_out.stdout).unwrap();
    let smoke: SmokeTestReport = serde_json::from_str(smoke_json.trim()).unwrap();
    assert!(smoke.ok);
    assert!(smoke.sqlite_healthy);
    assert_eq!(smoke.port, port);
    assert!(
        smoke.total_private_mib < 300.0,
        "exceeded 300 MiB hard ceiling: {} MiB",
        smoke.total_private_mib
    );

    // B. `--capture-live <dir>`
    let rt_dir_s2 = runtime_dir.to_str().unwrap().to_string();
    let port_s2 = port.to_string();
    let cap_dir_s2 = capture_dir.to_str().unwrap().to_string();
    let cap_out = tokio::task::spawn_blocking(move || {
        Command::new(desktop_bin())
            .args([
                "--config-dir",
                &rt_dir_s2,
                "--port",
                &port_s2,
                "--capture-live",
                &cap_dir_s2,
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("spawn maneki-desktop --capture-live")
    })
    .await
    .unwrap();
    assert!(
        cap_out.status.success(),
        "capture-live failed: {}",
        String::from_utf8_lossy(&cap_out.stderr)
    );
    let cap_json = String::from_utf8(cap_out.stdout).unwrap();
    let report: LiveCaptureReport = serde_json::from_str(cap_json.trim()).unwrap();
    assert!(report.ok);
    assert_eq!(report.screenshots.len(), 4);
    assert!(capture_dir.join("capture-report.json").is_file());

    for shot in &report.screenshots {
        let png = std::fs::read(&shot.path).expect("read captured png");
        assert!(png.len() > 2_000, "png too small: {} ({} bytes)", shot.name, png.len());
        assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "invalid PNG signature for {}", shot.name);
    }

    runtime.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 测试 3：真实 `RuntimeBridge`（单线程 Tokio + 重连 WS 客户端）连接实时 `maneki-runtime`，
/// 核验端到端 `observations.test_ping` 实时 WS 事件到达、快照读取与诊断加载。
#[tokio::test]
async fn live_runtime_bridge_receives_ws_test_ping_and_diagnostics() {
    let dir = temp_dir("bridge-ws");
    let runtime_dir = dir.join("runtime");
    std::fs::create_dir_all(&runtime_dir).unwrap();

    let mut opts = RuntimeOptions::new(&runtime_dir);
    opts.port = 0;
    let runtime = start_runtime(opts).await.expect("start ephemeral runtime");
    let port = runtime.port;

    let args = DesktopCliArgs {
        config_dir: Some(runtime_dir.clone()),
        port: Some(port),
        ..Default::default()
    };
    let paths = DesktopPaths::resolve(&args, None).unwrap();
    let paths_for_pair = paths.clone();
    let (desktop_cred, _) = tokio::task::spawn_blocking(move || {
        ensure_desktop_credential(&paths_for_pair).expect("pair desktop")
    })
    .await
    .unwrap();

    // 启动真实异步回环桥
    let mut bridge = RuntimeBridge::start(paths.clone(), desktop_cred, desktop_bin(), None, 0);

    // 等待 WS 就绪连接事件
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut ws_ready = false;
    while Instant::now() < deadline {
        if let Some(BackendEvent::ConnectionState { ws_connected: true, .. }) = bridge.try_recv() {
            ws_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(ws_ready, "RuntimeBridge WS failed to connect in 5s");

    // 配对观察客户端并发送真实 testPing: true
    let rt_dir_obs = runtime_dir.clone();
    let receipt = tokio::task::spawn_blocking(move || {
        let (obs_cred, _) = maneki_cli::admin::ensure_client_credential(
            &rt_dir_obs,
            port,
            "clients/codex-watchdog",
            "codex-watchdog",
            "observe",
            true,
            false,
        )
        .expect("pair codex-watchdog");
        let base_url = format_loopback_base_url(port).unwrap();
        let obs_client = SyncManekiClient::new(
            SyncLoopbackTransport::new(obs_cred, Some(&base_url), LoopbackTransportConfig::default())
                .unwrap(),
        );
        obs_client
            .report_observation_event(&SessionObservationEventInput {
                event_kind: None,
                host: ObservationHost::Codex,
                source_id: None,
                profile_id: None,
                session_id: format!(
                    "{}{}",
                    maneki_core::TEST_PING_PREFIX,
                    Uuid::new_v4().hyphenated()
                ),
                project_name: "Maneki".to_string(),
                project_parent: None,
                phase: ObservationPhase::Working,
                summary: None,
                observed_at: None,
                focus_hint: None,
                test_ping: Some(true),
            })
            .unwrap()
    })
    .await
    .unwrap();
    assert!(receipt.accepted);
    assert_eq!(receipt.test_ping, Some(true));

    // 同时请求诊断
    bridge.send(UiCommand::RefreshDiagnostics {
        filter: maneki_render::widgets::AuditFilterKind::All,
    });

    let mut saw_ping = false;
    let mut saw_diag = false;
    let deadline2 = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline2 && !(saw_ping && saw_diag) {
        if let Some(ev) = bridge.try_recv() {
            match ev {
                BackendEvent::WsEvent(TypedWsEvent::ObservationsTestPing(p))
                    if p.host == ObservationHost::Codex =>
                {
                    saw_ping = true;
                }
                BackendEvent::DiagnosticsLoaded { diagnostics, .. } => {
                    assert_eq!(diagnostics.bound_port, port);
                    assert!(diagnostics.sqlite.healthy);
                    saw_diag = true;
                }
                _ => {}
            }
        } else {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert!(saw_ping, "did not receive live WS observations.test_ping");
    assert!(saw_diag, "did not receive live diagnostics from bridge");

    bridge.stop();
    runtime.stop().await.unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// 测试 4：DND / Reduce-Motion / Companion / Roam / 外观与尺寸切换状态机覆盖。
#[test]
fn dnd_reduce_motion_companion_and_roam_transitions() {
    let now = 1_767_088_800_000_i64;
    let mut prefs = NativePreferences::default();
    prefs.set(pref_keys::ONBOARDING_COMPLETED, "true");
    let state = DesktopAppState::new(
        RunMode::Standard,
        18100,
        prefs,
        SystemTheme::Light,
        false,
    );
    let mut ctrl = DesktopController::new(state);
    ctrl.on_runtime_connection_changed(true, true);

    // 开启自由漫游并保存偏好
    let eff = ctrl.handle_hit_action(HitAction::SettingsSelectMotionMode("roam".into()), now);
    assert_eq!(ctrl.state.motion_mode(), DesktopMotionMode::Roam);
    assert!(eff.iter().any(|e| matches!(e, DesktopEffect::SavePreferences(_))));

    // 开启减少动态后星弧浮坞立即收敛不激活动画
    ctrl.on_reduce_motion_changed(true);
    ctrl.on_pet_context_menu();
    assert!(ctrl.state.arc_dock_open);
    assert!(!ctrl.state.arc_dock_motion.is_active());

    // 切换深色外观、3 秒状态预览并在 3 秒后自动还原
    ctrl.handle_hit_action(HitAction::SettingsSelectAppearance(AppearanceMode::Dark), now);
    assert!(ctrl.state.effective_theme().is_dark());
    ctrl.handle_hit_action(HitAction::SettingsPlayAction("preview:working".into()), now);
    assert_eq!(ctrl.state.active_pet_clip_name(), "working");
    ctrl.tick(3_000, now + 3_000);
    assert_eq!(ctrl.state.active_pet_clip_name(), "idle");

    // 勿扰切换：开启后清空排队待答并进入 sleeping 状态；「来一句」主动交互不受勿扰阻断
    ctrl.handle_hit_action(HitAction::ToggleDnd, now + 3_100);
    assert!(ctrl.state.dnd_enabled);
    assert_eq!(ctrl.state.active_pet_clip_name(), "sleeping");
    let say_eff = ctrl.handle_hit_action(HitAction::TriggerCompanionSay, now + 3_200);
    assert!(say_eff.iter().any(|e| matches!(e, DesktopEffect::RequestCompanionSay)));
    assert_eq!(ctrl.state.active_flyout, None);

    // 打开进度后再按 Esc 干净收起
    ctrl.handle_hit_action(HitAction::OpenProgress, now + 3_300);
    assert_eq!(ctrl.state.active_flyout, Some(ActiveFlyout::Progress));
    ctrl.on_escape();
    assert_eq!(ctrl.state.active_flyout, None);
}
