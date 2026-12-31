//! 「笺纸星阁」复用 Direct2D 控件图元：纸笺外壳、柔和多层投影、半像素描边、按钮、开关、燃料进度条、焦点环。

use maneki_core::security::sanitize_plain_text;

/// 渲染前强制清洗所有外部文本：剥离控制与 bidi 覆盖字符并限制长度。
pub fn sanitize_ui_text(text: &str, max_chars: usize) -> String {
    sanitize_plain_text(text, max_chars)
}

/// 按钮视觉样式等级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ButtonVariant {
    Primary,
    Tonal,
    Ghost,
    Danger,
    SubtleIcon,
}

/// 燃料条健康配色状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FuelBarTone {
    Healthy,
    Warning,
    Critical,
    Stale,
}

impl FuelBarTone {
    /// 按剩余百分比（0..=100）与过期标记确定标准燃料条配色。
    pub fn from_remaining_percent(remaining_pct: f32, is_stale: bool) -> Self {
        if is_stale {
            Self::Stale
        } else if remaining_pct <= 10.0 {
            Self::Critical
        } else if remaining_pct <= 25.0 {
            Self::Warning
        } else {
            Self::Healthy
        }
    }
}

/// 将已流逝时间比例 `elapsed_ratio ∈ [0, 1]` 换算为剩余燃料坐标系下的预期剩余标尺位置（`1.0 - elapsed`）。
///
/// 当燃料条显示剩余比例（`100% -> 0%`）时，标尺与燃料条共享同一坐标系：
/// 燃料条 `>=` 标尺代表余量充裕；燃料条 `<` 标尺代表消耗快于时间推进。
#[inline]
pub fn expected_remaining_tick_ratio(elapsed_ratio: f32) -> f32 {
    (1.0 - elapsed_ratio.clamp(0.0, 1.0)).clamp(0.0, 1.0)
}

#[cfg(windows)]
pub use native::*;

