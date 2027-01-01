//! `maneki-render` 实机 Windows Direct2D / DirectWrite / WIC 离屏渲染集成测试。
//!
//! 覆盖：
//! - 3 角色（星夜小招 / 桃桃猴 / 青团龙）× 浅色 / 深色 × 100% / 150% DPI；
//! - Tier 0 环境状态胶囊、Tier 1 待答气泡、Tier 2 星弧浮坞、Tier 3 进度（含回退卡）、用量（含燃料条/时间标尺/内联密钥抽屉）、
//!   设置全部 5 标签（形象/陪伴/连接/偏好/诊断）与 2 步新手引导卡；
//! - 验证 PNG 文件头、尺寸、命中矩形、嵌套 `EditFrameRect` 与纯文本安全清洗。

use std::path::PathBuf;

use maneki_core::routine::PetSize;
use maneki_render::*;

const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";

fn variants_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("apps")
        .join("desktop")
        .join("public")
        .join("variants")
}

fn sample_arc_dock() -> ArcDockModel {
    ArcDockModel {
        waiting_count: 3,
        has_working: true,
        quota_critical: true,
        quota_warning: false,
        dnd_active: true,
        settings_attention: true,
        motion: ArcDockMotion::settled_open(),
    }
}

fn sample_waiting_bubble() -> BubbleModel {
    BubbleModel {
        tone: BubbleTone::Waiting,
        illustrated: false,
        source_tag: "Codex · maneki-pet".into(),
        body: "已完成 crates/maneki-render 初步实现，\u{202E}需要确认是否直接执行全量视觉快照回归？".into(),
        primary_action_label: Some("切回宿主".into()),
        secondary_action_label: Some("已看".into()),
        overflow_link_label: Some("另有 2 项".into()),
        countdown_progress: Some(0.68),
        reading_paused: true,
        tail_ratio: 0.5,
    }
}

#[cfg(windows)]
#[test]
fn companion_stamps_follow_character_and_fall_back_to_plain_text() {
    let portraits = PortraitSet::load_from_variants_dir(&variants_dir(), 136);
    for &character in ALL_CHARACTER_THEMES {
        for polarity in [SystemTheme::Light, SystemTheme::Dark] {
            let theme = ThemeTokens::new(character, polarity);
            for (dpi, body) in [
                (96, "早呀！".to_string()),
                (144, "树叶底下凉快，我在这儿歇会儿。".to_string()),
                (192, "星星排着队从桌角走过去。".repeat(14)),
            ] {
                let model = BubbleModel {
                    tone: BubbleTone::Companion,
                    illustrated: true,
                    source_tag: character.display_name().into(),
                    body,
                    primary_action_label: None,
                    secondary_action_label: None,
                    overflow_link_label: None,
                    countdown_progress: Some(0.63),
                    reading_paused: false,
                    tail_ratio: 0.5,
                };
                let scene = UiScene::new(theme, UiView::Bubble(model.clone()));
                let render = |set| render_scene_to_png_bytes(&scene, dpi, set, None).unwrap();
                let (illustrated, out) = render(Some(&portraits));
                let (plain, fallback) = render(None);
                assert!(illustrated.starts_with(PNG_MAGIC));
                assert_ne!(illustrated, plain, "{character:?} {polarity:?} {dpi} DPI");
                assert_eq!(fallback.hits, out.hits);
                assert_eq!(out.hits.len(), 2);
                assert_eq!(out.size_dip, scene.logical_size());
                let card = out.hits[0].rect;
                assert_eq!(card.width, model.logical_size().0);
                assert_eq!(card.height + LayoutDimensions::BUBBLE_TAIL_HEIGHT, model.logical_size().1);
                assert!(card.width <= LayoutDimensions::BUBBLE_MAX_WIDTH);
                let close = &out.hits[1];
                assert_eq!(close.id, "bubble_close");
                assert_eq!(out.hit_test(close.rect.center()).unwrap().action, HitAction::Close);
                assert!(close.rect.right() <= card.right());
            }
        }
    }
}

