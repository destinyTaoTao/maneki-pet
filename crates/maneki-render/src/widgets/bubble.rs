//! Tier 1 — 表达 / 待答 / 告急气泡（`148–288 dip` + 左侧 `3 dip` 语义竖条 + 三联底栏 + 底部 `2 dip` 悬停暂停细线 + `8 dip` 圆润指针尖角）。

use crate::theme::LayoutDimensions;
use crate::widgets::{HitAction, PointDip, RectDip, UiRenderOutput, UiScene};
use crate::RenderResult;

/// 气泡语气分类（决定左侧 3 dip 语义条与操作色）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BubbleTone {
    /// 轻陪伴 / 表达（跟随角色主色 `accent_primary`）。
    Companion,
    /// 等待输入（琥珀色 `#B45309` / `#FBBF24`）。
    Waiting,
    /// 低额度 ≤10% 或异常告警（朱红色 `#C23B38` / `#F87171`）。
    Alert,
    /// 定时提醒（铃星金 `accent_spark`）。
    Reminder,
}

/// Tier 1 气泡视图模型。
#[derive(Debug, Clone, PartialEq)]
pub struct BubbleModel {
    pub tone: BubbleTone,
    /// 顶部来源标签（如 `"Codex · maneki-pet"` 或 `"订阅额度告急"`）。
    pub source_tag: String,
    /// 气泡正文（外部输入，渲染期强制纯文本清洗，最多 3 行省略）。
    pub body: String,
    /// 主操作按钮文案（如 `"切回宿主"` / `"查看用量"`），`None` 时隐藏底栏。
    pub primary_action_label: Option<String>,
    /// 次操作按钮文案（如 `"已看"`）。
    pub secondary_action_label: Option<String>,
    /// 右侧链接文案（如 `"另有 2 项"` 或 `"概览"`）。
    pub overflow_link_label: Option<String>,
    /// 底部自动收起倒计时细线进度 `[0.0, 1.0]`，`None` 表示不显示。
    pub countdown_progress: Option<f32>,
    /// 鼠标悬停或键盘聚焦期间暂停倒计时（细线微亮静止）。
    pub reading_paused: bool,
    /// 指针尖角相对气泡左缘的归一化位置 `[0.18, 0.82]`（默认 `0.5`）。
    pub tail_ratio: f32,
}

impl BubbleModel {
    pub fn has_footer(&self) -> bool {
        self.primary_action_label.is_some()
            || self.secondary_action_label.is_some()
            || self.overflow_link_label.is_some()
    }

    /// 预估气泡逻辑尺寸（宽 `148–288 dip`，高 `52–176 dip + 8 dip` 指针尖角）。
    pub fn logical_size(&self) -> (f32, f32) {
        let width = if self.has_footer() {
            LayoutDimensions::BUBBLE_MAX_WIDTH
        } else {
            let est = 52.0 + (self.body.chars().count().min(36) as f32) * 8.0;
            est.clamp(
                LayoutDimensions::BUBBLE_MIN_WIDTH,
                LayoutDimensions::BUBBLE_MAX_WIDTH,
            )
        };
        let approx_lines = ((self.body.chars().count() as f32 * 13.0) / (width - 36.0))
            .ceil()
            .clamp(1.0, 3.0);
        let body_h = approx_lines * 19.0;
        let footer_h = if self.has_footer() { 34.0 } else { 0.0 };
        let card_h = (12.0 + 20.0 + 4.0 + body_h + footer_h + 12.0).clamp(56.0, 176.0);
        (width, card_h + LayoutDimensions::BUBBLE_TAIL_HEIGHT)
    }
}

