//! Tier 3 — 设置与诊断审计 5 标签浮出面板（Settings Flyout，`384 dip` 宽，`460–520 dip` 高）。
//!
//! 顶部 5 等分标签栏 **`形象` | `陪伴` | `连接` | `偏好` | `诊断`** 彻底消除深层列表分页：
//! - `形象`：3 张高清 WIC 头像卡片 + 4 分类 3 列紧凑动作网格
//! - `陪伴`：真实 `34×20 dip` D2D 拨动开关 + 碎碎念间隔/静默 + 久坐档位 + 6 选游走网格 + 折叠天气卡
//! - `连接`：统一融合状态胶囊 + 宿主详情（自动备份明示、精确下一步指引、`发送测试招手 / 验证链路` 与实时 WS 到达回执）+ Bot MCP 生成器
//! - `偏好`：外观模式、桌宠尺寸、开机自启、始终置顶与快捷键状态
//! - `诊断`：2×2 运行健康指标条（含内存预算进度条）+ 分组已配对客户端与内联两步撤销 + 脱敏审计/丢弃时间线 + 底部固定隐私安全导出条

use maneki_core::routine::PetSize;

use crate::theme::{AppearanceMode, CharacterThemeId, LayoutDimensions};
use crate::widgets::{HitAction, PointDip, RectDip, ScrollViewport, UiRenderOutput, UiScene};
use crate::RenderResult;

/// 设置面板顶部 5 大标签页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsTab {
    #[default]
    Character,
    Companionship,
    Connections,
    Preferences,
    Diagnostics,
}

impl SettingsTab {
    pub const ALL: [Self; 5] = [
        Self::Character,
        Self::Companionship,
        Self::Connections,
        Self::Preferences,
        Self::Diagnostics,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Character => "形象",
            Self::Companionship => "陪伴",
            Self::Connections => "连接",
            Self::Preferences => "偏好",
            Self::Diagnostics => "诊断",
        }
    }
}

/// 形象页 4 分类动作舞台标签。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActionCategory {
    #[default]
    Interact,
    Play,
    Outing,
    StatePreview,
}

impl ActionCategory {
    pub const ALL: [Self; 4] = [
        Self::Interact,
        Self::Play,
        Self::Outing,
        Self::StatePreview,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Interact => "互动",
            Self::Play => "玩耍",
            Self::Outing => "出游",
            Self::StatePreview => "状态预览",
        }
    }
}

/// 仅供本机点播的短表演，不作为动作包或外部命令的动作 ID。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StageShow {
    Twins,
    Dance,
    Mischief,
}

impl StageShow {
    pub const ALL: [Self; 3] = [Self::Twins, Self::Dance, Self::Mischief];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Twins => "影分身",
            Self::Dance => "跳支舞",
            Self::Mischief => "捣个乱",
        }
    }
}

/// 动作网格单个按钮模型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionGridItem {
    pub id: String,
    pub label: String,
    pub active: bool,
}

/// 陪伴标签页视图模型。
#[derive(Debug, Clone, PartialEq)]
pub struct CompanionshipSettingsModel {
    pub dance_with_music: bool,
    pub auto_murmur: bool,
    /// `2 | 4 | 8` 小时。
    pub murmur_interval_hours: u8,
    pub murmur_snoozed: bool,
    pub hourly_chime: bool,
    /// `0 | 30 | 45 | 60 | 90`。
    pub break_minutes: u16,
    /// `"off" | "roam" | "bounce" | "patrol" | "peek" | "perch"`。
    pub motion_mode: String,
    pub weather_summary: String,
    pub weather_expanded: bool,
}

/// 连接列表统一融合状态（不再盲点进入才能看到是否已安装）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionHostStatus {
    Verified,
    ConfiguredPending,
    NeedsUpdate,
    DetectedUnconfigured,
    NotDetected,
}

impl ConnectionHostStatus {
    pub const fn default_label(self) -> &'static str {
        match self {
            Self::Verified => "已验证",
            Self::ConfiguredPending => "已配置 · 待验证",
            Self::NeedsUpdate => "需更新配置",
            Self::DetectedUnconfigured => "已检测到 · 未接入",
            Self::NotDetected => "未检测到",
        }
    }
}

/// 连接总览单行宿主模型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConnectionHostRow {
    pub host_id: String,
    pub display_name: String,
    pub status: ConnectionHostStatus,
    pub status_label: String,
    pub detail_hint: String,
}

/// 宿主详情页视图模型（含闭环「发送测试招手」与实时 WS 到达回执）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostDetailModel {
    pub host_id: String,
    pub display_name: String,
    pub installed: bool,
    pub needs_update: bool,
    pub hook_summary: String,
    pub last_drop: Option<String>,
    /// 宿主专属下一步操作提示（如 Codex `/hooks`）。
    pub next_step_banner: Option<String>,
    pub next_step_copy_text: Option<String>,
    /// 测试招手验证结果（如 `Some("✓ 本机通道正常（延迟 16 ms）")`）。
    pub test_ping_status: Option<String>,
    /// 实时 WS 真实事件回执（如 `Some("✓ 已收到来自 Codex 的真实事件（刚刚）")`）。
    pub live_event_status: String,
    pub live_event_verified: bool,
}

/// 偏好标签页视图模型。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreferenceSettingsModel {
    pub appearance_mode: AppearanceMode,
    pub pet_size: PetSize,
    pub autostart_enabled: bool,
    pub always_on_top: bool,
    pub hotkey_display: String,
    pub hotkey_registered: bool,
}

/// 诊断审计时间线过滤枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AuditFilterKind {
    #[default]
    All,
    Session,
    DropOrAlert,
    Reminder,
}

impl AuditFilterKind {
    pub const ALL: [Self; 4] = [
        Self::All,
        Self::Session,
        Self::DropOrAlert,
        Self::Reminder,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Session => "会话",
            Self::DropOrAlert => "丢弃/告警",
            Self::Reminder => "提醒",
        }
    }
}

/// 诊断页顶部 2×2 Runtime 健康状态条模型。
#[derive(Debug, Clone, PartialEq)]
pub struct DiagnosticsHealthStrip {
    pub runtime_online: bool,
    pub mode_label: String,
    pub port: u16,
    pub uptime_label: String,
    pub memory_mib: f32,
    pub memory_budget_mib: f32,
    pub hotkey_label: String,
    pub hotkey_ok: bool,
    pub sqlite_ws_summary: String,
}

/// 已配对客户端分组。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PairedClientGroup {
    ManagedWatchdog,
    ExternalBotMcp,
}

/// 已配对客户端脱敏卡片。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairedClientCard {
    pub client_id: String,
    pub name: String,
    pub short_id: String,
    pub group: PairedClientGroup,
    pub scopes: Vec<String>,
    pub last_active: String,
    pub revocable: bool,
}

/// 脱敏审计/丢弃时间线单行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuditTimelineRow {
    pub timestamp: String,
    pub host_or_subject: String,
    pub event_label: String,
    pub latency_or_code: String,
    pub is_warning: bool,
}

/// 诊断与安全审计标签页完整模型。
#[derive(Debug, Clone, PartialEq)]
pub struct DiagnosticsSettingsModel {
    pub health: DiagnosticsHealthStrip,
    pub clients: Vec<PairedClientCard>,
    /// 若某客户端已点击一次「撤销」，内联展开「确认撤销 / 取消」。
    pub pending_revoke_client_id: Option<String>,
    pub audit_filter: AuditFilterKind,
    pub audit_rows: Vec<AuditTimelineRow>,
    pub summary_copied: bool,
}

/// Tier 3 设置 5 标签浮出面板完整模型。
#[derive(Debug, Clone, PartialEq)]
pub struct SettingsFlyoutModel {
    pub active_tab: SettingsTab,
    pub selected_character: CharacterThemeId,
    pub action_category: ActionCategory,
    pub actions: Vec<ActionGridItem>,
    pub companionship: CompanionshipSettingsModel,
    pub connection_hosts: Vec<ConnectionHostRow>,
    pub host_detail: Option<HostDetailModel>,
    pub bot_name_preview: String,
    pub bot_preset_index: usize,
    pub preferences: PreferenceSettingsModel,
    pub diagnostics: DiagnosticsSettingsModel,
    pub scroll_offset: f32,
    pub height_dip: f32,
}

impl SettingsFlyoutModel {
    pub fn logical_size(&self) -> (f32, f32) {
        (
            LayoutDimensions::SETTINGS_FLYOUT_WIDTH,
            self.height_dip.clamp(460.0, 520.0),
        )
    }
}

