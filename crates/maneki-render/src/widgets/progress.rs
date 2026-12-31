//! Tier 3 — 进度浮出面板（Progress Flyout，`348 dip` 宽，`240–480 dip` 高）。
//!
//! 包含：
//! - 顶部实时统计胶囊（待答 / 进行中）+ `状态 | 宿主` 分组切换 + 刷新/关闭
//! - 可滚动会话卡片（宿主标签、`parent/project`、`Cascadia Mono` 短 ID、阶段徽标、2 行脱敏摘要、相对时间、内联 `切回宿主 / 已看 / 复制 / ×`）
//! - 切窗失败/歧义单屏 **Fallback Card**（明确原因 + 等宽定位信息 + `已复制 ✓` 一键复制 / 重试 / 标记已看见 / 移出）
//! - 底部固定栏（`Ctrl+Alt+M 切回待答` + `提醒记录 (N)`）

use crate::theme::LayoutDimensions;
use crate::widgets::{HitAction, PointDip, RectDip, ScrollViewport, UiRenderOutput, UiScene};
use crate::RenderResult;

/// 进度列表分组模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProgressGroupMode {
    #[default]
    ByStatus,
    ByHost,
}

/// 会话卡片阶段徽标。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionPhaseBadge {
    WaitingInput,
    Working,
    Thinking,
    Error,
}

impl SessionPhaseBadge {
    pub const fn label(self) -> &'static str {
        match self {
            Self::WaitingInput => "待答",
            Self::Working => "进行中",
            Self::Thinking => "思考中",
            Self::Error => "异常",
        }
    }
}

/// 单条会话卡片视图模型。
#[derive(Debug, Clone, PartialEq)]
pub struct SessionCardModel {
    pub selection_id: String,
    pub host_label: String,
    /// 已消歧项目名（如 `worktrees/maneki-pet`）。
    pub project_display: String,
    /// 短会话 ID（如 `7f3c9a`）。
    pub short_id: String,
    pub phase: SessionPhaseBadge,
    /// 外部摘要（渲染期强制纯文本清洗，最多 2 行省略）。
    pub summary: String,
    /// 相对活跃时间（如 `"2m 前"`）。
    pub relative_age: String,
    /// 是否刚被点击复制（短暂展示 `已复制 ✓`）。
    pub copied_recently: bool,
}

/// 切窗失败或歧义时的单屏回退卡片视图模型。
#[derive(Debug, Clone, PartialEq)]
pub struct FallbackCardModel {
    /// 明确的人类可读原因（如 `"找到 2 个同名窗口，请手动切回"`）。
    pub reason: String,
    pub host_label: String,
    pub project_display: String,
    pub short_id: String,
    pub copied_recently: bool,
}

/// Tier 3 进度浮出面板完整视图模型。
#[derive(Debug, Clone, PartialEq)]
pub struct ProgressFlyoutModel {
    pub waiting_count: u32,
    pub active_count: u32,
    pub group_mode: ProgressGroupMode,
    pub sessions: Vec<SessionCardModel>,
    pub fallback: Option<FallbackCardModel>,
    pub hotkey_label: String,
    pub reminder_count: usize,
    pub scroll_offset: f32,
    pub height_dip: f32,
}

impl ProgressFlyoutModel {
    pub fn logical_size(&self) -> (f32, f32) {
        (
            LayoutDimensions::PROGRESS_FLYOUT_WIDTH,
            self.height_dip.clamp(240.0, 480.0),
        )
    }
}

