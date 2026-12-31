//! Tier 0 — 环境状态胶囊（Ambient Status Pill，`height = 24 dip`, `max_width = 168 dip`）。
//!
//! 仅在线、菜单收起、无完整气泡展示且处于 `thinking | working | waiting_input` 时
//! 悬浮于桌宠头顶，点击直达「进度」浮窗。

use crate::theme::LayoutDimensions;
use crate::widgets::{HitAction, PointDip, RectDip, UiRenderOutput, UiScene};
use crate::RenderResult;

/// 环境状态胶囊阶段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmbientPhase {
    Thinking,
    Working,
    WaitingInput,
}

/// Tier 0 环境状态胶囊视图模型。
#[derive(Debug, Clone, PartialEq)]
pub struct AmbientPillModel {
    pub phase: AmbientPhase,
    /// 简洁状态文案（如 `"1 项待答"` / `"思考中"` / `"已忙碌 12m"`）。
    pub text: String,
    /// 脉冲相位 `[0.0, 1.0]`（静帧默认 `0.5`）。
    pub pulse_phase: f32,
}

impl AmbientPillModel {
    pub fn logical_size(&self) -> (f32, f32) {
        let est_w = (36.0 + (self.text.chars().count() as f32) * 11.5)
            .clamp(78.0, LayoutDimensions::AMBIENT_PILL_MAX_WIDTH);
        (est_w, LayoutDimensions::AMBIENT_PILL_HEIGHT)
    }
}

#[cfg(windows)]
pub fn render_ambient_pill(
    ctx: &crate::d2d::RenderContext,
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    scene: &UiScene,
    model: &AmbientPillModel,
    origin: PointDip,
    dpi: u32,
) -> RenderResult<UiRenderOutput> {
    use windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE;

    use crate::d2d::{hairline_width_dip, TextAlign, TextVAlign};
    use crate::theme::{Radii, TypeRole, TypographyScale};
    use crate::widgets::primitives::{
        draw_focus_ring, draw_rounded_box, draw_soft_shadow, draw_text, vec2,
    };

    let theme = &scene.theme;
    let spec = TypographyScale::spec(TypeRole::BadgeLabel);
    let (tw, _) = ctx.measure_text(&model.text, spec, LayoutDimensions::AMBIENT_PILL_MAX_WIDTH - 34.0, false)?;
    let width = (tw + 32.0).clamp(76.0, LayoutDimensions::AMBIENT_PILL_MAX_WIDTH);
    let height = LayoutDimensions::AMBIENT_PILL_HEIGHT;
    let rect = RectDip::new(origin.x, origin.y, width, height);

    draw_soft_shadow(ctx, target, rect, Radii::PILL, theme.palette.shadow_ambient)?;

    let hovered = scene.interaction.is_hovered("ambient_pill");
    let focused = scene.interaction.is_keyboard_focused("ambient_pill");

    let (dot_color, border_color, fill_color) = match model.phase {
        AmbientPhase::WaitingInput => (
            theme.semantic.waiting.text,
            theme.semantic.waiting.border,
            if hovered {
                theme.palette.surface_flyout_opaque.lerp(theme.semantic.waiting.fill, 0.45)
            } else {
                theme.palette.surface_flyout_opaque
            },
        ),
        AmbientPhase::Thinking | AmbientPhase::Working => (
            theme.palette.accent_primary,
            theme.palette.border_outer,
            if hovered {
                theme.palette.surface_hover
            } else {
                theme.palette.surface_flyout_opaque
            },
        ),
    };

    draw_rounded_box(
        ctx,
        target,
        rect,
        Radii::PILL,
        Some(fill_color),
        Some((border_color, hairline_width_dip(dpi))),
        dpi,
    )?;

    // 6 dip 脉冲圆点 + 外扩散光晕
    let dot_center = vec2(rect.x + 12.0, rect.y + height * 0.5);
    let pulse = model.pulse_phase.clamp(0.0, 1.0);
    let halo_r = 3.0 + pulse * 3.0;
    let halo_alpha = (1.0 - pulse) * 0.35;
    let halo_brush = ctx.solid_brush(target, dot_color.with_alpha(halo_alpha))?;
    let dot_brush = ctx.solid_brush(target, dot_color)?;
    unsafe {
        target.FillEllipse(
            &D2D1_ELLIPSE {
                point: dot_center,
                radiusX: halo_r,
                radiusY: halo_r,
            },
            &halo_brush,
        );
        target.FillEllipse(
            &D2D1_ELLIPSE {
                point: dot_center,
                radiusX: 3.0,
                radiusY: 3.0,
            },
            &dot_brush,
        );
    }

    draw_text(
        ctx,
        target,
        &model.text,
        24,
        RectDip::new(rect.x + 21.0, rect.y, (rect.width - 30.0).max(1.0), height),
        spec,
        if matches!(model.phase, AmbientPhase::WaitingInput) {
            theme.semantic.waiting.text
        } else {
            theme.palette.ink_primary
        },
        TextAlign::Leading,
        TextVAlign::Center,
        false,
        true,
    )?;

    if focused {
        draw_focus_ring(ctx, target, rect, Radii::PILL, theme)?;
    }

    let mut out = UiRenderOutput::new(width, height);
    out.push_hit(
        "ambient_pill",
        rect,
        HitAction::OpenProgress,
        format!("环境状态：{}", model.text),
    );
    Ok(out)
}