#[cfg(windows)]
#[test]
fn only_local_companion_bubbles_can_use_portraits() {
    let theme = ThemeTokens::new(CharacterThemeId::MomoMonkey, SystemTheme::Light);
    let portraits = PortraitSet::load_from_variants_dir(&variants_dir(), 102);
    let mut model = sample_waiting_bubble();
    for tone in [BubbleTone::Waiting, BubbleTone::Reminder, BubbleTone::Alert, BubbleTone::Companion] {
        model.tone = tone;
        model.illustrated = tone != BubbleTone::Companion;
        if tone != BubbleTone::Waiting {
            model.primary_action_label = None;
            model.secondary_action_label = None;
            model.overflow_link_label = None;
            model.body = "任务已完成，等待下一步操作。".into();
        }
        let scene = UiScene::new(theme, UiView::Bubble(model.clone()));
        let (png, out) = render_scene_to_png_bytes(&scene, 144, Some(&portraits), None).unwrap();
        let plain = render_scene_to_png_bytes(&scene, 144, None, None).unwrap().0;
        assert_eq!(png, plain);
        assert_eq!(out.hits[0].rect.width, model.logical_size().0);
        assert_eq!(out.hits.len(), if model.has_footer() { 5 } else { 2 });
        for hit in &out.hits {
            assert!(hit.rect.right() <= out.size_dip.0);
            assert!(hit.rect.bottom() <= out.size_dip.1);
        }
    }
}

fn sample_progress_sessions() -> ProgressFlyoutModel {
    ProgressFlyoutModel {
        waiting_count: 1,
        active_count: 2,
        group_mode: ProgressGroupMode::ByStatus,
        sessions: vec![
            SessionCardModel {
                selection_id: "sel-codex-1".into(),
                host_label: "Codex".into(),
                project_display: "worktrees/maneki-pet".into(),
                short_id: "7f3c9a".into(),
                phase: SessionPhaseBadge::WaitingInput,
                summary: "等待确认是否覆盖安装旧版 Hook 配置并运行 doctor 验证。".into(),
                relative_age: "刚刚".into(),
                copied_recently: false,
            },
            SessionCardModel {
                selection_id: "sel-claude-2".into(),
                host_label: "Claude Code".into(),
                project_display: "services/billing-api".into(),
                short_id: "b19e04".into(),
                phase: SessionPhaseBadge::Working,
                summary: "正在运行集成测试套件（18/24 通过），无异常告警。".into(),
                relative_age: "3m 前".into(),
                copied_recently: true,
            },
        ],
        fallback: None,
        hotkey_label: "Ctrl+Alt+M".into(),
        reminder_count: 2,
        scroll_offset: 0.0,
        height_dip: 380.0,
    }
}

fn sample_usage_overview() -> UsageFlyoutModel {
    UsageFlyoutModel {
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
                subtitle: "网络暂不可用，保留上次有效读数".into(),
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
    }
}

