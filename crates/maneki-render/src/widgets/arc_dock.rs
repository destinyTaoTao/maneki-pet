//! Tier 2 — 标志性「星弧浮坞 · Anchored Arc Dock」(`312 × 104 dip`)。
//!
//! 5 枚 `44×44 dip` 圆形纸笺徽章沿微弧排列（`y = [22, 10, 4, 10, 22]`）：
//! 1. `进度` (`1`) — 眼睛图标 + 待答琥珀计数徽标 (`1`–`9+`) 或工作微光点
//! 2. `用量` (`2`) — 仪表图标 + ≤10% 红点 / 过期琥珀点
//! 3. `来一句` (`3`) — 星芒图标
//! 4. `勿扰` (`4`) — 弯月图标（开启时填充 `accent_primary` + 金色实心弯月 + 标签切为 `勿扰·开`）
//! 5. `设置` (`5`) — 滑块图标 + 配置过期/断连提示点

use crate::motion::ArcDockMotion;
use crate::theme::LayoutDimensions;
use crate::widgets::{HitAction, PointDip, RectDip, UiRenderOutput, UiScene};
use crate::RenderResult;

/// 星弧浮坞单项标识（按 `1–5` 键盘序排列）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArcDockItem {
    Progress = 0,
    Usage = 1,
    Say = 2,
    Dnd = 3,
    Settings = 4,
}

/// Tier 2 星弧浮坞视图模型。
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ArcDockModel {
    /// 待答会话数量（`> 0` 时在「进度」右上显示琥珀计数胶囊 `1..9+`）。
    pub waiting_count: u32,
    /// 是否有活跃工作中的会话（无待答时显示角色主色脉冲小点）。
    pub has_working: bool,
    /// 是否有任一额度来源 ≤10% 告急（红点）。
    pub quota_critical: bool,
    /// 是否有任一额度来源认证过期/警告（琥珀点）。
    pub quota_warning: bool,
    /// 勿扰是否开启（开启时点亮圆章并切为「勿扰·开」）。
    pub dnd_active: bool,
    /// 是否存在 `staleManaged` Hook 或 Runtime 断连提示点。
    pub settings_attention: bool,
    /// 按需交错展开动效（默认完全展开 `settled_open`）。
    pub motion: ArcDockMotion,
}

