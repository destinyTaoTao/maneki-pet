//! 「笺纸星阁 · Atelier Folio」双极性色彩、字体排印与空间尺度令牌。
//!
//! 精确对齐 `docs/architecture.md §10.7` 与视觉规范：
//! - 3 套角色专属调色板（星夜小招 / 桃桃猴 / 青团龙）× 晴日笺纸 (Light) / 星夜墨纸 (Dark)；
//! - 通用语义状态色（待答琥珀、健康验证绿、告急错误红、过期离线灰、键盘焦点环）；
//! - DirectWrite 字阶（含 OpenType `tnum` 等宽数字标记与 `Cascadia Mono` 代码字体栈）；
//! - 谐和间距与圆角常数。

pub use maneki_core::routine::AppearanceMode;
pub use maneki_platform_win::{detect_windows_theme, resolve_theme, SystemTheme};
use serde::{Deserialize, Serialize};

/// 3 套正式角色主题标识（与 `maneki_core::APPROVED_PACKS` 保持 1:1 映射）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CharacterThemeId {
    /// 星夜小招（银发月牙 · 星夜手账）
    #[default]
    StarlightNeko,
    /// 桃桃猴（朱红发带 · 暖笺送信）
    MomoMonkey,
    /// 青团龙（金角青玉 · 云纹守夜）
    TaroDragon,
}

/// 全部 3 套正式角色主题（固定展示顺序）。
pub const ALL_CHARACTER_THEMES: &[CharacterThemeId] = &[
    CharacterThemeId::StarlightNeko,
    CharacterThemeId::MomoMonkey,
    CharacterThemeId::TaroDragon,
];

impl CharacterThemeId {
    /// 对应 `APPROVED_PACKS` 动作包 ID。
    pub const fn pack_id(self) -> &'static str {
        match self {
            Self::StarlightNeko => "starlight-neko",
            Self::MomoMonkey => "momo-monkey",
            Self::TaroDragon => "taro-dragon",
        }
    }

    /// 对应 `apps/desktop/public/variants/<file>` 头像 PNG 文件名。
    pub const fn portrait_filename(self) -> &'static str {
        match self {
            Self::StarlightNeko => "starlight.png",
            Self::MomoMonkey => "monkey.png",
            Self::TaroDragon => "dragon.png",
        }
    }

    /// 中文角色展示名。
    pub const fn display_name(self) -> &'static str {
        match self {
            Self::StarlightNeko => "星夜小招",
            Self::MomoMonkey => "桃桃猴",
            Self::TaroDragon => "青团龙",
        }
    }

    /// 角色副标题（用于新手引导与形象卡片）。
    pub const fn tagline(self) -> &'static str {
        match self {
            Self::StarlightNeko => "银发月牙 · 星夜手账",
            Self::MomoMonkey => "朱红发带 · 暖笺送信",
            Self::TaroDragon => "金角青玉 · 云纹守夜",
        }
    }

    /// 从动作包 ID 或兼容旧名解析角色主题；未知或已退役 `mikan-cat` 回退星夜小招。
    pub fn from_pack_id(id: &str) -> Self {
        match id {
            "momo-monkey" | "monkey" => Self::MomoMonkey,
            "taro-dragon" | "dragon" => Self::TaroDragon,
            _ => Self::StarlightNeko,
        }
    }
}

/// 线性直通 RGBA 颜色值（各通道 `[0.0, 1.0]`，供 Direct2D 与测试精确断言）。
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Color {
    pub r: f32,
    pub g: f32,
    pub b: f32,
    pub a: f32,
}

impl Color {
    /// 由 8 位 sRGB 通道与透明度构造颜色。
    pub const fn rgba8(r: u8, g: u8, b: u8, a: f32) -> Self {
        Self {
            r: (r as f32) / 255.0,
            g: (g as f32) / 255.0,
            b: (b as f32) / 255.0,
            a,
        }
    }

