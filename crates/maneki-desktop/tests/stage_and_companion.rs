use maneki_core::{CompanionCharacter, CompanionMode, CompanionUtterance};
use maneki_desktop::controller::{DesktopController, DesktopEffect};
use maneki_desktop::state::{ActiveFlyout, BubbleContext, DesktopAppState};
use maneki_platform_win::SystemTheme;
use maneki_protocol::{ExpressionSayPayload, TypedWsEvent};
use maneki_render::theme::CharacterThemeId;
use maneki_render::widgets::{HitAction, SettingsTab, StageShow};
use maneki_storage::{NativePreferences, RunMode};

fn desktop(theme: SystemTheme) -> DesktopController {
    let mut ctrl = DesktopController::new(DesktopAppState::new(
        RunMode::Trial,
        18110,
        NativePreferences::default(),
        theme,
        false,
    ));
    ctrl.on_runtime_connection_changed(true, true);
    ctrl.state.sessions_synced = true;
    ctrl
}

fn line(mode: CompanionMode) -> CompanionUtterance {
    CompanionUtterance {
        character: Some(CompanionCharacter::Starlight),
        runtime_epoch: "epoch".into(),
        display_instance_id: "instance".into(),
        lease_id: "lease".into(),
        utterance_id: "line".into(),
        protocol_version: 1,
        mode,
        template_id: "star".into(),
        theme: "night".into(),
        text: "今晚的月光，给你留了一份。".into(),
        action_id: None,
        created_at: 100,
        expires_at: 10100,
        reply_expires_at: 20100,
        display_state_seq: 1,
        policy_revision: 1,
        settings_version: 1,
        history_epoch: 1,
        display_duration_ms: 6000,
    }
}

#[test]
fn user_requested_lines_work_while_snoozed_but_never_displace_a_reminder() {
    let mut ctrl = desktop(SystemTheme::Light);
    let manual = line(CompanionMode::Manual);
    let auto = line(CompanionMode::Automatic);
    let offer = |ctrl: &mut DesktopController, line: &CompanionUtterance, now| {
        ctrl.offer_companion(line, now, &ctrl.state.companion_display(0, false, false))
    };
    assert!(offer(&mut ctrl, &auto, 200).is_some());
    ctrl.state.murmur_snoozed_until_ms = Some(10000);
    ctrl.tick(50, 250);
    assert!(ctrl.state.active_bubble.is_none());
    assert!(offer(&mut ctrl, &auto, 300).is_none());
    ctrl.state.dnd_enabled = true;
    assert!(offer(&mut ctrl, &manual, 300).is_some());
    let bubble = ctrl.state.active_bubble.as_ref().unwrap();
    assert!(bubble.to_widget_model().illustrated);
    ctrl.handle_hit_action(
        HitAction::SettingsSelectCharacter(CharacterThemeId::TaroDragon),
        350,
    );
    assert!(ctrl.state.active_bubble.is_none());
    assert!(offer(&mut ctrl, &manual, 400).is_none());
    ctrl.handle_hit_action(
        HitAction::SettingsSelectCharacter(CharacterThemeId::StarlightNeko),
        450,
    );
    assert!(offer(&mut ctrl, &manual, manual.expires_at).is_none());
    ctrl.on_ws_event(
        TypedWsEvent::Unknown {
            kind: maneki_protocol::WS_EVENT_ASSISTANT_REMINDER.into(),
            payload: serde_json::json!({"body":"站起来活动一下"}),
        },
        500,
    );
    assert!(offer(&mut ctrl, &manual, 600).is_none());
    assert_eq!(
        ctrl.state.active_bubble.unwrap().context,
        BubbleContext::Reminder
    );
}

#[test]
fn expression_text_does_not_become_a_picture_or_disappear_on_character_change() {
    let mut ctrl = desktop(SystemTheme::Light);
    ctrl.on_ws_event(
        TypedWsEvent::ExpressionSay(ExpressionSayPayload {
            client_id: None,
            source_name: None,
            text: "![本机](file:///example.png)".into(),
            ttl_ms: 6000,
            reason: None,
        }),
        100,
    );
    ctrl.handle_hit_action(
        HitAction::SettingsSelectCharacter(CharacterThemeId::MomoMonkey),
        200,
    );
    let bubble = ctrl.state.active_bubble.unwrap();
    assert!(!bubble.to_widget_model().illustrated);
    assert_eq!(bubble.body, "![本机](file:///example.png)");
}

#[cfg(windows)]
#[test]
fn native_settings_hit_targets_start_each_show_and_request_a_line() {
    use maneki_render::atlas::PortraitSet;
    use maneki_render::snapshot::render_scene_to_png_bytes;
    use maneki_render::widgets::PointDip;
    use std::path::Path;

    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let portraits =
        PortraitSet::load_from_variants_dir(&root.join("apps/desktop/public/variants"), 136);
    for (name, theme, tab) in [
        (
            "character-light",
            SystemTheme::Light,
            SettingsTab::Character,
        ),
        ("character-dark", SystemTheme::Dark, SettingsTab::Character),
        (
            "companion-light",
            SystemTheme::Light,
            SettingsTab::Companionship,
        ),
    ] {
        let mut ctrl = desktop(theme);
        ctrl.handle_hit_action(HitAction::OpenSettings, 100);
        ctrl.handle_hit_action(HitAction::SettingsSelectTab(tab), 110);
        let scene = ctrl.state.build_active_flyout_scene(120).unwrap();
        for dpi in [96, 144, 192] {
            let (png, out) =
                render_scene_to_png_bytes(&scene, dpi, Some(&portraits), None).unwrap();
            if dpi == 144 {
                let dir = root.join("target/render-previews");
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join(format!("settings-{name}.png")), png).unwrap();
            }
            let mut shown = Vec::new();
            for hit in &out.hits {
                let r = hit.rect;
                let center = PointDip {
                    x: r.x + r.width / 2.0,
                    y: r.y + r.height / 2.0,
                };
                assert_eq!(out.hit_test(center).unwrap().id, hit.id);
                assert!(r.bottom() <= out.size_dip.1 && r.right() <= out.size_dip.0);
                if let HitAction::SettingsPlayShow(show) = hit.action {
                    let mut copy = ctrl.clone();
                    let effects = copy.handle_hit_action(hit.action.clone(), 130);
                    assert_eq!(effects, vec![DesktopEffect::PlayShow(show)]);
                    assert_eq!(copy.state.active_flyout, None);
                    shown.push(show);
                }
            }
            if tab == SettingsTab::Character {
                assert_eq!(shown, StageShow::ALL);
            } else {
                let say = out
                    .hits
                    .iter()
                    .find(|h| h.action == HitAction::TriggerCompanionSay)
                    .unwrap();
                let mut copy = ctrl.clone();
                assert_eq!(copy.state.active_flyout, Some(ActiveFlyout::Settings));
                assert_eq!(
                    copy.handle_hit_action(say.action.clone(), 140),
                    vec![DesktopEffect::RequestCompanionSay]
                );
                assert!(copy.state.active_flyout.is_none());
            }
        }
    }
}