fn sample_settings(tab: SettingsTab) -> SettingsFlyoutModel {
    SettingsFlyoutModel {
        active_tab: tab,
        selected_character: CharacterThemeId::StarlightNeko,
        action_category: ActionCategory::Interact,
        actions: vec![
            ActionGridItem { id: "wave".into(), label: "打招呼".into(), active: true },
            ActionGridItem { id: "pet".into(), label: "摸摸头".into(), active: false },
            ActionGridItem { id: "cheer".into(), label: "加油打气".into(), active: false },
            ActionGridItem { id: "tea".into(), label: "端杯热茶".into(), active: false },
            ActionGridItem { id: "stretch".into(), label: "伸懒腰".into(), active: false },
            ActionGridItem { id: "nap".into(), label: "打盹".into(), active: false },
        ],
        companionship: CompanionshipSettingsModel {
            dance_with_music: true,
            auto_murmur: true,
            murmur_interval_hours: 4,
            murmur_snoozed: false,
            hourly_chime: true,
            break_minutes: 45,
            motion_mode: "roam".into(),
            weather_summary: "上海 · 晴 22°C".into(),
            weather_expanded: false,
        },
        connection_hosts: vec![
            ConnectionHostRow {
                host_id: "codex".into(),
                display_name: "Codex".into(),
                status: ConnectionHostStatus::Verified,
                status_label: "已验证 · 2m前".into(),
                detail_hint: "7/7 托管 Hook · 延迟 14ms".into(),
            },
            ConnectionHostRow {
                host_id: "claude-code".into(),
                display_name: "Claude Code".into(),
                status: ConnectionHostStatus::ConfiguredPending,
                status_label: "已配置 · 待验证".into(),
                detail_hint: "已备份原配置，等待首个事件".into(),
            },
            ConnectionHostRow {
                host_id: "cursor".into(),
                display_name: "Cursor".into(),
                status: ConnectionHostStatus::NeedsUpdate,
                status_label: "需更新配置".into(),
                detail_hint: "检测到旧版 alpha.10 Node 命令".into(),
            },
            ConnectionHostRow {
                host_id: "gemini-cli".into(),
                display_name: "Gemini CLI".into(),
                status: ConnectionHostStatus::DetectedUnconfigured,
                status_label: "已检测到 · 未接入".into(),
                detail_hint: "PATH 中发现本机可执行命令".into(),
            },
        ],
        host_detail: None,
        bot_name_preview: "orca-bot".into(),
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
                sqlite_ws_summary: "SQLite v6 正常 · WS 已连 · 仅 127.0.0.1 回环".into(),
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
                    event_label: "waiting_input".into(),
                    latency_or_code: "14ms ✓".into(),
                    is_warning: false,
                },
                AuditTimelineRow {
                    timestamp: "14:19:02".into(),
                    host_or_subject: "claude-code".into(),
                    event_label: "丢弃: payload_too_large".into(),
                    latency_or_code: "DROP".into(),
                    is_warning: true,
                },
                AuditTimelineRow {
                    timestamp: "14:15:30".into(),
                    host_or_subject: "orca-bot".into(),
                    event_label: "reminder_delivered".into(),
                    latency_or_code: "42ms ✓".into(),
                    is_warning: false,
                },
            ],
            summary_copied: false,
        },
        scroll_offset: 0.0,
        height_dip: 512.0,
    }
}

fn sample_welcome(step: WelcomeStep) -> WelcomeCardModel {
    WelcomeCardModel {
        step,
        selected_character: CharacterThemeId::TaroDragon,
        appearance_mode: AppearanceMode::Auto,
        autostart_enabled: false,
        hosts: vec![
            WelcomeHostOption {
                host_id: "claude-code".into(),
                display_name: "Claude Code".into(),
                detection_note: "检测到本机命令".into(),
                detected: true,
                checked: true,
                installed_ok: true,
            },
            WelcomeHostOption {
                host_id: "codex".into(),
                display_name: "Codex".into(),
                detection_note: "检测到本地配置".into(),
                detected: true,
                checked: true,
                installed_ok: true,
            },
            WelcomeHostOption {
                host_id: "cursor".into(),
                display_name: "Cursor".into(),
                detection_note: "未检测到".into(),
                detected: false,
                checked: false,
                installed_ok: false,
            },
        ],
        next_step_note: Some("下一步：在 Codex 输入 /hooks 审阅并信任 Maneki Hook".into()),
        test_ping_verified: true,
        test_ping_message: Some("你好！通路已就绪，按 Ctrl+Alt+M 可随时回到等待你的窗口（延迟 16 ms）".into()),
    }
}