    /// 由不透明 24 位十六进制 RGB（如 `0x4A60B8`）构造颜色。
    pub const fn hex(rgb: u32) -> Self {
        Self::rgba8(((rgb >> 16) & 0xFF) as u8, ((rgb >> 8) & 0xFF) as u8, (rgb & 0xFF) as u8, 1.0)
    }

    /// 返回修改透明度后的副本。
    pub const fn with_alpha(self, alpha: f32) -> Self {
        Self { a: alpha, ..self }
    }

    /// 转换为 8 位 `(r, g, b, a)` 元组。
    pub fn to_rgba8(self) -> (u8, u8, u8, u8) {
        let clamp = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as u8;
        (clamp(self.r), clamp(self.g), clamp(self.b), clamp(self.a))
    }

    /// 转换为 Win32 GDI/DWM `COLORREF` (`0x00BBGGRR`)。
    pub fn to_colorref(self) -> u32 {
        let (r, g, b, _) = self.to_rgba8();
        ((b as u32) << 16) | ((g as u32) << 8) | (r as u32)
    }

    /// 线性插值两个颜色（用于微动效悬停与主题过渡）。
    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        Self {
            r: self.r + (other.r - self.r) * t,
            g: self.g + (other.g - self.g) * t,
            b: self.b + (other.b - self.b) * t,
            a: self.a + (other.a - self.a) * t,
        }
    }

    /// 转换为 Direct2D `D2D1_COLOR_F`。
    #[cfg(windows)]
    pub const fn to_d2d(self) -> windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
        windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F {
            r: self.r,
            g: self.g,
            b: self.b,
            a: self.a,
        }
    }
}

/// 单个角色在某一极性（Light 或 Dark）下的表面、墨色与点缀令牌。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CharacterPalette {
    /// 浮出面板底色（带柔和透明度，配合 Acrylic 或降级纸笺背景）。
    pub surface_flyout: Color,
    /// 不透明面板基准色（用于 Win10 降级或离屏不透明卡片底衬）。
    pub surface_flyout_opaque: Color,
    /// 卡片 / 输入框表面色。
    pub surface_card: Color,
    /// 柔和色块 / 徽章底色 / 活动分组底色。
    pub surface_tonal: Color,
    /// 悬停交互底色。
    pub surface_hover: Color,
    /// 外框描边色（`DWMWA_BORDER_COLOR` 与分层浮层外描边）。
    pub border_outer: Color,
    /// 卡片与分割线细边框。
    pub border_subtle: Color,
    /// 顶部 1px 内光泽高光线。
    pub border_sheen: Color,
    /// 主墨色正文。
    pub ink_primary: Color,
    /// 次级正文墨色。
    pub ink_secondary: Color,
    /// 元数据 / 辅助说明墨色。
    pub ink_tertiary: Color,
    /// 角色主点缀色（主按钮、激活态、焦点环、健康进度条）。
    pub accent_primary: Color,
    /// 角色深强调色（按下/高对比点缀）。
    pub accent_strong: Color,
    /// 叠加在 `accent_primary` 之上的前景色。
    pub accent_on: Color,
    /// 铃铛 / 星芒 / 金角高光金。
    pub accent_spark: Color,
    /// 柔和投影基色。
    pub shadow_ambient: Color,
}

/// 语义徽章 / 状态提示的完整配色三元组。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SemanticTone {
    pub text: Color,
    pub fill: Color,
    pub border: Color,
}

/// 全角色通用的语义状态令牌（Light / Dark 各一套）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SemanticTokens {
    /// 等待输入 / 需要注意（琥珀色）。
    pub waiting: SemanticTone,
    /// 思考 / 工作中（跟随角色 `accent_primary` + `surface_tonal`）。
    pub working: SemanticTone,
    /// 健康 / 已验证 / 在线（翠绿色）。
    pub healthy: SemanticTone,
    /// 告急 / 低额度 ≤10% / 错误（朱红色）。
    pub critical: SemanticTone,
    /// 过期 / 上次读数 / 离线 / 已撤销（石板灰）。
    pub stale: SemanticTone,
    /// 中等额度警告（11%–25% 燃料条专用琥珀条色）。
    pub quota_warn_bar: Color,
    /// 过期 / 降饱和燃料条底色。
    pub quota_stale_bar: Color,
    /// 仅键盘焦点可见的 2.0 dip 外焦点环颜色。
    pub focus_ring: Color,
}

