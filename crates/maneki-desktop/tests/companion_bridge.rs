//! 以真实 WS、桌面配对身份和回环 HTTP 验证轻陪伴。仅为独立临时 Runtime 注入时钟。

use std::{sync::Arc, time::Duration};

use maneki_core::{
    Clock, CompanionAckRequest, CompanionAckResult, CompanionAutomaticBlock, CompanionBusyReason,
    CompanionCharacter, CompanionDisplayState, CompanionMode, CompanionPreferences,
    CompanionStatus, CompanionUtterance, FakeClock, RoutineFrequency,
};
use maneki_desktop::{
    bridge::{BackendEvent, RuntimeBridge, UiCommand},
    cli::{DesktopCliArgs, DesktopPaths},
    runtime_launcher::ensure_desktop_credential,
};
use maneki_protocol::{
    AsyncLoopbackTransport, AsyncManekiClient, LoopbackTransportConfig, TypedWsEvent,
};
use maneki_runtime::{start_runtime, RuntimeOptions};
use tokio::time::{sleep, timeout};
use uuid::Uuid;

async fn wait_for<T>(
    bridge: &RuntimeBridge,
    mut select: impl FnMut(BackendEvent) -> Option<T>,
) -> T {
    timeout(Duration::from_secs(7), async {
        loop {
            while let Some(event) = bridge.try_recv() {
                let notice = match event {
                    BackendEvent::CompanionNotice(text) => Some(text),
                    _ => None,
                };
                if let Some(item) = select(event) {
                    return item;
                }
                assert!(notice.is_none(), "意外的轻陪伴错误 {notice:?}");
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("等待轻陪伴桥接事件超时")
}

async fn preferences(bridge: &RuntimeBridge) -> CompanionPreferences {
    wait_for(bridge, |ev| match ev {
        BackendEvent::CompanionPreferences(p) => Some(p),
        _ => None,
    })
    .await
}

async fn utterance(bridge: &RuntimeBridge) -> CompanionUtterance {
    wait_for(bridge, |ev| match ev {
        BackendEvent::CompanionUtterance(u) => Some(u),
        _ => None,
    })
    .await
}

async fn status(client: &AsyncManekiClient) -> CompanionStatus {
    client
        .get_json("/v1/assistant/companion/status", 0)
        .await
        .unwrap()
}

async fn dnd(bridge: &RuntimeBridge) -> bool {
    wait_for(bridge, |event| match event {
        BackendEvent::WsEvent(TypedWsEvent::DndChanged(value)) => Some(value.enabled),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn dnd_write_rejected_by_runtime_restores_the_actual_value() {
    let root = std::env::temp_dir().join(format!("maneki-bridge-{}", Uuid::new_v4()));
    let mut options = RuntimeOptions::new(root.join("runtime"));
    options.port = 0;
    let runtime = start_runtime(options).await.unwrap();
    let port = runtime.port;
    let paths = DesktopPaths::resolve(
        &DesktopCliArgs {
            config_dir: Some(root.join("runtime")),
            port: Some(port),
            ..Default::default()
        },
        None,
    )
    .unwrap();
    let dir = paths.runtime_dir.clone();
    // 只有 assistant 身份，GET /v1/dnd 合法，但 POST 未授权。
    let (cred, _) = tokio::task::spawn_blocking(move || {
        maneki_cli::admin::ensure_client_credential(
            &dir,
            port,
            "clients/test-assistant",
            "test-assistant",
            "assistant",
            true,
            false,
        )
    })
    .await
    .unwrap()
    .unwrap();
    let bridge = RuntimeBridge::start(
        paths,
        cred,
        env!("CARGO_BIN_EXE_maneki-desktop").into(),
        None,
        0,
    );
    assert!(!dnd(&bridge).await);
    bridge.send(UiCommand::SetDnd(true));
    assert!(!dnd(&bridge).await);
    wait_for(&bridge, |event| match event {
        BackendEvent::CompanionNotice(text) if text.contains("勿扰") => Some(()),
        _ => None,
    })
    .await;
    tokio::task::spawn_blocking(move || drop(bridge))
        .await
        .unwrap();
    runtime.stop().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

async fn connect_desktop(
    root: &std::path::Path,
    runtime: &maneki_runtime::StartedRuntime,
) -> (
    DesktopPaths,
    maneki_protocol::PairedClientCredential,
    AsyncManekiClient,
) {
    let paths = DesktopPaths::resolve(
        &DesktopCliArgs {
            config_dir: Some(root.join("runtime")),
            port: Some(runtime.port),
            ..Default::default()
        },
        None,
    )
    .unwrap();
    let pairing = paths.clone();
    let (cred, _) = tokio::task::spawn_blocking(move || ensure_desktop_credential(&pairing))
        .await
        .unwrap()
        .unwrap();
    let client = AsyncManekiClient::new(
        AsyncLoopbackTransport::new(
            cred.clone(),
            Some(&runtime.base_url()),
            LoopbackTransportConfig::default(),
        )
        .unwrap(),
    );
    (paths, cred, client)
}

#[tokio::test]
async fn an_existing_expression_lease_is_read_before_the_first_live_snapshot() {
    let root = std::env::temp_dir().join(format!("maneki-bridge-{}", Uuid::new_v4()));
    let mut options = RuntimeOptions::new(root.join("runtime"));
    options.port = 0;
    let runtime = start_runtime(options).await.unwrap();
    let (paths, cred, client) = connect_desktop(&root, &runtime).await;
    let state = maneki_core::PetState::Working;
    client
        .set_state(&maneki_protocol::ExpressionStateRequest {
            source_id: Uuid::new_v4().to_string(),
            state,
        })
        .await
        .unwrap();
    let bridge = RuntimeBridge::start(
        paths,
        cred,
        env!("CARGO_BIN_EXE_maneki-desktop").into(),
        None,
        0,
    );
    let mut observed = None;
    wait_for(&bridge, |event| match event {
        BackendEvent::WsEvent(TypedWsEvent::ExpressionState(st)) => {
            observed = Some(st.state);
            None
        }
        BackendEvent::FullSnapshot(snap) => {
            assert!(snap.observations.is_some());
            Some(())
        }
        _ => None,
    })
    .await;
    assert_eq!(observed, Some(state));
    tokio::task::spawn_blocking(move || drop(bridge))
        .await
        .unwrap();
    runtime.stop().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn live_companion_lease_renewal_ack_settings_and_expiry_recovery() {
    let root = std::env::temp_dir().join(format!("maneki-bridge-{}", Uuid::new_v4()));
    let mut options = RuntimeOptions::new(root.join("runtime"));
    let clock = Arc::new(FakeClock::new(1_798_617_600_000, 1_000));
    options.clock = Some(clock.clone());
    options.default_time_zone = Some("Asia/Shanghai".into());
    options.port = 0;
    let runtime = start_runtime(options).await.unwrap();
    let (paths, cred, client) = connect_desktop(&root, &runtime).await;
    client.set_dnd(true).await.unwrap();
    let bridge = RuntimeBridge::start(
        paths,
        cred,
        env!("CARGO_BIN_EXE_maneki-desktop").into(),
        None,
        0,
    );
    let mut display = CompanionDisplayState {
        visible: true,
        busy_reasons: Vec::new(),
        activity_seq: 1,
        character: Some(CompanionCharacter::Starlight),
    };
    bridge.send(UiCommand::CompanionDisplay(display.clone()));
    assert!(dnd(&bridge).await, "连接时应读取已开启的勿扰");
    assert_eq!(preferences(&bridge).await, CompanionPreferences::default());

    let say = |character| bridge.send(UiCommand::RequestCompanionSay { character });
    say(CompanionCharacter::Starlight);
    let first = utterance(&bridge).await;
    assert_eq!(first.mode, CompanionMode::Manual);
    assert_eq!(first.character, display.character);
    assert!(!first.text.is_empty());
    bridge.send(UiCommand::CompanionAck {
        utterance_id: first.utterance_id.clone(),
        displayed: true,
    });
    say(CompanionCharacter::Starlight);
    wait_for(&bridge, |event| match event {
        BackendEvent::CompanionNotice(s) if s.contains("三秒") => Some(()),
        _ => None,
    })
    .await;
    // 反向回执必须冲突，证明前一条回执确实已由 Runtime 记账。
    let conflict = client
        .post_json::<_, serde_json::Value>(
            "/v1/assistant/companion/ack",
            &CompanionAckRequest {
                protocol_version: 1,
                runtime_epoch: first.runtime_epoch,
                lease_id: first.lease_id.clone(),
                utterance_id: first.utterance_id,
                result: CompanionAckResult::Discarded,
            },
            &[200],
        )
        .await
        .unwrap_err();
    assert_eq!(conflict.http_status(), Some(409));
    bridge.send(UiCommand::SetDnd(false));
    assert!(!dnd(&bridge).await);
    assert!(!client.get_dnd().await.unwrap().enabled);

    bridge.send(UiCommand::SetMurmurEnabled(false));
    assert!(!preferences(&bridge).await.murmur_enabled);
    assert_eq!(
        status(&client).await.automatic_block,
        Some(CompanionAutomaticBlock::Disabled)
    );
    bridge.send(UiCommand::SnoozeCompanion2h);
    let until = Some(clock.wall_utc_ms() + 7_200_000);
    assert_eq!(preferences(&bridge).await.murmur_snoozed_until, until);
    bridge.send(UiCommand::SetMurmurEnabled(true));
    let restored = preferences(&bridge).await;
    assert!(restored.murmur_enabled);
    assert_eq!(restored.murmur_snoozed_until, until);
    assert_eq!(
        status(&client).await.automatic_block,
        Some(CompanionAutomaticBlock::Snoozed)
    );
    bridge.send(UiCommand::UpdateRoutine {
        version: 0,
        frequency: Some(RoutineFrequency::Quiet),
        hourly: None,
        break_minutes: None,
    });
    wait_for(&bridge, |e| match e {
        BackendEvent::RoutineLoaded(r) if r.frequency == RoutineFrequency::Quiet => Some(()),
        _ => None,
    })
    .await;

    // 切换角色触发续租。手动请求不受静默阻止，限频失败也不能消耗 requestSeq。
    clock.advance_ms(13_000);
    display.character = Some(CompanionCharacter::Dragon);
    display.activity_seq += 1;
    bridge.send(UiCommand::CompanionDisplay(display.clone()));
    say(CompanionCharacter::Dragon);
    let next = utterance(&bridge).await;
    assert_eq!(next.character, display.character);
    assert_eq!(next.lease_id, first.lease_id);
    assert!(next.display_state_seq > first.display_state_seq);
    clock.advance_ms(4_000);
    say(CompanionCharacter::Dragon);
    assert_eq!(utterance(&bridge).await.lease_id, first.lease_id);

    // 模拟休眠跨过预热与静默边界。原租约已终止，重连后仍保留忙碌状态。
    clock.advance_ms(7_200_000);
    display.busy_reasons = vec![CompanionBusyReason::Panel];
    bridge.send(UiCommand::CompanionDisplay(display.clone()));
    wait_for(&bridge, |e| match e {
        BackendEvent::ConnectionState {
            ws_connected: false,
            ..
        } => Some(()),
        _ => None,
    })
    .await;
    assert!(!dnd(&bridge).await, "重连后须再次读取勿扰设置");
    assert_eq!(preferences(&bridge).await, restored);
    assert_eq!(
        status(&client).await.automatic_block,
        Some(CompanionAutomaticBlock::NoDisplay)
    );
    display.busy_reasons.clear();
    bridge.send(UiCommand::CompanionDisplay(display.clone()));
    let automatic = utterance(&bridge).await;
    assert_eq!(automatic.character, display.character);
    assert_eq!(automatic.mode, CompanionMode::Automatic);
    assert_ne!(automatic.lease_id, first.lease_id);
    say(CompanionCharacter::Dragon);
    assert_eq!(utterance(&bridge).await.lease_id, automatic.lease_id);

    drop(client);
    tokio::task::spawn_blocking(move || drop(bridge))
        .await
        .unwrap();
    runtime.stop().await.unwrap();
    std::fs::remove_dir_all(root).unwrap();
}
