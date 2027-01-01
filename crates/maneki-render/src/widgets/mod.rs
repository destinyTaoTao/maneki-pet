//! 「笺纸星阁 · Atelier Folio」声明式 UI 布局、命中测试与四层界面渲染模块。
//!
//! - Tier 0: [`ambient`] — 环境状态胶囊 (`24 dip`)
//! - Tier 1: [`bubble`] — 表达 / 待答 / 告急气泡 (`148–288 dip` + 指针尖角 + 悬停暂停细线)
//! - Tier 2: [`arc_dock`] — 标志性「星弧浮坞 · Arc Dock」(`312×104 dip`)
//! - Tier 3: [`progress`] / [`usage`] / [`settings`] / [`welcome`] — 功能浮出面板与两步引导卡

pub mod ambient;
pub mod arc_dock;
pub mod bubble;
pub mod primitives;
pub mod progress;
pub mod settings;
pub mod usage;
pub mod welcome;

use maneki_core::routine::PetSize;
use serde::{Deserialize, Serialize};

use crate::theme::{AppearanceMode, CharacterThemeId, ThemeTokens};

pub use ambient::{AmbientPhase, AmbientPillModel};
pub use arc_dock::{ArcDockItem, ArcDockModel};
pub use bubble::{BubbleModel, BubbleTone};
pub use progress::{
    FallbackCardModel, ProgressFlyoutModel, ProgressGroupMode, SessionCardModel, SessionPhaseBadge,
};
pub use settings::{
    ActionCategory, ActionGridItem, AuditFilterKind, AuditTimelineRow, CompanionshipSettingsModel,
    ConnectionHostRow, ConnectionHostStatus, DiagnosticsHealthStrip, DiagnosticsSettingsModel,
    HostDetailModel, PairedClientCard, PairedClientGroup, PreferenceSettingsModel,
    SettingsFlyoutModel, SettingsTab, StageShow,
};
pub use usage::{
    ApiDrawerTestResult, ApiKeyDrawerModel, UsageFreshness, UsageFlyoutModel, UsageProviderCard,
    UsageRegionChoice, UsageViewMode,
};
pub use welcome::{WelcomeCardModel, WelcomeHostOption, WelcomeStep};

/// 逻辑像素坐标点（dip）。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct PointDip {
    pub x: f32,
    pub y: f32,
}

/// 逻辑像素矩形（dip）。
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
pub struct RectDip {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl RectDip {
    pub const fn new(x: f32, y: f32, width: f32, height: f32) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(self) -> f32 {
        self.x + self.width
    }

    pub const fn bottom(self) -> f32 {
        self.y + self.height
    }

    pub fn center(self) -> PointDip {
        PointDip {
            x: self.x + self.width * 0.5,
            y: self.y + self.height * 0.5,
        }
    }

    pub fn inset(self, dx: f32, dy: f32) -> Self {
        Self {
            x: self.x + dx,
            y: self.y + dy,
            width: (self.width - dx * 2.0).max(0.0),
            height: (self.height - dy * 2.0).max(0.0),
        }
    }

    pub fn outset(self, d: f32) -> Self {
        Self {
            x: self.x - d,
            y: self.y - d,
            width: (self.width + d * 2.0).max(0.0),
            height: (self.height + d * 2.0).max(0.0),
        }
    }

    pub fn contains(self, pt: PointDip) -> bool {
        pt.x >= self.x && pt.x <= self.right() && pt.y >= self.y && pt.y <= self.bottom()
    }

    #[cfg(windows)]
    pub const fn to_d2d(self) -> windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
        windows::Win32::Graphics::Direct2D::Common::D2D_RECT_F {
            left: self.x,
            top: self.y,
            right: self.x + self.width,
            bottom: self.y + self.height,
        }
    }
}

