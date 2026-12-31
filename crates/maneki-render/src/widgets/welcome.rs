//! Tier 3 — 温和可跳过两步初次引导卡（Welcome Card，`384 × 392 dip`）。
//!
//! 仅在全新安装（缺失 `onboardingCompleted` 且无任何已配置守夜宿主）时锚定于桌宠身旁：
//! - Step 1 (`1 / 2`)：3 张高清 64×64 WIC 头像角色大卡 + 外观快捷胶囊 + 开机自启开关
//! - Step 2 (`2 / 2`)：自动只读扫描到的本机 AI Agent 多选清单 + 冷静信任说明 + 一键接入
//! - Step 2 闭环验证态（原位切换）：接入结果 + 宿主下一步指引（如 Codex `/hooks`）+ **「发送测试招手」** 实时通过徽标 + 「开始使用小招」

use crate::theme::{AppearanceMode, CharacterThemeId, LayoutDimensions};
use crate::widgets::{HitAction, PointDip, RectDip, UiRenderOutput, UiScene};
use crate::RenderResult;

/// 引导卡当前步骤。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WelcomeStep {
    #[default]
    ChooseCharacter,
    ConnectAgents,
    VerificationComplete,
}

/// Step 2 扫描到的单个 AI Agent 宿主勾选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WelcomeHostOption {
    pub host_id: String,
    pub display_name: String,
    pub detection_note: String,
    pub detected: bool,
    pub checked: bool,
    pub installed_ok: bool,
}

/// Tier 3 两步初次引导卡视图模型。
#[derive(Debug, Clone, PartialEq)]
pub struct WelcomeCardModel {
    pub step: WelcomeStep,
    pub selected_character: CharacterThemeId,
    pub appearance_mode: AppearanceMode,
    pub autostart_enabled: bool,
    pub hosts: Vec<WelcomeHostOption>,
    /// 闭环验证态的宿主下一步指引（如 `"下一步：在 Codex 输入 /hooks 审阅并信任 Maneki Hook"`）。
    pub next_step_note: Option<String>,
    /// 是否已完成测试招手验证。
    pub test_ping_verified: bool,
    /// 验证结果文案（如 `"✓ 验证通过 · 本机延迟 15 ms"`）。
    pub test_ping_message: Option<String>,
}

