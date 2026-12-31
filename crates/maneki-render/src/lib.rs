//! `maneki-render` — Maneki v3 纯 Rust Direct2D + DirectWrite + DWM + WIC + VP9 「笺纸星阁 · Atelier Folio」渲染引擎。
//!
//! 模块分工：
//! - [`theme`]：3 角色（星夜小招 / 桃桃猴 / 青团龙）× 晴日笺纸 (Light) / 星夜墨纸 (Dark) 完整色彩、排印、间距与圆角令牌；
//! - [`atlas`]：已校验稀疏行程动作片段缓存、WIC PNG 头像解码与可选静态 `libvpx 1.17.0` VP9+Alpha 解码（`feature = "vp9"`）；
//! - [`d2d`]：共享 Direct2D / DirectWrite / WIC 上下文、`GRAYSCALE` 分层透明表面、懒创建 HWND 浮出表面与 Win11 DWM 适配；
//! - [`icons`]：纯 Direct2D `ID2D1PathGeometry` 抗锯齿矢量图标库（`1.5 dip` 圆端圆角）；
//! - [`widgets`]：声明式命中测试模型与四层界面渲染器（环境胶囊 / 气泡 / 星弧浮坞 / 进度 / 用量 / 设置 5 标签 / 两步引导卡）；
//! - [`motion`]：按需步进临界阻尼弹簧与 `cubic-bezier(0.22, 1.0, 0.36, 1.0)` 微动效引擎（0% 空闲 CPU）；
//! - [`snapshot`]：离屏 WIC + Direct2D PNG 视觉快照导出工具。

pub mod atlas;
pub mod d2d;
pub mod icons;
pub mod motion;
pub mod snapshot;
pub mod theme;
pub mod widgets;

use thiserror::Error;

/// `maneki-render` 统一错误类型。
#[derive(Debug, Error)]
pub enum RenderError {
    /// 当前平台不支持 Windows Direct2D / DirectWrite / WIC 渲染。
    #[error("unsupported platform")]
    UnsupportedPlatform,

    /// 调用方传入的参数或资源尺寸非法。
    #[error("invalid render input: {0}")]
    InvalidInput(String),

    /// 底层 Direct2D / DirectWrite / WIC / Win32 API 返回错误。
    #[error("windows graphics api error ({context}): {detail}")]
    WindowsApi {
        context: &'static str,
        detail: String,
    },
}

impl RenderError {
    #[cfg(windows)]
    pub(crate) fn from_win(context: &'static str, err: windows::core::Error) -> Self {
        Self::WindowsApi {
            context,
            detail: format!("HRESULT 0x{:08X}", err.code().0 as u32),
        }
    }
}

/// 本 crate 统一结果别名。
pub type RenderResult<T> = Result<T, RenderError>;

pub use atlas::{
    decode_portrait_png, load_portrait_file, load_with_index, AtlasEntry, AtlasIndex, Clip,
    DecodedPortrait, Display, PortraitSet, Request, ACTIVE_ATLAS_EXTENSION, COLUMNS, HIT_ALPHA,
    SIDE,
};
#[cfg(windows)]
pub use d2d::{FlyoutSurface, LayeredSurface, RenderContext};
pub use d2d::{
    apply_flyout_dwm_attributes, dip_to_px, dpi_scale, hairline_width_dip, snap_half_pixel,
    snap_pixel, DwmApplyResult, FlyoutBackdrop, TextAlign, TextVAlign,
};
pub use icons::{IconKind, ALL_ICONS};
pub use motion::{
    ArcDockMotion, BubbleMotion, CriticallyDampedSpring, CubicBezier, MotionTimings,
    TimedTransition, UiMotionState,
};
pub use snapshot::{render_scene_to_png, render_scene_to_png_bytes};
pub use theme::{
    character_palette, detect_windows_theme, resolve_theme, semantic_tokens, AppearanceMode,
    CharacterPalette, CharacterThemeId, Color, FontFamilyRole, LayoutDimensions, Radii,
    SemanticTokens, SemanticTone, Spacing, SystemTheme, TextStyleSpec, ThemeTokens, TypeRole,
    TypographyScale, ALL_CHARACTER_THEMES,
};
pub use widgets::{
    ActionCategory, ActionGridItem, AmbientPhase, AmbientPillModel, ApiDrawerTestResult,
    ApiKeyDrawerModel, ArcDockItem, ArcDockModel, AuditFilterKind, AuditTimelineRow, BubbleModel,
    BubbleTone, CompanionshipSettingsModel, ConnectionHostRow, ConnectionHostStatus,
    DiagnosticsHealthStrip, DiagnosticsSettingsModel, EditFrameRect, FallbackCardModel, HitAction,
    HitTarget, HostDetailModel, InteractionState, PairedClientCard, PairedClientGroup, PointDip,
    PreferenceSettingsModel, ProgressFlyoutModel, ProgressGroupMode, RectDip, ScrollViewport,
    SessionCardModel, SessionPhaseBadge, SettingsFlyoutModel, SettingsTab, UiRenderOutput, UiScene,
    UiView, UsageFlyoutModel, UsageFreshness, UsageProviderCard, UsageRegionChoice, UsageViewMode,
    WelcomeCardModel, WelcomeHostOption, WelcomeStep,
};
