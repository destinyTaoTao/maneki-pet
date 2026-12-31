//! 「笺纸星阁」纯 Direct2D 抗锯齿矢量图标库（`1.5 dip` 圆端圆角描边，零 GDI 锯齿）。
//!
//! 所有图标均以 `16×16` 规范坐标系用 `ID2D1PathGeometry` 与基础矢量图元构造，
//! 可任意无损缩放到 `12 / 14 / 16 / 20 dip` 与 `100%–200%` DPI。

#[cfg(not(windows))]
use crate::theme::Color;
#[cfg(not(windows))]
use crate::RenderResult;

/// 全部内置矢量图标枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconKind {
    WatchEye,
    QuotaGauge,
    Sparkle,
    Moon,
    MoonFilled,
    Sun,
    AutoTheme,
    Sliders,
    CheckCircle,
    AlertTriangle,
    Copy,
    ExternalFocus,
    Refresh,
    ShieldAudit,
    PlugConnect,
    TrashRevoke,
    Close,
    ChevronLeft,
    ChevronRight,
    ArrowUp,
    ArrowDown,
    Lock,
    EyeOff,
}

/// 全部内置图标列表（供完整性与渲染回归测试遍历）。
pub const ALL_ICONS: &[IconKind] = &[
    IconKind::WatchEye,
    IconKind::QuotaGauge,
    IconKind::Sparkle,
    IconKind::Moon,
    IconKind::MoonFilled,
    IconKind::Sun,
    IconKind::AutoTheme,
    IconKind::Sliders,
    IconKind::CheckCircle,
    IconKind::AlertTriangle,
    IconKind::Copy,
    IconKind::ExternalFocus,
    IconKind::Refresh,
    IconKind::ShieldAudit,
    IconKind::PlugConnect,
    IconKind::TrashRevoke,
    IconKind::Close,
    IconKind::ChevronLeft,
    IconKind::ChevronRight,
    IconKind::ArrowUp,
    IconKind::ArrowDown,
    IconKind::Lock,
    IconKind::EyeOff,
];

#[cfg(windows)]
pub use native::draw_icon;