/// 汇总后的完整有效主题令牌（单一渲染帧只传递此结构体）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ThemeTokens {
    pub character: CharacterThemeId,
    pub polarity: SystemTheme,
    pub palette: CharacterPalette,
    pub semantic: SemanticTokens,
}

impl ThemeTokens {
    /// 根据角色与已知极性构建完整主题令牌。
    pub const fn new(character: CharacterThemeId, polarity: SystemTheme) -> Self {
        let palette = character_palette(character, polarity);
        let semantic = semantic_tokens(polarity, palette);
        Self {
            character,
            polarity,
            palette,
            semantic,
        }
    }

    /// 结合外观偏好（`Auto` / `Light` / `Dark`）与本机 Windows 主题解析最终令牌。
    pub fn resolve(character: CharacterThemeId, mode: AppearanceMode) -> Self {
        let effective = resolve_theme(mode, detect_windows_theme());
        Self::new(character, effective)
    }

    /// 是否处于深色墨笺模式。
    pub const fn is_dark(&self) -> bool {
        matches!(self.polarity, SystemTheme::Dark)
    }
}

/// 返回精确匹配设计规范的 3 角色 × 2 极性调色板。
pub const fn character_palette(
    character: CharacterThemeId,
    polarity: SystemTheme,
) -> CharacterPalette {
    match (character, polarity) {
        (CharacterThemeId::StarlightNeko, SystemTheme::Light) => CharacterPalette {
            surface_flyout: Color::rgba8(249, 250, 255, 0.95),
            surface_flyout_opaque: Color::hex(0xF9FAFF),
            surface_card: Color::hex(0xFFFFFF),
            surface_tonal: Color::hex(0xEBEEFD),
            surface_hover: Color::hex(0xE1E7FC),
            border_outer: Color::rgba8(76, 98, 184, 0.26),
            border_subtle: Color::hex(0xDCE3F6),
            border_sheen: Color::rgba8(255, 255, 255, 0.85),
            ink_primary: Color::hex(0x1F253D),
            ink_secondary: Color::hex(0x576385),
            ink_tertiary: Color::hex(0x838EAD),
            accent_primary: Color::hex(0x4A60B8),
            accent_strong: Color::hex(0x364A9B),
            accent_on: Color::hex(0xFFFFFF),
            accent_spark: Color::hex(0xD89F24),
            shadow_ambient: Color::rgba8(25, 35, 72, 0.16),
        },
        (CharacterThemeId::StarlightNeko, SystemTheme::Dark) => CharacterPalette {
            surface_flyout: Color::rgba8(24, 28, 43, 0.94),
            surface_flyout_opaque: Color::hex(0x181C2B),
            surface_card: Color::hex(0x21263B),
            surface_tonal: Color::hex(0x2A3250),
            surface_hover: Color::hex(0x323C5E),
            border_outer: Color::rgba8(155, 176, 255, 0.22),
            border_subtle: Color::rgba8(255, 255, 255, 0.08),
            border_sheen: Color::rgba8(255, 255, 255, 0.10),
            ink_primary: Color::hex(0xEEF1FC),
            ink_secondary: Color::hex(0xA1ACC9),
            ink_tertiary: Color::hex(0x727DA0),
            accent_primary: Color::hex(0x859EFF),
            accent_strong: Color::hex(0xA3B7FF),
            accent_on: Color::hex(0x0F1426),
            accent_spark: Color::hex(0xF2C45A),
            shadow_ambient: Color::rgba8(4, 7, 18, 0.48),
        },
        (CharacterThemeId::MomoMonkey, SystemTheme::Light) => CharacterPalette {
            surface_flyout: Color::rgba8(255, 249, 245, 0.95),
            surface_flyout_opaque: Color::hex(0xFFF9F5),
            surface_card: Color::hex(0xFFFEFD),
            surface_tonal: Color::hex(0xFDE8E2),
            surface_hover: Color::hex(0xFADCD3),
            border_outer: Color::rgba8(182, 63, 68, 0.24),
            border_subtle: Color::hex(0xF1D4CD),
            border_sheen: Color::rgba8(255, 255, 255, 0.88),
            ink_primary: Color::hex(0x3B222C),
            ink_secondary: Color::hex(0x7A525B),
            ink_tertiary: Color::hex(0xA47E85),
            accent_primary: Color::hex(0xBA3E43),
            accent_strong: Color::hex(0x942B32),
            accent_on: Color::hex(0xFFFFFF),
            accent_spark: Color::hex(0xD48622),
            shadow_ambient: Color::rgba8(68, 26, 32, 0.15),
        },
        (CharacterThemeId::MomoMonkey, SystemTheme::Dark) => CharacterPalette {
            surface_flyout: Color::rgba8(36, 25, 28, 0.94),
            surface_flyout_opaque: Color::hex(0x24191C),
            surface_card: Color::hex(0x2F2024),
            surface_tonal: Color::hex(0x3F272C),
            surface_hover: Color::hex(0x4B2E34),
            border_outer: Color::rgba8(244, 154, 142, 0.22),
            border_subtle: Color::rgba8(255, 255, 255, 0.08),
            border_sheen: Color::rgba8(255, 255, 255, 0.09),
            ink_primary: Color::hex(0xFCEEEB),
            ink_secondary: Color::hex(0xC9A4A8),
            ink_tertiary: Color::hex(0x967378),
            accent_primary: Color::hex(0xF27B76),
            accent_strong: Color::hex(0xFF9994),
            accent_on: Color::hex(0x261114),
            accent_spark: Color::hex(0xF0B254),
            shadow_ambient: Color::rgba8(12, 4, 6, 0.50),
        },
        (CharacterThemeId::TaroDragon, SystemTheme::Light) => CharacterPalette {
            surface_flyout: Color::rgba8(245, 252, 250, 0.95),
            surface_flyout_opaque: Color::hex(0xF5FCFA),
            surface_card: Color::hex(0xFFFFFF),
            surface_tonal: Color::hex(0xDFF3EE),
            surface_hover: Color::hex(0xCFECE5),
            border_outer: Color::rgba8(17, 114, 104, 0.24),
            border_subtle: Color::hex(0xCBE4DF),
            border_sheen: Color::rgba8(255, 255, 255, 0.85),
            ink_primary: Color::hex(0x162C3B),
            ink_secondary: Color::hex(0x476670),
            ink_tertiary: Color::hex(0x729199),
            accent_primary: Color::hex(0x11746A),
            accent_strong: Color::hex(0x095850),
            accent_on: Color::hex(0xFFFFFF),
            accent_spark: Color::hex(0xCC9028),
            shadow_ambient: Color::rgba8(15, 44, 48, 0.15),
        },
        (CharacterThemeId::TaroDragon, SystemTheme::Dark) => CharacterPalette {
            surface_flyout: Color::rgba8(20, 34, 36, 0.94),
            surface_flyout_opaque: Color::hex(0x142224),
            surface_card: Color::hex(0x1B2D30),
            surface_tonal: Color::hex(0x1F3B3D),
            surface_hover: Color::hex(0x26484B),
            border_outer: Color::rgba8(116, 214, 196, 0.22),
            border_subtle: Color::rgba8(255, 255, 255, 0.08),
            border_sheen: Color::rgba8(255, 255, 255, 0.09),
            ink_primary: Color::hex(0xE9F7F4),
            ink_secondary: Color::hex(0x97BABB),
            ink_tertiary: Color::hex(0x6A8E90),
            accent_primary: Color::hex(0x4FD1BA),
            accent_strong: Color::hex(0x7CE3D0),
            accent_on: Color::hex(0x0B1F1E),
            accent_spark: Color::hex(0xECC05B),
            shadow_ambient: Color::rgba8(4, 12, 14, 0.50),
        },
    }
}

