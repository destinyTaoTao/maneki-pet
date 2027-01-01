//! 导出 150% DPI 「笺纸星阁 · Atelier Folio」代表性视觉审阅 PNG 快照。
//!
//! 用法：`cargo run -p maneki-render --example export_previews -- <output_dir>`

use std::path::PathBuf;

use maneki_core::routine::PetSize;
use maneki_render::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("target/render-previews"));

    let variants_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("apps")
        .join("desktop")
        .join("public")
        .join("variants");
    let portraits = PortraitSet::load_from_variants_dir(&variants_dir, 102);

    // 1. 星夜小招 · 浅色 150% DPI — 星弧浮坞（Arc Dock）+ 悬停焦态
    let starlight_light = ThemeTokens::new(CharacterThemeId::StarlightNeko, SystemTheme::Light);
    let dock_inter = InteractionState {
        hovered_id: Some("dock_progress".into()),
        ..Default::default()
    };
    let dock_scene = UiScene::new(
        starlight_light,
        UiView::ArcDock(ArcDockModel {
            waiting_count: 3,
            has_working: true,
            quota_critical: true,
            quota_warning: false,
            dnd_active: true,
            settings_attention: true,
            motion: ArcDockMotion::settled_open(),
        }),
    )
    .with_shadow_padding(16.0)
    .with_interaction(dock_inter);
    let dock_path = out_dir.join("01-arc-dock-starlight-light-150dpi.png");
    render_scene_to_png(
        &dock_scene,
        144,
        None,
        Some(Color::hex(0xE8EDF8)),
        &dock_path,
    )?;
    println!("Exported {}", dock_path.display());

    // 2. 桃桃猴 · 浅色 150% DPI — 待答气泡（含三联底栏、倒计时细线与圆润指针尖角）
    let momo_light = ThemeTokens::new(CharacterThemeId::MomoMonkey, SystemTheme::Light);
    let bubble_scene = UiScene::new(
        momo_light,
        UiView::Bubble(BubbleModel {
            tone: BubbleTone::Waiting,
            illustrated: false,
            source_tag: "Codex · maneki-pet".into(),
            body: "已完成 Direct2D 燃料条与时间标尺绘制，等待你确认是否合并到主分支。".into(),
            primary_action_label: Some("切回宿主".into()),
            secondary_action_label: Some("已看".into()),
            overflow_link_label: Some("另有 2 项".into()),
            countdown_progress: Some(0.72),
            reading_paused: true,
            tail_ratio: 0.5,
        }),
    )
    .with_shadow_padding(16.0);
    let bubble_path = out_dir.join("02-waiting-bubble-momo-light-150dpi.png");
    render_scene_to_png(
        &bubble_scene,
        144,
        None,
        Some(Color::hex(0xF5EBE8)),
        &bubble_path,
    )?;
    println!("Exported {}", bubble_path.display());

    // 3. 星夜小招 · 深色 150% DPI — 订阅额度浮窗（含燃料条、2px 垂直时间标尺、消耗偏快、上次过期斜纹）
    let starlight_dark = ThemeTokens::new(CharacterThemeId::StarlightNeko, SystemTheme::Dark);
    let usage_scene = UiScene::new(
        starlight_dark,
        UiView::Usage(UsageFlyoutModel {
            mode: UsageViewMode::Overview,
            providers: vec![
                UsageProviderCard {
                    provider_id: "codex".into(),
                    display_name: "Codex".into(),
                    plan_chip: Some("Pro".into()),
                    primary_readout: "68%".into(),
                    remaining_percent: Some(68.0),
                    elapsed_ratio: Some(0.42),
                    pace_fast: false,
                    cycle_pill: Some("5h 1/2 ⇄".into()),
                    subtitle: "2h 54m 后重置 · 16:30".into(),
                    freshness: UsageFreshness::Fresh,
                    stale_badge: None,
                    cta_label: None,
                    alert_enabled: true,
                    kind_subtitle: "本机 CLI".into(),
                },
                UsageProviderCard {
                    provider_id: "claude-code".into(),
                    display_name: "Claude Code".into(),
                    plan_chip: Some("Max".into()),
                    primary_readout: "18%".into(),
                    remaining_percent: Some(18.0),
                    elapsed_ratio: Some(0.35),
                    pace_fast: true,
                    cycle_pill: Some("5h 1/2 ⇄".into()),
                    subtitle: "3h 15m 后重置 · 17:15".into(),
                    freshness: UsageFreshness::Fresh,
                    stale_badge: None,
                    cta_label: None,
                    alert_enabled: true,
                    kind_subtitle: "终端推送缓存".into(),
                },
                UsageProviderCard {
                    provider_id: "kimi-code".into(),
                    display_name: "Kimi Code".into(),
                    plan_chip: None,
                    primary_readout: "7%".into(),
                    remaining_percent: Some(7.0),
                    elapsed_ratio: Some(0.62),
                    pace_fast: true,
                    cycle_pill: None,
                    subtitle: "1h 52m 后重置 · 15:40".into(),
                    freshness: UsageFreshness::Fresh,
                    stale_badge: None,
                    cta_label: None,
                    alert_enabled: true,
                    kind_subtitle: "官方 API 密钥".into(),
                },
                UsageProviderCard {
                    provider_id: "glm".into(),
                    display_name: "智谱 GLM".into(),
                    plan_chip: None,
                    primary_readout: "54%".into(),
                    remaining_percent: Some(54.0),
                    elapsed_ratio: Some(0.50),
                    pace_fast: false,
                    cycle_pill: None,
                    subtitle: "网络暂不可用，保留上次读数".into(),
                    freshness: UsageFreshness::Stale,
                    stale_badge: Some("上次 · 14m 前".into()),
                    cta_label: None,
                    alert_enabled: false,
                    kind_subtitle: "官方 API 密钥".into(),
                },
            ],
            active_drawer: None,
            scroll_offset: 0.0,
            height_dip: 446.0,
        }),
    )
    .with_shadow_padding(16.0);
    let usage_path = out_dir.join("03-usage-flyout-starlight-dark-150dpi.png");
    render_scene_to_png(
        &usage_scene,
        144,
        None,
        Some(Color::hex(0x0D101A)),
        &usage_path,
    )?;
    println!("Exported {}", usage_path.display());

    // 4. 青团龙 · 浅色 150% DPI — 初次引导卡 Step 1（3 位角色高清 WIC 头像 + 外观 + 自启）
    let dragon_light = ThemeTokens::new(CharacterThemeId::TaroDragon, SystemTheme::Light);
    let welcome_scene = UiScene::new(
        dragon_light,
        UiView::Welcome(WelcomeCardModel {
            step: WelcomeStep::ChooseCharacter,
            selected_character: CharacterThemeId::TaroDragon,
            appearance_mode: AppearanceMode::Auto,
            autostart_enabled: false,
            hosts: vec![],
            next_step_note: None,
            test_ping_verified: false,
            test_ping_message: None,
        }),
    )
    .with_shadow_padding(16.0);
    let welcome_path = out_dir.join("04-welcome-card-dragon-light-150dpi.png");
    render_scene_to_png(
        &welcome_scene,
        144,
        Some(&portraits),
        Some(Color::hex(0xE2F0EC)),
        &welcome_path,
    )?;
    println!("Exported {}", welcome_path.display());

    // 5. 星夜小招 · 浅色 150% DPI — 设置「诊断」标签（2×2 健康条 + 内存预算 + 内联撤销 + 脱敏审计时间线 + 导出条）
    let diag_scene = UiScene::new(
        starlight_light,
        UiView::Settings(Box::new(SettingsFlyoutModel {
            active_tab: SettingsTab::Diagnostics,
            selected_character: CharacterThemeId::StarlightNeko,
            action_category: ActionCategory::Interact,
            actions: vec![],
            companionship: CompanionshipSettingsModel {
                dance_with_music: true,
                auto_murmur: true,
                murmur_interval_hours: 4,
                murmur_snoozed: false,
                hourly_chime: false,
                break_minutes: 45,
                motion_mode: "roam".into(),
                weather_summary: "未启用".into(),
                weather_expanded: false,
            },
            connection_hosts: vec![],
            host_detail: None,
            bot_name_preview: String::new(),
            bot_preset_index: 0,
            preferences: PreferenceSettingsModel {
                appearance_mode: AppearanceMode::Auto,
                pet_size: PetSize::Standard,
                autostart_enabled: false,
                always_on_top: true,
                hotkey_display: "Ctrl+Alt+M".into(),
                hotkey_registered: true,
            },
            diagnostics: DiagnosticsSettingsModel {
                health: DiagnosticsHealthStrip {
                    runtime_online: true,
                    mode_label: "标准模式".into(),
                    port: 18100,
                    uptime_label: "运行 3h 42m".into(),
                    memory_mib: 24.6,
                    memory_budget_mib: 300.0,
                    hotkey_label: "Ctrl+Alt+M".into(),
                    hotkey_ok: true,
                    sqlite_ws_summary: "SQLite v6 正常 · WS 已连\n仅回环 127.0.0.1".into(),
                },
                clients: vec![
                    PairedClientCard {
                        client_id: "cli-codex-01".into(),
                        name: "codex-watchdog".into(),
                        short_id: "9a2f0e".into(),
                        group: PairedClientGroup::ManagedWatchdog,
                        scopes: vec!["observe".into()],
                        last_active: "2m 前".into(),
                        revocable: true,
                    },
                    PairedClientCard {
                        client_id: "cli-orca-02".into(),
                        name: "orca-bot".into(),
                        short_id: "c41b8d".into(),
                        group: PairedClientGroup::ExternalBotMcp,
                        scopes: vec!["express".into(), "briefing".into(), "remind".into()],
                        last_active: "12m 前".into(),
                        revocable: true,
                    },
                ],
                pending_revoke_client_id: Some("cli-orca-02".into()),
                audit_filter: AuditFilterKind::All,
                audit_rows: vec![
                    AuditTimelineRow {
                        timestamp: "14:22:08".into(),
                        host_or_subject: "codex".into(),
                        event_label: "等待输入".into(),
                        latency_or_code: "14ms ✓".into(),
                        is_warning: false,
                    },
                    AuditTimelineRow {
                        timestamp: "14:19:02".into(),
                        host_or_subject: "claude-code".into(),
                        event_label: "输入超 1 MiB".into(),
                        latency_or_code: "丢弃".into(),
                        is_warning: true,
                    },
                    AuditTimelineRow {
                        timestamp: "14:15:30".into(),
                        host_or_subject: "orca-bot".into(),
                        event_label: "提醒已送达".into(),
                        latency_or_code: "42ms ✓".into(),
                        is_warning: false,
                    },
                ],
                summary_copied: false,
            },
            scroll_offset: 0.0,
            height_dip: 520.0,
        })),
    )
    .with_shadow_padding(16.0);
    let diag_path = out_dir.join("05-settings-diagnostics-starlight-light-150dpi.png");
    render_scene_to_png(
        &diag_scene,
        144,
        Some(&portraits),
        Some(Color::hex(0xE8EDF8)),
        &diag_path,
    )?;
    println!("Exported {}", diag_path.display());

    // 6–8. 三位角色的本机碎碎念，使用桌面端相同的头像缓存和纯文本正文。
    for (theme, text, backdrop, name) in [
        (
            starlight_dark,
            "你说，把星星串成项链，会不会有点烫？",
            0x0D101A,
            "06-companion-starlight-dark-150dpi.png",
        ),
        (
            momo_light,
            "来，隔空击个掌！啪！",
            0xF5EBE8,
            "07-companion-momo-light-150dpi.png",
        ),
        (
            dragon_light,
            "如果云有味道，会不会像刚蒸好的青团？",
            0xE2F0EC,
            "08-companion-dragon-light-150dpi.png",
        ),
    ] {
        let scene = UiScene::new(
            theme,
            UiView::Bubble(BubbleModel {
                tone: BubbleTone::Companion,
                illustrated: true,
                source_tag: theme.character.display_name().into(),
                body: text.into(),
                primary_action_label: None,
                secondary_action_label: None,
                overflow_link_label: None,
                countdown_progress: Some(0.76),
                reading_paused: false,
                tail_ratio: 0.5,
            }),
        )
        .with_shadow_padding(16.0);
        let path = out_dir.join(name);
        render_scene_to_png(&scene, 144, Some(&portraits), Some(Color::hex(backdrop)), &path)?;
        println!("Exported {}", path.display());
    }

    Ok(())
}