#[cfg(windows)]
pub fn render_arc_dock(
    ctx: &crate::d2d::RenderContext,
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    scene: &UiScene,
    model: &ArcDockModel,
    origin: PointDip,
    dpi: u32,
) -> RenderResult<UiRenderOutput> {
    use windows::Win32::Graphics::Direct2D::D2D1_ELLIPSE;

    use crate::d2d::{hairline_width_dip, TextAlign, TextVAlign};
    use crate::icons::{draw_icon, IconKind};
    use crate::theme::{Radii, TextStyleSpec, TypographyScale};
    use crate::widgets::primitives::{
        draw_focus_ring, draw_rounded_box, draw_soft_shadow, draw_text, vec2,
    };

    let theme = &scene.theme;
    let w = LayoutDimensions::ARC_DOCK_WIDTH;
    let h = LayoutDimensions::ARC_DOCK_HEIGHT;
    let disc = LayoutDimensions::ARC_DOCK_DISC_SIZE;
    let y_offsets = LayoutDimensions::ARC_DOCK_Y_OFFSETS;

    // 5 枚圆章均匀分布在 312 dip 宽度中（左右留 14 dip，步距 60 dip）
    let start_x = origin.x + 14.0;
    let step_x = 60.0;

    let specs = [
        (
            "dock_progress",
            "1",
            "进度",
            IconKind::WatchEye,
            HitAction::OpenProgress,
            false,
        ),
        (
            "dock_usage",
            "2",
            "用量",
            IconKind::QuotaGauge,
            HitAction::OpenUsage,
            false,
        ),
        (
            "dock_say",
            "3",
            "来一句",
            IconKind::Sparkle,
            HitAction::TriggerCompanionSay,
            false,
        ),
        (
            "dock_dnd",
            "4",
            if model.dnd_active { "勿扰·开" } else { "勿扰" },
            if model.dnd_active {
                IconKind::MoonFilled
            } else {
                IconKind::Moon
            },
            HitAction::ToggleDnd,
            model.dnd_active,
        ),
        (
            "dock_settings",
            "5",
            "设置",
            IconKind::Sliders,
            HitAction::OpenSettings,
            false,
        ),
    ];

    let mut out = UiRenderOutput::new(w, h);

    for (idx, (id, key_hint, label, icon, action, active_filled)) in specs.into_iter().enumerate() {
        let p = model.motion.item_progress(idx).clamp(0.0, 1.0);
        if p <= 0.01 {
            continue;
        }
        let rise_offset = (1.0 - p) * 10.0;
        let x = start_x + (idx as f32) * step_x;
        let y = origin.y + y_offsets[idx] + rise_offset;
        let disc_rect = RectDip::new(x, y, disc, disc);

        let hovered = scene.interaction.is_hovered(id);
        let focused = scene.interaction.is_keyboard_focused(id);

        // 柔和单章浮起投影
        draw_soft_shadow(
            ctx,
            target,
            disc_rect,
            Radii::PILL,
            theme.palette.shadow_ambient.with_alpha(theme.palette.shadow_ambient.a * p),
        )?;

        let (disc_fill, border_col, icon_col) = if active_filled {
            (
                if hovered {
                    theme.palette.accent_strong
                } else {
                    theme.palette.accent_primary
                },
                theme.palette.accent_primary,
                theme.palette.accent_spark,
            )
        } else {
            (
                if hovered {
                    theme.palette.surface_hover
                } else {
                    theme.palette.surface_flyout_opaque
                },
                if hovered {
                    theme.palette.accent_primary
                } else {
                    theme.palette.border_outer
                },
                if hovered {
                    theme.palette.accent_primary
                } else {
                    theme.palette.ink_primary
                },
            )
        };

        draw_rounded_box(
            ctx,
            target,
            disc_rect,
            Radii::PILL,
            Some(disc_fill.with_alpha(disc_fill.a * p)),
            Some((border_col.with_alpha(border_col.a * p), if hovered { 1.3 } else { hairline_width_dip(dpi) })),
            dpi,
        )?;

        // 顶部细微内圈高光环
        if !active_filled {
            draw_rounded_box(
                ctx,
                target,
                disc_rect.inset(1.2, 1.2),
                Radii::PILL,
                None,
                Some((theme.palette.border_sheen.with_alpha(theme.palette.border_sheen.a * 0.55 * p), hairline_width_dip(dpi))),
                dpi,
            )?;
        }

        // 中央 20×20 dip 矢量图标
        draw_icon(
            ctx,
            target,
            icon,
            disc_rect.x + (disc - 20.0) * 0.5,
            disc_rect.y + (disc - 20.0) * 0.5,
            20.0,
            icon_col.with_alpha(icon_col.a * p),
            1.6,
        )?;

        // 左上角低调键盘序号微标（1–5）
        let key_rect = RectDip::new(disc_rect.x - 2.0, disc_rect.y - 1.0, 15.0, 15.0);
        draw_rounded_box(
            ctx,
            target,
            key_rect,
            Radii::PILL,
            Some(theme.palette.surface_card.with_alpha(0.94 * p)),
            Some((theme.palette.border_subtle.with_alpha(p), hairline_width_dip(dpi))),
            dpi,
        )?;
        let key_spec = TextStyleSpec {
            size_dip: 9.5,
            weight: 600,
            line_height_dip: 12.0,
            family: crate::theme::FontFamilyRole::Mono,
            tabular_numerals: true,
        };
        draw_text(
            ctx,
            target,
            key_hint,
            2,
            key_rect,
            key_spec,
            theme.palette.ink_tertiary.with_alpha(p),
            TextAlign::Center,
            TextVAlign::Center,
            false,
            false,
        )?;

        // 右上角实时语义状态徽章
        match idx {
            0 if model.waiting_count > 0 => {
                let badge_text = if model.waiting_count > 9 {
                    "9+".to_string()
                } else {
                    model.waiting_count.to_string()
                };
                let bw = if badge_text.len() > 1 { 21.0 } else { 17.0 };
                let brect = RectDip::new(disc_rect.right() - bw + 3.0, disc_rect.y - 2.0, bw, 17.0);
                draw_rounded_box(
                    ctx,
                    target,
                    brect,
                    Radii::PILL,
                    Some(theme.semantic.waiting.text.with_alpha(p)),
                    Some((theme.palette.surface_card.with_alpha(p), 1.4)),
                    dpi,
                )?;
                let bspec = TextStyleSpec {
                    size_dip: 10.0,
                    weight: 700,
                    line_height_dip: 13.0,
                    family: crate::theme::FontFamilyRole::UiSans,
                    tabular_numerals: true,
                };
                draw_text(
                    ctx,
                    target,
                    &badge_text,
                    4,
                    brect,
                    bspec,
                    crate::theme::Color::hex(0xFFFFFF).with_alpha(p),
                    TextAlign::Center,
                    TextVAlign::Center,
                    false,
                    false,
                )?;
            }
            0 if model.has_working => {
                draw_status_dot(
                    ctx,
                    target,
                    disc_rect.right() - 5.0,
                    disc_rect.y + 5.0,
                    theme.palette.accent_primary.with_alpha(p),
                    theme.palette.surface_card.with_alpha(p),
                )?;
            }
            1 if model.quota_critical || model.quota_warning => {
                let dot_col = if model.quota_critical {
                    theme.semantic.critical.text
                } else {
                    theme.semantic.waiting.text
                };
                draw_status_dot(
                    ctx,
                    target,
                    disc_rect.right() - 5.0,
                    disc_rect.y + 5.0,
                    dot_col.with_alpha(p),
                    theme.palette.surface_card.with_alpha(p),
                )?;
            }
            4 if model.settings_attention => {
                draw_status_dot(
                    ctx,
                    target,
                    disc_rect.right() - 5.0,
                    disc_rect.y + 5.0,
                    theme.semantic.waiting.text.with_alpha(p),
                    theme.palette.surface_card.with_alpha(p),
                )?;
            }
            _ => {}
        }

        // 下方 11 dip 纸笺标签胶囊
        let pill_w = if label.chars().count() >= 4 { 56.0 } else { 46.0 };
        let pill_rect = RectDip::new(
            disc_rect.x + (disc - pill_w) * 0.5,
            disc_rect.bottom() + 6.0,
            pill_w,
            18.0,
        );
        draw_rounded_box(
            ctx,
            target,
            pill_rect,
            Radii::PILL,
            Some(
                if active_filled {
                    theme.palette.surface_tonal
                } else {
                    theme.palette.surface_flyout_opaque
                }
                .with_alpha(0.95 * p),
            ),
            Some((theme.palette.border_subtle.with_alpha(0.9 * p), hairline_width_dip(dpi))),
            dpi,
        )?;
        draw_text(
            ctx,
            target,
            label,
            10,
            pill_rect,
            TypographyScale::CAPTION_META,
            if active_filled || hovered {
                theme.palette.accent_primary.with_alpha(p)
            } else {
                theme.palette.ink_primary.with_alpha(p)
            },
            TextAlign::Center,
            TextVAlign::Center,
            false,
            false,
        )?;

        if focused {
            draw_focus_ring(ctx, target, disc_rect, Radii::PILL, theme)?;
        }

        let hit_rect = RectDip::new(
            disc_rect.x.min(pill_rect.x),
            disc_rect.y,
            disc_rect.width.max(pill_rect.width),
            pill_rect.bottom() - disc_rect.y,
        );
        out.push_hit(id, hit_rect, action, format!("{label}（快捷键 {key_hint}）"));
    }

    fn draw_status_dot(
        ctx: &crate::d2d::RenderContext,
        target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
        cx: f32,
        cy: f32,
        color: crate::theme::Color,
        ring: crate::theme::Color,
    ) -> RenderResult<()> {
        let rb = ctx.solid_brush(target, ring)?;
        let cb = ctx.solid_brush(target, color)?;
        unsafe {
            target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: vec2(cx, cy),
                    radiusX: 5.5,
                    radiusY: 5.5,
                },
                &rb,
            );
            target.FillEllipse(
                &D2D1_ELLIPSE {
                    point: vec2(cx, cy),
                    radiusX: 4.0,
                    radiusY: 4.0,
                },
                &cb,
            );
        }
        Ok(())
    }

    Ok(out)
}