/// 返回通用语义状态令牌。
pub const fn semantic_tokens(polarity: SystemTheme, palette: CharacterPalette) -> SemanticTokens {
    match polarity {
        SystemTheme::Light => SemanticTokens {
            waiting: SemanticTone {
                text: Color::hex(0xB45309),
                fill: Color::rgba8(245, 158, 11, 0.14),
                border: Color::rgba8(217, 119, 6, 0.38),
            },
            working: SemanticTone {
                text: palette.accent_primary,
                fill: palette.surface_tonal,
                border: palette.border_outer,
            },
            healthy: SemanticTone {
                text: Color::hex(0x15803D),
                fill: Color::rgba8(22, 163, 74, 0.12),
                border: Color::rgba8(22, 163, 74, 0.30),
            },
            critical: SemanticTone {
                text: Color::hex(0xC23B38),
                fill: Color::rgba8(220, 38, 38, 0.11),
                border: Color::rgba8(220, 38, 38, 0.32),
            },
            stale: SemanticTone {
                text: Color::hex(0x64748B),
                fill: Color::rgba8(100, 116, 139, 0.12),
                border: Color::rgba8(100, 116, 139, 0.28),
            },
            quota_warn_bar: Color::hex(0xD97706),
            quota_stale_bar: Color::hex(0x94A3B8),
            focus_ring: palette.accent_primary,
        },
        SystemTheme::Dark => SemanticTokens {
            waiting: SemanticTone {
                text: Color::hex(0xFBBF24),
                fill: Color::rgba8(251, 191, 36, 0.16),
                border: Color::rgba8(217, 119, 6, 0.38),
            },
            working: SemanticTone {
                text: palette.accent_primary,
                fill: palette.surface_tonal,
                border: palette.border_outer,
            },
            healthy: SemanticTone {
                text: Color::hex(0x4ADE80),
                fill: Color::rgba8(74, 222, 128, 0.15),
                border: Color::rgba8(74, 222, 128, 0.30),
            },
            critical: SemanticTone {
                text: Color::hex(0xF87171),
                fill: Color::rgba8(248, 113, 113, 0.15),
                border: Color::rgba8(248, 113, 113, 0.34),
            },
            stale: SemanticTone {
                text: Color::hex(0x94A3B8),
                fill: Color::rgba8(148, 163, 184, 0.14),
                border: Color::rgba8(148, 163, 184, 0.28),
            },
            quota_warn_bar: Color::hex(0xF59E0B),
            quota_stale_bar: Color::hex(0x64748B),
            focus_ring: palette.accent_primary,
        },
    }
}