/// 将常见机器枚举事件码映射为面向用户的自然中文时间线展示文案（导出 JSON 仍保留原机器码）。
pub fn humanize_audit_event_label(raw: &str) -> String {
    let trimmed = raw.trim();
    match trimmed {
        "waiting_input" => "等待输入".to_string(),
        "working" => "工作中".to_string(),
        "thinking" => "思考中".to_string(),
        "completed" => "已完成".to_string(),
        "error" => "异常告警".to_string(),
        "reminder_delivered" => "提醒已送达".to_string(),
        "reminder_scheduled" => "已安排提醒".to_string(),
        "test_ping" => "测试招手通过".to_string(),
        "DROP" => "丢弃".to_string(),
        other => other
            .replace("payload_too_large", "输入超 1 MiB")
            .replace("input_too_large", "输入超 1 MiB")
            .replace("invalid_input", "载荷格式无效")
            .replace("missing_credential", "缺少客户端凭证")
            .replace("report_failed", "本地上报失败"),
    }
}

/// 将数据与安全边界文本按明确两行拆分，避免“仅”字孤悬行尾。
fn split_boundary_lines(raw: &str) -> (&str, Option<&str>) {
    if let Some((a, b)) = raw.split_once('\n') {
        return (a.trim(), Some(b.trim()));
    }
    if let Some((a, b)) = raw.split_once(" · 仅") {
        return (a.trim(), Some(b.trim()));
    }
    (raw.trim(), None)
}

/// 三张点播卡共用角色头像和当前主题，用重叠、音符与倾斜的星芒区分表演。
#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn draw_stage(
    ctx: &crate::d2d::RenderContext,
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    scene: &UiScene,
    model: &SettingsFlyoutModel,
    portraits: Option<&crate::atlas::PortraitSet>,
    rect: RectDip,
    dpi: u32,
    out: &mut UiRenderOutput,
) -> RenderResult<()> {
    use crate::d2d::{dpi_scale, hairline_width_dip, TextAlign, TextVAlign};
    use crate::icons::{draw_icon, IconKind};
    use crate::theme::{Radii, TypographyScale};
    use super::primitives::{draw_focus_ring, draw_portrait, draw_rounded_box, draw_text};

    if rect.height < 67.0 {
        return Ok(());
    }
    let theme = &scene.theme;
    let p = &theme.palette;
    let heading = RectDip::new(rect.x + 2.0, rect.y, rect.width - 4.0, 18.0);
    draw_text(ctx, target, "小剧场", 12, heading, TypographyScale::TITLE_SECTION,
        p.ink_primary, TextAlign::Leading, TextVAlign::Center, false, false)?;
    let hint = "点桌宠可停止 · 结束后回到原位";
    draw_text(ctx, target, hint, 24, heading, TypographyScale::CAPTION_META,
        p.ink_secondary, TextAlign::Trailing, TextVAlign::Center, false, false)?;

    let w = (rect.width - 16.0) / 3.0;
    let h = (rect.height - 26.0).min(84.0);
    let size = (h - 28.0).clamp(20.0, 41.0);
    let portrait = portraits.and_then(|s| s.get(model.selected_character, (size * dpi_scale(dpi)).round() as u32));
    for (i, show) in StageShow::ALL.into_iter().enumerate() {
        let id = format!("show_{i}");
        let hovered = scene.interaction.is_hovered(&id);
        let r = RectDip::new(rect.x + (w + 8.0) * i as f32, rect.y + 25.0, w, h);
        let tint = [p.accent_primary, p.accent_spark, theme.semantic.waiting.text][i];
        let bg = p.surface_card.lerp(tint, if hovered { 0.19 } else { 0.09 });
        let stroke = if hovered { p.accent_primary } else { p.surface_card.lerp(tint, 0.32) };
        draw_rounded_box(ctx, target, r, Radii::CONTROL, Some(bg),
            Some((stroke, if hovered { 1.7 } else { hairline_width_dip(dpi) })), dpi)?;
        let cx = r.x + w * 0.5;
        let cy = r.y + (h - 19.0) * 0.5;
        let stamp = |dx: f32, dy: f32, scale: f32| {
            let s = size * scale;
            draw_portrait(ctx, target, RectDip::new(cx + dx - s * 0.5, cy + dy - s * 0.5, s, s),
                portrait, p.accent_primary, p.surface_card, theme, dpi)
        };
        match show {
            StageShow::Twins => {
                stamp(-size * 0.55, 2.0, 0.74)?;
                stamp(size * 0.55, 2.0, 0.74)?;
            }
            StageShow::Dance => {
                // 成对的音符，直接用几何图元，避免字体回退。
                for (x, y) in [(cx - size * 0.5 - 13.0, cy + 3.0), (cx + size * 0.5 + 8.0, cy - 2.0)] {
                    for (dx, dy, width, height) in [(-4.0, 0.0, 6.0, 4.5), (0.0, -10.0, 2.0, 12.0), (0.0, -10.0, 6.0, 2.5)] {
                        draw_rounded_box(ctx, target, RectDip::new(x + dx, y + dy, width, height),
                            Radii::PILL, Some(p.accent_primary), None, dpi)?;
                    }
                }
            }
            StageShow::Mischief => {
                for (dx, dy, s) in [(-35.0, -11.0, 11.0), (24.0, -4.0, 13.0), (31.0, -12.0, 6.0)] {
                    draw_icon(ctx, target, IconKind::Sparkle, cx + dx, cy + dy, s, tint, 1.6)?;
                }
            }
        }
        stamp(0.0, if hovered { -2.0 } else { 0.0 }, 1.0)?;
        let label = show.label();
        draw_text(ctx, target, label, 16, RectDip::new(r.x, r.bottom() - 23.0, w, 19.0),
            TypographyScale::BODY_PRIMARY, if hovered { p.accent_primary } else { p.ink_primary },
            TextAlign::Center, TextVAlign::Center, false, false)?;
        if scene.interaction.is_keyboard_focused(&id) {
            draw_focus_ring(ctx, target, r, Radii::CONTROL, theme)?;
        }
        out.push_hit(id, r, HitAction::SettingsPlayShow(show), label);
    }
    Ok(())
}