/// 所有 UI 控件的语义交互动作枚举（供桌面壳直接分派鼠标、键盘与 UIA 调用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HitAction {
    // Tier 0 & Tier 2 (Ambient Pill & Arc Dock)
    OpenProgress,
    OpenUsage,
    TriggerCompanionSay,
    ToggleDnd,
    OpenSettings,
    Close,

    // Tier 1 (Bubble)
    BubbleFocusHost,
    BubbleAck,
    BubbleOpenOverview,

    // Tier 3 — Progress
    ProgressSetGrouping(ProgressGroupMode),
    ProgressRefresh,
    ProgressFocusSession(String),
    ProgressAckSession(String),
    ProgressCopySession(String),
    ProgressDismissSession(String),
    ProgressFallbackRetry,
    ProgressFallbackCopy,
    ProgressFallbackAck,
    ProgressFallbackDismiss,
    ProgressOpenReminders,

    // Tier 3 — Usage
    UsageOpenSources,
    UsageBackToOverview,
    UsageRefresh,
    UsageCycleWindow(String),
    UsageOpenProviderDrawer(String),
    UsageMoveProviderUp(String),
    UsageMoveProviderDown(String),
    UsageToggleAlert(String),
    UsageDrawerSelectRegion(UsageRegionChoice),
    UsageDrawerToggleSecret,
    UsageDrawerSaveAndTest,
    UsageDrawerClose,

    // Tier 3 — Settings
    SettingsSelectTab(SettingsTab),
    SettingsCycleAppearance,
    SettingsBack,
    SettingsSelectCharacter(CharacterThemeId),
    SettingsSelectActionCategory(ActionCategory),
    SettingsPlayAction(String),
    SettingsPlayShow(StageShow),
    SettingsToggleMusicDance,
    SettingsToggleMurmur,
    SettingsSelectMurmurHours(u8),
    SettingsSnoozeMurmur2h,
    SettingsToggleHourlyChime,
    SettingsSelectBreakMinutes(u16),
    SettingsSelectMotionMode(String),
    SettingsToggleWeatherCard,
    SettingsOpenHostDetail(String),
    SettingsInstallHost(String),
    SettingsUninstallHost(String),
    SettingsTestPingHost(String),
    SettingsCopyNextStep(String),
    SettingsBotSelectPreset(usize),
    SettingsBotGenerateMcp,
    SettingsSelectAppearance(AppearanceMode),
    SettingsSelectPetSize(PetSize),
    SettingsToggleAutostart,
    SettingsToggleAlwaysOnTop,
    SettingsAuditFilter(AuditFilterKind),
    SettingsRevokeClientBegin(String),
    SettingsRevokeClientConfirm(String),
    SettingsRevokeClientCancel,
    SettingsExportDiagnostics,
    SettingsCopyDiagnosticsSummary,

    // Tier 3 — Welcome Card
    WelcomeSkip,
    WelcomeSelectCharacter(CharacterThemeId),
    WelcomeNextStep,
    WelcomePrevStep,
    WelcomeToggleHost(String),
    WelcomeConnectSelected,
    WelcomeSendTestPing,
    WelcomeFinish,
}

/// 单个可命中控件的几何、动作与无障碍名称（映射 `UIA_NamePropertyId`）。
#[derive(Debug, Clone, PartialEq)]
pub struct HitTarget {
    pub id: String,
    pub rect: RectDip,
    pub action: HitAction,
    pub accessible_name: String,
    pub focusable: bool,
}

/// 嵌入 Direct2D 边框内部的无边框 Win32 `EDIT` 控件坐标契约（完整支持中文 IME 与剪贴板）。
#[derive(Debug, Clone, PartialEq)]
pub struct EditFrameRect {
    pub id: String,
    pub outer_rect: RectDip,
    pub inner_edit_rect: RectDip,
    pub is_password: bool,
    pub placeholder: String,
    pub focused: bool,
}

/// 虚拟滚动视口模型（纯逻辑可单测，渲染端直接使用 `scroll_offset` 与 `thumb_rect`）。
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ScrollViewport {
    pub viewport_rect: RectDip,
    pub content_height: f32,
    pub scroll_offset: f32,
}