// ---------------------------------------------------------------------------
// 字体排印体系（DirectWrite 100%–200% DPI）
// ---------------------------------------------------------------------------

/// 字体栈标识。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FontFamilyRole {
    /// 主 UI 栈：`Microsoft YaHei UI` + `Segoe UI Variable Text` / `Segoe UI`
    UiSans,
    /// 等宽代码/数字栈：`Cascadia Mono` + `Consolas`
    Mono,
}

/// 单条排印样式规格。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextStyleSpec {
    pub size_dip: f32,
    pub weight: u32,
    pub line_height_dip: f32,
    pub family: FontFamilyRole,
    /// 是否强制启用 OpenType `tnum`（等宽数字）。
    pub tabular_numerals: bool,
}

/// 语义字阶角色枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TypeRole {
    TitleFlyout,
    TitleSection,
    BodyPrimary,
    BodySecondary,
    CaptionMeta,
    MetricQuota,
    CodeInline,
    BadgeLabel,
}

/// 完整 DirectWrite 排印标尺常量。
pub struct TypographyScale;

impl TypographyScale {
    pub const UI_PRIMARY_FONT: &'static str = "Microsoft YaHei UI";
    pub const UI_LATIN_FALLBACK: &'static str = "Segoe UI Variable Text";
    pub const UI_LEGACY_FALLBACK: &'static str = "Segoe UI";
    pub const MONO_PRIMARY_FONT: &'static str = "Cascadia Mono";
    pub const MONO_FALLBACK_FONT: &'static str = "Consolas";