#[cfg(windows)]
mod native {
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_GRADIENT_STOP, D2D_RECT_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        ID2D1RenderTarget, D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
        D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_DRAW_TEXT_OPTIONS_CLIP, D2D1_ELLIPSE,
        D2D1_EXTEND_MODE_CLAMP, D2D1_GAMMA_2_2, D2D1_LAYER_OPTIONS_NONE, D2D1_LAYER_PARAMETERS,
        D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES, D2D1_ROUNDED_RECT,
    };
    use windows_numerics::{Matrix3x2, Vector2};

    use super::{sanitize_ui_text, ButtonVariant, FuelBarTone};
    use crate::atlas::DecodedPortrait;
    use crate::d2d::{
        hairline_width_dip, snap_half_pixel, snap_pixel, RenderContext, TextAlign, TextVAlign,
    };
    use crate::icons::{draw_icon, IconKind};
    use crate::theme::{
        Color, Radii, SemanticTone, Spacing, TextStyleSpec, ThemeTokens, TypeRole, TypographyScale,
    };
    use crate::widgets::{EditFrameRect, RectDip, ScrollViewport};
    use crate::{RenderError, RenderResult};

    #[inline]
    pub fn vec2(x: f32, y: f32) -> Vector2 {
        Vector2 { X: x, Y: y }
    }

    #[inline]
    pub fn rounded(rect: RectDip, radius: f32) -> D2D1_ROUNDED_RECT {
        let r = radius.min(rect.width * 0.5).min(rect.height * 0.5).max(0.0);
        D2D1_ROUNDED_RECT {
            rect: rect.to_d2d(),
            radiusX: r,
            radiusY: r,
        }
    }

    /// 吸附 1px 描边矩形中心至物理半像素，消除 100%–200% DPI 下的细边框发虚。
    pub fn snapped_stroke_rect(rect: RectDip, dpi: u32) -> RectDip {
        let left = snap_half_pixel(rect.x, dpi);
        let top = snap_half_pixel(rect.y, dpi);
        let right = snap_half_pixel(rect.right() - hairline_width_dip(dpi), dpi).max(left);
        let bottom = snap_half_pixel(rect.bottom() - hairline_width_dip(dpi), dpi).max(top);
        RectDip::new(left, top, right - left, bottom - top)
    }

    /// 柔和多层扩散阴影（无锯齿，零 `CreateRoundRectRgn`）。
    pub fn draw_soft_shadow(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        radius: f32,
        shadow_color: Color,
    ) -> RenderResult<()> {
        let passes = [
            (0.0_f32, 1.5_f32, 1.0_f32, 0.36_f32),
            (0.0, 3.0, 2.5, 0.28),
            (0.0, 5.0, 4.5, 0.18),
            (0.0, 7.0, 6.5, 0.10),
        ];
        for (dx, dy, spread, weight) in passes {
            let r = RectDip::new(
                rect.x - spread + dx,
                rect.y - spread * 0.4 + dy,
                rect.width + spread * 2.0,
                rect.height + spread * 1.4,
            );
            let brush = ctx.solid_brush(target, shadow_color.with_alpha(shadow_color.a * weight))?;
            // SAFETY: 合法圆角矩形与同目标创建的实色画刷。
            unsafe {
                target.FillRoundedRectangle(&rounded(r, radius + spread * 0.7), &brush);
            }
        }
        Ok(())
    }

    /// 绘制 Tier 3「笺纸星阁」面板外壳（纸笺渐变底衬 + 顶部 1px 内光泽线 + 半像素外描边）。
    pub fn draw_flyout_shell(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        theme: &ThemeTokens,
        dpi: u32,
        draw_shadow: bool,
    ) -> RenderResult<()> {
        if draw_shadow {
            draw_soft_shadow(ctx, target, rect, Radii::FLYOUT, theme.palette.shadow_ambient)?;
        }

        // 细微纸笺竖向渐变，营造手账温润质感而非死白/死黑方块。
        let top_col = theme.palette.surface_flyout_opaque;
        let bottom_col = theme
            .palette
            .surface_flyout_opaque
            .lerp(theme.palette.surface_tonal, if theme.is_dark() { 0.18 } else { 0.28 });
        let stops = [
            D2D1_GRADIENT_STOP {
                position: 0.0,
                color: top_col.to_d2d(),
            },
            D2D1_GRADIENT_STOP {
                position: 1.0,
                color: bottom_col.to_d2d(),
            },
        ];
        // SAFETY: 在有效渲染目标上创建渐变画刷与描边绘制。
        unsafe {
            let collection = target
                .CreateGradientStopCollection(&stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)
                .map_err(|e| RenderError::from_win("CreateGradientStopCollection", e))?;
            let grad = target
                .CreateLinearGradientBrush(
                    &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES {
                        startPoint: vec2(rect.x, rect.y),
                        endPoint: vec2(rect.x, rect.bottom()),
                    },
                    None,
                    &collection,
                )
                .map_err(|e| RenderError::from_win("CreateLinearGradientBrush", e))?;
            target.FillRoundedRectangle(&rounded(rect, Radii::FLYOUT), &grad);

            // 顶部 1px 内高光光泽线（纸笺上缘微光）。
            let sheen_brush = ctx.solid_brush(target, theme.palette.border_sheen)?;
            let sheen_y = snap_half_pixel(rect.y + 1.0, dpi);
            target.DrawLine(
                vec2(rect.x + Radii::FLYOUT, sheen_y),
                vec2(rect.right() - Radii::FLYOUT, sheen_y),
                &sheen_brush,
                hairline_width_dip(dpi),
                None,
            );

            // 物理半像素吸附外边框。
            let border_brush = ctx.solid_brush(target, theme.palette.border_outer)?;
            target.DrawRoundedRectangle(
                &rounded(snapped_stroke_rect(rect, dpi), Radii::FLYOUT),
                &border_brush,
                hairline_width_dip(dpi),
                None,
            );
        }
        Ok(())
    }

    /// 绘制标准 `12 dip` 圆角卡片（支持高亮激活框）。
    pub fn draw_card(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        theme: &ThemeTokens,
        dpi: u32,
        active: bool,
        hovered: bool,
    ) -> RenderResult<()> {
        let fill = if active {
            theme
                .palette
                .surface_card
                .lerp(theme.palette.surface_tonal, if theme.is_dark() { 0.45 } else { 0.35 })
        } else if hovered {
            theme
                .palette
                .surface_card
                .lerp(theme.palette.surface_hover, 0.35)
        } else {
            theme.palette.surface_card
        };
        let border = if active {
            theme.palette.accent_primary
        } else {
            theme.palette.border_subtle
        };
        let stroke_w = if active {
            1.5
        } else {
            hairline_width_dip(dpi)
        };
        let fill_brush = ctx.solid_brush(target, fill)?;
        let border_brush = ctx.solid_brush(target, border)?;
        // SAFETY: 合法圆角矩形填充与描边。
        unsafe {
            target.FillRoundedRectangle(&rounded(rect, Radii::CARD), &fill_brush);
            target.DrawRoundedRectangle(
                &rounded(snapped_stroke_rect(rect, dpi), Radii::CARD),
                &border_brush,
                stroke_w,
                None,
            );
        }
        Ok(())
    }

    /// 绘制通用填充+描边圆角矩形。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_rounded_box(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        radius: f32,
        fill: Option<Color>,
        border: Option<(Color, f32)>,
        dpi: u32,
    ) -> RenderResult<()> {
        unsafe {
            if let Some(c) = fill {
                let b = ctx.solid_brush(target, c)?;
                target.FillRoundedRectangle(&rounded(rect, radius), &b);
            }
            if let Some((c, w)) = border {
                let b = ctx.solid_brush(target, c)?;
                let stroke_rect = if (w - hairline_width_dip(dpi)).abs() < 0.25 || w <= 1.1 {
                    snapped_stroke_rect(rect, dpi)
                } else {
                    rect.inset(w * 0.5, w * 0.5)
                };
                target.DrawRoundedRectangle(&rounded(stroke_rect, radius), &b, w, None);
            }
        }
        Ok(())
    }

    /// 绘制纯文本（内置控制/bidi 清洗与 DirectWrite `tnum` 支持）。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        raw_text: &str,
        max_chars: usize,
        rect: RectDip,
        spec: TextStyleSpec,
        color: Color,
        align: TextAlign,
        valign: TextVAlign,
        wrap: bool,
        ellipsis: bool,
    ) -> RenderResult<()> {
        let clean = sanitize_ui_text(raw_text, max_chars);
        if clean.is_empty() || rect.width <= 1.0 || rect.height <= 1.0 {
            return Ok(());
        }
        let layout = ctx.create_text_layout(
            &clean,
            spec,
            rect.width,
            rect.height,
            align,
            valign,
            wrap,
            ellipsis,
        )?;
        let brush = ctx.solid_brush(target, color)?;
        // SAFETY: 在目标裁剪区域内绘制已清洗纯文本布局。
        unsafe {
            target.DrawTextLayout(
                vec2(rect.x, rect.y),
                &layout,
                &brush,
                D2D1_DRAW_TEXT_OPTIONS_CLIP,
            );
        }
        Ok(())
    }

    /// 精确测量语义胶囊所需宽度（避免任何标签出现意外省略号）。
    pub fn measure_pill_width(
        ctx: &RenderContext,
        text: &str,
        dot: bool,
        min_w: f32,
        max_w: f32,
    ) -> RenderResult<f32> {
        let (tw, _) = ctx.measure_text(
            &sanitize_ui_text(text, 40),
            TypographyScale::spec(TypeRole::BadgeLabel),
            max_w,
            false,
        )?;
        let extra = if dot { 24.0 } else { 16.0 };
        Ok((tw + extra).ceil().clamp(min_w, max_w))
    }

    /// 绘制语义状态胶囊徽章（`999 dip` 圆角，可选前置状态圆点）。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_semantic_pill(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        text: &str,
        tone: SemanticTone,
        dot: bool,
        dpi: u32,
    ) -> RenderResult<()> {
        draw_rounded_box(
            ctx,
            target,
            rect,
            Radii::PILL,
            Some(tone.fill),
            Some((tone.border, hairline_width_dip(dpi))),
            dpi,
        )?;
        let text_rect = if dot {
            let dot_brush = ctx.solid_brush(target, tone.text)?;
            unsafe {
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: vec2(rect.x + 8.5, rect.y + rect.height * 0.5),
                        radiusX: 2.6,
                        radiusY: 2.6,
                    },
                    &dot_brush,
                );
            }
            RectDip::new(rect.x + 14.5, rect.y, (rect.width - 20.5).max(1.0), rect.height)
        } else {
            rect.inset(6.0, 0.0)
        };
        draw_text(
            ctx,
            target,
            text,
            40,
            text_rect,
            TypographyScale::spec(TypeRole::BadgeLabel),
            tone.text,
            if dot { TextAlign::Leading } else { TextAlign::Center },
            TextVAlign::Center,
            false,
            true,
        )
    }

    /// 绘制键盘专属焦点环（`2.0 dip` 描边，`1.5 dip` 外偏移）。
    pub fn draw_focus_ring(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        radius: f32,
        theme: &ThemeTokens,
    ) -> RenderResult<()> {
        let ring = rect.outset(Spacing::FOCUS_RING_OFFSET);
        let brush = ctx.solid_brush(target, theme.semantic.focus_ring)?;
        // SAFETY: 合法圆角矩形描边。
        unsafe {
            target.DrawRoundedRectangle(
                &rounded(ring, radius + Spacing::FOCUS_RING_OFFSET),
                &brush,
                Spacing::FOCUS_RING_WIDTH,
                None,
            );
        }
        Ok(())
    }

    /// 绘制按钮控件（支持前/后置图标、状态悬停与键盘焦点环）。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_button(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        label: &str,
        icon: Option<IconKind>,
        variant: ButtonVariant,
        radius: f32,
        theme: &ThemeTokens,
        dpi: u32,
        hovered: bool,
        focused: bool,
    ) -> RenderResult<()> {
        draw_button_ex(
            ctx, target, rect, label, icon, false, variant, radius, theme, dpi, hovered, focused,
        )
    }

    /// 绘制按钮控件扩展版（支持 `trailing_icon = true` 将箭头图标置于文字右侧）。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_button_ex(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        label: &str,
        icon: Option<IconKind>,
        trailing_icon: bool,
        variant: ButtonVariant,
        radius: f32,
        theme: &ThemeTokens,
        dpi: u32,
        hovered: bool,
        focused: bool,
    ) -> RenderResult<()> {
        let (fill, fg, border) = match variant {
            ButtonVariant::Primary => (
                Some(if hovered {
                    theme.palette.accent_strong
                } else {
                    theme.palette.accent_primary
                }),
                theme.palette.accent_on,
                None,
            ),
            ButtonVariant::Tonal => (
                Some(if hovered {
                    theme.palette.surface_hover
                } else {
                    theme.palette.surface_tonal
                }),
                theme.palette.accent_primary,
                Some((theme.palette.border_outer.with_alpha(0.35), hairline_width_dip(dpi))),
            ),
            ButtonVariant::Ghost => (
                if hovered {
                    Some(theme.palette.surface_hover.with_alpha(0.65))
                } else {
                    Some(theme.palette.surface_card.with_alpha(0.65))
                },
                theme.palette.ink_secondary,
                Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
            ),
            ButtonVariant::Danger => (
                Some(if hovered {
                    theme.semantic.critical.fill.with_alpha(0.24)
                } else {
                    theme.semantic.critical.fill
                }),
                theme.semantic.critical.text,
                Some((theme.semantic.critical.border, hairline_width_dip(dpi))),
            ),
            ButtonVariant::SubtleIcon => (
                if hovered {
                    Some(theme.palette.surface_hover)
                } else {
                    None
                },
                if hovered {
                    theme.palette.ink_primary
                } else {
                    theme.palette.ink_secondary
                },
                None,
            ),
        };

        draw_rounded_box(ctx, target, rect, radius, fill, border, dpi)?;

        match (icon, label.is_empty()) {
            (Some(ic), true) => {
                let icon_size = (rect.height * 0.54).clamp(12.0, 16.0);
                draw_icon(
                    ctx,
                    target,
                    ic,
                    rect.x + (rect.width - icon_size) * 0.5,
                    rect.y + (rect.height - icon_size) * 0.5,
                    icon_size,
                    fg,
                    1.5,
                )?;
            }
            (Some(ic), false) => {
                let icon_size = 13.0;
                let spec = TextStyleSpec {
                    size_dip: 12.0,
                    weight: if matches!(variant, ButtonVariant::Primary) { 600 } else { 500 },
                    line_height_dip: 16.0,
                    family: crate::theme::FontFamilyRole::UiSans,
                    tabular_numerals: true,
                };
                let (tw, _) = ctx.measure_text(label, spec, rect.width - 24.0, false)?;
                let gap = 5.0;
                let total_w = (icon_size + gap + tw).min(rect.width - 12.0);
                let start_x = rect.x + (rect.width - total_w) * 0.5;
                if trailing_icon {
                    let text_w = (total_w - icon_size - gap).max(1.0);
                    draw_text(
                        ctx,
                        target,
                        label,
                        48,
                        RectDip::new(start_x, rect.y, text_w + 2.0, rect.height),
                        spec,
                        fg,
                        TextAlign::Leading,
                        TextVAlign::Center,
                        false,
                        true,
                    )?;
                    draw_icon(
                        ctx,
                        target,
                        ic,
                        start_x + text_w + gap,
                        rect.y + (rect.height - icon_size) * 0.5,
                        icon_size,
                        fg,
                        1.5,
                    )?;
                } else {
                    draw_icon(
                        ctx,
                        target,
                        ic,
                        start_x,
                        rect.y + (rect.height - icon_size) * 0.5,
                        icon_size,
                        fg,
                        1.5,
                    )?;
                    draw_text(
                        ctx,
                        target,
                        label,
                        48,
                        RectDip::new(
                            start_x + icon_size + gap,
                            rect.y,
                            (rect.right() - (start_x + icon_size + gap) - 4.0).max(1.0),
                            rect.height,
                        ),
                        spec,
                        fg,
                        TextAlign::Leading,
                        TextVAlign::Center,
                        false,
                        true,
                    )?;
                }
            }
            (None, false) => {
                let spec = TextStyleSpec {
                    size_dip: 12.0,
                    weight: if matches!(variant, ButtonVariant::Primary) { 600 } else { 500 },
                    line_height_dip: 16.0,
                    family: crate::theme::FontFamilyRole::UiSans,
                    tabular_numerals: true,
                };
                draw_text(
                    ctx,
                    target,
                    label,
                    48,
                    rect.inset(6.0, 0.0),
                    spec,
                    fg,
                    TextAlign::Center,
                    TextVAlign::Center,
                    false,
                    true,
                )?;
            }
            (None, true) => {}
        }

        if focused {
            draw_focus_ring(ctx, target, rect, radius, theme)?;
        }
        Ok(())
    }

    /// 绘制真实 Direct2D 拨动开关（`34×20 dip` 胶囊轨道 + `14 dip` 圆形滑块）。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_toggle_switch(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        x: f32,
        y: f32,
        checked: bool,
        theme: &ThemeTokens,
        dpi: u32,
        hovered: bool,
        focused: bool,
    ) -> RenderResult<RectDip> {
        let rect = RectDip::new(x, y, 34.0, 20.0);
        let track_fill = if checked {
            if hovered {
                theme.palette.accent_strong
            } else {
                theme.palette.accent_primary
            }
        } else if theme.is_dark() {
            Color::rgba8(255, 255, 255, if hovered { 0.22 } else { 0.16 })
        } else {
            theme.palette.border_subtle.lerp(theme.palette.ink_tertiary, if hovered { 0.35 } else { 0.20 })
        };
        draw_rounded_box(
            ctx,
            target,
            rect,
            Radii::PILL,
            Some(track_fill),
            if checked {
                None
            } else {
                Some((theme.palette.border_outer.with_alpha(0.35), hairline_width_dip(dpi)))
            },
            dpi,
        )?;

        let thumb_cx = if checked { rect.x + 24.0 } else { rect.x + 10.0 };
        let thumb_cy = rect.y + 10.0;
        let shadow_b = ctx.solid_brush(target, theme.palette.shadow_ambient.with_alpha(0.24))?;
        let thumb_col = if checked {
            theme.palette.accent_on
        } else {
            Color::hex(0xFFFFFF)
        };
        let thumb_b = ctx.solid_brush(target, thumb_col)?;
        unsafe {
            target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: vec2(thumb_cx, thumb_cy + 0.8),
                    radiusX: 7.2,
                    radiusY: 7.2,
                },
                &shadow_b,
            );
            target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: vec2(thumb_cx, thumb_cy),
                    radiusX: 7.0,
                    radiusY: 7.0,
                },
                &thumb_b,
            );
        }
        if focused {
            draw_focus_ring(ctx, target, rect, Radii::PILL, theme)?;
        }
        Ok(rect)
    }

    /// 绘制 Direct2D 燃料进度条（`6 dip` 圆角槽 + 语义填充 + 可选 `2 px` 预期剩余垂直标尺）。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_fuel_gauge(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        fill_ratio: f32,
        tone: FuelBarTone,
        expected_remaining_tick_ratio: Option<f32>,
        theme: &ThemeTokens,
        dpi: u32,
    ) -> RenderResult<()> {
        let ratio = fill_ratio.clamp(0.0, 1.0);
        let track_color = if theme.is_dark() {
            Color::rgba8(255, 255, 255, 0.10)
        } else {
            theme.palette.surface_tonal
        };
        draw_rounded_box(ctx, target, rect, Radii::PILL, Some(track_color), None, dpi)?;

        let fill_color = match tone {
            FuelBarTone::Healthy => theme.palette.accent_primary,
            FuelBarTone::Warning => theme.semantic.quota_warn_bar,
            FuelBarTone::Critical => theme.semantic.critical.text,
            FuelBarTone::Stale => theme.semantic.quota_stale_bar,
        };

        if ratio > 0.005 {
            let fill_w = (rect.width * ratio).max(rect.height).min(rect.width);
            let fill_rect = RectDip::new(rect.x, rect.y, fill_w, rect.height);
            draw_rounded_box(ctx, target, fill_rect, Radii::PILL, Some(fill_color), None, dpi)?;

            // 过期读数叠加细斜纹以在色弱场景下仍明确区分。
            if matches!(tone, FuelBarTone::Stale) {
                let stripe = ctx.solid_brush(
                    target,
                    theme.palette.surface_card.with_alpha(if theme.is_dark() { 0.25 } else { 0.45 }),
                )?;
                unsafe {
                    target.PushAxisAlignedClip(&fill_rect.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                    let mut sx = fill_rect.x - fill_rect.height;
                    while sx < fill_rect.right() + fill_rect.height {
                        target.DrawLine(
                            vec2(sx, fill_rect.bottom() + 1.0),
                            vec2(sx + fill_rect.height, fill_rect.y - 1.0),
                            &stripe,
                            1.2,
                            None,
                        );
                        sx += 6.0;
                    }
                    target.PopAxisAlignedClip();
                }
            }
        }

        // 垂直预期剩余标尺（与剩余燃料条共享同一 100% -> 0% 坐标系；仅上游提供真实 durationMinutes 与 resetsAt 时绘制）。
        if let Some(expected_remaining) = expected_remaining_tick_ratio {
            let t = expected_remaining.clamp(0.02, 0.98);
            let tick_x = snap_pixel(rect.x + rect.width * t, dpi);
            let tick_w = (2.0 / crate::d2d::dpi_scale(dpi)).max(1.5);
            let halo = RectDip::new(tick_x - tick_w * 0.5 - 1.0, rect.y - 2.5, tick_w + 2.0, rect.height + 5.0);
            let tick = RectDip::new(tick_x - tick_w * 0.5, rect.y - 2.0, tick_w, rect.height + 4.0);
            let halo_brush = ctx.solid_brush(target, theme.palette.surface_card.with_alpha(0.92))?;
            let tick_brush = ctx.solid_brush(target, theme.palette.ink_primary.with_alpha(0.88))?;
            unsafe {
                target.FillRoundedRectangle(&rounded(halo, 1.5), &halo_brush);
                target.FillRoundedRectangle(&rounded(tick, 1.0), &tick_brush);
            }
        }

        Ok(())
    }

    /// 绘制自定义 Direct2D 文本输入框外壳（供嵌套无边框中文 IME 安全 Win32 `EDIT` 使用）。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_edit_frame(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        id: &str,
        rect: RectDip,
        value_preview: &str,
        placeholder: &str,
        is_password: bool,
        show_secret: bool,
        focused: bool,
        theme: &ThemeTokens,
        dpi: u32,
    ) -> RenderResult<EditFrameRect> {
        let border_col = if focused {
            theme.palette.accent_primary
        } else {
            theme.palette.border_subtle
        };
        let border_w = if focused { 1.5 } else { hairline_width_dip(dpi) };
        draw_rounded_box(
            ctx,
            target,
            rect,
            Radii::CONTROL,
            Some(theme.palette.surface_card),
            Some((border_col, border_w)),
            dpi,
        )?;
        let inner = RectDip::new(
            rect.x + 10.0,
            rect.y + 7.0,
            (rect.width - if is_password { 38.0 } else { 20.0 }).max(12.0),
            (rect.height - 14.0).max(16.0),
        );

        let (display, color) = if value_preview.is_empty() {
            (placeholder.to_string(), theme.palette.ink_tertiary)
        } else if is_password && !show_secret {
            let masked = "•".repeat(value_preview.chars().count().clamp(6, 20));
            (masked, theme.palette.ink_primary)
        } else {
            (value_preview.to_string(), theme.palette.ink_primary)
        };
        draw_text(
            ctx,
            target,
            &display,
            80,
            inner,
            if is_password {
                TypographyScale::CODE_INLINE
            } else {
                TypographyScale::BODY_SECONDARY
            },
            color,
            TextAlign::Leading,
            TextVAlign::Center,
            false,
            true,
        )?;

        Ok(EditFrameRect {
            id: id.to_string(),
            outer_rect: rect,
            inner_edit_rect: inner,
            is_password,
            placeholder: placeholder.to_string(),
            focused,
        })
    }

    /// 绘制 4 dip 悬浮细滚动条滑块。
    pub fn draw_scrollbar(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        viewport: &ScrollViewport,
        theme: &ThemeTokens,
    ) -> RenderResult<()> {
        if let Some(thumb) = viewport.thumb_rect() {
            let color = theme.palette.ink_tertiary.with_alpha(if theme.is_dark() { 0.45 } else { 0.36 });
            let brush = ctx.solid_brush(target, color)?;
            unsafe {
                target.FillRoundedRectangle(&rounded(thumb, Radii::PILL), &brush);
            }
        }
        Ok(())
    }

    /// 绘制高清 WIC 解码角色头像（抗锯齿圆形几何遮罩裁剪，零方角溢出；缺失时回退双色星芒占位圆章）。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_portrait(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        rect: RectDip,
        portrait: Option<&DecodedPortrait>,
        fallback_accent: Color,
        fallback_bg: Color,
        theme: &ThemeTokens,
        dpi: u32,
    ) -> RenderResult<()> {
        draw_rounded_box(
            ctx,
            target,
            rect,
            Radii::PILL,
            Some(fallback_bg),
            None,
            dpi,
        )?;
        if let Some(decoded) = portrait {
            let bmp = decoded.to_d2d_bitmap(target)?;
            let img_rect = rect.inset(1.5, 1.5);
            let dst = img_rect.to_d2d();
            let src = D2D_RECT_F {
                left: 0.0,
                top: 0.0,
                right: decoded.width as f32,
                bottom: decoded.height as f32,
            };
            let clip_ellipse = D2D1_ELLIPSE {
                point: vec2(rect.x + rect.width * 0.5, rect.y + rect.height * 0.5),
                radiusX: (rect.width * 0.5 - 1.0).max(1.0),
                radiusY: (rect.height * 0.5 - 1.0).max(1.0),
            };
            // SAFETY: 使用同工厂圆形几何作为 `PushLayer` 抗锯齿遮罩，精确裁切头像并在退出前 `PopLayer`。
            unsafe {
                let geom = ctx
                    .d2d_factory
                    .CreateEllipseGeometry(&clip_ellipse)
                    .map_err(|e| RenderError::from_win("CreateEllipseGeometry(portrait)", e))?;
                let layer = target
                    .CreateLayer(None)
                    .map_err(|e| RenderError::from_win("CreateLayer(portrait)", e))?;
                let params = D2D1_LAYER_PARAMETERS {
                    contentBounds: rect.to_d2d(),
                    geometricMask: std::mem::ManuallyDrop::new(Some(geom.into())),
                    maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                    maskTransform: Matrix3x2::identity(),
                    opacity: 1.0,
                    opacityBrush: std::mem::ManuallyDrop::new(None),
                    layerOptions: D2D1_LAYER_OPTIONS_NONE,
                };
                target.PushLayer(&params, &layer);
                target.DrawBitmap(
                    &bmp,
                    Some(&dst),
                    1.0,
                    D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
                    Some(&src),
                );
                target.PopLayer();
                let mut params = params;
                std::mem::ManuallyDrop::drop(&mut params.geometricMask);
                std::mem::ManuallyDrop::drop(&mut params.opacityBrush);
            }
        } else {
            let icon_size = rect.width * 0.46;
            draw_icon(
                ctx,
                target,
                IconKind::Sparkle,
                rect.x + (rect.width - icon_size) * 0.5,
                rect.y + (rect.height - icon_size) * 0.5,
                icon_size,
                fallback_accent,
                1.6,
            )?;
        }
        // 最后叠加精致细外环描边，包住圆形边界
        draw_rounded_box(
            ctx,
            target,
            rect,
            Radii::PILL,
            None,
            Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
            dpi,
        )?;
        Ok(())
    }

    /// 绘制顶部通用 44 dip 浮出面板标题栏分割线。
    pub fn draw_divider(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        x0: f32,
        x1: f32,
        y: f32,
        theme: &ThemeTokens,
        dpi: u32,
    ) -> RenderResult<()> {
        let brush = ctx.solid_brush(target, theme.palette.border_subtle)?;
        let sy = snap_half_pixel(y, dpi);
        unsafe {
            target.DrawLine(vec2(x0, sy), vec2(x1, sy), &brush, hairline_width_dip(dpi), None);
        }
        Ok(())
    }
}