#[cfg(windows)]
pub fn render_settings_flyout(
    ctx: &crate::d2d::RenderContext,
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    scene: &UiScene,
    model: &SettingsFlyoutModel,
    origin: PointDip,
    dpi: u32,
    portraits: Option<&crate::atlas::PortraitSet>,
) -> RenderResult<UiRenderOutput> {
    use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;

    use crate::d2d::{dpi_scale, hairline_width_dip, TextAlign, TextVAlign};
    use crate::icons::{draw_icon, IconKind};
    use crate::theme::{
        character_palette, Radii, TextStyleSpec, TypographyScale, ALL_CHARACTER_THEMES,
    };
    use crate::widgets::primitives::{
        draw_button, draw_card, draw_divider, draw_edit_frame, draw_flyout_shell, draw_fuel_gauge,
        draw_portrait, draw_rounded_box, draw_scrollbar, draw_semantic_pill, draw_text,
        draw_toggle_switch, measure_pill_width, ButtonVariant, FuelBarTone,
    };

    let theme = &scene.theme;
    let (w, h) = model.logical_size();
    let shell = RectDip::new(origin.x, origin.y, w, h);
    let draw_shadow = scene.outer_shadow_padding > 0.5;
    draw_flyout_shell(ctx, target, shell, theme, dpi, draw_shadow)?;

    let mut out = UiRenderOutput::new(w, h);
    let header_h = LayoutDimensions::FLYOUT_HEADER_HEIGHT;
    let in_host_detail =
        model.active_tab == SettingsTab::Connections && model.host_detail.is_some();

    // -----------------------------------------------------------------------
    // Header (44 dip)
    // -----------------------------------------------------------------------
    let title_x = if in_host_detail {
        let back_rect = RectDip::new(shell.x + 10.0, shell.y + 9.0, 26.0, 26.0);
        draw_button(
            ctx,
            target,
            back_rect,
            "",
            Some(IconKind::ChevronLeft),
            ButtonVariant::SubtleIcon,
            Radii::CONTROL,
            theme,
            dpi,
            scene.interaction.is_hovered("settings_back"),
            scene.interaction.is_keyboard_focused("settings_back"),
        )?;
        out.push_hit("settings_back", back_rect, HitAction::SettingsBack, "返回连接列表");
        back_rect.right() + 4.0
    } else {
        shell.x + 14.0
    };

    let header_title = if let (SettingsTab::Connections, Some(detail)) =
        (model.active_tab, &model.host_detail)
    {
        format!("连接 · {}", detail.display_name)
    } else {
        "小招设置".to_string()
    };
    draw_text(
        ctx,
        target,
        &header_title,
        32,
        RectDip::new(title_x, shell.y + 10.0, 220.0, 24.0),
        TypographyScale::TITLE_FLYOUT,
        theme.palette.ink_primary,
        TextAlign::Leading,
        TextVAlign::Center,
        false,
        true,
    )?;

    let close_rect = RectDip::new(shell.right() - 36.0, shell.y + 9.0, 26.0, 26.0);
    let theme_btn = RectDip::new(close_rect.x - 30.0, shell.y + 9.0, 26.0, 26.0);
    let theme_icon = match model.preferences.appearance_mode {
        AppearanceMode::Auto => IconKind::AutoTheme,
        AppearanceMode::Light => IconKind::Sun,
        AppearanceMode::Dark => IconKind::Moon,
    };
    draw_button(
        ctx,
        target,
        theme_btn,
        "",
        Some(theme_icon),
        ButtonVariant::SubtleIcon,
        Radii::CONTROL,
        theme,
        dpi,
        scene.interaction.is_hovered("settings_theme_toggle"),
        scene.interaction.is_keyboard_focused("settings_theme_toggle"),
    )?;
    draw_button(
        ctx,
        target,
        close_rect,
        "",
        Some(IconKind::Close),
        ButtonVariant::SubtleIcon,
        Radii::CONTROL,
        theme,
        dpi,
        scene.interaction.is_hovered("settings_close"),
        scene.interaction.is_keyboard_focused("settings_close"),
    )?;
    out.push_hit(
        "settings_theme_toggle",
        theme_btn,
        HitAction::SettingsCycleAppearance,
        "切换浅色、深色或跟随系统",
    );
    out.push_hit("settings_close", close_rect, HitAction::Close, "关闭设置面板");

    // -----------------------------------------------------------------------
    // Top 5-Tab Segmented Bar (38 dip): 形象 | 陪伴 | 连接 | 偏好 | 诊断
    // -----------------------------------------------------------------------
    let tab_bar = RectDip::new(shell.x + 12.0, shell.y + header_h + 2.0, shell.width - 24.0, 32.0);
    draw_rounded_box(
        ctx,
        target,
        tab_bar,
        10.0,
        Some(theme.palette.surface_tonal),
        Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
        dpi,
    )?;
    let tab_w = (tab_bar.width - 6.0) / 5.0;
    for (i, tab) in SettingsTab::ALL.into_iter().enumerate() {
        let trect = RectDip::new(
            tab_bar.x + 3.0 + (i as f32) * tab_w,
            tab_bar.y + 3.0,
            tab_w,
            tab_bar.height - 6.0,
        );
        let active = model.active_tab == tab;
        let tid = format!("settings_tab_{i}");
        if active {
            draw_rounded_box(
                ctx,
                target,
                trect,
                7.0,
                Some(theme.palette.surface_card),
                Some((theme.palette.border_outer.with_alpha(0.4), hairline_width_dip(dpi))),
                dpi,
            )?;
        } else if scene.interaction.is_hovered(&tid) {
            draw_rounded_box(
                ctx,
                target,
                trect,
                7.0,
                Some(theme.palette.surface_hover.with_alpha(0.55)),
                None,
                dpi,
            )?;
        }
        let tspec = TextStyleSpec {
            size_dip: 12.0,
            weight: if active { 600 } else { 500 },
            line_height_dip: 16.0,
            family: crate::theme::FontFamilyRole::UiSans,
            tabular_numerals: false,
        };
        draw_text(
            ctx,
            target,
            tab.label(),
            8,
            trect,
            tspec,
            if active {
                theme.palette.accent_primary
            } else {
                theme.palette.ink_secondary
            },
            TextAlign::Center,
            TextVAlign::Center,
            false,
            false,
        )?;
        out.push_hit(
            tid,
            trect,
            HitAction::SettingsSelectTab(tab),
            format!("{}标签页", tab.label()),
        );
    }

    let content_top = tab_bar.bottom() + 10.0;
    let footer_reserve = if model.active_tab == SettingsTab::Diagnostics {
        60.0
    } else {
        12.0
    };
    let vp_rect = RectDip::new(
        shell.x + 12.0,
        content_top,
        shell.width - 24.0,
        (shell.bottom() - content_top - footer_reserve).max(60.0),
    );

    match model.active_tab {
        SettingsTab::Character => {
            // 3 角色高清头像卡片（112×106 dip）
            let cw = (vp_rect.width - 16.0) / 3.0;
            let ch = 104.0;
            let portrait_px = (48.0 * dpi_scale(dpi)).round() as u32;

            for (i, &char_id) in ALL_CHARACTER_THEMES.iter().enumerate() {
                let cx = vp_rect.x + (i as f32) * (cw + 8.0);
                let card = RectDip::new(cx, vp_rect.y, cw, ch);
                let selected = model.selected_character == char_id;
                let cid = format!("char_card_{i}");
                draw_card(
                    ctx,
                    target,
                    card,
                    theme,
                    dpi,
                    selected,
                    scene.interaction.is_hovered(&cid),
                )?;

                let cp = character_palette(char_id, theme.polarity);
                let prect = RectDip::new(card.x + (card.width - 50.0) * 0.5, card.y + 10.0, 50.0, 50.0);
                draw_portrait(
                    ctx,
                    target,
                    prect,
                    portraits.and_then(|s| s.get(char_id, portrait_px)),
                    cp.accent_primary,
                    cp.surface_tonal,
                    theme,
                    dpi,
                )?;
                draw_text(
                    ctx,
                    target,
                    char_id.display_name(),
                    16,
                    RectDip::new(card.x + 4.0, card.y + 65.0, card.width - 8.0, 17.0),
                    TypographyScale::TITLE_SECTION,
                    if selected {
                        theme.palette.accent_primary
                    } else {
                        theme.palette.ink_primary
                    },
                    TextAlign::Center,
                    TextVAlign::Center,
                    false,
                    false,
                )?;
                let sub = if selected { "当前伙伴" } else {
                    match char_id {
                        CharacterThemeId::StarlightNeko => "星夜手帐",
                        CharacterThemeId::MomoMonkey => "暖笺送信",
                        CharacterThemeId::TaroDragon => "云纹守夜",
                    }
                };
                draw_text(
                    ctx,
                    target,
                    sub,
                    16,
                    RectDip::new(card.x + 4.0, card.y + 83.0, card.width - 8.0, 14.0),
                    TypographyScale::CAPTION_META,
                    if selected {
                        cp.accent_primary
                    } else {
                        theme.palette.ink_secondary
                    },
                    TextAlign::Center,
                    TextVAlign::Center,
                    false,
                    false,
                )?;
                out.push_hit(
                    cid,
                    card,
                    HitAction::SettingsSelectCharacter(char_id),
                    format!("选择角色 {}", char_id.display_name()),
                );
                if selected {
                    draw_icon(ctx, target, IconKind::CheckCircle, card.right() - 21.0,
                        card.y + 7.0, 14.0, cp.accent_primary, 1.6)?;
                }
                if scene.interaction.is_keyboard_focused(&format!("char_card_{i}")) {
                    super::primitives::draw_focus_ring(ctx, target, card, Radii::CONTROL, theme)?;
                }
            }

            // 4 分类动作舞台
            let sec_y = vp_rect.y + ch + 14.0;
            draw_text(
                ctx,
                target,
                "动作舞台",
                16,
                RectDip::new(vp_rect.x + 2.0, sec_y, 120.0, 18.0),
                TypographyScale::TITLE_SECTION,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;

            let cat_bar = RectDip::new(vp_rect.x, sec_y + 24.0, vp_rect.width, 28.0);
            draw_rounded_box(
                ctx,
                target,
                cat_bar,
                Radii::CONTROL,
                Some(theme.palette.surface_tonal),
                Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
                dpi,
            )?;
            let cat_w = (cat_bar.width - 4.0) / 4.0;
            for (ci, cat) in ActionCategory::ALL.into_iter().enumerate() {
                let r = RectDip::new(
                    cat_bar.x + 2.0 + (ci as f32) * cat_w,
                    cat_bar.y + 2.0,
                    cat_w,
                    24.0,
                );
                let active = model.action_category == cat;
                let id = format!("act_cat_{ci}");
                if active || scene.interaction.is_hovered(&id) {
                    draw_rounded_box(
                        ctx,
                        target,
                        r,
                        6.0,
                        Some(if active { theme.palette.surface_card } else { theme.palette.surface_hover }),
                        None,
                        dpi,
                    )?;
                }
                draw_text(
                    ctx,
                    target,
                    cat.label(),
                    10,
                    r,
                    TypographyScale::CAPTION_META,
                    if active {
                        theme.palette.accent_primary
                    } else {
                        theme.palette.ink_secondary
                    },
                    TextAlign::Center,
                    TextVAlign::Center,
                    false,
                    false,
                )?;
                if scene.interaction.is_keyboard_focused(&id) {
                    super::primitives::draw_focus_ring(ctx, target, r, 6.0, theme)?;
                }
                out.push_hit(
                    id,
                    r,
                    HitAction::SettingsSelectActionCategory(cat),
                    format!("动作分类：{}", cat.label()),
                );
            }

            // 3 列紧凑动作网格（零翻页！）
            let grid_y = cat_bar.bottom() + 10.0;
            let btn_w = (vp_rect.width - 16.0) / 3.0;
            let btn_h = 34.0;
            for (ai, item) in model.actions.iter().take(12).enumerate() {
                let col = (ai % 3) as f32;
                let row = (ai / 3) as f32;
                let r = RectDip::new(
                    vp_rect.x + col * (btn_w + 8.0),
                    grid_y + row * (btn_h + 8.0),
                    btn_w,
                    btn_h,
                );
                let aid = format!("act_btn_{ai}");
                draw_button(
                    ctx,
                    target,
                    r,
                    &item.label,
                    None,
                    if item.active {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Ghost
                    },
                    Radii::CONTROL,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&aid),
                    scene.interaction.is_keyboard_focused(&aid),
                )?;
                out.push_hit(
                    aid,
                    r,
                    HitAction::SettingsPlayAction(item.id.clone()),
                    format!("播放动作：{}", item.label),
                );
            }
            let show_y = grid_y + (model.actions.len().min(12).div_ceil(3) as f32) * (btn_h + 8.0) + 8.0;
            draw_stage(ctx, target, scene, model, portraits,
                RectDip::new(vp_rect.x, show_y, vp_rect.width, vp_rect.bottom() - show_y), dpi, &mut out)?;
        }

        SettingsTab::Companionship => {
            let c = &model.companionship;
            let mut y = vp_rect.y;

            // Card 1: 开关组
            let card1 = RectDip::new(vp_rect.x, y, vp_rect.width, 134.0);
            draw_card(ctx, target, card1, theme, dpi, false, false)?;

            // Row 1: 随音乐起舞
            draw_text(
                ctx,
                target,
                "随音乐起舞",
                32,
                RectDip::new(card1.x + 12.0, card1.y + 10.0, 250.0, 22.0),
                TypographyScale::BODY_PRIMARY,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;
            draw_text(ctx, target, "仅读取播放状态", 20,
                RectDip::new(card1.right() - 193.0, card1.y + 10.0, 132.0, 22.0),
                TypographyScale::CAPTION_META, theme.palette.ink_secondary,
                TextAlign::Trailing, TextVAlign::Center, false, false)?;
            let t_music = draw_toggle_switch(
                ctx,
                target,
                card1.right() - 46.0,
                card1.y + 11.0,
                c.dance_with_music,
                theme,
                dpi,
                scene.interaction.is_hovered("comp_music"),
                scene.interaction.is_keyboard_focused("comp_music"),
            )?;
            out.push_hit("comp_music", t_music, HitAction::SettingsToggleMusicDance, "随音乐起舞开关");

            draw_divider(ctx, target, card1.x + 12.0, card1.right() - 12.0, card1.y + 40.0, theme, dpi)?;

            // Row 2: 自动碎碎念 + 2h|4h|8h + 静默 2h
            draw_text(
                ctx,
                target,
                "自动碎碎念",
                24,
                RectDip::new(card1.x + 12.0, card1.y + 46.0, 180.0, 20.0),
                TypographyScale::BODY_PRIMARY,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let t_mur = draw_toggle_switch(
                ctx,
                target,
                card1.right() - 46.0,
                card1.y + 46.0,
                c.auto_murmur,
                theme,
                dpi,
                scene.interaction.is_hovered("comp_murmur"),
                scene.interaction.is_keyboard_focused("comp_murmur"),
            )?;
            out.push_hit("comp_murmur", t_mur, HitAction::SettingsToggleMurmur, "自动碎碎念开关");

            let say = RectDip::new(card1.right() - 139.0, card1.y + 45.0, 82.0, 23.0);
            draw_button(ctx, target, say, "来一句", Some(IconKind::Sparkle), ButtonVariant::Tonal,
                Radii::PILL, theme, dpi, scene.interaction.is_hovered("comp_say"),
                scene.interaction.is_keyboard_focused("comp_say"))?;
            out.push_hit("comp_say", say, HitAction::TriggerCompanionSay, "来一句图文碎碎念");

            let mut ix = card1.x + 12.0;
            for &hrs in &[2u8, 4, 8] {
                let r = RectDip::new(ix, card1.y + 72.0, 62.0, 22.0);
                let active = c.murmur_interval_hours == hrs;
                draw_button(
                    ctx,
                    target,
                    r,
                    &format!("{hrs} 小时"),
                    None,
                    if active { ButtonVariant::Primary } else { ButtonVariant::Ghost },
                    Radii::PILL,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("mur_{hrs}")),
                    scene.interaction.is_keyboard_focused(&format!("mur_{hrs}")),
                )?;
                out.push_hit(
                    format!("mur_{hrs}"),
                    r,
                    HitAction::SettingsSelectMurmurHours(hrs),
                    format!("碎碎念间隔 {hrs} 小时"),
                );
                ix += 68.0;
            }
            let snooze_r = RectDip::new(card1.right() - 112.0, card1.y + 72.0, 100.0, 22.0);
            draw_button(
                ctx,
                target,
                snooze_r,
                if c.murmur_snoozed { "已静默" } else { "静默 2 小时" },
                None,
                ButtonVariant::Tonal,
                Radii::PILL,
                theme,
                dpi,
                scene.interaction.is_hovered("comp_snooze"),
                scene.interaction.is_keyboard_focused("comp_snooze"),
            )?;
            out.push_hit("comp_snooze", snooze_r, HitAction::SettingsSnoozeMurmur2h, "静默碎碎念 2 小时");

            draw_divider(ctx, target, card1.x + 12.0, card1.right() - 12.0, card1.y + 100.0, theme, dpi)?;

            // Row 3: 整点报时
            draw_text(
                ctx,
                target,
                "整点温和报时",
                24,
                RectDip::new(card1.x + 12.0, card1.y + 106.0, 180.0, 20.0),
                TypographyScale::BODY_PRIMARY,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let t_hr = draw_toggle_switch(
                ctx,
                target,
                card1.right() - 46.0,
                card1.y + 106.0,
                c.hourly_chime,
                theme,
                dpi,
                scene.interaction.is_hovered("comp_hourly"),
                scene.interaction.is_keyboard_focused("comp_hourly"),
            )?;
            out.push_hit("comp_hourly", t_hr, HitAction::SettingsToggleHourlyChime, "整点报时开关");

            y = card1.bottom() + 10.0;

            // Card 2: 久坐提醒 (关 | 30m | 45m | 60m | 90m)
            let card2 = RectDip::new(vp_rect.x, y, vp_rect.width, 64.0);
            draw_card(ctx, target, card2, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "久坐休息提醒",
                20,
                RectDip::new(card2.x + 12.0, card2.y + 8.0, 140.0, 18.0),
                TypographyScale::TITLE_SECTION,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let bw = (card2.width - 24.0 - 24.0) / 5.0;
            for (bi, &mins) in [0u16, 30, 45, 60, 90].iter().enumerate() {
                let r = RectDip::new(
                    card2.x + 12.0 + (bi as f32) * (bw + 6.0),
                    card2.y + 32.0,
                    bw,
                    24.0,
                );
                let label = if mins == 0 {
                    "关".to_string()
                } else {
                    format!("{mins}m")
                };
                draw_button(
                    ctx,
                    target,
                    r,
                    &label,
                    None,
                    if c.break_minutes == mins {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Ghost
                    },
                    Radii::PILL,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("brk_{mins}")),
                    scene.interaction.is_keyboard_focused(&format!("brk_{mins}")),
                )?;
                out.push_hit(
                    format!("brk_{mins}"),
                    r,
                    HitAction::SettingsSelectBreakMinutes(mins),
                    format!("久坐提醒：{label}"),
                );
            }

            y = card2.bottom() + 10.0;

            // Card 3: 桌面游走 6 选网格
            let card3 = RectDip::new(vp_rect.x, y, vp_rect.width, 96.0);
            draw_card(ctx, target, card3, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "桌面游走方式",
                20,
                RectDip::new(card3.x + 12.0, card3.y + 8.0, 140.0, 18.0),
                TypographyScale::TITLE_SECTION,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let modes = [
                ("off", "手动"),
                ("roam", "漫游"),
                ("bounce", "弹跳"),
                ("patrol", "巡逻"),
                ("peek", "探头"),
                ("perch", "栖息"),
            ];
            let mw = (card3.width - 24.0 - 16.0) / 3.0;
            for (mi, (m_id, m_label)) in modes.into_iter().enumerate() {
                let col = (mi % 3) as f32;
                let row = (mi / 3) as f32;
                let r = RectDip::new(
                    card3.x + 12.0 + col * (mw + 8.0),
                    card3.y + 32.0 + row * 30.0,
                    mw,
                    24.0,
                );
                draw_button(
                    ctx,
                    target,
                    r,
                    m_label,
                    None,
                    if c.motion_mode == m_id {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Ghost
                    },
                    Radii::CONTROL,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("mot_{m_id}")),
                    scene.interaction.is_keyboard_focused(&format!("mot_{m_id}")),
                )?;
                out.push_hit(
                    format!("mot_{m_id}"),
                    r,
                    HitAction::SettingsSelectMotionMode(m_id.to_string()),
                    format!("游走模式：{m_label}"),
                );
            }

            y = card3.bottom() + 10.0;

            // Card 4: 折叠天气卡片
            let expanded = c.weather_expanded;
            let card4 = RectDip::new(vp_rect.x, y, vp_rect.width, if expanded { 56.0 } else { 44.0 });
            draw_card(ctx, target, card4, theme, dpi, false, scene.interaction.is_hovered("comp_weather"))?;
            if scene.interaction.is_keyboard_focused("comp_weather") {
                super::primitives::draw_focus_ring(ctx, target, card4, Radii::CARD, theme)?;
            }
            draw_text(
                ctx,
                target,
                "本地天气晨报",
                24,
                RectDip::new(card4.x + 12.0, card4.y + if expanded { 6.0 } else { 12.0 }, 150.0, 20.0),
                TypographyScale::BODY_PRIMARY,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            draw_text(
                ctx,
                target,
                &c.weather_summary,
                64,
                if expanded {
                    RectDip::new(card4.x + 12.0, card4.y + 28.0, card4.width - 24.0, 20.0)
                } else {
                    RectDip::new(card4.right() - 210.0, card4.y + 12.0, 180.0, 20.0)
                },
                TypographyScale::CAPTION_META,
                theme.palette.ink_secondary,
                if expanded { TextAlign::Leading } else { TextAlign::Trailing },
                TextVAlign::Center,
                false,
                true,
            )?;
            draw_icon(
                ctx,
                target,
                if expanded { IconKind::ArrowUp } else { IconKind::ChevronRight },
                card4.right() - 24.0,
                card4.y + if expanded { 9.0 } else { 15.0 },
                14.0,
                theme.palette.ink_tertiary,
                1.5,
            )?;
            out.push_hit(
                "comp_weather",
                card4,
                HitAction::SettingsToggleWeatherCard,
                "展开或折叠天气详情",
            );
        }

        SettingsTab::Connections => {
            if let Some(detail) = &model.host_detail {
                // 宿主详情与闭环「发送测试招手」验证页
                let mut y = vp_rect.y;

                // 1. 状态概要卡片
                let summary_h = if detail.last_drop.is_some() { 84.0 } else { 58.0 };
                let s_card = RectDip::new(vp_rect.x, y, vp_rect.width, summary_h);
                draw_card(ctx, target, s_card, theme, dpi, false, false)?;
                draw_text(
                    ctx,
                    target,
                    &detail.hook_summary,
                    64,
                    RectDip::new(s_card.x + 12.0, s_card.y + 10.0, s_card.width - 24.0, 20.0),
                    TypographyScale::BODY_PRIMARY,
                    theme.palette.ink_primary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;
                draw_text(
                    ctx,
                    target,
                    "自动备份原配置（.maneki-*.bak）· 仅只读守夜，绝不代批",
                    64,
                    RectDip::new(s_card.x + 12.0, s_card.y + 32.0, s_card.width - 24.0, 16.0),
                    TypographyScale::CAPTION_META,
                    theme.palette.ink_tertiary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;
                if let Some(drop_msg) = &detail.last_drop {
                    draw_text(
                        ctx,
                        target,
                        drop_msg,
                        64,
                        RectDip::new(s_card.x + 12.0, s_card.y + 54.0, s_card.width - 24.0, 18.0),
                        TypographyScale::CAPTION_META,
                        theme.semantic.waiting.text,
                        TextAlign::Leading,
                        TextVAlign::Center,
                        false,
                        true,
                    )?;
                }
                y = s_card.bottom() + 10.0;

                // 2. 操作行
                if detail.installed && !detail.needs_update {
                    let ping_rect = RectDip::new(vp_rect.x, y, vp_rect.width - 126.0, 32.0);
                    let upd_rect = RectDip::new(ping_rect.right() + 6.0, y, 56.0, 32.0);
                    let rm_rect = RectDip::new(upd_rect.right() + 6.0, y, 58.0, 32.0);
                    draw_button(
                        ctx,
                        target,
                        ping_rect,
                        "发送测试招手 / 验证链路",
                        Some(IconKind::Sparkle),
                        ButtonVariant::Primary,
                        Radii::CONTROL,
                        theme,
                        dpi,
                        scene.interaction.is_hovered("host_test_ping"),
                        scene.interaction.is_keyboard_focused("host_test_ping"),
                    )?;
                    draw_button(
                        ctx,
                        target,
                        upd_rect,
                        "更新",
                        None,
                        ButtonVariant::Ghost,
                        Radii::CONTROL,
                        theme,
                        dpi,
                        scene.interaction.is_hovered("host_update"),
                        false,
                    )?;
                    draw_button(
                        ctx,
                        target,
                        rm_rect,
                        "移除",
                        None,
                        ButtonVariant::Danger,
                        Radii::CONTROL,
                        theme,
                        dpi,
                        scene.interaction.is_hovered("host_remove"),
                        false,
                    )?;
                    out.push_hit(
                        "host_test_ping",
                        ping_rect,
                        HitAction::SettingsTestPingHost(detail.host_id.clone()),
                        "发送测试招手验证链路",
                    );
                    out.push_hit(
                        "host_update",
                        upd_rect,
                        HitAction::SettingsInstallHost(detail.host_id.clone()),
                        "更新宿主配置",
                    );
                    out.push_hit(
                        "host_remove",
                        rm_rect,
                        HitAction::SettingsUninstallHost(detail.host_id.clone()),
                        "移除宿主接入",
                    );
                } else {
                    let install_rect = RectDip::new(vp_rect.x, y, vp_rect.width, 32.0);
                    let label = if detail.needs_update {
                        "一键更新托管配置"
                    } else {
                        "一键接入只读守夜"
                    };
                    draw_button(
                        ctx,
                        target,
                        install_rect,
                        label,
                        Some(IconKind::PlugConnect),
                        ButtonVariant::Primary,
                        Radii::CONTROL,
                        theme,
                        dpi,
                        scene.interaction.is_hovered("host_install"),
                        scene.interaction.is_keyboard_focused("host_install"),
                    )?;
                    out.push_hit(
                        "host_install",
                        install_rect,
                        HitAction::SettingsInstallHost(detail.host_id.clone()),
                        label,
                    );
                }
                y += 42.0;

                // 3. 宿主精确下一步指引卡
                if let Some(next_step) = &detail.next_step_banner {
                    let ns_card = RectDip::new(vp_rect.x, y, vp_rect.width, 58.0);
                    draw_rounded_box(
                        ctx,
                        target,
                        ns_card,
                        Radii::CARD,
                        Some(theme.semantic.working.fill),
                        Some((theme.palette.border_outer, hairline_width_dip(dpi))),
                        dpi,
                    )?;
                    let btn_w = if let Some(copy_txt) = &detail.next_step_copy_text {
                        let text_w = measure_pill_width(ctx, copy_txt, false, 52.0, 108.0)?;
                        (text_w + 22.0).clamp(80.0, 132.0)
                    } else {
                        0.0
                    };
                    let copy_w = if btn_w > 0.0 { btn_w + 10.0 } else { 0.0 };
                    draw_text(
                        ctx,
                        target,
                        next_step,
                        96,
                        RectDip::new(ns_card.x + 12.0, ns_card.y + 8.0, ns_card.width - 24.0 - copy_w, 42.0),
                        TypographyScale::BODY_SECONDARY,
                        theme.palette.ink_primary,
                        TextAlign::Leading,
                        TextVAlign::Center,
                        true,
                        true,
                    )?;
                    if let Some(copy_txt) = &detail.next_step_copy_text {
                        let c_rect =
                            RectDip::new(ns_card.right() - 12.0 - btn_w, ns_card.y + 16.0, btn_w, 26.0);
                        draw_button(
                            ctx,
                            target,
                            c_rect,
                            copy_txt,
                            Some(IconKind::Copy),
                            ButtonVariant::Tonal,
                            Radii::PILL,
                            theme,
                            dpi,
                            scene.interaction.is_hovered("host_copy_next"),
                            false,
                        )?;
                        out.push_hit(
                            "host_copy_next",
                            c_rect,
                            HitAction::SettingsCopyNextStep(copy_txt.clone()),
                            format!("复制 {copy_txt}"),
                        );
                    }
                    y = ns_card.bottom() + 10.0;
                }

                // 4. 闭环验证状态区（本机通道 + 实时 WS 宿主事件到达）
                let v_card = RectDip::new(vp_rect.x, y, vp_rect.width, 86.0);
                draw_card(ctx, target, v_card, theme, dpi, false, false)?;
                draw_text(
                    ctx,
                    target,
                    "闭环验证状态",
                    20,
                    RectDip::new(v_card.x + 12.0, v_card.y + 8.0, 140.0, 18.0),
                    TypographyScale::TITLE_SECTION,
                    theme.palette.ink_primary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    false,
                )?;
                let ping_msg = detail
                    .test_ping_status
                    .as_deref()
                    .unwrap_or("尚未执行测试招手（点击上方按钮即可零干扰自检）");
                draw_text(
                    ctx,
                    target,
                    ping_msg,
                    64,
                    RectDip::new(v_card.x + 12.0, v_card.y + 32.0, v_card.width - 24.0, 18.0),
                    TypographyScale::BODY_SECONDARY,
                    if detail.test_ping_status.is_some() {
                        theme.semantic.healthy.text
                    } else {
                        theme.palette.ink_secondary
                    },
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;
                draw_text(
                    ctx,
                    target,
                    &detail.live_event_status,
                    64,
                    RectDip::new(v_card.x + 12.0, v_card.y + 56.0, v_card.width - 24.0, 18.0),
                    TypographyScale::BODY_SECONDARY,
                    if detail.live_event_verified {
                        theme.semantic.healthy.text
                    } else {
                        theme.palette.ink_tertiary
                    },
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;
            } else {
                // 统一宿主状态一览 + 底部 Bot MCP 生成区
                let row_h = 46.0;
                let gap = 6.0;
                let bot_card_h = 112.0;
                let total_h = (model.connection_hosts.len() as f32) * (row_h + gap) + bot_card_h + 12.0;
                let viewport = ScrollViewport::new(vp_rect, total_h, model.scroll_offset);
                out.scroll_content_height = total_h;
                let row_w = if viewport.is_scrollable() {
                    vp_rect.width - 8.0
                } else {
                    vp_rect.width
                };

                unsafe {
                    target.PushAxisAlignedClip(&vp_rect.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
                }

                let mut cy = vp_rect.y - viewport.scroll_offset;
                for (hi, hrow) in model.connection_hosts.iter().enumerate() {
                    let r = RectDip::new(vp_rect.x, cy, row_w, row_h);
                    cy += row_h + gap;
                    let hid = format!("conn_host_{hi}");
                    draw_card(ctx, target, r, theme, dpi, false, scene.interaction.is_hovered(&hid))?;

                    draw_text(
                        ctx,
                        target,
                        &hrow.display_name,
                        24,
                        RectDip::new(r.x + 12.0, r.y + 7.0, 140.0, 18.0),
                        TypographyScale::BODY_PRIMARY,
                        theme.palette.ink_primary,
                        TextAlign::Leading,
                        TextVAlign::Center,
                        false,
                        true,
                    )?;
                    draw_text(
                        ctx,
                        target,
                        &hrow.detail_hint,
                        40,
                        RectDip::new(r.x + 12.0, r.y + 25.0, 165.0, 15.0),
                        TypographyScale::CAPTION_META,
                        theme.palette.ink_tertiary,
                        TextAlign::Leading,
                        TextVAlign::Center,
                        false,
                        true,
                    )?;

                    let tone = match hrow.status {
                        ConnectionHostStatus::Verified => theme.semantic.healthy,
                        ConnectionHostStatus::ConfiguredPending => theme.semantic.working,
                        ConnectionHostStatus::NeedsUpdate => theme.semantic.waiting,
                        ConnectionHostStatus::DetectedUnconfigured => theme.semantic.working,
                        ConnectionHostStatus::NotDetected => theme.semantic.stale,
                    };
                    let pill_w = 104.0;
                    draw_semantic_pill(
                        ctx,
                        target,
                        RectDip::new(r.right() - 28.0 - pill_w, r.y + 13.0, pill_w, 20.0),
                        &hrow.status_label,
                        tone,
                        !matches!(hrow.status, ConnectionHostStatus::NotDetected),
                        dpi,
                    )?;
                    draw_icon(
                        ctx,
                        target,
                        IconKind::ChevronRight,
                        r.right() - 22.0,
                        r.y + 16.0,
                        14.0,
                        theme.palette.ink_tertiary,
                        1.5,
                    )?;
                    out.push_hit(
                        hid,
                        r,
                        HitAction::SettingsOpenHostDetail(hrow.host_id.clone()),
                        format!("{}（{}）", hrow.display_name, hrow.status_label),
                    );
                }

                // Bot / MCP 快速生成器
                let bot_card = RectDip::new(vp_rect.x, cy + 4.0, row_w, bot_card_h);
                draw_card(ctx, target, bot_card, theme, dpi, false, false)?;
                draw_text(
                    ctx,
                    target,
                    "外部 Bot / MCP 接入",
                    24,
                    RectDip::new(bot_card.x + 12.0, bot_card.y + 8.0, 180.0, 18.0),
                    TypographyScale::TITLE_SECTION,
                    theme.palette.ink_primary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    false,
                )?;

                let edit_r = RectDip::new(bot_card.x + 12.0, bot_card.y + 30.0, bot_card.width - 24.0, 32.0);
                let frame = draw_edit_frame(
                    ctx,
                    target,
                    "settings_bot_name_edit",
                    edit_r,
                    &model.bot_name_preview,
                    "客户端名（a-z0-9_-，如 orca-bot）",
                    false,
                    true,
                    false,
                    theme,
                    dpi,
                )?;
                out.push_edit_frame(frame);

                let gen_rect = RectDip::new(bot_card.x + 12.0, bot_card.y + 70.0, bot_card.width - 24.0, 28.0);
                draw_button(
                    ctx,
                    target,
                    gen_rect,
                    "生成并复制 MCP 配置",
                    Some(IconKind::Copy),
                    ButtonVariant::Tonal,
                    Radii::CONTROL,
                    theme,
                    dpi,
                    scene.interaction.is_hovered("bot_gen_mcp"),
                    false,
                )?;
                out.push_hit(
                    "bot_gen_mcp",
                    gen_rect,
                    HitAction::SettingsBotGenerateMcp,
                    "生成并复制 MCP 配置",
                );

                unsafe {
                    target.PopAxisAlignedClip();
                }
                draw_scrollbar(ctx, target, &viewport, theme)?;
            }
        }

        SettingsTab::Preferences => {
            let p = &model.preferences;
            let mut y = vp_rect.y;

            // 外观模式
            let c1 = RectDip::new(vp_rect.x, y, vp_rect.width, 68.0);
            draw_card(ctx, target, c1, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "外观色彩模式",
                20,
                RectDip::new(c1.x + 12.0, c1.y + 8.0, 140.0, 18.0),
                TypographyScale::TITLE_SECTION,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let aw = (c1.width - 24.0 - 16.0) / 3.0;
            for (ai, (mode, label)) in [
                (AppearanceMode::Auto, "跟随系统"),
                (AppearanceMode::Light, "晴日笺纸"),
                (AppearanceMode::Dark, "星夜墨纸"),
            ]
            .into_iter()
            .enumerate()
            {
                let r = RectDip::new(c1.x + 12.0 + (ai as f32) * (aw + 8.0), c1.y + 32.0, aw, 26.0);
                draw_button(
                    ctx,
                    target,
                    r,
                    label,
                    None,
                    if p.appearance_mode == mode {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Ghost
                    },
                    Radii::CONTROL,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("pref_app_{ai}")),
                    false,
                )?;
                out.push_hit(
                    format!("pref_app_{ai}"),
                    r,
                    HitAction::SettingsSelectAppearance(mode),
                    format!("外观：{label}"),
                );
            }
            y = c1.bottom() + 10.0;

            // 桌宠尺寸
            let c2 = RectDip::new(vp_rect.x, y, vp_rect.width, 68.0);
            draw_card(ctx, target, c2, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "桌宠画布尺寸",
                20,
                RectDip::new(c2.x + 12.0, c2.y + 8.0, 140.0, 18.0),
                TypographyScale::TITLE_SECTION,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            for (si, (sz, label)) in [
                (PetSize::Compact, "小 · 176"),
                (PetSize::Standard, "标准 · 224"),
                (PetSize::Cozy, "大 · 264"),
            ]
            .into_iter()
            .enumerate()
            {
                let r = RectDip::new(c2.x + 12.0 + (si as f32) * (aw + 8.0), c2.y + 32.0, aw, 26.0);
                draw_button(
                    ctx,
                    target,
                    r,
                    label,
                    None,
                    if p.pet_size == sz {
                        ButtonVariant::Primary
                    } else {
                        ButtonVariant::Ghost
                    },
                    Radii::CONTROL,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("pref_sz_{si}")),
                    false,
                )?;
                out.push_hit(
                    format!("pref_sz_{si}"),
                    r,
                    HitAction::SettingsSelectPetSize(sz),
                    format!("桌宠尺寸：{label}"),
                );
            }
            y = c2.bottom() + 10.0;

            // 自启与置顶开关
            let c3 = RectDip::new(vp_rect.x, y, vp_rect.width, 84.0);
            draw_card(ctx, target, c3, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "登录 Windows 时自动启动小招",
                32,
                RectDip::new(c3.x + 12.0, c3.y + 11.0, 250.0, 20.0),
                TypographyScale::BODY_PRIMARY,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let t_auto = draw_toggle_switch(
                ctx,
                target,
                c3.right() - 46.0,
                c3.y + 11.0,
                p.autostart_enabled,
                theme,
                dpi,
                scene.interaction.is_hovered("pref_autostart"),
                false,
            )?;
            out.push_hit("pref_autostart", t_auto, HitAction::SettingsToggleAutostart, "开机自启开关");

            draw_divider(ctx, target, c3.x + 12.0, c3.right() - 12.0, c3.y + 42.0, theme, dpi)?;

            draw_text(
                ctx,
                target,
                "角色窗口始终置顶",
                24,
                RectDip::new(c3.x + 12.0, c3.y + 52.0, 220.0, 20.0),
                TypographyScale::BODY_PRIMARY,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let t_top = draw_toggle_switch(
                ctx,
                target,
                c3.right() - 46.0,
                c3.y + 52.0,
                p.always_on_top,
                theme,
                dpi,
                scene.interaction.is_hovered("pref_topmost"),
                false,
            )?;
            out.push_hit("pref_topmost", t_top, HitAction::SettingsToggleAlwaysOnTop, "始终置顶开关");
            y = c3.bottom() + 10.0;

            // 全局快捷键信息卡
            let c4 = RectDip::new(vp_rect.x, y, vp_rect.width, 50.0);
            draw_card(ctx, target, c4, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "切回待答全局快捷键",
                24,
                RectDip::new(c4.x + 12.0, c4.y + 15.0, 140.0, 20.0),
                TypographyScale::BODY_PRIMARY,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            draw_text(
                ctx,
                target,
                &p.hotkey_display,
                24,
                RectDip::new(c4.right() - 178.0, c4.y + 15.0, 100.0, 20.0),
                TypographyScale::CODE_INLINE,
                theme.palette.accent_primary,
                TextAlign::Trailing,
                TextVAlign::Center,
                false,
                false,
            )?;
            draw_semantic_pill(
                ctx,
                target,
                RectDip::new(c4.right() - 70.0, c4.y + 15.0, 58.0, 20.0),
                if p.hotkey_registered { "已注册" } else { "冲突" },
                if p.hotkey_registered {
                    theme.semantic.healthy
                } else {
                    theme.semantic.waiting
                },
                true,
                dpi,
            )?;
        }

        SettingsTab::Diagnostics => {
            let d = &model.diagnostics;
            let health_h = 122.0;
            let client_h = 54.0;
            let clients_total = if d.clients.is_empty() {
                32.0
            } else {
                22.0 + (d.clients.len() as f32) * (client_h + 5.0)
            };
            let audit_total = 44.0 + (d.audit_rows.len().min(12) as f32) * 21.0;
            let total_h = health_h + clients_total + audit_total + 12.0;
            let viewport = ScrollViewport::new(vp_rect, total_h, model.scroll_offset);
            out.scroll_content_height = total_h;
            let cw = if viewport.is_scrollable() {
                vp_rect.width - 8.0
            } else {
                vp_rect.width
            };

            unsafe {
                target.PushAxisAlignedClip(&vp_rect.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }

            let mut cy = vp_rect.y - viewport.scroll_offset;

            // 1. 2×2 Runtime Health Strip
            let tile_w = (cw - 8.0) * 0.5;
            let tile_h = 54.0;

            // Tile 1: 服务状态
            let t1 = RectDip::new(vp_rect.x, cy, tile_w, tile_h);
            draw_card(ctx, target, t1, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "服务状态",
                16,
                RectDip::new(t1.x + 10.0, t1.y + 5.0, 80.0, 14.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_tertiary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let svc_val = format!(
                "{} :{}",
                if d.health.runtime_online { "运行中" } else { "离线" },
                d.health.port
            );
            draw_text(
                ctx,
                target,
                &svc_val,
                24,
                RectDip::new(t1.x + 10.0, t1.y + 20.0, tile_w - 20.0, 16.0),
                TypographyScale::CODE_INLINE,
                if d.health.runtime_online {
                    theme.semantic.healthy.text
                } else {
                    theme.semantic.critical.text
                },
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;
            draw_text(
                ctx,
                target,
                &format!("{} · {}", d.health.mode_label, d.health.uptime_label),
                28,
                RectDip::new(t1.x + 10.0, t1.y + 36.0, tile_w - 20.0, 14.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_secondary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;

            // Tile 2: 内存占用 + 预算条
            let t2 = RectDip::new(t1.right() + 8.0, cy, tile_w, tile_h);
            draw_card(ctx, target, t2, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "内存占用",
                16,
                RectDip::new(t2.x + 10.0, t2.y + 5.0, 80.0, 14.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_tertiary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let mem_txt = format!("{:.1} / {:.0} MiB", d.health.memory_mib, d.health.memory_budget_mib);
            let mem_ratio = (d.health.memory_mib / d.health.memory_budget_mib.max(1.0)).clamp(0.0, 1.0);
            let mem_tone = if d.health.memory_mib > 250.0 {
                FuelBarTone::Critical
            } else if d.health.memory_mib > 150.0 {
                FuelBarTone::Warning
            } else {
                FuelBarTone::Healthy
            };
            draw_text(
                ctx,
                target,
                &mem_txt,
                24,
                RectDip::new(t2.x + 10.0, t2.y + 20.0, tile_w - 20.0, 16.0),
                TypographyScale::CODE_INLINE,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;
            draw_fuel_gauge(
                ctx,
                target,
                RectDip::new(t2.x + 10.0, t2.y + 41.0, tile_w - 20.0, 5.0),
                mem_ratio,
                mem_tone,
                None,
                theme,
                dpi,
            )?;

            // Tile 3: 全局快捷键
            let t3 = RectDip::new(vp_rect.x, cy + tile_h + 6.0, tile_w, tile_h);
            draw_card(ctx, target, t3, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "全局快捷键",
                16,
                RectDip::new(t3.x + 10.0, t3.y + 5.0, 80.0, 14.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_tertiary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            draw_text(
                ctx,
                target,
                &d.health.hotkey_label,
                24,
                RectDip::new(t3.x + 10.0, t3.y + 20.0, tile_w - 20.0, 16.0),
                TypographyScale::CODE_INLINE,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;
            draw_text(
                ctx,
                target,
                if d.health.hotkey_ok { "✓ 已注册生效" } else { "! 快捷键冲突" },
                20,
                RectDip::new(t3.x + 10.0, t3.y + 36.0, tile_w - 20.0, 14.0),
                TypographyScale::CAPTION_META,
                if d.health.hotkey_ok {
                    theme.semantic.healthy.text
                } else {
                    theme.semantic.waiting.text
                },
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;

            // Tile 4: 数据与连接（明确两行节奏，与左侧磁贴基线齐平，无孤字换行）
            let t4 = RectDip::new(t3.right() + 8.0, cy + tile_h + 6.0, tile_w, tile_h);
            draw_card(ctx, target, t4, theme, dpi, false, false)?;
            draw_text(
                ctx,
                target,
                "数据与安全边界",
                20,
                RectDip::new(t4.x + 10.0, t4.y + 5.0, 110.0, 14.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_tertiary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            let (line1, line2_opt) = split_boundary_lines(&d.health.sqlite_ws_summary);
            draw_text(
                ctx,
                target,
                line1,
                32,
                RectDip::new(t4.x + 10.0, t4.y + 20.0, tile_w - 20.0, 16.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;
            if let Some(line2_raw) = line2_opt {
                let line2 = if d.health.sqlite_ws_summary.contains(" · 仅")
                    && !line2_raw.starts_with('仅')
                {
                    format!("仅{line2_raw}")
                } else {
                    line2_raw.to_string()
                };
                draw_text(
                    ctx,
                    target,
                    &line2,
                    32,
                    RectDip::new(t4.x + 10.0, t4.y + 36.0, tile_w - 20.0, 14.0),
                    TypographyScale::CAPTION_META,
                    theme.palette.ink_secondary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;
            }

            cy = t4.bottom() + 8.0;

            // 2. 已授权客户端与权限范围（含内联两步撤销）
            draw_text(
                ctx,
                target,
                &format!("已配对客户端（{}）", d.clients.len()),
                28,
                RectDip::new(vp_rect.x + 2.0, cy, 200.0, 18.0),
                TypographyScale::TITLE_SECTION,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
            cy += 22.0;

            for (ci, cl) in d.clients.iter().enumerate() {
                let card = RectDip::new(vp_rect.x, cy, cw, client_h);
                cy += client_h + 5.0;
                let confirming = d.pending_revoke_client_id.as_deref() == Some(cl.client_id.as_str());
                draw_card(ctx, target, card, theme, dpi, confirming, false)?;

                let group_tag = match cl.group {
                    PairedClientGroup::ManagedWatchdog => "守夜",
                    PairedClientGroup::ExternalBotMcp => "Bot/MCP",
                };
                draw_text(
                    ctx,
                    target,
                    &format!("{}  ·  #{}", cl.name, cl.short_id),
                    40,
                    RectDip::new(card.x + 10.0, card.y + 7.0, card.width - 130.0, 18.0),
                    TypographyScale::BODY_PRIMARY,
                    theme.palette.ink_primary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;
                draw_text(
                    ctx,
                    target,
                    &format!("{group_tag} · {}", cl.last_active),
                    24,
                    RectDip::new(card.right() - 122.0, card.y + 7.0, 112.0, 18.0),
                    TypographyScale::CAPTION_META,
                    theme.palette.ink_tertiary,
                    TextAlign::Trailing,
                    TextVAlign::Center,
                    false,
                    true,
                )?;

                // Scope chips（精确测宽，避免 remind/briefing 省略号截断）
                let action_left = if cl.revocable {
                    if confirming {
                        card.right() - 114.0
                    } else {
                        card.right() - 66.0
                    }
                } else {
                    card.right() - 10.0
                };
                let mut sx = card.x + 10.0;
                for scope in cl.scopes.iter().take(4) {
                    let sw = measure_pill_width(ctx, scope, false, 40.0, 68.0)?;
                    if sx + sw > action_left - 4.0 {
                        break;
                    }
                    let sr = RectDip::new(sx, card.y + 30.0, sw, 18.0);
                    let st = match scope.as_str() {
                        "observe" => theme.semantic.healthy,
                        "remind" => theme.semantic.waiting,
                        _ => theme.semantic.working,
                    };
                    draw_semantic_pill(ctx, target, sr, scope, st, false, dpi)?;
                    sx += sw + 4.0;
                }

                // 右侧内联两步撤销
                if cl.revocable {
                    if confirming {
                        let ok_r = RectDip::new(card.right() - 114.0, card.y + 28.0, 60.0, 22.0);
                        let no_r = RectDip::new(card.right() - 50.0, card.y + 28.0, 40.0, 22.0);
                        draw_button(
                            ctx,
                            target,
                            ok_r,
                            "确认撤销",
                            None,
                            ButtonVariant::Danger,
                            Radii::PILL,
                            theme,
                            dpi,
                            scene.interaction.is_hovered(&format!("rev_ok_{ci}")),
                            false,
                        )?;
                        draw_button(
                            ctx,
                            target,
                            no_r,
                            "取消",
                            None,
                            ButtonVariant::Ghost,
                            Radii::PILL,
                            theme,
                            dpi,
                            scene.interaction.is_hovered(&format!("rev_no_{ci}")),
                            false,
                        )?;
                        out.push_hit(
                            format!("rev_ok_{ci}"),
                            ok_r,
                            HitAction::SettingsRevokeClientConfirm(cl.client_id.clone()),
                            format!("确认撤销 {}", cl.name),
                        );
                        out.push_hit(
                            format!("rev_no_{ci}"),
                            no_r,
                            HitAction::SettingsRevokeClientCancel,
                            "取消撤销",
                        );
                    } else {
                        let rev_r = RectDip::new(card.right() - 62.0, card.y + 28.0, 52.0, 22.0);
                        draw_button(
                            ctx,
                            target,
                            rev_r,
                            "撤销",
                            Some(IconKind::TrashRevoke),
                            ButtonVariant::Ghost,
                            Radii::PILL,
                            theme,
                            dpi,
                            scene.interaction.is_hovered(&format!("rev_{ci}")),
                            false,
                        )?;
                        out.push_hit(
                            format!("rev_{ci}"),
                            rev_r,
                            HitAction::SettingsRevokeClientBegin(cl.client_id.clone()),
                            format!("撤销客户端 {}", cl.name),
                        );
                    }
                }
            }

            cy += 5.0;

            // 3. 脱敏审计与丢弃时间线
            draw_text(
                ctx,
                target,
                "脱敏审计时间线",
                20,
                RectDip::new(vp_rect.x + 2.0, cy, 112.0, 20.0),
                TypographyScale::TITLE_SECTION,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;

            // 过滤胶囊（动态宽度，全部/会话/丢弃·告警/提醒均零截断）
            let filter_widths: Vec<f32> = AuditFilterKind::ALL
                .iter()
                .map(|fk| {
                    let w = measure_pill_width(ctx, fk.label(), false, 38.0, 82.0).unwrap_or(48.0);
                    w + 4.0
                })
                .collect();
            let total_fw: f32 =
                filter_widths.iter().sum::<f32>() + ((filter_widths.len() - 1) as f32) * 4.0;
            let mut fx = vp_rect.x + cw - total_fw;
            for (fi, fkind) in AuditFilterKind::ALL.into_iter().enumerate() {
                let fw = filter_widths[fi];
                let fr = RectDip::new(fx, cy - 1.0, fw, 20.0);
                let active = d.audit_filter == fkind;
                draw_button(
                    ctx,
                    target,
                    fr,
                    fkind.label(),
                    None,
                    if active { ButtonVariant::Primary } else { ButtonVariant::Ghost },
                    Radii::PILL,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("aud_f_{fi}")),
                    false,
                )?;
                out.push_hit(
                    format!("aud_f_{fi}"),
                    fr,
                    HitAction::SettingsAuditFilter(fkind),
                    format!("筛选审计：{}", fkind.label()),
                );
                fx += fw + 4.0;
            }
            cy += 24.0;

            let timeline_box = RectDip::new(
                vp_rect.x,
                cy,
                cw,
                ((d.audit_rows.len().min(12) as f32) * 20.0 + 8.0).max(36.0),
            );
            draw_card(ctx, target, timeline_box, theme, dpi, false, false)?;
            for (ri, row) in d.audit_rows.iter().take(12).enumerate() {
                let ry = timeline_box.y + 4.0 + (ri as f32) * 20.0;
                let event_text = humanize_audit_event_label(&row.event_label);
                let code_text = humanize_audit_event_label(&row.latency_or_code);
                draw_text(
                    ctx,
                    target,
                    &row.timestamp,
                    12,
                    RectDip::new(timeline_box.x + 8.0, ry, 58.0, 20.0),
                    TypographyScale::CODE_INLINE,
                    theme.palette.ink_tertiary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    false,
                )?;
                draw_text(
                    ctx,
                    target,
                    &format!("{}  {}", row.host_or_subject, event_text),
                    42,
                    RectDip::new(timeline_box.x + 68.0, ry, timeline_box.width - 134.0, 20.0),
                    TypographyScale::CAPTION_META,
                    if row.is_warning {
                        theme.semantic.waiting.text
                    } else {
                        theme.palette.ink_primary
                    },
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;
                draw_text(
                    ctx,
                    target,
                    &code_text,
                    16,
                    RectDip::new(timeline_box.right() - 62.0, ry, 54.0, 20.0),
                    TypographyScale::CODE_INLINE,
                    if row.is_warning {
                        theme.semantic.critical.text
                    } else {
                        theme.semantic.healthy.text
                    },
                    TextAlign::Trailing,
                    TextVAlign::Center,
                    false,
                    false,
                )?;
            }

            unsafe {
                target.PopAxisAlignedClip();
            }
            draw_scrollbar(ctx, target, &viewport, theme)?;

            // 4. 底部固定隐私安全诊断导出条 (60 dip)
            let bar_y = shell.bottom() - 56.0;
            draw_divider(ctx, target, shell.x + 12.0, shell.right() - 12.0, bar_y, theme, dpi)?;
            draw_icon(
                ctx,
                target,
                IconKind::Lock,
                shell.x + 14.0,
                bar_y + 6.0,
                12.0,
                theme.semantic.healthy.text,
                1.5,
            )?;
            draw_text(
                ctx,
                target,
                "已脱敏：不含密钥、凭证、文件路径或对话正文",
                48,
                RectDip::new(shell.x + 30.0, bar_y + 5.0, shell.width - 42.0, 14.0),
                TypographyScale::CAPTION_META,
                theme.palette.ink_secondary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                true,
            )?;

            let exp_rect = RectDip::new(shell.x + 12.0, bar_y + 23.0, 198.0, 26.0);
            let sum_rect = RectDip::new(exp_rect.right() + 8.0, bar_y + 23.0, shell.width - 230.0, 26.0);
            draw_button(
                ctx,
                target,
                exp_rect,
                "导出脱敏诊断包 (.json)",
                Some(IconKind::ShieldAudit),
                ButtonVariant::Primary,
                Radii::CONTROL,
                theme,
                dpi,
                scene.interaction.is_hovered("diag_export"),
                scene.interaction.is_keyboard_focused("diag_export"),
            )?;
            let sum_label = if d.summary_copied { "已复制 ✓" } else { "复制环境摘要" };
            draw_button(
                ctx,
                target,
                sum_rect,
                sum_label,
                Some(if d.summary_copied { IconKind::CheckCircle } else { IconKind::Copy }),
                ButtonVariant::Ghost,
                Radii::CONTROL,
                theme,
                dpi,
                scene.interaction.is_hovered("diag_copy"),
                false,
            )?;
            out.push_hit(
                "diag_export",
                exp_rect,
                HitAction::SettingsExportDiagnostics,
                "导出隐私安全脱敏诊断包",
            );
            out.push_hit(
                "diag_copy",
                sum_rect,
                HitAction::SettingsCopyDiagnosticsSummary,
                sum_label,
            );
        }
    }

    Ok(out)
}