impl ScrollViewport {
    pub fn new(viewport_rect: RectDip, content_height: f32, scroll_offset: f32) -> Self {
        let mut s = Self {
            viewport_rect,
            content_height: content_height.max(0.0),
            scroll_offset,
        };
        s.clamp();
        s
    }

    pub fn max_scroll(&self) -> f32 {
        (self.content_height - self.viewport_rect.height).max(0.0)
    }

    pub fn clamp(&mut self) {
        self.scroll_offset = self.scroll_offset.clamp(0.0, self.max_scroll());
    }

    pub fn scroll_by(&mut self, delta_dip: f32) {
        self.scroll_offset += delta_dip;
        self.clamp();
    }

    pub fn is_scrollable(&self) -> bool {
        self.max_scroll() > 0.5
    }

    /// 计算 `4 dip` 悬浮细滚动条滑块位置（无需滚动时返回 `None`）。
    pub fn thumb_rect(&self) -> Option<RectDip> {
        if !self.is_scrollable() || self.viewport_rect.height <= 12.0 {
            return None;
        }
        let track_margin = 4.0;
        let track_h = (self.viewport_rect.height - track_margin * 2.0).max(8.0);
        let ratio = (self.viewport_rect.height / self.content_height).clamp(0.12, 1.0);
        let thumb_h = (track_h * ratio).max(24.0).min(track_h);
        let progress = if self.max_scroll() > 0.0 {
            self.scroll_offset / self.max_scroll()
        } else {
            0.0
        };
        let thumb_y = self.viewport_rect.y + track_margin + (track_h - thumb_h) * progress;
        Some(RectDip::new(
            self.viewport_rect.right() - 6.0,
            thumb_y,
            4.0,
            thumb_h,
        ))
    }
}

/// 交互瞬态（悬停、按下与仅键盘激活的焦点环）。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct InteractionState {
    pub hovered_id: Option<String>,
    pub pressed_id: Option<String>,
    /// 仅键盘导航时置位；任何指针输入须调用 `clear_keyboard_focus()` 清除。
    pub keyboard_focused_id: Option<String>,
}

impl InteractionState {
    pub fn is_hovered(&self, id: &str) -> bool {
        self.hovered_id.as_deref() == Some(id)
    }

    pub fn is_pressed(&self, id: &str) -> bool {
        self.pressed_id.as_deref() == Some(id)
    }

    pub fn is_keyboard_focused(&self, id: &str) -> bool {
        self.keyboard_focused_id.as_deref() == Some(id)
    }

    pub fn on_pointer_move(&mut self, hit_id: Option<String>) {
        self.hovered_id = hit_id;
        self.keyboard_focused_id = None;
    }

    pub fn clear_keyboard_focus(&mut self) {
        self.keyboard_focused_id = None;
    }
}

/// 单帧渲染输出（完整命中列表、嵌套 `EDIT` 框坐标与内容总高度）。
#[derive(Debug, Clone, Default)]
pub struct UiRenderOutput {
    pub size_dip: (f32, f32),
    pub hits: Vec<HitTarget>,
    pub edit_frames: Vec<EditFrameRect>,
    pub scroll_content_height: f32,
}

impl UiRenderOutput {
    pub fn new(width_dip: f32, height_dip: f32) -> Self {
        Self {
            size_dip: (width_dip, height_dip),
            hits: Vec::new(),
            edit_frames: Vec::new(),
            scroll_content_height: 0.0,
        }
    }

    pub fn push_hit(
        &mut self,
        id: impl Into<String>,
        rect: RectDip,
        action: HitAction,
        accessible_name: impl Into<String>,
    ) {
        self.hits.push(HitTarget {
            id: id.into(),
            rect,
            action,
            accessible_name: accessible_name.into(),
            focusable: true,
        });
    }

    pub fn push_edit_frame(&mut self, frame: EditFrameRect) {
        self.edit_frames.push(frame);
    }

