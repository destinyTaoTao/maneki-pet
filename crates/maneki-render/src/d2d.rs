//! Direct2D + DirectWrite + WIC + Win11 DWM 核心渲染引擎。
//!
//! 关键架构不变量（见 `docs/architecture.md §10.7`）：
//! - 全进程共享单个 `ID2D1Factory1` + `IDWriteFactory2` + `IWICImagingFactory`（[`RenderContext`]）；
//! - 透明分层表面（[`LayeredSurface`]：状态胶囊 / 气泡 / 星弧浮坞 / 离屏快照）强制使用
//!   `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE` 与调优 `IDWriteRenderingParams`，彻底杜绝 ClearType 彩边；
//! - 浮出面板（[`FlyoutSurface`]）使用 Win11 DWM 原生圆角 + 边框着色 + Acrylic（Win10 优雅降级），
//!   打开时懒创建渲染表面、关闭时立即释放，保障空闲 GPU / 私有内存归零；
//! - 字体栈：`Microsoft YaHei UI`（CJK）+ `Segoe UI Variable Text` / `Segoe UI`（拉丁）+
//!   `Cascadia Mono` / `Consolas`（数字/代码），并对所有数值与短 ID 启用 OpenType `tnum`。

use crate::theme::ThemeTokens;

// ---------------------------------------------------------------------------
// DPI 与半像素物理边框吸附辅助（100%–200% DPI）
// ---------------------------------------------------------------------------

/// 将 Windows DPI 换算为缩放倍数（保底 96 DPI = 1.0）。
#[inline]
pub fn dpi_scale(dpi: u32) -> f32 {
    (dpi.max(96) as f32) / 96.0
}

/// 将逻辑 `dip` 长度换算为物理像素（至少 1 px）。
#[inline]
pub fn dip_to_px(dip: f32, dpi: u32) -> u32 {
    ((dip.max(0.0) * dpi_scale(dpi)).round() as u32).max(1)
}

/// 将矩形边界吸附至物理像素网格（用于填充与裁剪边缘）。
#[inline]
pub fn snap_pixel(dip: f32, dpi: u32) -> f32 {
    let scale = dpi_scale(dpi);
    (dip * scale).round() / scale
}

/// 将 1px 描边中心吸附至物理半像素（`(round(dip * scale) + 0.5) / scale`），确保 100%–200% DPI 下细线零发虚。
#[inline]
pub fn snap_half_pixel(dip: f32, dpi: u32) -> f32 {
    let scale = dpi_scale(dpi);
    ((dip * scale).floor() + 0.5) / scale
}

/// 计算物理 1px 对应的逻辑 `dip` 线宽（100% => 1.0, 150% => 0.6667, 200% => 0.5）。
#[inline]
pub fn hairline_width_dip(dpi: u32) -> f32 {
    1.0 / dpi_scale(dpi)
}

/// 文本水平对齐方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextAlign {
    #[default]
    Leading,
    Center,
    Trailing,
}

/// 文本垂直对齐方式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TextVAlign {
    #[default]
    Top,
    Center,
    Bottom,
}

/// 浮出窗口 DWM 背景材质选项。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FlyoutBackdrop {
    /// Win11 Acrylic 瞬态弹窗材质（`DWMSBT_TRANSIENTWINDOW`）。
    #[default]
    TransientAcrylic,
    /// Win11 Mica 主窗口材质（`DWMSBT_MAINWINDOW`）。
    MainMica,
    /// 纯色半透明纸笺回退（Win10 或用户关闭透明效果）。
    SolidFallback,
}

/// DWM 属性应用结果（记录哪些 Win11 特性生效，Win10 自动优雅降级不报错）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DwmApplyResult {
    pub dark_mode_applied: bool,
    pub rounded_corners: bool,
    pub border_tinted: bool,
    pub backdrop_applied: bool,
}

/// 在 Tier 3 浮出窗口上应用 Win11 DWM 原生圆角、边框色、深浅沉浸模式与 Acrylic 材质。
///
/// 在 Win10 上不支持的属性会自动忽略并由 `DwmApplyResult` 如实汇报，永不因旧系统版本失败。
pub fn apply_flyout_dwm_attributes(
    raw_hwnd: isize,
    theme: &ThemeTokens,
    backdrop: FlyoutBackdrop,
) -> DwmApplyResult {
    #[cfg(windows)]
    {
        native::apply_flyout_dwm_attributes(raw_hwnd, theme, backdrop)
    }
    #[cfg(not(windows))]
    {
        let _ = (raw_hwnd, theme, backdrop);
        DwmApplyResult::default()
    }
}

#[cfg(windows)]
pub use native::{FlyoutSurface, LayeredSurface, RenderContext};

#[cfg(windows)]
mod native {
    use std::ffi::c_void;
    use std::marker::PhantomData;
    use std::rc::Rc;