#[cfg(windows)]
mod native {
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_BEZIER_SEGMENT, D2D1_FIGURE_BEGIN_FILLED, D2D1_FIGURE_BEGIN_HOLLOW,
        D2D1_FIGURE_END_CLOSED, D2D1_FIGURE_END_OPEN, D2D_RECT_F, D2D_SIZE_F,
    };
    use windows::Win32::Graphics::Direct2D::{
        ID2D1GeometrySink, ID2D1PathGeometry, ID2D1RenderTarget, D2D1_ARC_SEGMENT,
        D2D1_ARC_SIZE_LARGE, D2D1_ARC_SIZE_SMALL, D2D1_ELLIPSE, D2D1_ROUNDED_RECT,
        D2D1_SWEEP_DIRECTION_CLOCKWISE, D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
    };
    use windows_numerics::{Matrix3x2, Vector2};

    use super::IconKind;
    use crate::d2d::RenderContext;
    use crate::theme::Color;
    use crate::{RenderError, RenderResult};

    #[inline]
    const fn pt(x: f32, y: f32) -> Vector2 {
        Vector2 { X: x, Y: y }
    }

    fn build_path(
        ctx: &RenderContext,
        draw: impl FnOnce(&ID2D1GeometrySink),
    ) -> RenderResult<ID2D1PathGeometry> {
        // SAFETY: 同一工厂创建路径几何，按 `Open -> draw -> Close` 规范闭合。
        unsafe {
            let geom = ctx
                .d2d_factory
                .CreatePathGeometry()
                .map_err(|e| RenderError::from_win("CreatePathGeometry", e))?;
            let sink = geom
                .Open()
                .map_err(|e| RenderError::from_win("PathGeometry::Open", e))?;
            draw(&sink);
            sink.Close()
                .map_err(|e| RenderError::from_win("GeometrySink::Close", e))?;
            Ok(geom.into())
        }
    }

    /// 在指定逻辑矩形 `(x, y, size, size)` 内绘制清晰抗锯齿矢量图标。
    #[allow(clippy::too_many_arguments)]
    pub fn draw_icon(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        kind: IconKind,
        x: f32,
        y: f32,
        size: f32,
        color: Color,
        stroke_dip: f32,
    ) -> RenderResult<()> {
        let brush = ctx.solid_brush(target, color)?;
        let scale = (size / 16.0).max(0.25);
        // 保持物理可见描边在缩放空间中精确对应 `stroke_dip`（通常 1.5 dip）。
        let local_stroke = stroke_dip / scale;

        // SAFETY: 保存并恢复目标变换矩阵，仅在 16×16 规范空间内绘制单个图标。
        unsafe {
            let mut prev = Matrix3x2::default();
            target.GetTransform(&mut prev);
            let local = Matrix3x2 {
                M11: scale,
                M12: 0.0,
                M21: 0.0,
                M22: scale,
                M31: x,
                M32: y,
            };
            let combined = multiply_3x2(local, prev);
            target.SetTransform(&combined);

            let res = draw_icon_canonical(ctx, target, &brush, kind, local_stroke);
            target.SetTransform(&prev);
            res
        }
    }

    #[inline]
    fn multiply_3x2(a: Matrix3x2, b: Matrix3x2) -> Matrix3x2 {
        Matrix3x2 {
            M11: a.M11 * b.M11 + a.M12 * b.M21,
            M12: a.M11 * b.M12 + a.M12 * b.M22,
            M21: a.M21 * b.M11 + a.M22 * b.M21,
            M22: a.M21 * b.M12 + a.M22 * b.M22,
            M31: a.M31 * b.M11 + a.M32 * b.M21 + b.M31,
            M32: a.M31 * b.M12 + a.M32 * b.M22 + b.M32,
        }
    }

    unsafe fn draw_icon_canonical(
        ctx: &RenderContext,
        target: &ID2D1RenderTarget,
        brush: &windows::Win32::Graphics::Direct2D::ID2D1SolidColorBrush,
        kind: IconKind,
        sw: f32,
    ) -> RenderResult<()> {
        let style = &ctx.round_stroke;
        match kind {
            IconKind::WatchEye => {
                let eye = build_path(ctx, |s| {
                    s.BeginFigure(pt(1.5, 8.0), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(4.2, 3.2),
                        point2: pt(11.8, 3.2),
                        point3: pt(14.5, 8.0),
                    });
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(11.8, 12.8),
                        point2: pt(4.2, 12.8),
                        point3: pt(1.5, 8.0),
                    });
                    s.EndFigure(D2D1_FIGURE_END_CLOSED);
                })?;
                target.DrawGeometry(&eye, brush, sw, style);
                target.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: pt(8.0, 8.0),
                        radiusX: 2.3,
                        radiusY: 2.3,
                    },
                    brush,
                    sw,
                    style,
                );
            }
            IconKind::QuotaGauge => {
                let arc = build_path(ctx, |s| {
                    s.BeginFigure(pt(2.6, 12.2), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddArc(&D2D1_ARC_SEGMENT {
                        point: pt(13.4, 12.2),
                        size: D2D_SIZE_F {
                            width: 6.2,
                            height: 6.2,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_LARGE,
                    });
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&arc, brush, sw, style);
                target.DrawLine(pt(8.0, 9.6), pt(11.5, 6.0), brush, sw, style);
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: pt(8.0, 9.8),
                        radiusX: 1.2,
                        radiusY: 1.2,
                    },
                    brush,
                );
            }
            IconKind::Sparkle => {
                let star = build_path(ctx, |s| {
                    s.BeginFigure(pt(8.0, 1.8), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(8.2, 6.2),
                        point2: pt(9.8, 7.8),
                        point3: pt(14.2, 8.0),
                    });
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(9.8, 8.2),
                        point2: pt(8.2, 9.8),
                        point3: pt(8.0, 14.2),
                    });
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(7.8, 9.8),
                        point2: pt(6.2, 8.2),
                        point3: pt(1.8, 8.0),
                    });
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(6.2, 7.8),
                        point2: pt(7.8, 6.2),
                        point3: pt(8.0, 1.8),
                    });
                    s.EndFigure(D2D1_FIGURE_END_CLOSED);
                })?;
                target.DrawGeometry(&star, brush, sw, style);
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: pt(13.0, 3.0),
                        radiusX: 0.9,
                        radiusY: 0.9,
                    },
                    brush,
                );
            }
            IconKind::Moon | IconKind::MoonFilled => {
                let filled = matches!(kind, IconKind::MoonFilled);
                let crescent = build_path(ctx, |s| {
                    s.BeginFigure(
                        pt(11.6, 2.5),
                        if filled {
                            D2D1_FIGURE_BEGIN_FILLED
                        } else {
                            D2D1_FIGURE_BEGIN_HOLLOW
                        },
                    );
                    s.AddArc(&D2D1_ARC_SEGMENT {
                        point: pt(13.6, 10.6),
                        size: D2D_SIZE_F {
                            width: 5.8,
                            height: 5.8,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_LARGE,
                    });
                    s.AddArc(&D2D1_ARC_SEGMENT {
                        point: pt(11.6, 2.5),
                        size: D2D_SIZE_F {
                            width: 4.5,
                            height: 4.5,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                    s.EndFigure(D2D1_FIGURE_END_CLOSED);
                })?;
                if filled {
                    target.FillGeometry(&crescent, brush, None);
                } else {
                    target.DrawGeometry(&crescent, brush, sw, style);
                }
            }
            IconKind::Sun => {
                target.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: pt(8.0, 8.0),
                        radiusX: 3.1,
                        radiusY: 3.1,
                    },
                    brush,
                    sw,
                    style,
                );
                let rays = [
                    (8.0, 1.5, 8.0, 3.2),
                    (8.0, 12.8, 8.0, 14.5),
                    (1.5, 8.0, 3.2, 8.0),
                    (12.8, 8.0, 14.5, 8.0),
                    (3.4, 3.4, 4.6, 4.6),
                    (11.4, 11.4, 12.6, 12.6),
                    (12.6, 3.4, 11.4, 4.6),
                    (4.6, 11.4, 3.4, 12.6),
                ];
                for (x0, y0, x1, y1) in rays {
                    target.DrawLine(pt(x0, y0), pt(x1, y1), brush, sw, style);
                }
            }
            IconKind::AutoTheme => {
                target.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: pt(8.0, 8.0),
                        radiusX: 5.8,
                        radiusY: 5.8,
                    },
                    brush,
                    sw,
                    style,
                );
                let half = build_path(ctx, |s| {
                    s.BeginFigure(pt(8.0, 2.2), D2D1_FIGURE_BEGIN_FILLED);
                    s.AddArc(&D2D1_ARC_SEGMENT {
                        point: pt(8.0, 13.8),
                        size: D2D_SIZE_F {
                            width: 5.8,
                            height: 5.8,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                    s.AddLine(pt(8.0, 2.2));
                    s.EndFigure(D2D1_FIGURE_END_CLOSED);
                })?;
                target.FillGeometry(&half, brush, None);
            }
            IconKind::Sliders => {
                for (y, cx) in [(4.0_f32, 5.5_f32), (8.0, 10.8), (12.0, 6.8)] {
                    target.DrawLine(pt(2.0, y), pt(cx - 1.8, y), brush, sw, style);
                    target.DrawLine(pt(cx + 1.8, y), pt(14.0, y), brush, sw, style);
                    target.DrawEllipse(
                        &D2D1_ELLIPSE {
                            point: pt(cx, y),
                            radiusX: 1.5,
                            radiusY: 1.5,
                        },
                        brush,
                        sw,
                        style,
                    );
                }
            }
            IconKind::CheckCircle => {
                target.DrawEllipse(
                    &D2D1_ELLIPSE {
                        point: pt(8.0, 8.0),
                        radiusX: 6.0,
                        radiusY: 6.0,
                    },
                    brush,
                    sw,
                    style,
                );
                let check = build_path(ctx, |s| {
                    s.BeginFigure(pt(5.2, 8.2), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(7.2, 10.3));
                    s.AddLine(pt(11.1, 6.0));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&check, brush, sw, style);
            }
            IconKind::AlertTriangle => {
                let tri = build_path(ctx, |s| {
                    s.BeginFigure(pt(8.0, 2.2), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(14.0, 13.2));
                    s.AddLine(pt(2.0, 13.2));
                    s.EndFigure(D2D1_FIGURE_END_CLOSED);
                })?;
                target.DrawGeometry(&tri, brush, sw, style);
                target.DrawLine(pt(8.0, 6.2), pt(8.0, 9.6), brush, sw, style);
                target.FillEllipse(
                    &D2D1_ELLIPSE {
                        point: pt(8.0, 11.4),
                        radiusX: 0.75,
                        radiusY: 0.75,
                    },
                    brush,
                );
            }
            IconKind::Copy => {
                target.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: 5.5,
                            top: 5.5,
                            right: 13.5,
                            bottom: 13.5,
                        },
                        radiusX: 1.6,
                        radiusY: 1.6,
                    },
                    brush,
                    sw,
                    style,
                );
                let back = build_path(ctx, |s| {
                    s.BeginFigure(pt(4.0, 10.5), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(3.0, 10.5));
                    s.AddLine(pt(2.5, 9.8));
                    s.AddLine(pt(2.5, 3.2));
                    s.AddLine(pt(3.2, 2.5));
                    s.AddLine(pt(9.8, 2.5));
                    s.AddLine(pt(10.5, 3.2));
                    s.AddLine(pt(10.5, 4.0));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&back, brush, sw, style);
            }
            IconKind::ExternalFocus => {
                let box_path = build_path(ctx, |s| {
                    s.BeginFigure(pt(7.5, 3.0), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(3.5, 3.0));
                    s.AddLine(pt(2.5, 4.0));
                    s.AddLine(pt(2.5, 12.5));
                    s.AddLine(pt(3.5, 13.5));
                    s.AddLine(pt(12.0, 13.5));
                    s.AddLine(pt(13.0, 12.5));
                    s.AddLine(pt(13.0, 8.5));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&box_path, brush, sw, style);
                target.DrawLine(pt(7.8, 8.2), pt(13.5, 2.5), brush, sw, style);
                let tip = build_path(ctx, |s| {
                    s.BeginFigure(pt(9.6, 2.5), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(13.5, 2.5));
                    s.AddLine(pt(13.5, 6.4));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&tip, brush, sw, style);
            }
            IconKind::Refresh => {
                let arc = build_path(ctx, |s| {
                    s.BeginFigure(pt(13.2, 6.4), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddArc(&D2D1_ARC_SEGMENT {
                        point: pt(12.6, 11.4),
                        size: D2D_SIZE_F {
                            width: 5.5,
                            height: 5.5,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_LARGE,
                    });
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&arc, brush, sw, style);
                let head = build_path(ctx, |s| {
                    s.BeginFigure(pt(10.4, 6.4), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(13.4, 6.4));
                    s.AddLine(pt(13.4, 3.4));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&head, brush, sw, style);
            }
            IconKind::ShieldAudit => {
                let shield = build_path(ctx, |s| {
                    s.BeginFigure(pt(8.0, 2.0), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(13.2, 4.0));
                    s.AddLine(pt(13.2, 8.2));
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(13.2, 11.2),
                        point2: pt(10.8, 13.0),
                        point3: pt(8.0, 14.2),
                    });
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(5.2, 13.0),
                        point2: pt(2.8, 11.2),
                        point3: pt(2.8, 8.2),
                    });
                    s.AddLine(pt(2.8, 4.0));
                    s.EndFigure(D2D1_FIGURE_END_CLOSED);
                })?;
                target.DrawGeometry(&shield, brush, sw, style);
                let check = build_path(ctx, |s| {
                    s.BeginFigure(pt(5.8, 8.2), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(7.3, 9.8));
                    s.AddLine(pt(10.4, 6.5));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&check, brush, sw, style);
            }
            IconKind::PlugConnect => {
                target.DrawLine(pt(6.0, 2.5), pt(6.0, 5.5), brush, sw, style);
                target.DrawLine(pt(10.0, 2.5), pt(10.0, 5.5), brush, sw, style);
                let body = build_path(ctx, |s| {
                    s.BeginFigure(pt(4.0, 5.5), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(12.0, 5.5));
                    s.AddLine(pt(12.0, 7.6));
                    s.AddArc(&D2D1_ARC_SEGMENT {
                        point: pt(4.0, 7.6),
                        size: D2D_SIZE_F {
                            width: 4.0,
                            height: 3.4,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                    s.EndFigure(D2D1_FIGURE_END_CLOSED);
                })?;
                target.DrawGeometry(&body, brush, sw, style);
                target.DrawLine(pt(8.0, 11.0), pt(8.0, 14.0), brush, sw, style);
            }
            IconKind::TrashRevoke => {
                target.DrawLine(pt(2.8, 4.5), pt(13.2, 4.5), brush, sw, style);
                let handle = build_path(ctx, |s| {
                    s.BeginFigure(pt(6.0, 4.5), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(6.0, 2.8));
                    s.AddLine(pt(10.0, 2.8));
                    s.AddLine(pt(10.0, 4.5));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&handle, brush, sw, style);
                let bin = build_path(ctx, |s| {
                    s.BeginFigure(pt(4.2, 4.5), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(4.8, 13.4));
                    s.AddLine(pt(11.2, 13.4));
                    s.AddLine(pt(11.8, 4.5));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&bin, brush, sw, style);
                target.DrawLine(pt(6.8, 7.0), pt(6.8, 11.0), brush, sw, style);
                target.DrawLine(pt(9.2, 7.0), pt(9.2, 11.0), brush, sw, style);
            }
            IconKind::Close => {
                target.DrawLine(pt(4.0, 4.0), pt(12.0, 12.0), brush, sw, style);
                target.DrawLine(pt(12.0, 4.0), pt(4.0, 12.0), brush, sw, style);
            }
            IconKind::ChevronLeft => {
                let p = build_path(ctx, |s| {
                    s.BeginFigure(pt(10.2, 3.2), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(5.4, 8.0));
                    s.AddLine(pt(10.2, 12.8));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&p, brush, sw, style);
            }
            IconKind::ChevronRight => {
                let p = build_path(ctx, |s| {
                    s.BeginFigure(pt(5.8, 3.2), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(10.6, 8.0));
                    s.AddLine(pt(5.8, 12.8));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&p, brush, sw, style);
            }
            IconKind::ArrowUp => {
                target.DrawLine(pt(8.0, 13.2), pt(8.0, 3.2), brush, sw, style);
                let p = build_path(ctx, |s| {
                    s.BeginFigure(pt(4.2, 6.8), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(8.0, 3.0));
                    s.AddLine(pt(11.8, 6.8));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&p, brush, sw, style);
            }
            IconKind::ArrowDown => {
                target.DrawLine(pt(8.0, 2.8), pt(8.0, 12.8), brush, sw, style);
                let p = build_path(ctx, |s| {
                    s.BeginFigure(pt(4.2, 9.2), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(8.0, 13.0));
                    s.AddLine(pt(11.8, 9.2));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&p, brush, sw, style);
            }
            IconKind::Lock => {
                target.DrawRoundedRectangle(
                    &D2D1_ROUNDED_RECT {
                        rect: D2D_RECT_F {
                            left: 3.2,
                            top: 7.2,
                            right: 12.8,
                            bottom: 13.8,
                        },
                        radiusX: 1.6,
                        radiusY: 1.6,
                    },
                    brush,
                    sw,
                    style,
                );
                let shackle = build_path(ctx, |s| {
                    s.BeginFigure(pt(5.2, 7.2), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddLine(pt(5.2, 5.2));
                    s.AddArc(&D2D1_ARC_SEGMENT {
                        point: pt(10.8, 5.2),
                        size: D2D_SIZE_F {
                            width: 2.8,
                            height: 2.8,
                        },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: D2D1_ARC_SIZE_SMALL,
                    });
                    s.AddLine(pt(10.8, 7.2));
                    s.EndFigure(D2D1_FIGURE_END_OPEN);
                })?;
                target.DrawGeometry(&shackle, brush, sw, style);
            }
            IconKind::EyeOff => {
                let eye = build_path(ctx, |s| {
                    s.BeginFigure(pt(1.8, 8.0), D2D1_FIGURE_BEGIN_HOLLOW);
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(4.4, 3.6),
                        point2: pt(11.6, 3.6),
                        point3: pt(14.2, 8.0),
                    });
                    s.AddBezier(&D2D1_BEZIER_SEGMENT {
                        point1: pt(11.6, 12.4),
                        point2: pt(4.4, 12.4),
                        point3: pt(1.8, 8.0),
                    });
                    s.EndFigure(D2D1_FIGURE_END_CLOSED);
                })?;
                target.DrawGeometry(&eye, brush, sw, style);
                target.DrawLine(pt(2.6, 13.4), pt(13.4, 2.6), brush, sw, style);
            }
        }
        Ok(())
    }
}

#[cfg(not(windows))]
pub fn draw_icon(
    _kind: IconKind,
    _x: f32,
    _y: f32,
    _size: f32,
    _color: Color,
    _stroke_dip: f32,
) -> RenderResult<()> {
    Err(crate::RenderError::UnsupportedPlatform)
}