    /// 按逆绘制顺序（顶层优先）执行点击命中测试。
    pub fn hit_test(&self, pt: PointDip) -> Option<&HitTarget> {
        self.hits.iter().rev().find(|h| h.rect.contains(pt))
    }

    /// 返回按 Tab 键序排列的所有可聚焦控件 ID。
    pub fn focusable_ids(&self) -> Vec<&str> {
        self.hits
            .iter()
            .filter(|h| h.focusable)
            .map(|h| h.id.as_str())
            .chain(self.edit_frames.iter().map(|frame| frame.id.as_str()))
            .collect()
    }

    /// 键盘 Tab / Shift+Tab 焦点推进辅助。
    pub fn cycle_focus(&self, current: Option<&str>, backwards: bool) -> Option<String> {
        let ids = self.focusable_ids();
        if ids.is_empty() {
            return None;
        }
        let next_idx = match current.and_then(|cur| ids.iter().position(|&id| id == cur)) {
            None => {
                if backwards {
                    ids.len() - 1
                } else {
                    0
                }
            }
            Some(idx) => {
                if backwards {
                    if idx == 0 {
                        ids.len() - 1
                    } else {
                        idx - 1
                    }
                } else {
                    (idx + 1) % ids.len()
                }
            }
        };
        Some(ids[next_idx].to_string())
    }
}

/// 可统一交由实机渲染或离屏 PNG 快照渲染的声明式界面场景。
#[derive(Debug, Clone)]
pub enum UiView {
    AmbientPill(AmbientPillModel),
    Bubble(BubbleModel),
    ArcDock(ArcDockModel),
    Progress(ProgressFlyoutModel),
    Usage(UsageFlyoutModel),
    Settings(Box<SettingsFlyoutModel>),
    Welcome(WelcomeCardModel),
}

/// 完整 UI 渲染场景包（绑定角色双极性主题与交互态）。
#[derive(Debug, Clone)]
pub struct UiScene {
    pub theme: ThemeTokens,
    pub interaction: InteractionState,
    pub view: UiView,
    /// 是否绘制分层外投影留白（用于透明浮层与离屏视觉审阅快照）。
    pub outer_shadow_padding: f32,
}

impl UiScene {
    pub fn new(theme: ThemeTokens, view: UiView) -> Self {
        let outer_shadow_padding = match view {
            UiView::AmbientPill(_) | UiView::Bubble(_) | UiView::ArcDock(_) => 10.0,
            _ => 0.0,
        };
        Self {
            theme,
            interaction: InteractionState::default(),
            view,
            outer_shadow_padding,
        }
    }

    pub fn with_shadow_padding(mut self, pad: f32) -> Self {
        self.outer_shadow_padding = pad.max(0.0);
        self
    }

    pub fn with_interaction(mut self, interaction: InteractionState) -> Self {
        self.interaction = interaction;
        self
    }

    /// 计算场景整体逻辑宽高（含外投影留白）。
    pub fn logical_size(&self) -> (f32, f32) {
        let (w, h) = match &self.view {
            UiView::AmbientPill(m) => m.logical_size(),
            UiView::Bubble(m) => m.logical_size(),
            UiView::ArcDock(_) => (
                crate::theme::LayoutDimensions::ARC_DOCK_WIDTH,
                crate::theme::LayoutDimensions::ARC_DOCK_HEIGHT,
            ),
            UiView::Progress(m) => m.logical_size(),
            UiView::Usage(m) => m.logical_size(),
            UiView::Settings(m) => m.logical_size(),
            UiView::Welcome(_) => (
                crate::theme::LayoutDimensions::WELCOME_CARD_WIDTH,
                crate::theme::LayoutDimensions::WELCOME_CARD_HEIGHT,
            ),
        };
        (
            w + self.outer_shadow_padding * 2.0,
            h + self.outer_shadow_padding * 2.0,
        )
    }
}