#[cfg(windows)]
pub fn render_welcome_card(
    ctx: &crate::d2d::RenderContext,
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    scene: &UiScene,
    model: &WelcomeCardModel,
    origin: PointDip,
    dpi: u32,
    portraits: Option<&crate::atlas::PortraitSet>,
) -> RenderResult<UiRenderOutput> {
    use crate::d2d::{dpi_scale, hairline_width_dip, TextAlign, TextVAlign};
    use crate::icons::{draw_icon, IconKind};
    use crate::theme::{
        character_palette, Radii, TypographyScale, ALL_CHARACTER_THEMES,
    };
    use crate::widgets::primitives::{
        draw_button, draw_button_ex, draw_card, draw_divider, draw_flyout_shell, draw_portrait,
        draw_rounded_box, draw_semantic_pill, draw_text, draw_toggle_switch, measure_pill_width,
        ButtonVariant,
    };

    let theme = &scene.theme;
    let w = LayoutDimensions::WELCOME_CARD_WIDTH;
    let h = LayoutDimensions::WELCOME_CARD_HEIGHT;
    let shell = RectDip::new(origin.x, origin.y, w, h);
    let draw_shadow = scene.outer_shadow_padding > 0.5;
    draw_flyout_shell(ctx, target, shell, theme, dpi, draw_shadow)?;

    let mut out = UiRenderOutput::new(w, h);

    // -----------------------------------------------------------------------
    // Top Header (46 dip): Step Pill + Headline + Top-Right Skip
    // -----------------------------------------------------------------------
    let (step_pill, headline) = match model.step {
        WelcomeStep::ChooseCharacter => ("1 / 2", "嗨，选一位陪你写代码的伙伴"),
        WelcomeStep::ConnectAgents => ("2 / 2", "接入本机 AI Agent"),
        WelcomeStep::VerificationComplete => ("2 / 2", "接入完成 · 验证通路"),
    };

    draw_semantic_pill(
        ctx,
        target,
        RectDip::new(shell.x + 14.0, shell.y + 13.0, 42.0, 20.0),
        step_pill,
        theme.semantic.working,
        false,
        dpi,
    )?;
    draw_text(
        ctx,
        target,
        headline,
        32,
        RectDip::new(shell.x + 64.0, shell.y + 11.0, 232.0, 24.0),
        TypographyScale::TITLE_FLYOUT,
        theme.palette.ink_primary,
        TextAlign::Leading,
        TextVAlign::Center,
        false,
        true,
    )?;

    let close_rect = RectDip::new(shell.right() - 36.0, shell.y + 10.0, 26.0, 26.0);
    draw_button(
        ctx,
        target,
        close_rect,
        "",
        Some(IconKind::Close),
        ButtonVariant::SubtleIcon,
        Radii::CONTROL,
        theme,
        dpi,
        scene.interaction.is_hovered("welcome_skip"),
        scene.interaction.is_keyboard_focused("welcome_skip"),
    )?;
    out.push_hit(
        "welcome_skip",
        close_rect,
        HitAction::WelcomeSkip,
        "关闭并跳过初次引导",
    );

    draw_divider(ctx, target, shell.x + 14.0, shell.right() - 14.0, shell.y + 46.0, theme, dpi)?;

    let body_x = shell.x + 14.0;
    let body_w = shell.width - 28.0;
    let footer_y = shell.bottom() - 48.0;

    match model.step {
        WelcomeStep::ChooseCharacter => {
            // 3 张角色高清头像大卡（112×174 dip）
            let cw = (body_w - 16.0) / 3.0;
            let ch = 176.0;
            let card_y = shell.y + 58.0;
            let portrait_px = (68.0 * dpi_scale(dpi)).round() as u32;

            for (i, &char_id) in ALL_CHARACTER_THEMES.iter().enumerate() {
                let cx = body_x + (i as f32) * (cw + 8.0);
                let card = RectDip::new(cx, card_y, cw, ch);
                let selected = model.selected_character == char_id;
                let cid = format!("wel_char_{i}");
                draw_card(
                    ctx,
                    target,
                    card,
                    theme,
                    dpi,
                    selected,
                    scene.interaction.is_hovered(&cid),
                )?;

                let cp = character_palette(char_id, theme.polarity);
                let prect = RectDip::new(card.x + (card.width - 68.0) * 0.5, card.y + 14.0, 68.0, 68.0);
                draw_portrait(
                    ctx,
                    target,
                    prect,
                    portraits.and_then(|s| s.get(char_id, portrait_px)),
                    cp.accent_primary,
                    cp.surface_tonal,
                    theme,
                    dpi,
                )?;

                draw_text(
                    ctx,
                    target,
                    char_id.display_name(),
                    16,
                    RectDip::new(card.x + 4.0, card.y + 90.0, card.width - 8.0, 19.0),
                    TypographyScale::BODY_PRIMARY,
                    if selected {
                        cp.accent_primary
                    } else {
                        theme.palette.ink_primary
                    },
                    TextAlign::Center,
                    TextVAlign::Center,
                    false,
                    false,
                )?;

                draw_text(
                    ctx,
                    target,
                    char_id.tagline(),
                    24,
                    RectDip::new(card.x + 6.0, card.y + 111.0, card.width - 12.0, 30.0),
                    TypographyScale::CAPTION_META,
                    theme.palette.ink_secondary,
                    TextAlign::Center,
                    TextVAlign::Top,
                    true,
                    true,
                )?;

                // 底部主题色标 / 已选徽章
                if selected {
                    let sw = measure_pill_width(ctx, "已选择", true, 58.0, 84.0)?;
                    draw_semantic_pill(
                        ctx,
                        target,
                        RectDip::new(card.x + (card.width - sw) * 0.5, card.bottom() - 26.0, sw, 19.0),
                        "已选择",
                        theme.semantic.working,
                        true,
                        dpi,
                    )?;
                } else {
                    draw_rounded_box(
                        ctx,
                        target,
                        RectDip::new(card.x + (card.width - 28.0) * 0.5, card.bottom() - 20.0, 28.0, 5.0),
                        Radii::PILL,
                        Some(cp.accent_primary.with_alpha(0.55)),
                        None,
                        dpi,
                    )?;
                }

                out.push_hit(
                    cid,
                    card,
                    HitAction::WelcomeSelectCharacter(char_id),
                    format!("选择伙伴：{}", char_id.display_name()),
                );
            }

            // 紧凑偏好行：外观切换胶囊 + 开机自启开关
            let pref_card = RectDip::new(body_x, card_y + ch + 14.0, body_w, 50.0);
            draw_card(ctx, target, pref_card, theme, dpi, false, false)?;

            let seg_box = RectDip::new(pref_card.x + 10.0, pref_card.y + 11.0, 184.0, 28.0);
            draw_rounded_box(
                ctx,
                target,
                seg_box,
                Radii::CONTROL,
                Some(theme.palette.surface_tonal),
                Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
                dpi,
            )?;
            let sw = (seg_box.width - 4.0) / 3.0;
            for (ai, (mode, label)) in [
                (AppearanceMode::Auto, "跟随系统"),
                (AppearanceMode::Light, "浅色"),
                (AppearanceMode::Dark, "深色"),
            ]
            .into_iter()
            .enumerate()
            {
                let r = RectDip::new(seg_box.x + 2.0 + (ai as f32) * sw, seg_box.y + 2.0, sw, 24.0);
                let active = model.appearance_mode == mode;
                if active {
                    draw_rounded_box(ctx, target, r, 6.0, Some(theme.palette.surface_card), None, dpi)?;
                }
                draw_text(
                    ctx,
                    target,
                    label,
                    8,
                    r,
                    TypographyScale::CAPTION_META,
                    if active {
                        theme.palette.accent_primary
                    } else {
                        theme.palette.ink_secondary
                    },
                    TextAlign::Center,
                    TextVAlign::Center,
                    false,
                    false,
                )?;
                out.push_hit(
                    format!("wel_app_{ai}"),
                    r,
                    HitAction::SettingsSelectAppearance(mode),
                    format!("外观：{label}"),
                );
            }

            draw_text(
                ctx,
                target,
                "开机自启",
                12,
                RectDip::new(pref_card.right() - 104.0, pref_card.y + 15.0, 52.0, 20.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_secondary,
                TextAlign::Trailing,
                TextVAlign::Center,
                false,
                false,
            )?;
            let t_auto = draw_toggle_switch(
                ctx,
                target,
                pref_card.right() - 44.0,
                pref_card.y + 15.0,
                model.autostart_enabled,
                theme,
                dpi,
                scene.interaction.is_hovered("wel_autostart"),
                false,
            )?;
            out.push_hit("wel_autostart", t_auto, HitAction::SettingsToggleAutostart, "开机自启开关");

            draw_text(
                ctx,
                target,
                "点击卡片即可实时换装 · 桌宠随时可拖动，后续均可在设置调整",
                48,
                RectDip::new(body_x, pref_card.bottom() + 10.0, body_w, 16.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_tertiary,
                TextAlign::Center,
                TextVAlign::Center,
                false,
                true,
            )?;

            // Footer
            draw_divider(ctx, target, body_x, body_x + body_w, footer_y - 4.0, theme, dpi)?;
            let skip2 = RectDip::new(body_x, footer_y + 4.0, 96.0, 32.0);
            let next_btn = RectDip::new(body_x + body_w - 178.0, footer_y + 4.0, 178.0, 32.0);
            draw_button(
                ctx,
                target,
                skip2,
                "稍后再连",
                None,
                ButtonVariant::Ghost,
                Radii::CONTROL,
                theme,
                dpi,
                scene.interaction.is_hovered("wel_skip_footer"),
                false,
            )?;
            draw_button_ex(
                ctx,
                target,
                next_btn,
                "下一步：连接 AI Agent",
                Some(IconKind::ChevronRight),
                true,
                ButtonVariant::Primary,
                Radii::CONTROL,
                theme,
                dpi,
                scene.interaction.is_hovered("wel_next"),
                scene.interaction.is_keyboard_focused("wel_next"),
            )?;
            out.push_hit("wel_skip_footer", skip2, HitAction::WelcomeSkip, "跳过引导，稍后连接");
            out.push_hit("wel_next", next_btn, HitAction::WelcomeNextStep, "下一步：连接 AI Agent");
        }

        WelcomeStep::ConnectAgents => {
            let mut y = shell.y + 56.0;
            for (hi, hopt) in model.hosts.iter().take(5).enumerate() {
                let row = RectDip::new(body_x, y, body_w, 40.0);
                y += 46.0;
                let hid = format!("wel_host_{hi}");
                draw_card(
                    ctx,
                    target,
                    row,
                    theme,
                    dpi,
                    hopt.checked,
                    scene.interaction.is_hovered(&hid),
                )?;

                // D2D 复选框
                let cb = RectDip::new(row.x + 12.0, row.y + 11.0, 18.0, 18.0);
                draw_rounded_box(
                    ctx,
                    target,
                    cb,
                    5.0,
                    Some(if hopt.checked {
                        theme.palette.accent_primary
                    } else {
                        theme.palette.surface_card
                    }),
                    Some((
                        if hopt.checked {
                            theme.palette.accent_primary
                        } else {
                            theme.palette.border_outer
                        },
                        1.2,
                    )),
                    dpi,
                )?;
                if hopt.checked {
                    draw_icon(
                        ctx,
                        target,
                        IconKind::CheckCircle,
                        cb.x + 2.0,
                        cb.y + 2.0,
                        14.0,
                        theme.palette.accent_on,
                        1.7,
                    )?;
                }

                draw_text(
                    ctx,
                    target,
                    &hopt.display_name,
                    24,
                    RectDip::new(cb.right() + 10.0, row.y + 10.0, 120.0, 20.0),
                    TypographyScale::BODY_PRIMARY,
                    theme.palette.ink_primary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;

                draw_semantic_pill(
                    ctx,
                    target,
                    RectDip::new(row.right() - 122.0, row.y + 10.0, 110.0, 20.0),
                    &hopt.detection_note,
                    if hopt.detected {
                        theme.semantic.healthy
                    } else {
                        theme.semantic.stale
                    },
                    hopt.detected,
                    dpi,
                )?;

                out.push_hit(
                    hid,
                    row,
                    HitAction::WelcomeToggleHost(hopt.host_id.clone()),
                    format!("勾选或取消 {}", hopt.display_name),
                );
            }

            // 冷静信任说明行
            let trust_y = (footer_y - 30.0).max(y + 4.0);
            draw_icon(
                ctx,
                target,
                IconKind::Lock,
                body_x + 2.0,
                trust_y + 2.0,
                12.0,
                theme.semantic.healthy.text,
                1.5,
            )?;
            draw_text(
                ctx,
                target,
                "自动备份原配置（.maneki-*.bak）· 仅只读守夜，不读取对话，不代批操作",
                64,
                RectDip::new(body_x + 18.0, trust_y, body_w - 18.0, 18.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_secondary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;

            draw_divider(ctx, target, body_x, body_x + body_w, footer_y - 4.0, theme, dpi)?;
            let prev_btn = RectDip::new(body_x, footer_y + 4.0, 88.0, 32.0);
            let checked_cnt = model.hosts.iter().filter(|h| h.checked).count();
            let cta_label = if checked_cnt > 0 {
                format!("一键接入已选（{checked_cnt} 项）")
            } else {
                "暂不接入，直接开始".to_string()
            };
            let cta_btn = RectDip::new(body_x + body_w - 188.0, footer_y + 4.0, 188.0, 32.0);
            draw_button(
                ctx,
                target,
                prev_btn,
                "上一步",
                Some(IconKind::ChevronLeft),
                ButtonVariant::Ghost,
                Radii::CONTROL,
                theme,
                dpi,
                scene.interaction.is_hovered("wel_prev"),
                false,
            )?;
            draw_button(
                ctx,
                target,
                cta_btn,
                &cta_label,
                Some(IconKind::PlugConnect),
                ButtonVariant::Primary,
                Radii::CONTROL,
                theme,
                dpi,
                scene.interaction.is_hovered("wel_connect"),
                scene.interaction.is_keyboard_focused("wel_connect"),
            )?;
            out.push_hit("wel_prev", prev_btn, HitAction::WelcomePrevStep, "返回选择伙伴");
            out.push_hit("wel_connect", cta_btn, HitAction::WelcomeConnectSelected, cta_label);
        }

        WelcomeStep::VerificationComplete => {
            let mut y = shell.y + 56.0;

            // 接入结果胶囊列表
            let res_card = RectDip::new(body_x, y, body_w, 72.0);
            draw_card(ctx, target, res_card, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "已安全接入以下本机宿主",
                28,
                RectDip::new(res_card.x + 12.0, res_card.y + 8.0, 200.0, 18.0),
                TypographyScale::TITLE_SECTION,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let mut px = res_card.x + 12.0;
            for hopt in model.hosts.iter().filter(|h| h.installed_ok).take(3) {
                let lbl = format!("✓ {}", hopt.display_name);
                let pw = ((lbl.chars().count() as f32) * 8.0 + 18.0).clamp(76.0, 114.0);
                draw_semantic_pill(
                    ctx,
                    target,
                    RectDip::new(px, res_card.y + 34.0, pw, 24.0),
                    &lbl,
                    theme.semantic.healthy,
                    false,
                    dpi,
                )?;
                px += pw + 6.0;
            }
            y = res_card.bottom() + 10.0;

            // 精确下一步提示（如 Codex `/hooks`）
            if let Some(ns) = &model.next_step_note {
                let ns_box = RectDip::new(body_x, y, body_w, 46.0);
                draw_rounded_box(
                    ctx,
                    target,
                    ns_box,
                    Radii::CARD,
                    Some(theme.semantic.working.fill),
                    Some((theme.palette.border_outer, hairline_width_dip(dpi))),
                    dpi,
                )?;
                draw_text(
                    ctx,
                    target,
                    ns,
                    90,
                    ns_box.inset(12.0, 6.0),
                    TypographyScale::CAPTION_META,
                    theme.palette.ink_primary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    true,
                    true,
                )?;
                y = ns_box.bottom() + 10.0;
            }

            // 闭环「发送测试招手」验证卡片
            let ping_card = RectDip::new(body_x, y, body_w, 126.0);
            draw_card(ctx, target, ping_card, theme, dpi, model.test_ping_verified, false)?;
            draw_text(
                ctx,
                target,
                "发一次测试招手，确认桌宠通路正常",
                36,
                RectDip::new(ping_card.x + 12.0, ping_card.y + 10.0, ping_card.width - 24.0, 18.0),
                TypographyScale::TITLE_SECTION,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;

            let ping_btn = RectDip::new(ping_card.x + 12.0, ping_card.y + 36.0, 148.0, 30.0);
            draw_button(
                ctx,
                target,
                ping_btn,
                if model.test_ping_verified {
                    "再次发送测试招手"
                } else {
                    "发送测试招手"
                },
                Some(IconKind::Sparkle),
                if model.test_ping_verified {
                    ButtonVariant::Tonal
                } else {
                    ButtonVariant::Primary
                },
                Radii::PILL,
                theme,
                dpi,
                scene.interaction.is_hovered("wel_ping"),
                scene.interaction.is_keyboard_focused("wel_ping"),
            )?;
            out.push_hit("wel_ping", ping_btn, HitAction::WelcomeSendTestPing, "发送测试招手验证通路");

            if model.test_ping_verified {
                draw_semantic_pill(
                    ctx,
                    target,
                    RectDip::new(ping_btn.right() + 8.0, ping_card.y + 40.0, 100.0, 22.0),
                    "✓ 验证通过",
                    theme.semantic.healthy,
                    false,
                    dpi,
                )?;
            }

            let status_line = model
                .test_ping_message
                .as_deref()
                .unwrap_or("点击后桌宠会向你招手，不写入真实会话也不影响正在运行的 Agent");
            draw_text(
                ctx,
                target,
                status_line,
                84,
                RectDip::new(ping_card.x + 12.0, ping_card.y + 74.0, ping_card.width - 24.0, 40.0),
                TypographyScale::BODY_SECONDARY,
                if model.test_ping_verified {
                    theme.semantic.healthy.text
                } else {
                    theme.palette.ink_secondary
                },
                TextAlign::Leading,
                TextVAlign::Top,
                true,
                true,
            )?;

            // Final CTA
            draw_divider(ctx, target, body_x, body_x + body_w, footer_y - 4.0, theme, dpi)?;
            let done_btn = RectDip::new(body_x + body_w - 148.0, footer_y + 4.0, 148.0, 32.0);
            draw_button(
                ctx,
                target,
                done_btn,
                "开始使用小招",
                Some(IconKind::CheckCircle),
                ButtonVariant::Primary,
                Radii::CONTROL,
                theme,
                dpi,
                scene.interaction.is_hovered("wel_finish"),
                scene.interaction.is_keyboard_focused("wel_finish"),
            )?;
            out.push_hit("wel_finish", done_btn, HitAction::WelcomeFinish, "完成引导并开始使用小招");
        }
    }

    Ok(out)
}