    pub const TITLE_FLYOUT: TextStyleSpec = TextStyleSpec {
        size_dip: 14.5,
        weight: 600,
        line_height_dip: 20.0,
        family: FontFamilyRole::UiSans,
        tabular_numerals: false,
    };
    pub const TITLE_SECTION: TextStyleSpec = TextStyleSpec {
        size_dip: 12.5,
        weight: 600,
        line_height_dip: 18.0,
        family: FontFamilyRole::UiSans,
        tabular_numerals: false,
    };
    pub const BODY_PRIMARY: TextStyleSpec = TextStyleSpec {
        size_dip: 13.0,
        weight: 500,
        line_height_dip: 19.0,
        family: FontFamilyRole::UiSans,
        tabular_numerals: false,
    };
    pub const BODY_SECONDARY: TextStyleSpec = TextStyleSpec {
        size_dip: 12.0,
        weight: 400,
        line_height_dip: 17.0,
        family: FontFamilyRole::UiSans,
        tabular_numerals: false,
    };
    pub const CAPTION_META: TextStyleSpec = TextStyleSpec {
        size_dip: 11.0,
        weight: 400,
        line_height_dip: 15.0,
        family: FontFamilyRole::UiSans,
        tabular_numerals: true,
    };
    pub const METRIC_QUOTA: TextStyleSpec = TextStyleSpec {
        size_dip: 13.5,
        weight: 700,
        line_height_dip: 18.0,
        family: FontFamilyRole::UiSans,
        tabular_numerals: true,
    };
    pub const CODE_INLINE: TextStyleSpec = TextStyleSpec {
        size_dip: 11.5,
        weight: 400,
        line_height_dip: 16.0,
        family: FontFamilyRole::Mono,
        tabular_numerals: true,
    };
    pub const BADGE_LABEL: TextStyleSpec = TextStyleSpec {
        size_dip: 11.0,
        weight: 600,
        line_height_dip: 15.0,
        family: FontFamilyRole::UiSans,
        tabular_numerals: true,
    };

    pub const fn spec(role: TypeRole) -> TextStyleSpec {
        match role {
            TypeRole::TitleFlyout => Self::TITLE_FLYOUT,
            TypeRole::TitleSection => Self::TITLE_SECTION,
            TypeRole::BodyPrimary => Self::BODY_PRIMARY,
            TypeRole::BodySecondary => Self::BODY_SECONDARY,
            TypeRole::CaptionMeta => Self::CAPTION_META,
            TypeRole::MetricQuota => Self::METRIC_QUOTA,
            TypeRole::CodeInline => Self::CODE_INLINE,
            TypeRole::BadgeLabel => Self::BADGE_LABEL,
        }
    }
}

// ---------------------------------------------------------------------------
// 间距、圆角与层级维度常数（全部以 dip 表示）
// ---------------------------------------------------------------------------

/// 间距标尺（4 / 8 / 12 / 16 / 20 dip）。
pub struct Spacing;

impl Spacing {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 20.0;
    pub const MIN_HIT_HEIGHT: f32 = 32.0;
    pub const ICON_BUTTON_SIZE: f32 = 28.0;
    pub const FOCUS_RING_WIDTH: f32 = 2.0;
    pub const FOCUS_RING_OFFSET: f32 = 1.5;
    pub const POPUP_GAP: f32 = 10.0;
}

/// 谐和圆角标尺（18 / 16 / 12 / 8 / 999 dip）。
pub struct Radii;

