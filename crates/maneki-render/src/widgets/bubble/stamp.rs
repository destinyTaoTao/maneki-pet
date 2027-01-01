//! 碎碎念的小邮票。头像来自已解码的角色素材，齿孔和题花均为本地矢量图元。

use windows::Win32::Graphics::Direct2D::{
    ID2D1RenderTarget, D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, D2D1_ELLIPSE,
};

use crate::icons::{draw_icon, IconKind};
use crate::widgets::primitives::{draw_rounded_box, vec2};
use crate::{
    hairline_width_dip, CharacterThemeId, DecodedPortrait, RectDip, RenderContext, RenderResult,
    ThemeTokens,
};

pub(super) const IMAGE_EDGE: f32 = 52.0;

fn dot(x: f32, y: f32, r: f32) -> D2D1_ELLIPSE {
    D2D1_ELLIPSE {
        point: vec2(x, y),
        radiusX: r,
        radiusY: r,
    }
}

pub(super) fn draw(
    ctx: &RenderContext,
    target: &ID2D1RenderTarget,
    theme: &ThemeTokens,
    card: RectDip,
    header: RectDip,
    portrait: &DecodedPortrait,
    dpi: u32,
) -> RenderResult<()> {
    let palette = &theme.palette;
    let image = RectDip::new(
        card.x + 17.0,
        card.center().y - 27.0,
        IMAGE_EDGE,
        IMAGE_EDGE,
    );
    let stamp = image.outset(5.0);
    let hairline = hairline_width_dip(dpi);
    draw_rounded_box(
        ctx,
        target,
        stamp,
        4.0,
        Some(palette.surface_tonal),
        Some((palette.accent_primary.with_alpha(0.45), hairline)),
        dpi,
    )?;

    // 整张头像保留耳尖和角尖。用纸色压出齿孔，不修改底图，也不在每帧重新解码。
    let bitmap = portrait.to_d2d_bitmap(target)?;
    let paper = ctx.solid_brush(target, palette.surface_flyout_opaque)?;
    // SAFETY: 同一绘制目标创建位图与画刷，所有坐标都在纸笺范围内。
    unsafe {
        target.DrawBitmap(
            &bitmap,
            Some(&image.to_d2d()),
            1.0,
            D2D1_BITMAP_INTERPOLATION_MODE_LINEAR,
            None,
        );
        for index in 1..10 {
            let d = stamp.width * index as f32 / 10.0;
            for (x, y) in [
                (stamp.x + d, stamp.y),
                (stamp.x + d, stamp.bottom()),
                (stamp.x, stamp.y + d),
                (stamp.right(), stamp.y + d),
            ] {
                target.FillEllipse(&dot(x, y, 1.8), &paper);
            }
        }
    }
    draw_rounded_box(
        ctx,
        target,
        image,
        1.0,
        None,
        Some((palette.accent_primary.with_alpha(0.24), hairline)),
        dpi,
    )?;
    draw_motif(ctx, target, theme, card.right() - 58.0, header.center().y)
}

/// 题花只取决于角色，始终位于来源名与关闭按钮之间，不侵入正文。
fn draw_motif(
    ctx: &RenderContext,
    target: &ID2D1RenderTarget,
    theme: &ThemeTokens,
    x: f32,
    y: f32,
) -> RenderResult<()> {
    let palette = &theme.palette;
    let tint = palette
        .accent_primary
        .lerp(palette.surface_flyout_opaque, 0.32);
    let ink = ctx.solid_brush(target, tint)?;
    let gold = ctx.solid_brush(target, palette.accent_spark)?;
    // SAFETY: 几何图元只使用同一目标创建的画刷，不改变变换或裁剪状态。
    unsafe {
        match theme.character {
            CharacterThemeId::StarlightNeko => {
                draw_icon(
                    ctx,
                    target,
                    IconKind::MoonFilled,
                    x - 9.0,
                    y - 9.0,
                    18.0,
                    tint,
                    1.0,
                )?;
                draw_icon(
                    ctx,
                    target,
                    IconKind::Sparkle,
                    x + 4.0,
                    y - 7.0,
                    10.0,
                    palette.accent_spark,
                    1.2,
                )?;
                target.FillEllipse(&dot(x - 11.0, y + 2.0, 1.2), &gold);
            }
            CharacterThemeId::MomoMonkey => {
                for index in 0..5 {
                    let angle = index as f32 * std::f32::consts::TAU / 5.0;
                    target.FillEllipse(
                        &dot(x + angle.sin() * 4.0, y - angle.cos() * 4.0, 2.9),
                        &ink,
                    );
                }
                target.FillEllipse(&dot(x, y, 2.0), &gold);
                target.FillEllipse(&dot(x - 11.0, y + 3.0, 1.2), &gold);
                target.FillEllipse(&dot(x + 10.0, y - 3.0, 1.6), &ink);
            }
            CharacterThemeId::TaroDragon => {
                target.FillEllipse(&dot(x + 6.5, y - 3.5, 3.6), &gold);
                for (dx, dy, r) in [(-6.0, 1.0, 3.0), (-1.5, -1.0, 4.8), (3.5, 0.5, 3.3)] {
                    target.FillEllipse(&dot(x + dx, y + dy, r), &ink);
                }
                target.DrawLine(
                    vec2(x - 7.0, y + 3.0),
                    vec2(x + 8.0, y + 3.0),
                    &ink,
                    1.8,
                    &ctx.round_stroke,
                );
                target.DrawLine(
                    vec2(x - 3.0, y + 6.5),
                    vec2(x + 4.0, y + 6.5),
                    &ink,
                    1.2,
                    &ctx.round_stroke,
                );
            }
        }
    }
    Ok(())
}