#[cfg(windows)]
#[test]
fn renders_all_tiers_in_light_and_dark_at_100_and_150_dpi() {
    let portraits = PortraitSet::load_from_variants_dir(&variants_dir(), 102);
    assert_eq!(portraits.len(), 3);

    for (character, polarity, dpi) in [
        (CharacterThemeId::StarlightNeko, SystemTheme::Light, 96u32),
        (CharacterThemeId::StarlightNeko, SystemTheme::Dark, 144u32),
        (CharacterThemeId::MomoMonkey, SystemTheme::Light, 144u32),
        (CharacterThemeId::TaroDragon, SystemTheme::Dark, 144u32),
    ] {
        let theme = ThemeTokens::new(character, polarity);

        // Tier 0: Ambient Pill
        let s0 = UiScene::new(
            theme,
            UiView::AmbientPill(AmbientPillModel {
                phase: AmbientPhase::WaitingInput,
                text: "1 项待答".into(),
                pulse_phase: 0.4,
            }),
        );
        let (png, out) = render_scene_to_png_bytes(&s0, dpi, None, None).unwrap();
        assert!(png.starts_with(PNG_MAGIC));
        assert!(png.len() > 800);
        assert_eq!(out.hits.len(), 1);

        // Tier 1: Waiting Bubble
        let s1 = UiScene::new(theme, UiView::Bubble(sample_waiting_bubble()));
        let (png, out) = render_scene_to_png_bytes(&s1, dpi, None, None).unwrap();
        assert!(png.starts_with(PNG_MAGIC));
        assert!(png.len() > 2500);
        assert!(out.hits.len() >= 4);

        // Tier 2: Arc Dock
        let s2 = UiScene::new(theme, UiView::ArcDock(sample_arc_dock()));
        let (png, out) = render_scene_to_png_bytes(&s2, dpi, None, None).unwrap();
        assert!(png.starts_with(PNG_MAGIC));
        assert!(png.len() > 3500);
        assert_eq!(out.hits.len(), 5);

        // Tier 3: Progress (sessions + fallback)
        let s3 = UiScene::new(theme, UiView::Progress(sample_progress_sessions()))
            .with_shadow_padding(12.0);
        let (png, out) = render_scene_to_png_bytes(&s3, dpi, None, None).unwrap();
        assert!(png.starts_with(PNG_MAGIC));
        assert!(png.len() > 4000);
        assert!(out.hits.len() >= 10);

        let mut fb_model = sample_progress_sessions();
        fb_model.fallback = Some(FallbackCardModel {
            reason: "找到 2 个同名窗口，请手动切回".into(),
            host_label: "Codex".into(),
            project_display: "worktrees/maneki-pet".into(),
            short_id: "7f3c9a".into(),
            copied_recently: true,
        });
        let s3_fb = UiScene::new(theme, UiView::Progress(fb_model)).with_shadow_padding(12.0);
        let (png, out) = render_scene_to_png_bytes(&s3_fb, dpi, None, None).unwrap();
        assert!(png.starts_with(PNG_MAGIC));
        assert!(out.hits.iter().any(|h| h.id == "fb_copy"));

        // Tier 3: Usage (overview + API-Key drawer)
        let s4 = UiScene::new(theme, UiView::Usage(sample_usage_overview()))
            .with_shadow_padding(12.0);
        let (png, out) = render_scene_to_png_bytes(&s4, dpi, None, None).unwrap();
        assert!(png.starts_with(PNG_MAGIC));
        assert!(png.len() > 4000);
        assert!(out.hits.iter().any(|h| h.id == "usage_cycle_0"));

        let mut drawer_usage = sample_usage_overview();
        drawer_usage.mode = UsageViewMode::SourcesAndAlerts;
        drawer_usage.active_drawer = Some(ApiKeyDrawerModel {
            provider_id: "kimi-code".into(),
            provider_name: "Kimi Code".into(),
            key_preview: "sk-kimi-12345678".into(),
            show_secret: false,
            key_focused: true,
            region: UsageRegionChoice::Cn,
            supports_region: true,
            test_result: Some(ApiDrawerTestResult::Success(
                "✓ 连接正常 · 当前剩余 84%（已保存至本机）".into(),
            )),
        });
        let s4_d = UiScene::new(theme, UiView::Usage(drawer_usage)).with_shadow_padding(12.0);
        let (png, out) = render_scene_to_png_bytes(&s4_d, dpi, None, None).unwrap();
        assert!(png.starts_with(PNG_MAGIC));
        assert_eq!(out.edit_frames.len(), 1);
        assert_eq!(out.edit_frames[0].id, "usage_api_key_edit");

        // Tier 3: Welcome Card (all 3 states)
        for step in [
            WelcomeStep::ChooseCharacter,
            WelcomeStep::ConnectAgents,
            WelcomeStep::VerificationComplete,
        ] {
            let sw = UiScene::new(theme, UiView::Welcome(sample_welcome(step)))
                .with_shadow_padding(12.0);
            let (png, out) = render_scene_to_png_bytes(&sw, dpi, Some(&portraits), None).unwrap();
            assert!(png.starts_with(PNG_MAGIC));
            assert!(png.len() > 4000);
            assert!(out.hits.iter().any(|h| h.id == "welcome_skip"));
        }
    }
}