impl Radii {
    pub const FLYOUT: f32 = 18.0;
    pub const BUBBLE: f32 = 16.0;
    pub const CARD: f32 = 12.0;
    pub const CONTROL: f32 = 8.0;
    pub const PILL: f32 = 999.0;
}

/// 四层空间架构标准逻辑尺寸（dip）。
pub struct LayoutDimensions;

impl LayoutDimensions {
    pub const AMBIENT_PILL_HEIGHT: f32 = 24.0;
    pub const AMBIENT_PILL_MAX_WIDTH: f32 = 168.0;

    pub const BUBBLE_MIN_WIDTH: f32 = 148.0;
    pub const BUBBLE_MAX_WIDTH: f32 = 288.0;
    pub const BUBBLE_TAIL_HEIGHT: f32 = 8.0;

    pub const ARC_DOCK_WIDTH: f32 = 312.0;
    pub const ARC_DOCK_HEIGHT: f32 = 104.0;
    pub const ARC_DOCK_DISC_SIZE: f32 = 44.0;
    pub const ARC_DOCK_Y_OFFSETS: [f32; 5] = [22.0, 10.0, 4.0, 10.0, 22.0];

    pub const PROGRESS_FLYOUT_WIDTH: f32 = 348.0;
    pub const USAGE_FLYOUT_WIDTH: f32 = 348.0;
    pub const SETTINGS_FLYOUT_WIDTH: f32 = 384.0;
    pub const WELCOME_CARD_WIDTH: f32 = 384.0;
    pub const WELCOME_CARD_HEIGHT: f32 = 392.0;

    pub const FLYOUT_HEADER_HEIGHT: f32 = 44.0;
    pub const FLYOUT_FOOTER_HEIGHT: f32 = 36.0;
    pub const FUEL_GAUGE_HEIGHT: f32 = 6.0;
    pub const TOGGLE_WIDTH: f32 = 34.0;
    pub const TOGGLE_HEIGHT: f32 = 20.0;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exact_character_hex_tokens_match_atelier_folio_spec() {
        let sl_l = ThemeTokens::new(CharacterThemeId::StarlightNeko, SystemTheme::Light);
        assert_eq!(sl_l.palette.surface_flyout_opaque.to_rgba8(), (0xF9, 0xFA, 0xFF, 255));
        assert_eq!(sl_l.palette.accent_primary.to_rgba8(), (0x4A, 0x60, 0xB8, 255));
        assert_eq!(sl_l.palette.accent_spark.to_rgba8(), (0xD8, 0x9F, 0x24, 255));
        assert_eq!(sl_l.palette.ink_primary.to_rgba8(), (0x1F, 0x25, 0x3D, 255));

        let sl_d = ThemeTokens::new(CharacterThemeId::StarlightNeko, SystemTheme::Dark);
        assert_eq!(sl_d.palette.surface_flyout_opaque.to_rgba8(), (0x18, 0x1C, 0x2B, 255));
        assert_eq!(sl_d.palette.surface_card.to_rgba8(), (0x21, 0x26, 0x3B, 255));
        assert_eq!(sl_d.palette.accent_primary.to_rgba8(), (0x85, 0x9E, 0xFF, 255));
        assert_eq!(sl_d.palette.accent_on.to_rgba8(), (0x0F, 0x14, 0x26, 255));

        let mm_l = ThemeTokens::new(CharacterThemeId::MomoMonkey, SystemTheme::Light);
        assert_eq!(mm_l.palette.surface_flyout_opaque.to_rgba8(), (0xFF, 0xF9, 0xF5, 255));
        assert_eq!(mm_l.palette.accent_primary.to_rgba8(), (0xBA, 0x3E, 0x43, 255));
        assert_eq!(mm_l.palette.ink_primary.to_rgba8(), (0x3B, 0x22, 0x2C, 255));

        let mm_d = ThemeTokens::new(CharacterThemeId::MomoMonkey, SystemTheme::Dark);
        assert_eq!(mm_d.palette.surface_flyout_opaque.to_rgba8(), (0x24, 0x19, 0x1C, 255));
        assert_eq!(mm_d.palette.accent_primary.to_rgba8(), (0xF2, 0x7B, 0x76, 255));

        let td_l = ThemeTokens::new(CharacterThemeId::TaroDragon, SystemTheme::Light);
        assert_eq!(td_l.palette.surface_flyout_opaque.to_rgba8(), (0xF5, 0xFC, 0xFA, 255));
        assert_eq!(td_l.palette.accent_primary.to_rgba8(), (0x11, 0x74, 0x6A, 255));
        assert_eq!(td_l.palette.ink_primary.to_rgba8(), (0x16, 0x2C, 0x3B, 255));

        let td_d = ThemeTokens::new(CharacterThemeId::TaroDragon, SystemTheme::Dark);
        assert_eq!(td_d.palette.surface_flyout_opaque.to_rgba8(), (0x14, 0x22, 0x24, 255));
        assert_eq!(td_d.palette.accent_primary.to_rgba8(), (0x4F, 0xD1, 0xBA, 255));
        assert_eq!(td_d.semantic.waiting.text.to_rgba8(), (0xFB, 0xBF, 0x24, 255));
        assert_eq!(td_d.semantic.healthy.text.to_rgba8(), (0x4A, 0xDE, 0x80, 255));
        assert_eq!(td_d.semantic.critical.text.to_rgba8(), (0xF8, 0x71, 0x71, 255));
        assert_eq!(td_d.semantic.stale.text.to_rgba8(), (0x94, 0xA3, 0xB8, 255));
    }