    use windows::core::{w, Interface, PCWSTR};
    use windows::Win32::Foundation::{
        COLORREF, HWND, POINT, RPC_E_CHANGED_MODE, SIZE, S_FALSE, S_OK,
    };
    use windows::Win32::Graphics::Direct2D::Common::{
        D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
    };
    use windows::Win32::Graphics::Direct2D::{
        D2D1CreateFactory, ID2D1Factory1, ID2D1HwndRenderTarget, ID2D1RenderTarget,
        ID2D1SolidColorBrush, ID2D1StrokeStyle, D2D1_CAP_STYLE_ROUND, D2D1_FACTORY_TYPE_SINGLE_THREADED,
        D2D1_HWND_RENDER_TARGET_PROPERTIES, D2D1_LINE_JOIN_ROUND, D2D1_PRESENT_OPTIONS_NONE,
        D2D1_RENDER_TARGET_PROPERTIES,
        D2D1_RENDER_TARGET_TYPE_SOFTWARE, D2D1_RENDER_TARGET_USAGE_NONE,
        D2D1_STROKE_STYLE_PROPERTIES1, D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE,
        D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE,
    };
    use windows::Win32::Graphics::DirectWrite::{
        DWriteCreateFactory, IDWriteFactory, IDWriteFactory2, IDWriteFontFallback,
        IDWriteRenderingParams, IDWriteTextFormat, IDWriteTextFormat1, IDWriteTextLayout,
        IDWriteTypography, DWRITE_FACTORY_TYPE_SHARED, DWRITE_FONT_FEATURE,
        DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES, DWRITE_FONT_STRETCH_NORMAL,
        DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_WEIGHT, DWRITE_LINE_SPACING_METHOD_UNIFORM,
        DWRITE_PARAGRAPH_ALIGNMENT_CENTER, DWRITE_PARAGRAPH_ALIGNMENT_FAR,
        DWRITE_PARAGRAPH_ALIGNMENT_NEAR, DWRITE_PIXEL_GEOMETRY_FLAT, DWRITE_PIXEL_GEOMETRY_RGB,
        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC, DWRITE_TEXT_ALIGNMENT_CENTER,
        DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_TRAILING, DWRITE_TEXT_METRICS,
        DWRITE_TEXT_RANGE, DWRITE_TRIMMING, DWRITE_TRIMMING_GRANULARITY_CHARACTER,
        DWRITE_UNICODE_RANGE, DWRITE_WORD_WRAPPING_NO_WRAP, DWRITE_WORD_WRAPPING_WRAP,
    };
    use windows::Win32::Graphics::Dwm::{
        DwmSetWindowAttribute, DWMSBT_MAINWINDOW, DWMSBT_NONE, DWMSBT_TRANSIENTWINDOW,
        DWMWA_BORDER_COLOR, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
        DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
    };
    use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, SelectObject, AC_SRC_ALPHA,
        AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS, HBITMAP,
        HDC, HGDIOBJ,
    };
    use windows::Win32::Graphics::Imaging::{
        CLSID_WICImagingFactory, GUID_WICPixelFormat32bppPBGRA, IWICBitmap, IWICImagingFactory,
        WICBitmapCacheOnLoad, WICBitmapLockRead,
    };
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };
    use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

    use super::{dip_to_px, DwmApplyResult, FlyoutBackdrop, TextAlign, TextVAlign};
    use crate::theme::{Color, FontFamilyRole, SystemTheme, TextStyleSpec, ThemeTokens, TypographyScale};
    use crate::{RenderError, RenderResult};

    struct ComStaGuard {
        should_uninit: bool,
        _not_send: PhantomData<Rc<()>>,
    }

    impl ComStaGuard {
        fn init() -> RenderResult<Self> {
            // SAFETY: UI/渲染线程单线程 STA 初始化；若已初始化为 MTA 则复用现有套间且不越权反初始化。
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                    _not_send: PhantomData,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                    _not_send: PhantomData,
                })
            } else {
                Err(RenderError::WindowsApi {
                    context: "RenderContext::CoInitializeEx",
                    detail: format!("HRESULT 0x{:08X}", hr.0 as u32),
                })
            }
        }
    }

    impl Drop for ComStaGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: 与 `init` 在同一线程成对调用，且字段声明顺序保证所有 COM 工厂先于此释放。
                unsafe { CoUninitialize() };
            }
        }
    }

    /// 进程级共享 Direct2D + DirectWrite + WIC 渲染上下文（单线程持有）。
    pub struct RenderContext {
        pub d2d_factory: ID2D1Factory1,
        pub dwrite_factory: IDWriteFactory,
        pub wic_factory: IWICImagingFactory,
        pub ui_font_fallback: Option<IDWriteFontFallback>,
        pub mono_font_fallback: Option<IDWriteFontFallback>,
        pub tnum_typography: IDWriteTypography,
        pub round_stroke: ID2D1StrokeStyle,
        grayscale_light_params: IDWriteRenderingParams,
        grayscale_dark_params: IDWriteRenderingParams,
        cleartype_light_params: IDWriteRenderingParams,
        cleartype_dark_params: IDWriteRenderingParams,
        // 放在最后：Rust 按声明顺序依次 Drop，确保工厂全部释放后再调用 CoUninitialize。
        _com: ComStaGuard,
    }

    impl RenderContext {
        /// 初始化共享 Direct2D / DirectWrite / WIC 工厂与 CJK 字体回退链。
        pub fn new() -> RenderResult<Self> {
            let com = ComStaGuard::init()?;

            // SAFETY: COM 已在本线程初始化，各工厂采用标准 Direct2D/DirectWrite/WIC API 创建。
            unsafe {
                let d2d_factory: ID2D1Factory1 =
                    D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None)
                        .map_err(|e| RenderError::from_win("D2D1CreateFactory", e))?;
                let dwrite_factory: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)
                    .map_err(|e| RenderError::from_win("DWriteCreateFactory", e))?;
                let wic_factory: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| RenderError::from_win("CoCreateInstance(WIC)", e))?;

                let tnum_typography = dwrite_factory
                    .CreateTypography()
                    .map_err(|e| RenderError::from_win("CreateTypography", e))?;
                tnum_typography
                    .AddFontFeature(DWRITE_FONT_FEATURE {
                        nameTag: DWRITE_FONT_FEATURE_TAG_TABULAR_FIGURES,
                        parameter: 1,
                    })
                    .map_err(|e| RenderError::from_win("AddFontFeature(tnum)", e))?;

                let stroke_props = D2D1_STROKE_STYLE_PROPERTIES1 {
                    startCap: D2D1_CAP_STYLE_ROUND,
                    endCap: D2D1_CAP_STYLE_ROUND,
                    dashCap: D2D1_CAP_STYLE_ROUND,
                    lineJoin: D2D1_LINE_JOIN_ROUND,
                    miterLimit: 4.0,
                    ..Default::default()
                };
                let round_stroke: ID2D1StrokeStyle = d2d_factory
                    .CreateStrokeStyle(&stroke_props, None)
                    .map_err(|e| RenderError::from_win("CreateStrokeStyle(round)", e))?
                    .into();

                // 调优灰度抗锯齿参数（透明分层表面零 ClearType 彩边 + 雅黑笔划锐利清晰）。
                let grayscale_light_params = dwrite_factory
                    .CreateCustomRenderingParams(
                        1.8,
                        0.55,
                        0.0,
                        DWRITE_PIXEL_GEOMETRY_FLAT,
                        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                    )
                    .map_err(|e| RenderError::from_win("CreateCustomRenderingParams(gray-light)", e))?;
                let grayscale_dark_params = dwrite_factory
                    .CreateCustomRenderingParams(
                        2.0,
                        0.75,
                        0.0,
                        DWRITE_PIXEL_GEOMETRY_FLAT,
                        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                    )
                    .map_err(|e| RenderError::from_win("CreateCustomRenderingParams(gray-dark)", e))?;

                // 调优 ClearType 参数（不透明 DWM 浮出面板）。
                let cleartype_light_params = dwrite_factory
                    .CreateCustomRenderingParams(
                        1.8,
                        0.5,
                        1.0,
                        DWRITE_PIXEL_GEOMETRY_RGB,
                        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                    )
                    .map_err(|e| RenderError::from_win("CreateCustomRenderingParams(ct-light)", e))?;
                let cleartype_dark_params = dwrite_factory
                    .CreateCustomRenderingParams(
                        2.0,
                        0.65,
                        1.0,
                        DWRITE_PIXEL_GEOMETRY_RGB,
                        DWRITE_RENDERING_MODE_NATURAL_SYMMETRIC,
                    )
                    .map_err(|e| RenderError::from_win("CreateCustomRenderingParams(ct-dark)", e))?;

                let ui_font_fallback = build_ui_font_fallback(&dwrite_factory);
                let mono_font_fallback = build_mono_font_fallback(&dwrite_factory);

                Ok(Self {
                    d2d_factory,
                    dwrite_factory,
                    wic_factory,
                    ui_font_fallback,
                    mono_font_fallback,
                    tnum_typography,
                    round_stroke,
                    grayscale_light_params,
                    grayscale_dark_params,
                    cleartype_light_params,
                    cleartype_dark_params,
                    _com: com,
                })
            }
        }

        /// 按表面类型（分层透明 vs 不透明 DWM）与主题极性配置 DirectWrite 抗锯齿与渲染参数。
        pub fn configure_text_rendering(
            &self,
            target: &ID2D1RenderTarget,
            layered_transparent: bool,
            polarity: SystemTheme,
        ) {
            // SAFETY: 有效渲染目标与同上下文创建的 `IDWriteRenderingParams`。
            unsafe {
                if layered_transparent {
                    target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE);
                    let params = match polarity {
                        SystemTheme::Light => &self.grayscale_light_params,
                        SystemTheme::Dark => &self.grayscale_dark_params,
                    };
                    target.SetTextRenderingParams(params);
                } else {
                    target.SetTextAntialiasMode(D2D1_TEXT_ANTIALIAS_MODE_CLEARTYPE);
                    let params = match polarity {
                        SystemTheme::Light => &self.cleartype_light_params,
                        SystemTheme::Dark => &self.cleartype_dark_params,
                    };
                    target.SetTextRenderingParams(params);
                }
            }
        }

        /// 创建带 CJK/Latin 回退链与省略号截断的 `IDWriteTextFormat`。
        pub fn create_text_format(
            &self,
            spec: TextStyleSpec,
            align: TextAlign,
            valign: TextVAlign,
            wrap: bool,
            ellipsis: bool,
        ) -> RenderResult<IDWriteTextFormat> {
            let primary_family = match spec.family {
                FontFamilyRole::UiSans => TypographyScale::UI_PRIMARY_FONT,
                FontFamilyRole::Mono => TypographyScale::MONO_PRIMARY_FONT,
            };
            let family_w = to_wide_nul(primary_family);
            let locale_w = to_wide_nul("zh-CN");

            // SAFETY: 以有效 UTF-16 NUL 结尾字面量调用 DirectWrite。
            unsafe {
                let format = self
                    .dwrite_factory
                    .CreateTextFormat(
                        PCWSTR(family_w.as_ptr()),
                        None,
                        DWRITE_FONT_WEIGHT(spec.weight as i32),
                        DWRITE_FONT_STYLE_NORMAL,
                        DWRITE_FONT_STRETCH_NORMAL,
                        spec.size_dip,
                        PCWSTR(locale_w.as_ptr()),
                    )
                    .map_err(|e| RenderError::from_win("CreateTextFormat", e))?;

                format
                    .SetTextAlignment(match align {
                        TextAlign::Leading => DWRITE_TEXT_ALIGNMENT_LEADING,
                        TextAlign::Center => DWRITE_TEXT_ALIGNMENT_CENTER,
                        TextAlign::Trailing => DWRITE_TEXT_ALIGNMENT_TRAILING,
                    })
                    .map_err(|e| RenderError::from_win("SetTextAlignment", e))?;

                format
                    .SetParagraphAlignment(match valign {
                        TextVAlign::Top => DWRITE_PARAGRAPH_ALIGNMENT_NEAR,
                        TextVAlign::Center => DWRITE_PARAGRAPH_ALIGNMENT_CENTER,
                        TextVAlign::Bottom => DWRITE_PARAGRAPH_ALIGNMENT_FAR,
                    })
                    .map_err(|e| RenderError::from_win("SetParagraphAlignment", e))?;

                format
                    .SetWordWrapping(if wrap {
                        DWRITE_WORD_WRAPPING_WRAP
                    } else {
                        DWRITE_WORD_WRAPPING_NO_WRAP
                    })
                    .map_err(|e| RenderError::from_win("SetWordWrapping", e))?;

                if spec.line_height_dip > 0.0 {
                    let baseline = (spec.line_height_dip * 0.80).max(spec.size_dip * 0.82);
                    let _ = format.SetLineSpacing(
                        DWRITE_LINE_SPACING_METHOD_UNIFORM,
                        spec.line_height_dip,
                        baseline,
                    );
                }

                if ellipsis {
                    if let Ok(sign) = self.dwrite_factory.CreateEllipsisTrimmingSign(&format) {
                        let trimming = DWRITE_TRIMMING {
                            granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER,
                            delimiter: 0,
                            delimiterCount: 0,
                        };
                        let _ = format.SetTrimming(&trimming, &sign);
                    }
                }

                let fallback = match spec.family {
                    FontFamilyRole::UiSans => self.ui_font_fallback.as_ref(),
                    FontFamilyRole::Mono => self.mono_font_fallback.as_ref(),
                };
                if let (Some(fb), Ok(fmt1)) = (fallback, format.cast::<IDWriteTextFormat1>()) {
                    let _ = fmt1.SetFontFallback(fb);
                }

                Ok(format)
            }
        }

        /// 创建带 OpenType `tnum` 支持的 `IDWriteTextLayout`（文本必须先经过纯文本清洗）。
        #[allow(clippy::too_many_arguments)]
        pub fn create_text_layout(
            &self,
            text: &str,
            spec: TextStyleSpec,
            max_width: f32,
            max_height: f32,
            align: TextAlign,
            valign: TextVAlign,
            wrap: bool,
            ellipsis: bool,
        ) -> RenderResult<IDWriteTextLayout> {
            let format = self.create_text_format(spec, align, valign, wrap, ellipsis)?;
            let utf16: Vec<u16> = text.encode_utf16().collect();
            // SAFETY: `utf16` 切片在 `CreateTextLayout` 同步调用内有效；布局对象内部复制文本。
            unsafe {
                let layout = self
                    .dwrite_factory
                    .CreateTextLayout(&utf16, &format, max_width.max(1.0), max_height.max(1.0))
                    .map_err(|e| RenderError::from_win("CreateTextLayout", e))?;
                if spec.tabular_numerals && !utf16.is_empty() {
                    let range = DWRITE_TEXT_RANGE {
                        startPosition: 0,
                        length: utf16.len() as u32,
                    };
                    let _ = layout.SetTypography(&self.tnum_typography, range);
                }
                Ok(layout)
            }
        }

        /// 精确测量文本在给定最大宽度下的逻辑宽高（dip）。
        pub fn measure_text(
            &self,
            text: &str,
            spec: TextStyleSpec,
            max_width: f32,
            wrap: bool,
        ) -> RenderResult<(f32, f32)> {
            let layout = self.create_text_layout(
                text,
                spec,
                max_width,
                4096.0,
                TextAlign::Leading,
                TextVAlign::Top,
                wrap,
                false,
            )?;
            let mut metrics = DWRITE_TEXT_METRICS::default();
            // SAFETY: `metrics` 为有效栈结构体指针。
            unsafe {
                layout
                    .GetMetrics(&mut metrics)
                    .map_err(|e| RenderError::from_win("GetMetrics", e))?;
            }
            Ok((metrics.widthIncludingTrailingWhitespace, metrics.height))
        }

        /// 创建实色 Direct2D 画刷。
        pub fn solid_brush(
            &self,
            target: &ID2D1RenderTarget,
            color: Color,
        ) -> RenderResult<ID2D1SolidColorBrush> {
            // SAFETY: `color.to_d2d()` 为合法数值结构体。
            unsafe {
                target
                    .CreateSolidColorBrush(&color.to_d2d(), None)
                    .map_err(|e| RenderError::from_win("CreateSolidColorBrush", e))
            }
        }

        /// 懒创建一层透明预乘 BGRA WIC Direct2D 表面（供状态胶囊 / 气泡 / 星弧浮坞 / PNG 快照）。
        pub fn create_layered_surface(
            &self,
            width_dip: f32,
            height_dip: f32,
            dpi: u32,
            polarity: SystemTheme,
        ) -> RenderResult<LayeredSurface> {
            LayeredSurface::new(self, width_dip, height_dip, dpi, polarity)
        }

        /// 懒创建一层 HWND 浮出面板 Direct2D 渲染表面（打开时创建，关闭即销毁）。
        pub fn create_flyout_surface(
            &self,
            raw_hwnd: isize,
            width_px: u32,
            height_px: u32,
            dpi: u32,
            polarity: SystemTheme,
        ) -> RenderResult<FlyoutSurface> {
            FlyoutSurface::new(self, raw_hwnd, width_px, height_px, dpi, polarity)
        }
    }

    unsafe fn build_ui_font_fallback(factory: &IDWriteFactory) -> Option<IDWriteFontFallback> {
        let factory2: IDWriteFactory2 = factory.cast().ok()?;
        let builder = factory2.CreateFontFallbackBuilder().ok()?;

        // 拉丁、数字与常用符号优先使用 Segoe UI Variable Text -> Segoe UI -> Microsoft YaHei UI
        let latin_ranges = [DWRITE_UNICODE_RANGE {
            first: 0x0020,
            last: 0x024F,
        }];
        let segoe_var = to_wide_nul(TypographyScale::UI_LATIN_FALLBACK);
        let segoe_legacy = to_wide_nul(TypographyScale::UI_LEGACY_FALLBACK);
        let yahei = to_wide_nul(TypographyScale::UI_PRIMARY_FONT);
        let latin_targets = [segoe_var.as_ptr(), segoe_legacy.as_ptr(), yahei.as_ptr()];
        let _ = builder.AddMapping(
            &latin_ranges,
            &latin_targets,
            None,
            w!("en-US"),
            PCWSTR::null(),
            1.0,
        );

        // CJK 统一表意文字与标点优先 Microsoft YaHei UI
        let cjk_ranges = [
            DWRITE_UNICODE_RANGE {
                first: 0x3000,
                last: 0x303F,
            },
            DWRITE_UNICODE_RANGE {
                first: 0x4E00,
                last: 0x9FFF,
            },
            DWRITE_UNICODE_RANGE {
                first: 0xFF00,
                last: 0xFFEF,
            },
        ];
        let cjk_targets = [yahei.as_ptr()];
        let _ = builder.AddMapping(
            &cjk_ranges,
            &cjk_targets,
            None,
            w!("zh-CN"),
            PCWSTR::null(),
            1.0,
        );

        if let Ok(sys_fb) = factory2.GetSystemFontFallback() {
            let _ = builder.AddMappings(&sys_fb);
        }
        builder.CreateFontFallback().ok()
    }

    unsafe fn build_mono_font_fallback(factory: &IDWriteFactory) -> Option<IDWriteFontFallback> {
        let factory2: IDWriteFactory2 = factory.cast().ok()?;
        let builder = factory2.CreateFontFallbackBuilder().ok()?;

        let ascii_ranges = [DWRITE_UNICODE_RANGE {
            first: 0x0020,
            last: 0x024F,
        }];
        let cascadia = to_wide_nul(TypographyScale::MONO_PRIMARY_FONT);
        let consolas = to_wide_nul(TypographyScale::MONO_FALLBACK_FONT);
        let yahei = to_wide_nul(TypographyScale::UI_PRIMARY_FONT);
        let mono_targets = [cascadia.as_ptr(), consolas.as_ptr(), yahei.as_ptr()];
        let _ = builder.AddMapping(
            &ascii_ranges,
            &mono_targets,
            None,
            w!("en-US"),
            PCWSTR::null(),
            1.0,
        );
        if let Ok(sys_fb) = factory2.GetSystemFontFallback() {
            let _ = builder.AddMappings(&sys_fb);
        }
        builder.CreateFontFallback().ok()
    }

    fn to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// 预乘 BGRA WIC 支撑的分层透明 Direct2D 表面（强制 `GRAYSCALE` 文本抗锯齿）。
    pub struct LayeredSurface {
        width_dip: f32,
        height_dip: f32,
        dpi: u32,
        width_px: u32,
        height_px: u32,
        wic_bitmap: IWICBitmap,
        target: ID2D1RenderTarget,
    }

    impl LayeredSurface {
        pub fn new(
            ctx: &RenderContext,
            width_dip: f32,
            height_dip: f32,
            dpi: u32,
            polarity: SystemTheme,
        ) -> RenderResult<Self> {
            let effective_dpi = dpi.max(96);
            let width_px = dip_to_px(width_dip, effective_dpi);
            let height_px = dip_to_px(height_dip, effective_dpi);
            let dpi_f = effective_dpi as f32;

            // SAFETY: 使用共享工厂创建与 DPI 匹配的 WIC 32bppPBGRA 位图与软件 D2D 渲染目标。
            unsafe {
                let wic_bitmap = ctx
                    .wic_factory
                    .CreateBitmap(
                        width_px,
                        height_px,
                        &GUID_WICPixelFormat32bppPBGRA,
                        WICBitmapCacheOnLoad,
                    )
                    .map_err(|e| RenderError::from_win("CreateBitmap(layered)", e))?;

                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                    pixelFormat: D2D1_PIXEL_FORMAT {
                        format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                    },
                    dpiX: dpi_f,
                    dpiY: dpi_f,
                    usage: D2D1_RENDER_TARGET_USAGE_NONE,
                    ..Default::default()
                };
                let target = ctx
                    .d2d_factory
                    .CreateWicBitmapRenderTarget(&wic_bitmap, &props)
                    .map_err(|e| RenderError::from_win("CreateWicBitmapRenderTarget", e))?;
                target.SetDpi(dpi_f, dpi_f);
                ctx.configure_text_rendering(&target, true, polarity);

                Ok(Self {
                    width_dip,
                    height_dip,
                    dpi: effective_dpi,
                    width_px,
                    height_px,
                    wic_bitmap,
                    target,
                })
            }
        }

        pub const fn width_dip(&self) -> f32 {
            self.width_dip
        }

        pub const fn height_dip(&self) -> f32 {
            self.height_dip
        }

        pub const fn dpi(&self) -> u32 {
            self.dpi
        }

        pub const fn width_px(&self) -> u32 {
            self.width_px
        }

        pub const fn height_px(&self) -> u32 {
            self.height_px
        }

        pub fn target(&self) -> &ID2D1RenderTarget {
            &self.target
        }

        pub fn wic_bitmap(&self) -> &IWICBitmap {
            &self.wic_bitmap
        }

        /// 复制当前预乘 BGRA 像素（紧致顶向下，`stride == width_px * 4`）。
        pub fn copy_pbgra_bytes(&self) -> RenderResult<Vec<u8>> {
            let stride = self.width_px * 4;
            let mut out = vec![0u8; (stride * self.height_px) as usize];
            // SAFETY: 读取锁定期间将 WIC 位图逐行复制到 `out`，随即释放锁。
            unsafe {
                let lock = self
                    .wic_bitmap
                    .Lock(std::ptr::null(), WICBitmapLockRead.0 as u32)
                    .map_err(|e| RenderError::from_win("LayeredSurface::Lock", e))?;
                let mut ptr = std::ptr::null_mut();
                let mut len = 0u32;
                lock.GetDataPointer(&mut len, &mut ptr)
                    .map_err(|e| RenderError::from_win("LayeredSurface::GetDataPointer", e))?;
                let src_stride = lock
                    .GetStride()
                    .map_err(|e| RenderError::from_win("LayeredSurface::GetStride", e))?;
                if ptr.is_null() || src_stride < stride || len < src_stride * self.height_px {
                    return Err(RenderError::InvalidInput(
                        "unexpected WIC layered bitmap lock layout".into(),
                    ));
                }
                let src = std::slice::from_raw_parts(ptr, len as usize);
                for y in 0..self.height_px as usize {
                    let s_off = y * src_stride as usize;
                    let d_off = y * stride as usize;
                    out[d_off..d_off + stride as usize]
                        .copy_from_slice(&src[s_off..s_off + stride as usize]);
                }
            }
            Ok(out)
        }

        /// 将当前分层透明预乘表面提交到 `WS_EX_LAYERED` 窗口（`UpdateLayeredWindow` + `ULW_ALPHA`）。
        pub fn present_to_layered_window(
            &self,
            raw_hwnd: isize,
            screen_x: i32,
            screen_y: i32,
        ) -> RenderResult<()> {
            if raw_hwnd == 0 {
                return Err(RenderError::InvalidInput("null HWND".into()));
            }
            let pixels = self.copy_pbgra_bytes()?;
            let hwnd = HWND(raw_hwnd as *mut c_void);
            let w = self.width_px as i32;
            let h = self.height_px as i32;

            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            struct DibCleanup {
                dc: HDC,
                bmp: HBITMAP,
                old: HGDIOBJ,
            }
            impl Drop for DibCleanup {
                fn drop(&mut self) {
                    // SAFETY: 与 `CreateCompatibleDC` / `CreateDIBSection` 成对清理。
                    unsafe {
                        if !self.old.is_invalid() {
                            let _ = SelectObject(self.dc, self.old);
                        }
                        if !self.bmp.is_invalid() {
                            let _ = DeleteObject(self.bmp.into());
                        }
                        if !self.dc.is_invalid() {
                            let _ = DeleteDC(self.dc);
                        }
                    }
                }
            }

            // SAFETY: 创建临时顶向下 32 位 DIB、拷贝已校验尺寸的像素并提交 `UpdateLayeredWindow`，随后由 RAII 释放。
            unsafe {
                let dc = CreateCompatibleDC(None);
                if dc.is_invalid() {
                    return Err(RenderError::WindowsApi {
                        context: "CreateCompatibleDC",
                        detail: "failed to create memory DC".into(),
                    });
                }
                let mut bits = std::ptr::null_mut();
                let bmp = match CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = DeleteDC(dc);
                        return Err(RenderError::from_win("CreateDIBSection", e));
                    }
                };
                let old = SelectObject(dc, bmp.into());
                let _cleanup = DibCleanup { dc, bmp, old };
                if old.is_invalid() || bits.is_null() {
                    return Err(RenderError::WindowsApi {
                        context: "SelectObject(DIB)",
                        detail: "failed to bind DIB into DC".into(),
                    });
                }
                std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits.cast::<u8>(), pixels.len());
                let size = SIZE { cx: w, cy: h };
                let at = POINT {
                    x: screen_x,
                    y: screen_y,
                };
                let src_pt = POINT::default();
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                UpdateLayeredWindow(
                    hwnd,
                    None,
                    Some(&at),
                    Some(&size),
                    Some(dc),
                    Some(&src_pt),
                    COLORREF(0),
                    Some(&blend),
                    ULW_ALPHA,
                )
                .map_err(|e| RenderError::from_win("UpdateLayeredWindow", e))
            }
        }
    }

    /// 懒创建 HWND 浮出面板 Direct2D 表面（打开创建，关闭即释放，零空闲显存）。
    pub struct FlyoutSurface {
        target: ID2D1HwndRenderTarget,
        base_target: ID2D1RenderTarget,
        dpi: u32,
        width_px: u32,
        height_px: u32,
    }

    impl FlyoutSurface {
        pub fn new(
            ctx: &RenderContext,
            raw_hwnd: isize,
            width_px: u32,
            height_px: u32,
            dpi: u32,
            polarity: SystemTheme,
        ) -> RenderResult<Self> {
            if raw_hwnd == 0 {
                return Err(RenderError::InvalidInput("null HWND".into()));
            }
            let effective_dpi = dpi.max(96);
            let dpi_f = effective_dpi as f32;
            let w = width_px.max(1);
            let h = height_px.max(1);

            let rt_props = D2D1_RENDER_TARGET_PROPERTIES {
                // 浮窗只在内容变化时绘制，使用 Direct2D 软件目标避免常驻图形设备缓存。
                r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                pixelFormat: D2D1_PIXEL_FORMAT {
                    format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
                },
                dpiX: dpi_f,
                dpiY: dpi_f,
                usage: D2D1_RENDER_TARGET_USAGE_NONE,
                ..Default::default()
            };
            let hwnd_props = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                hwnd: HWND(raw_hwnd as *mut c_void),
                pixelSize: D2D_SIZE_U {
                    width: w,
                    height: h,
                },
                presentOptions: D2D1_PRESENT_OPTIONS_NONE,
            };

            // SAFETY: 有效 HWND 与共享工厂创建 HWND 渲染目标。
            unsafe {
                let target = ctx
                    .d2d_factory
                    .CreateHwndRenderTarget(&rt_props, &hwnd_props)
                    .map_err(|e| RenderError::from_win("CreateHwndRenderTarget", e))?;
                let base_target: ID2D1RenderTarget = target
                    .cast()
                    .map_err(|e| RenderError::from_win("cast(ID2D1RenderTarget)", e))?;
                base_target.SetDpi(dpi_f, dpi_f);
                ctx.configure_text_rendering(&base_target, false, polarity);
                Ok(Self {
                    target,
                    base_target,
                    dpi: effective_dpi,
                    width_px: w,
                    height_px: h,
                })
            }
        }

        pub fn target(&self) -> &ID2D1RenderTarget {
            &self.base_target
        }

        pub fn hwnd_target(&self) -> &ID2D1HwndRenderTarget {
            &self.target
        }

        pub const fn dpi(&self) -> u32 {
            self.dpi
        }

        pub const fn pixel_size(&self) -> (u32, u32) {
            (self.width_px, self.height_px)
        }

        /// 响应 `WM_DPICHANGED` / `WM_SIZE` 按物理像素重建尺寸与 DPI。
        pub fn resize(
            &mut self,
            ctx: &RenderContext,
            width_px: u32,
            height_px: u32,
            dpi: u32,
            polarity: SystemTheme,
        ) -> RenderResult<()> {
            let effective_dpi = dpi.max(96);
            let dpi_f = effective_dpi as f32;
            let size = D2D_SIZE_U {
                width: width_px.max(1),
                height: height_px.max(1),
            };
            // SAFETY: 合法尺寸与渲染目标句柄。
            unsafe {
                self.target
                    .Resize(&size)
                    .map_err(|e| RenderError::from_win("HwndRenderTarget::Resize", e))?;
                self.base_target.SetDpi(dpi_f, dpi_f);
                ctx.configure_text_rendering(&self.base_target, false, polarity);
            }
            self.dpi = effective_dpi;
            self.width_px = size.width;
            self.height_px = size.height;
            Ok(())
        }
    }

    pub(super) fn apply_flyout_dwm_attributes(
        raw_hwnd: isize,
        theme: &ThemeTokens,
        backdrop: FlyoutBackdrop,
    ) -> DwmApplyResult {
        let mut out = DwmApplyResult::default();
        if raw_hwnd == 0 {
            return out;
        }
        let hwnd = HWND(raw_hwnd as *mut c_void);

        // SAFETY: 各 DWM 属性均传递精确大小与类型的栈变量，Win10 不支持时返回错误被安全吸收。
        unsafe {
            let dark: i32 = i32::from(theme.is_dark());
            out.dark_mode_applied = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                std::ptr::from_ref(&dark).cast(),
                std::mem::size_of::<i32>() as u32,
            )
            .is_ok();

            let corner = DWMWCP_ROUND;
            out.rounded_corners = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                std::ptr::from_ref(&corner).cast(),
                std::mem::size_of_val(&corner) as u32,
            )
            .is_ok();

            let border_colorref: u32 = theme.palette.border_outer.to_colorref();
            out.border_tinted = DwmSetWindowAttribute(
                hwnd,
                DWMWA_BORDER_COLOR,
                std::ptr::from_ref(&border_colorref).cast(),
                std::mem::size_of::<u32>() as u32,
            )
            .is_ok();

            let backdrop_val = match backdrop {
                FlyoutBackdrop::TransientAcrylic => DWMSBT_TRANSIENTWINDOW,
                FlyoutBackdrop::MainMica => DWMSBT_MAINWINDOW,
                FlyoutBackdrop::SolidFallback => DWMSBT_NONE,
            };
            out.backdrop_applied = DwmSetWindowAttribute(
                hwnd,
                DWMWA_SYSTEMBACKDROP_TYPE,
                std::ptr::from_ref(&backdrop_val).cast(),
                std::mem::size_of_val(&backdrop_val) as u32,
            )
            .is_ok();
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use crate::theme::TypographyScale;

    #[test]
    fn half_pixel_snapping_aligns_physically_across_100_to_200_dpi() {
        for dpi in [96u32, 120, 144, 168, 192] {
            let scale = dpi_scale(dpi);
            for dip in [0.0_f32, 1.0, 12.0, 15.3, 44.0, 348.0] {
                let snapped = snap_half_pixel(dip, dpi);
                let phys = snapped * scale;
                let frac = (phys - phys.floor() - 0.5).abs();
                assert!(
                    frac < 1e-4,
                    "dpi={dpi}, dip={dip}, snapped={snapped}, phys={phys}"
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn shared_render_context_measures_cjk_and_tnum_metrics() {
        let ctx = RenderContext::new().expect("RenderContext initializes");
        let (w_cjk, h_cjk) = ctx
            .measure_text("进度 · 订阅额度", TypographyScale::TITLE_FLYOUT, 300.0, false)
            .expect("measure CJK");
        assert!(w_cjk > 40.0 && h_cjk >= 18.0);

        let (w1, _) = ctx
            .measure_text("11%", TypographyScale::METRIC_QUOTA, 200.0, false)
            .expect("measure 11%");
        let (w2, _) = ctx
            .measure_text("88%", TypographyScale::METRIC_QUOTA, 200.0, false)
            .expect("measure 88%");
        // tnum 开启后相同位数的数字宽度应极其接近
        assert!((w1 - w2).abs() < 1.5, "tnum width drift: w1={w1}, w2={w2}");
    }
}