#[cfg(windows)]
pub fn render_bubble(
    ctx: &crate::d2d::RenderContext,
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    scene: &UiScene,
    model: &BubbleModel,
    origin: PointDip,
    dpi: u32,
) -> RenderResult<UiRenderOutput> {
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_END_CLOSED,
    };

    use crate::d2d::{hairline_width_dip, TextAlign, TextVAlign};
    use crate::icons::{draw_icon, IconKind};
    use crate::theme::{Radii, TextStyleSpec, TypographyScale};
    use crate::widgets::primitives::{
        draw_button, draw_rounded_box, draw_soft_shadow, draw_text, rounded, sanitize_ui_text,
        snapped_stroke_rect, vec2, ButtonVariant,
    };
    use crate::RenderError;

    let theme = &scene.theme;
    let width = if model.has_footer() {
        LayoutDimensions::BUBBLE_MAX_WIDTH
    } else {
        let (bw, _) = ctx.measure_text(
            &sanitize_ui_text(&model.body, 180),
            TypographyScale::BODY_PRIMARY,
            LayoutDimensions::BUBBLE_MAX_WIDTH - 36.0,
            true,
        )?;
        (bw + 44.0).clamp(
            LayoutDimensions::BUBBLE_MIN_WIDTH,
            LayoutDimensions::BUBBLE_MAX_WIDTH,
        )
    };

    let clean_body = sanitize_ui_text(&model.body, 180);
    let (_, measured_body_h) =
        ctx.measure_text(&clean_body, TypographyScale::BODY_PRIMARY, width - 34.0, true)?;
    let body_h = measured_body_h.clamp(19.0, 58.0); // 最多 3 行 (3 × 19 dip)
    let footer_h = if model.has_footer() { 34.0 } else { 0.0 };
    let card_h = (10.0 + 20.0 + 4.0 + body_h + footer_h + 12.0).clamp(56.0, 176.0);
    let tail_h = LayoutDimensions::BUBBLE_TAIL_HEIGHT;
    let total_h = card_h + tail_h;

    let card_rect = RectDip::new(origin.x, origin.y, width, card_h);

    // 柔和多层投影
    draw_soft_shadow(ctx, target, card_rect, Radii::BUBBLE, theme.palette.shadow_ambient)?;

    let tone_bar_color = match model.tone {
        BubbleTone::Companion => theme.palette.accent_primary,
        BubbleTone::Waiting => theme.semantic.waiting.text,
        BubbleTone::Alert => theme.semantic.critical.text,
        BubbleTone::Reminder => theme.palette.accent_spark,
    };
    let border_color = match model.tone {
        BubbleTone::Waiting => theme.semantic.waiting.border,
        BubbleTone::Alert => theme.semantic.critical.border,
        _ => theme.palette.border_outer,
    };

    // 主气泡圆角卡片
    draw_rounded_box(
        ctx,
        target,
        card_rect,
        Radii::BUBBLE,
        Some(theme.palette.surface_flyout_opaque),
        Some((border_color, hairline_width_dip(dpi))),
        dpi,
    )?;

    // 圆润 D2D 贝塞尔指针尖角（向上覆写 2.2 dip 消除底部衔接细线）
    let tail_cx = card_rect.x + card_rect.width * model.tail_ratio.clamp(0.18, 0.82);
    let tail_y0 = card_rect.bottom() - 2.2;
    let tail_tip_y = card_rect.bottom() + tail_h - 0.5;
    unsafe {
        let tail_geom = ctx
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| RenderError::from_win("BubbleTail::CreatePathGeometry", e))?;
        let sink = tail_geom
            .Open()
            .map_err(|e| RenderError::from_win("BubbleTail::Open", e))?;
        sink.BeginFigure(vec2(tail_cx - 9.5, tail_y0), D2D1_FIGURE_BEGIN_FILLED);
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: vec2(tail_cx - 3.6, card_rect.bottom() + 0.5),
            point2: vec2(tail_cx - 2.2, tail_tip_y),
            point3: vec2(tail_cx, tail_tip_y),
        });
        sink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: vec2(tail_cx + 2.2, tail_tip_y),
            point2: vec2(tail_cx + 3.6, card_rect.bottom() + 0.5),
            point3: vec2(tail_cx + 9.5, tail_y0),
        });
        sink.EndFigure(D2D1_FIGURE_END_CLOSED);
        sink.Close()
            .map_err(|e| RenderError::from_win("BubbleTail::Close", e))?;

        let fill_b = ctx.solid_brush(target, theme.palette.surface_flyout_opaque)?;
        let stroke_b = ctx.solid_brush(target, border_color)?;
        target.FillGeometry(&tail_geom, &fill_b, None);
        let tail_outline = ctx
            .d2d_factory
            .CreatePathGeometry()
            .map_err(|e| RenderError::from_win("BubbleTailOutline", e))?;
        let osink = tail_outline
            .Open()
            .map_err(|e| RenderError::from_win("BubbleTailOutline::Open", e))?;
        osink.BeginFigure(
            vec2(tail_cx - 8.6, card_rect.bottom() - 0.5),
            windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_BEGIN_HOLLOW,
        );
        osink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: vec2(tail_cx - 3.6, card_rect.bottom() + 0.5),
            point2: vec2(tail_cx - 2.2, tail_tip_y),
            point3: vec2(tail_cx, tail_tip_y),
        });
        osink.AddBezier(&D2D1_BEZIER_SEGMENT {
            point1: vec2(tail_cx + 2.2, tail_tip_y),
            point2: vec2(tail_cx + 3.6, card_rect.bottom() + 0.5),
            point3: vec2(tail_cx + 8.6, card_rect.bottom() - 0.5),
        });
        osink.EndFigure(windows::Win32::Graphics::Direct2D::Common::D2D1_FIGURE_END_OPEN);
        osink.Close()
            .map_err(|e| RenderError::from_win("BubbleTailOutline::Close", e))?;
        target.DrawGeometry(&tail_outline, &stroke_b, hairline_width_dip(dpi), &ctx.round_stroke);
    }

    // 左侧 3 dip 垂直语义色条（12 dip 上下内收，全圆角）
    let bar_rect = RectDip::new(card_rect.x + 8.0, card_rect.y + 12.0, 3.0, (card_rect.height - 24.0).max(16.0));
    draw_rounded_box(ctx, target, bar_rect, Radii::PILL, Some(tone_bar_color), None, dpi)?;

    // 顶部来源标签 + 右上角 20×20 圆形关闭按钮
    let content_x = card_rect.x + 18.0;
    let content_w = card_rect.width - 28.0;
    let header_rect = RectDip::new(content_x, card_rect.y + 10.0, content_w - 24.0, 20.0);
    let tag_spec = TextStyleSpec {
        size_dip: 11.5,
        weight: 600,
        line_height_dip: 16.0,
        family: crate::theme::FontFamilyRole::UiSans,
        tabular_numerals: true,
    };
    draw_text(
        ctx,
        target,
        &model.source_tag,
        48,
        header_rect,
        tag_spec,
        tone_bar_color,
        TextAlign::Leading,
        TextVAlign::Center,
        false,
        true,
    )?;

    let close_rect = RectDip::new(card_rect.right() - 28.0, card_rect.y + 9.0, 20.0, 20.0);
    let close_hovered = scene.interaction.is_hovered("bubble_close");
    if close_hovered {
        draw_rounded_box(
            ctx,
            target,
            close_rect,
            Radii::PILL,
            Some(theme.palette.surface_hover),
            None,
            dpi,
        )?;
    }
    draw_icon(
        ctx,
        target,
        IconKind::Close,
        close_rect.x + 4.5,
        close_rect.y + 4.5,
        11.0,
        if close_hovered {
            theme.palette.ink_primary
        } else {
            theme.palette.ink_tertiary
        },
        1.5,
    )?;

    // 正文（13 dip Medium，最多 3 行省略）
    let body_rect = RectDip::new(content_x, card_rect.y + 32.0, content_w, body_h + 2.0);
    draw_text(
        ctx,
        target,
        &clean_body,
        180,
        body_rect,
        TypographyScale::BODY_PRIMARY,
        theme.palette.ink_primary,
        TextAlign::Leading,
        TextVAlign::Top,
        true,
        true,
    )?;

    let mut out = UiRenderOutput::new(width, total_h);
    out.push_hit(
        "bubble_body",
        card_rect,
        if model.has_footer() {
            HitAction::BubbleFocusHost
        } else {
            HitAction::Close
        },
        format!("{}：{}", model.source_tag, clean_body),
    );
    out.push_hit("bubble_close", close_rect, HitAction::Close, "关闭气泡");

    // 待答 / 告急三联底栏（切回宿主 / 已看 / 另有 N 项）
    if model.has_footer() {
        let fy = card_rect.bottom() - 36.0;
        let mut cursor_x = content_x;
        if let Some(primary) = &model.primary_action_label {
            let pw = ((primary.chars().count() as f32) * 12.5 + 32.0).clamp(72.0, 112.0);
            let prect = RectDip::new(cursor_x, fy, pw, 26.0);
            draw_button(
                ctx,
                target,
                prect,
                primary,
                Some(IconKind::ExternalFocus),
                ButtonVariant::Primary,
                Radii::PILL,
                theme,
                dpi,
                scene.interaction.is_hovered("bubble_primary"),
                scene.interaction.is_keyboard_focused("bubble_primary"),
            )?;
            out.push_hit(
                "bubble_primary",
                prect,
                HitAction::BubbleFocusHost,
                primary.clone(),
            );
            cursor_x += pw + 6.0;
        }
        if let Some(secondary) = &model.secondary_action_label {
            let sw = ((secondary.chars().count() as f32) * 12.0 + 22.0).clamp(48.0, 76.0);
            let srect = RectDip::new(cursor_x, fy, sw, 26.0);
            draw_button(
                ctx,
                target,
                srect,
                secondary,
                None,
                ButtonVariant::Ghost,
                Radii::PILL,
                theme,
                dpi,
                scene.interaction.is_hovered("bubble_ack"),
                scene.interaction.is_keyboard_focused("bubble_ack"),
            )?;
            out.push_hit(
                "bubble_ack",
                srect,
                HitAction::BubbleAck,
                secondary.clone(),
            );
        }
        if let Some(overflow) = &model.overflow_link_label {
            let ow = 68.0;
            let orect = RectDip::new(card_rect.right() - 10.0 - ow, fy, ow, 26.0);
            draw_text(
                ctx,
                target,
                overflow,
                16,
                orect,
                TypographyScale::CAPTION_META,
                if scene.interaction.is_hovered("bubble_overflow") {
                    theme.palette.accent_primary
                } else {
                    theme.palette.ink_secondary
                },
                TextAlign::Trailing,
                TextVAlign::Center,
                false,
                true,
            )?;
            out.push_hit(
                "bubble_overflow",
                orect,
                HitAction::BubbleOpenOverview,
                overflow.clone(),
            );
        }
    }

    // 底部 2 dip 悬停暂停倒计时细线
    if let Some(progress) = model.countdown_progress {
        let p = progress.clamp(0.0, 1.0);
        let track_x = card_rect.x + 16.0;
        let track_w = (card_rect.width - 32.0).max(16.0);
        let track_y = card_rect.bottom() - 4.0;
        let track_rect = RectDip::new(track_x, track_y, track_w, 2.0);
        let track_b = ctx.solid_brush(target, theme.palette.border_subtle.with_alpha(0.55))?;
        let active_alpha = if model.reading_paused { 0.95 } else { 0.55 };
        let fill_b = ctx.solid_brush(target, tone_bar_color.with_alpha(active_alpha))?;
        unsafe {
            target.FillRoundedRectangle(&rounded(track_rect, Radii::PILL), &track_b);
            if p > 0.01 {
                let fill_rect = RectDip::new(track_x, track_y, track_w * p, 2.0);
                target.FillRoundedRectangle(&rounded(fill_rect, Radii::PILL), &fill_b);
            }
        }
    }

    // 保持未使用的 snapped_stroke_rect 导入警告为零的防线（由 draw_rounded_box 使用）
    let _ = snapped_stroke_rect;

    Ok(out)
}