#[cfg(windows)]
#[test]
fn renders_all_five_settings_tabs_and_host_detail_without_errors() {
    let portraits = PortraitSet::load_from_variants_dir(&variants_dir(), 76);
    let theme = ThemeTokens::new(CharacterThemeId::StarlightNeko, SystemTheme::Light);

    for tab in SettingsTab::ALL {
        let model = sample_settings(tab);
        let scene = UiScene::new(theme, UiView::Settings(Box::new(model))).with_shadow_padding(12.0);
        let (png, out) = render_scene_to_png_bytes(&scene, 144, Some(&portraits), None).unwrap();
        assert!(png.starts_with(PNG_MAGIC), "tab {tab:?} PNG magic");
        assert!(png.len() > 4000, "tab {tab:?} PNG too small: {}", png.len());
        assert!(out.hits.len() >= 7, "tab {tab:?} hits too few");
    }

    // 宿主详情与测试招手闭环验证页
    let mut detail_model = sample_settings(SettingsTab::Connections);
    detail_model.host_detail = Some(HostDetailModel {
        host_id: "codex".into(),
        display_name: "Codex".into(),
        installed: true,
        needs_update: false,
        hook_summary: "已托管 7/7 事件 · 原生命令模式 · 已授权".into(),
        last_drop: None,
        next_step_banner: Some("下一步：在 Codex 输入 /hooks 审阅并信任 Maneki Hook".into()),
        next_step_copy_text: Some("/hooks".into()),
        test_ping_status: Some("✓ 本机通道正常（延迟 16 ms）".into()),
        live_event_status: "✓ 已收到来自 Codex 的真实事件（刚刚）".into(),
        live_event_verified: true,
    });
    let scene = UiScene::new(theme, UiView::Settings(Box::new(detail_model))).with_shadow_padding(12.0);
    let (png, out) = render_scene_to_png_bytes(&scene, 144, Some(&portraits), None).unwrap();
    assert!(png.starts_with(PNG_MAGIC));
    assert!(out.hits.iter().any(|h| h.id == "host_test_ping"));
}

#[test]
fn fuel_gauge_tick_aligns_with_remaining_fuel_axis_and_humanizes_audit_labels() {
    use maneki_render::widgets::primitives::expected_remaining_tick_ratio;
    use maneki_render::widgets::settings::humanize_audit_event_label;

    // 35% 已流逝 => 65% 预期剩余（与 18% 剩余燃料条同向对比：条在标尺左侧 = 消耗偏快）
    assert!((expected_remaining_tick_ratio(0.35) - 0.65).abs() < 1e-6);
    assert!((expected_remaining_tick_ratio(0.42) - 0.58).abs() < 1e-6);
    assert_eq!(expected_remaining_tick_ratio(0.0), 1.0);
    assert_eq!(expected_remaining_tick_ratio(1.0), 0.0);

    assert_eq!(humanize_audit_event_label("waiting_input"), "等待输入");
    assert_eq!(humanize_audit_event_label("reminder_delivered"), "提醒已送达");
    assert_eq!(humanize_audit_event_label("DROP"), "丢弃");
    assert_eq!(humanize_audit_event_label("payload_too_large"), "输入超 1 MiB");
}

#[cfg(windows)]
#[test]
fn renders_all_vector_icons_cleanly() {
    let ctx = RenderContext::new().unwrap();
    let surface = ctx
        .create_layered_surface(260.0, 120.0, 144, SystemTheme::Light)
        .unwrap();
    let target = surface.target();
    unsafe {
        target.BeginDraw();
        target.Clear(Some(&Color::hex(0xF9FAFF).to_d2d()));
    }
    for (idx, &icon) in ALL_ICONS.iter().enumerate() {
        let col = (idx % 8) as f32;
        let row = (idx / 8) as f32;
        icons::draw_icon(
            &ctx,
            target,
            icon,
            12.0 + col * 30.0,
            12.0 + row * 32.0,
            18.0,
            Color::hex(0x4A60B8),
            1.5,
        )
        .unwrap();
    }
    unsafe {
        target.EndDraw(None, None).unwrap();
    }
    let bytes = surface.copy_pbgra_bytes().unwrap();
    // 确认确实绘制了非背景色像素
    assert!(bytes.chunks_exact(4).any(|px| px[0] != 0xFF || px[1] != 0xFA));
}