#[cfg(windows)]
pub fn render_progress_flyout(
    ctx: &crate::d2d::RenderContext,
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    scene: &UiScene,
    model: &ProgressFlyoutModel,
    origin: PointDip,
    dpi: u32,
) -> RenderResult<UiRenderOutput> {
    use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;

    use crate::d2d::{hairline_width_dip, TextAlign, TextVAlign};
    use crate::icons::{draw_icon, IconKind};
    use crate::theme::{Radii, Spacing, TypographyScale};
    use crate::widgets::primitives::{
        draw_button, draw_card, draw_divider, draw_flyout_shell, draw_rounded_box, draw_scrollbar,
        draw_semantic_pill, draw_text, measure_pill_width, ButtonVariant,
    };

    let theme = &scene.theme;
    let (w, h) = model.logical_size();
    let shell = RectDip::new(origin.x, origin.y, w, h);
    let draw_shadow = scene.outer_shadow_padding > 0.5;
    draw_flyout_shell(ctx, target, shell, theme, dpi, draw_shadow)?;

    let mut out = UiRenderOutput::new(w, h);

    // -----------------------------------------------------------------------
    // Header (44 dip): Title + Count pills + 状态|宿主 toggle + Refresh + Close
    // -----------------------------------------------------------------------
    let header_h = LayoutDimensions::FLYOUT_HEADER_HEIGHT;
    let title_rect = RectDip::new(shell.x + 14.0, shell.y + 10.0, 42.0, 24.0);
    draw_text(
        ctx,
        target,
        "进度",
        16,
        title_rect,
        TypographyScale::TITLE_FLYOUT,
        theme.palette.ink_primary,
        TextAlign::Leading,
        TextVAlign::Center,
        false,
        false,
    )?;

    // 右侧分组切换（状态 | 宿主）+ 刷新 + 关闭
    let close_rect = RectDip::new(shell.right() - 36.0, shell.y + 9.0, 26.0, 26.0);
    let refresh_rect = RectDip::new(close_rect.x - 30.0, shell.y + 9.0, 26.0, 26.0);
    let seg_rect = RectDip::new(refresh_rect.x - 82.0, shell.y + 10.0, 76.0, 24.0);

    let mut pill_x = title_rect.right() + 4.0;
    if model.waiting_count > 0 {
        let label = format!("{} 待答", model.waiting_count);
        let max_w = (seg_rect.x - 6.0 - pill_x).clamp(48.0, 74.0);
        let w = measure_pill_width(ctx, &label, true, 54.0_f32.min(max_w), max_w)?;
        let prect = RectDip::new(pill_x, shell.y + 12.0, w, 20.0);
        draw_semantic_pill(ctx, target, prect, &label, theme.semantic.waiting, true, dpi)?;
        pill_x += w + 4.0;
    }
    if model.active_count > 0 && pill_x + 48.0 <= seg_rect.x - 4.0 {
        let label = format!("{} 进行中", model.active_count);
        let max_w = (seg_rect.x - 6.0 - pill_x).clamp(48.0, 82.0);
        let w = measure_pill_width(ctx, &label, true, 64.0_f32.min(max_w), max_w)?;
        let prect = RectDip::new(pill_x, shell.y + 12.0, w, 20.0);
        draw_semantic_pill(ctx, target, prect, &label, theme.semantic.working, true, dpi)?;
    }

    draw_rounded_box(
        ctx,
        target,
        seg_rect,
        Radii::CONTROL,
        Some(theme.palette.surface_tonal),
        Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
        dpi,
    )?;
    let seg_half = (seg_rect.width - 4.0) * 0.5;
    for (idx, (mode, text, id)) in [
        (ProgressGroupMode::ByStatus, "状态", "prog_group_status"),
        (ProgressGroupMode::ByHost, "宿主", "prog_group_host"),
    ]
    .into_iter()
    .enumerate()
    {
        let r = RectDip::new(
            seg_rect.x + 2.0 + (idx as f32) * seg_half,
            seg_rect.y + 2.0,
            seg_half,
            seg_rect.height - 4.0,
        );
        let selected = model.group_mode == mode;
        if selected {
            draw_rounded_box(
                ctx,
                target,
                r,
                6.0,
                Some(theme.palette.surface_card),
                Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
                dpi,
            )?;
        }
        draw_text(
            ctx,
            target,
            text,
            8,
            r,
            TypographyScale::CAPTION_META,
            if selected {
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
            id,
            r,
            HitAction::ProgressSetGrouping(mode),
            format!("按{text}分组"),
        );
    }

    draw_button(
        ctx,
        target,
        refresh_rect,
        "",
        Some(IconKind::Refresh),
        ButtonVariant::SubtleIcon,
        Radii::CONTROL,
        theme,
        dpi,
        scene.interaction.is_hovered("prog_refresh"),
        scene.interaction.is_keyboard_focused("prog_refresh"),
    )?;
    out.push_hit("prog_refresh", refresh_rect, HitAction::ProgressRefresh, "刷新会话进度");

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
        scene.interaction.is_hovered("prog_close"),
        scene.interaction.is_keyboard_focused("prog_close"),
    )?;
    out.push_hit("prog_close", close_rect, HitAction::Close, "关闭进度面板");

    draw_divider(ctx, target, shell.x + 12.0, shell.right() - 12.0, shell.y + header_h, theme, dpi)?;

    // -----------------------------------------------------------------------
    // Scrollable Content Viewport
    // -----------------------------------------------------------------------
    let footer_h = LayoutDimensions::FLYOUT_FOOTER_HEIGHT;
    let vp_rect = RectDip::new(
        shell.x + 12.0,
        shell.y + header_h + 8.0,
        shell.width - 24.0,
        (shell.height - header_h - footer_h - 16.0).max(40.0),
    );

    if let Some(fb) = &model.fallback {
        // 单屏 Fallback Card
        let card = RectDip::new(vp_rect.x, vp_rect.y, vp_rect.width, 214.0_f32.min(vp_rect.height));
        draw_card(ctx, target, card, theme, dpi, false, false)?;
        draw_rounded_box(
            ctx,
            target,
            RectDip::new(card.x + 12.0, card.y + 12.0, card.width - 24.0, 42.0),
            Radii::CONTROL,
            Some(theme.semantic.waiting.fill),
            Some((theme.semantic.waiting.border, hairline_width_dip(dpi))),
            dpi,
        )?;
        draw_icon(
            ctx,
            target,
            IconKind::AlertTriangle,
            card.x + 22.0,
            card.y + 25.0,
            16.0,
            theme.semantic.waiting.text,
            1.6,
        )?;
        draw_text(
            ctx,
            target,
            &fb.reason,
            80,
            RectDip::new(card.x + 44.0, card.y + 16.0, card.width - 62.0, 34.0),
            TypographyScale::BODY_SECONDARY,
            theme.semantic.waiting.text,
            TextAlign::Leading,
            TextVAlign::Center,
            true,
            true,
        )?;

        // 等宽定位信息块
        let info_rect = RectDip::new(card.x + 12.0, card.y + 64.0, card.width - 24.0, 56.0);
        draw_rounded_box(
            ctx,
            target,
            info_rect,
            Radii::CONTROL,
            Some(theme.palette.surface_tonal),
            Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
            dpi,
        )?;
        let line1 = format!("{}  ·  {}", fb.host_label, fb.project_display);
        let line2 = format!("会话短ID：#{}", fb.short_id);
        draw_text(
            ctx,
            target,
            &line1,
            64,
            RectDip::new(info_rect.x + 10.0, info_rect.y + 8.0, info_rect.width - 20.0, 18.0),
            TypographyScale::CODE_INLINE,
            theme.palette.ink_primary,
            TextAlign::Leading,
            TextVAlign::Center,
            false,
            true,
        )?;
        draw_text(
            ctx,
            target,
            &line2,
            40,
            RectDip::new(info_rect.x + 10.0, info_rect.y + 30.0, info_rect.width - 20.0, 18.0),
            TypographyScale::CODE_INLINE,
            theme.palette.ink_secondary,
            TextAlign::Leading,
            TextVAlign::Center,
            false,
            true,
        )?;

        // 操作按钮 2 行
        let btn_w = (card.width - 32.0) * 0.5;
        let row1_y = card.y + 132.0;
        let copy_rect = RectDip::new(card.x + 12.0, row1_y, btn_w, 30.0);
        let retry_rect = RectDip::new(copy_rect.right() + 8.0, row1_y, btn_w, 30.0);
        let copy_label = if fb.copied_recently { "已复制 ✓" } else { "复制定位信息" };
        draw_button(
            ctx,
            target,
            copy_rect,
            copy_label,
            Some(if fb.copied_recently { IconKind::CheckCircle } else { IconKind::Copy }),
            ButtonVariant::Primary,
            Radii::CONTROL,
            theme,
            dpi,
            scene.interaction.is_hovered("fb_copy"),
            scene.interaction.is_keyboard_focused("fb_copy"),
        )?;
        draw_button(
            ctx,
            target,
            retry_rect,
            "重试切窗",
            Some(IconKind::ExternalFocus),
            ButtonVariant::Tonal,
            Radii::CONTROL,
            theme,
            dpi,
            scene.interaction.is_hovered("fb_retry"),
            scene.interaction.is_keyboard_focused("fb_retry"),
        )?;

        let row2_y = row1_y + 38.0;
        let ack_rect = RectDip::new(card.x + 12.0, row2_y, btn_w, 28.0);
        let dismiss_rect = RectDip::new(ack_rect.right() + 8.0, row2_y, btn_w, 28.0);
        draw_button(
            ctx,
            target,
            ack_rect,
            "标记已看见",
            None,
            ButtonVariant::Ghost,
            Radii::CONTROL,
            theme,
            dpi,
            scene.interaction.is_hovered("fb_ack"),
            scene.interaction.is_keyboard_focused("fb_ack"),
        )?;
        draw_button(
            ctx,
            target,
            dismiss_rect,
            "移出列表",
            None,
            ButtonVariant::Danger,
            Radii::CONTROL,
            theme,
            dpi,
            scene.interaction.is_hovered("fb_dismiss"),
            scene.interaction.is_keyboard_focused("fb_dismiss"),
        )?;
        out.push_hit("fb_copy", copy_rect, HitAction::ProgressFallbackCopy, copy_label);
        out.push_hit("fb_retry", retry_rect, HitAction::ProgressFallbackRetry, "重试切窗");
        out.push_hit("fb_ack", ack_rect, HitAction::ProgressFallbackAck, "标记已看见");
        out.push_hit("fb_dismiss", dismiss_rect, HitAction::ProgressFallbackDismiss, "移出列表");
        out.scroll_content_height = card.height;
    } else if model.sessions.is_empty() {
        let empty = RectDip::new(vp_rect.x, vp_rect.y + 36.0, vp_rect.width, 96.0);
        draw_icon(
            ctx,
            target,
            IconKind::Sparkle,
            empty.x + (empty.width - 24.0) * 0.5,
            empty.y,
            24.0,
            theme.palette.accent_spark,
            1.5,
        )?;
        draw_text(
            ctx,
            target,
            "目前没有进行中的 AI 会话",
            40,
            RectDip::new(empty.x, empty.y + 32.0, empty.width, 20.0),
            TypographyScale::BODY_PRIMARY,
            theme.palette.ink_secondary,
            TextAlign::Center,
            TextVAlign::Center,
            false,
            false,
        )?;
        draw_text(
            ctx,
            target,
            "可在「设置 → 连接」中一键接入本机 Coding Agent",
            60,
            RectDip::new(empty.x, empty.y + 56.0, empty.width, 18.0),
            TypographyScale::CAPTION_META,
            theme.palette.ink_tertiary,
            TextAlign::Center,
            TextVAlign::Center,
            false,
            false,
        )?;
    } else {
        let card_h = 108.0;
        let gap = Spacing::SM;
        let total_h = (model.sessions.len() as f32) * card_h
            + ((model.sessions.len().saturating_sub(1)) as f32) * gap;
        let viewport = ScrollViewport::new(vp_rect, total_h, model.scroll_offset);
        out.scroll_content_height = total_h;
        let card_w = if viewport.is_scrollable() {
            vp_rect.width - 8.0
        } else {
            vp_rect.width
        };

        unsafe {
            target.PushAxisAlignedClip(&vp_rect.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
        }

        for (idx, item) in model.sessions.iter().enumerate() {
            let cy = vp_rect.y + (idx as f32) * (card_h + gap) - viewport.scroll_offset;
            let card = RectDip::new(vp_rect.x, cy, card_w, card_h);
            if card.bottom() < vp_rect.y - 4.0 || card.y > vp_rect.bottom() + 4.0 {
                continue;
            }
            let card_id = format!("session_{idx}");
            let is_waiting = matches!(item.phase, SessionPhaseBadge::WaitingInput);
            draw_card(
                ctx,
                target,
                card,
                theme,
                dpi,
                is_waiting,
                scene.interaction.is_hovered(&card_id),
            )?;

            // Row 1: 宿主胶囊 + 项目名 + 右对齐阶段徽标
            let host_w = ((item.host_label.chars().count() as f32) * 7.2 + 16.0).clamp(48.0, 88.0);
            let host_pill = RectDip::new(card.x + 10.0, card.y + 9.0, host_w, 19.0);
            draw_semantic_pill(
                ctx,
                target,
                host_pill,
                &item.host_label,
                theme.semantic.working,
                false,
                dpi,
            )?;

            let phase_tone = match item.phase {
                SessionPhaseBadge::WaitingInput => theme.semantic.waiting,
                SessionPhaseBadge::Working | SessionPhaseBadge::Thinking => theme.semantic.working,
                SessionPhaseBadge::Error => theme.semantic.critical,
            };
            let phase_pill = RectDip::new(card.right() - 64.0, card.y + 9.0, 54.0, 19.0);
            draw_semantic_pill(
                ctx,
                target,
                phase_pill,
                item.phase.label(),
                phase_tone,
                true,
                dpi,
            )?;

            let proj_x = host_pill.right() + 6.0;
            draw_text(
                ctx,
                target,
                &item.project_display,
                48,
                RectDip::new(proj_x, card.y + 8.0, (phase_pill.x - proj_x - 6.0).max(20.0), 20.0),
                TypographyScale::BODY_PRIMARY,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;

            // Row 2: Cascadia Mono 短 ID + 右对齐相对时间
            let short_text = format!("#{}", item.short_id);
            draw_text(
                ctx,
                target,
                &short_text,
                20,
                RectDip::new(card.x + 12.0, card.y + 30.0, 130.0, 16.0),
                TypographyScale::CODE_INLINE,
                theme.palette.ink_tertiary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;
            draw_text(
                ctx,
                target,
                &item.relative_age,
                16,
                RectDip::new(card.right() - 78.0, card.y + 30.0, 66.0, 16.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_tertiary,
                TextAlign::Trailing,
                TextVAlign::Center,
                false,
                true,
            )?;

            // Row 3: 最多 2 行脱敏摘要
            draw_text(
                ctx,
                target,
                &item.summary,
                140,
                RectDip::new(card.x + 12.0, card.y + 47.0, card.width - 24.0, 32.0),
                TypographyScale::BODY_SECONDARY,
                theme.palette.ink_secondary,
                TextAlign::Leading,
                TextVAlign::Top,
                true,
                true,
            )?;

            // Row 4: 内联操作行（切回宿主 / 已看 / 复制 / × 移出）
            let ay = card.bottom() - 29.0;
            let focus_id = format!("sess_focus_{idx}");
            let ack_id = format!("sess_ack_{idx}");
            let copy_id = format!("sess_copy_{idx}");
            let dismiss_id = format!("sess_dismiss_{idx}");

            let focus_rect = RectDip::new(card.x + 10.0, ay, 82.0, 23.0);
            let ack_rect = RectDip::new(focus_rect.right() + 6.0, ay, 46.0, 23.0);
            let copy_rect = RectDip::new(ack_rect.right() + 6.0, ay, 52.0, 23.0);
            let dismiss_rect = RectDip::new(card.right() - 32.0, ay, 22.0, 23.0);

            draw_button(
                ctx,
                target,
                focus_rect,
                "切回宿主",
                Some(IconKind::ExternalFocus),
                if is_waiting {
                    ButtonVariant::Primary
                } else {
                    ButtonVariant::Tonal
                },
                Radii::PILL,
                theme,
                dpi,
                scene.interaction.is_hovered(&focus_id),
                scene.interaction.is_keyboard_focused(&focus_id),
            )?;
            draw_button(
                ctx,
                target,
                ack_rect,
                "已看",
                None,
                ButtonVariant::Ghost,
                Radii::PILL,
                theme,
                dpi,
                scene.interaction.is_hovered(&ack_id),
                scene.interaction.is_keyboard_focused(&ack_id),
            )?;
            draw_button(
                ctx,
                target,
                copy_rect,
                if item.copied_recently { "已复制" } else { "复制" },
                None,
                ButtonVariant::Ghost,
                Radii::PILL,
                theme,
                dpi,
                scene.interaction.is_hovered(&copy_id),
                scene.interaction.is_keyboard_focused(&copy_id),
            )?;
            draw_button(
                ctx,
                target,
                dismiss_rect,
                "",
                Some(IconKind::Close),
                ButtonVariant::SubtleIcon,
                Radii::CONTROL,
                theme,
                dpi,
                scene.interaction.is_hovered(&dismiss_id),
                scene.interaction.is_keyboard_focused(&dismiss_id),
            )?;

            if card.y >= vp_rect.y - 10.0 && card.bottom() <= vp_rect.bottom() + 10.0 {
                out.push_hit(
                    focus_id,
                    focus_rect,
                    HitAction::ProgressFocusSession(item.selection_id.clone()),
                    format!("切回 {} · {}", item.host_label, item.project_display),
                );
                out.push_hit(
                    ack_id,
                    ack_rect,
                    HitAction::ProgressAckSession(item.selection_id.clone()),
                    "标记已看",
                );
                out.push_hit(
                    copy_id,
                    copy_rect,
                    HitAction::ProgressCopySession(item.selection_id.clone()),
                    "复制会话定位信息",
                );
                out.push_hit(
                    dismiss_id,
                    dismiss_rect,
                    HitAction::ProgressDismissSession(item.selection_id.clone()),
                    "移出会话列表",
                );
            }
        }

        unsafe {
            target.PopAxisAlignedClip();
        }
        draw_scrollbar(ctx, target, &viewport, theme)?;
    }

    // -----------------------------------------------------------------------
    // Sticky Footer (36 dip): Hotkey badge + 提醒记录 (N)
    // -----------------------------------------------------------------------
    let footer_y = shell.bottom() - footer_h;
    draw_divider(ctx, target, shell.x + 12.0, shell.right() - 12.0, footer_y, theme, dpi)?;

    let hk_rect = RectDip::new(shell.x + 12.0, footer_y + 8.0, 82.0, 20.0);
    draw_rounded_box(
        ctx,
        target,
        hk_rect,
        6.0,
        Some(theme.palette.surface_tonal),
        Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
        dpi,
    )?;
    draw_text(
        ctx,
        target,
        &model.hotkey_label,
        24,
        hk_rect,
        TypographyScale::CODE_INLINE,
        theme.palette.accent_primary,
        TextAlign::Center,
        TextVAlign::Center,
        false,
        false,
    )?;
    draw_text(
        ctx,
        target,
        "切回待答",
        16,
        RectDip::new(hk_rect.right() + 6.0, footer_y + 8.0, 70.0, 20.0),
        TypographyScale::CAPTION_META,
        theme.palette.ink_tertiary,
        TextAlign::Leading,
        TextVAlign::Center,
        false,
        false,
    )?;

    let rem_label = format!("提醒记录 ({})", model.reminder_count);
    let rem_rect = RectDip::new(shell.right() - 96.0, footer_y + 6.0, 84.0, 24.0);
    draw_button(
        ctx,
        target,
        rem_rect,
        &rem_label,
        None,
        ButtonVariant::SubtleIcon,
        Radii::CONTROL,
        theme,
        dpi,
        scene.interaction.is_hovered("prog_reminders"),
        scene.interaction.is_keyboard_focused("prog_reminders"),
    )?;
    out.push_hit(
        "prog_reminders",
        rem_rect,
        HitAction::ProgressOpenReminders,
        rem_label,
    );

    Ok(out)
}