/// 在任意 Direct2D 渲染目标上绘制完整 [`UiScene`]，返回命中矩形与嵌套输入框架。
#[cfg(windows)]
pub fn render_scene(
    ctx: &crate::d2d::RenderContext,
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    scene: &UiScene,
    dpi: u32,
    portraits: Option<&crate::atlas::PortraitSet>,
) -> crate::RenderResult<UiRenderOutput> {
    let pad = scene.outer_shadow_padding;
    let origin = PointDip { x: pad, y: pad };
    let mut output = match &scene.view {
        UiView::AmbientPill(m) => ambient::render_ambient_pill(ctx, target, scene, m, origin, dpi)?,
        UiView::Bubble(m) => bubble::render_with_portraits(ctx, target, scene, m, origin, dpi, portraits)?,
        UiView::ArcDock(m) => arc_dock::render_arc_dock(ctx, target, scene, m, origin, dpi)?,
        UiView::Progress(m) => progress::render_progress_flyout(ctx, target, scene, m, origin, dpi)?,
        UiView::Usage(m) => usage::render_usage_flyout(ctx, target, scene, m, origin, dpi)?,
        UiView::Settings(m) => {
            settings::render_settings_flyout(ctx, target, scene, m, origin, dpi, portraits)?
        }
        UiView::Welcome(m) => {
            welcome::render_welcome_card(ctx, target, scene, m, origin, dpi, portraits)?
        }
    };
    output.size_dip = scene.logical_size();
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scroll_viewport_clamps_bounds_and_computes_thumb() {
        let vp_rect = RectDip::new(0.0, 44.0, 348.0, 300.0);
        let mut vp = ScrollViewport::new(vp_rect, 600.0, -20.0);
        assert_eq!(vp.scroll_offset, 0.0);
        assert_eq!(vp.max_scroll(), 300.0);
        assert!(vp.is_scrollable());

        vp.scroll_by(150.0);
        assert_eq!(vp.scroll_offset, 150.0);
        let thumb_mid = vp.thumb_rect().expect("thumb exists");
        assert_eq!(thumb_mid.width, 4.0);
        assert!(thumb_mid.y > vp_rect.y + 40.0 && thumb_mid.bottom() < vp_rect.bottom());

        vp.scroll_by(999.0);
        assert_eq!(vp.scroll_offset, 300.0);

        let non_scroll = ScrollViewport::new(vp_rect, 200.0, 50.0);
        assert_eq!(non_scroll.scroll_offset, 0.0);
        assert!(!non_scroll.is_scrollable());
        assert!(non_scroll.thumb_rect().is_none());
    }

    #[test]
    fn hit_test_prefers_topmost_and_cycles_keyboard_focus() {
        let mut out = UiRenderOutput::new(348.0, 400.0);
        out.push_hit(
            "card",
            RectDip::new(10.0, 10.0, 200.0, 80.0),
            HitAction::OpenProgress,
            "会话卡片",
        );
        out.push_hit(
            "ack_btn",
            RectDip::new(120.0, 40.0, 60.0, 28.0),
            HitAction::BubbleAck,
            "已看",
        );
        let hit = out.hit_test(PointDip { x: 140.0, y: 50.0 }).unwrap();
        assert_eq!(hit.id, "ack_btn");
        assert_eq!(out.cycle_focus(None, false).as_deref(), Some("card"));
        assert_eq!(out.cycle_focus(Some("card"), false).as_deref(), Some("ack_btn"));
        assert_eq!(out.cycle_focus(Some("ack_btn"), false).as_deref(), Some("card"));
        assert_eq!(out.cycle_focus(Some("card"), true).as_deref(), Some("ack_btn"));
        out.push_edit_frame(EditFrameRect {
            id: "key".into(),
            outer_rect: RectDip::default(),
            inner_edit_rect: RectDip::default(),
            is_password: true,
            placeholder: String::new(),
            focused: false,
        });
        assert_eq!(out.cycle_focus(Some("card"), true).as_deref(), Some("key"));
        assert_eq!(out.cycle_focus(Some("key"), false).as_deref(), Some("card"));
    }
}