    #[test]
    fn resolves_pack_ids_and_appearance_modes() {
        assert_eq!(
            CharacterThemeId::from_pack_id("starlight-neko"),
            CharacterThemeId::StarlightNeko
        );
        assert_eq!(
            CharacterThemeId::from_pack_id("momo-monkey"),
            CharacterThemeId::MomoMonkey
        );
        assert_eq!(
            CharacterThemeId::from_pack_id("taro-dragon"),
            CharacterThemeId::TaroDragon
        );
        assert_eq!(
            CharacterThemeId::from_pack_id("mikan-cat"),
            CharacterThemeId::StarlightNeko
        );

        let light = ThemeTokens::resolve(CharacterThemeId::MomoMonkey, AppearanceMode::Light);
        assert!(!light.is_dark());
        let dark = ThemeTokens::resolve(CharacterThemeId::MomoMonkey, AppearanceMode::Dark);
        assert!(dark.is_dark());
        // Auto 必须安全可调用，不 panic
        let _auto = ThemeTokens::resolve(CharacterThemeId::StarlightNeko, AppearanceMode::Auto);
    }

    #[test]
    fn typography_scale_and_colorref_are_exact() {
        assert_eq!(TypographyScale::TITLE_FLYOUT.size_dip, 14.5);
        assert_eq!(TypographyScale::TITLE_SECTION.size_dip, 12.5);
        assert_eq!(TypographyScale::BODY_PRIMARY.size_dip, 13.0);
        assert_eq!(TypographyScale::BODY_SECONDARY.size_dip, 12.0);
        assert_eq!(TypographyScale::CAPTION_META.size_dip, 11.0);
        assert_eq!(TypographyScale::METRIC_QUOTA.size_dip, 13.5);
        assert_eq!(TypographyScale::METRIC_QUOTA.weight, 700);
        const { assert!(TypographyScale::METRIC_QUOTA.tabular_numerals) };
        assert_eq!(TypographyScale::CODE_INLINE.size_dip, 11.5);
        assert_eq!(TypographyScale::CODE_INLINE.family, FontFamilyRole::Mono);

        // 0x4A60B8 -> R=0x4A, G=0x60, B=0xB8 -> COLORREF 0x00B8604A
        assert_eq!(Color::hex(0x4A60B8).to_colorref(), 0x00B8_604A);
    }
}
