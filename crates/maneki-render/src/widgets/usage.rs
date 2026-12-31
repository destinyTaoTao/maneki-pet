//! Tier 3 — 订阅额度浮出面板（Usage / Quota Flyout，`348 dip` 宽，`240–480 dip` 高）。
//!
//! 包含：
//! - 额度总览卡片：来源名称 + 套餐胶囊 + `tnum` 等宽读数 + 原位周期切换胶囊（`5h 1/2 ⇄`）+
//!   **Direct2D 燃料进度条**（`6 dip` 圆角条 + **2px 垂直时间标尺**）+ 确定性 `消耗偏快` / `上次` 语义徽标
//! - 「来源与提醒」扁平排序页：直接 `[↑][↓]` 排序按钮 + 独立 ≤10% 告急拨动开关 + `[配置]`
//! - 内联 API-Key **「保存并测试连接」** 抽屉（含无边框中文 IME 安全 `EditFrameRect`、眼睛明密切换、区域切换与同抽屉测试结果横幅）

use crate::theme::LayoutDimensions;
use crate::widgets::{HitAction, PointDip, RectDip, ScrollViewport, UiRenderOutput, UiScene};
use crate::RenderResult;

/// 用量面板当前子视图模式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageViewMode {
    #[default]
    Overview,
    SourcesAndAlerts,
}

/// 额度保鲜度状态（对齐 `docs/architecture.md §10.6`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageFreshness {
    #[default]
    Fresh,
    Stale,
    AuthExpired,
    RateLimited,
    Error,
    Unconfigured,
}

/// 单张额度来源卡片视图模型。
#[derive(Debug, Clone, PartialEq)]
pub struct UsageProviderCard {
    pub provider_id: String,
    pub display_name: String,
    /// 可选真实套餐标签（如 `"Plus"` / `"Pro"`，上游未返回时为 `None`）。
    pub plan_chip: Option<String>,
    /// 主等宽读数（如 `"68%"` / `"8%"` / `"$4.20"`）。
    pub primary_readout: String,
    /// 剩余百分比（`Some(0..=100)` 绘制燃料条；纯金额无比例时为 `None`）。
    pub remaining_percent: Option<f32>,
    /// 当前窗口时间推进比例（仅上游同时提供 `durationMinutes` 与 `resetsAt` 时为 `Some(0..=1)`，用于绘制 2px 垂直时间标尺）。
    pub elapsed_ratio: Option<f32>,
    /// 是否满足确定性消耗偏快条件（`elapsedRatio > 0.15 && usedRatio > elapsedRatio + 0.20`）。
    pub pace_fast: bool,
    /// 原位周期切换胶囊文案（如 `"5h 1/2 ⇄"`），单窗口时为 `None`。
    pub cycle_pill: Option<String>,
    /// 重置倒计时或更新时间文案（如 `"2h 18m 后重置 · 16:30"`）。
    pub subtitle: String,
    /// 保鲜状态（决定降饱和/斜纹/`上次` 标记或引导 CTA）。
    pub freshness: UsageFreshness,
    /// 可选过期/错误标签（如 `"上次 · 12m 前"`）。
    pub stale_badge: Option<String>,
    /// 未配置/登录过期/错误卡片的一键操作按钮文案（如 `"配置密钥"` / `"重试"`）。
    pub cta_label: Option<String>,
    /// 来源页展示用：是否开启 ≤10% 低额度提醒。
    pub alert_enabled: bool,
    /// 来源页副标题（如 `"本机 CLI"` / `"官方 API 密钥"`）。
    pub kind_subtitle: String,
}

/// API 区域选择项。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum UsageRegionChoice {
    #[default]
    Auto,
    Cn,
    Global,
}

/// API-Key 抽屉内联实时连接测试结果。
#[derive(Debug, Clone, PartialEq)]
pub enum ApiDrawerTestResult {
    Success(String),
    InvalidKey(String),
    RegionMismatch(String),
}

/// 内联 API-Key 「保存并测试连接」抽屉模型。
#[derive(Debug, Clone, PartialEq)]
pub struct ApiKeyDrawerModel {
    pub provider_id: String,
    pub provider_name: String,
    pub key_preview: String,
    pub show_secret: bool,
    pub key_focused: bool,
    pub region: UsageRegionChoice,
    pub supports_region: bool,
    pub test_result: Option<ApiDrawerTestResult>,
}

/// Tier 3 订阅额度浮出面板完整视图模型。
#[derive(Debug, Clone, PartialEq)]
pub struct UsageFlyoutModel {
    pub mode: UsageViewMode,
    pub providers: Vec<UsageProviderCard>,
    pub active_drawer: Option<ApiKeyDrawerModel>,
    pub scroll_offset: f32,
    pub height_dip: f32,
}

impl UsageFlyoutModel {
    pub fn logical_size(&self) -> (f32, f32) {
        (
            LayoutDimensions::USAGE_FLYOUT_WIDTH,
            self.height_dip.clamp(240.0, 480.0),
        )
    }
}

#[cfg(windows)]
pub fn render_usage_flyout(
    ctx: &crate::d2d::RenderContext,
    target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    scene: &UiScene,
    model: &UsageFlyoutModel,
    origin: PointDip,
    dpi: u32,
) -> RenderResult<UiRenderOutput> {
    use windows::Win32::Graphics::Direct2D::D2D1_ANTIALIAS_MODE_PER_PRIMITIVE;

    use crate::d2d::{hairline_width_dip, TextAlign, TextVAlign};
    use crate::icons::IconKind;
    use crate::theme::{Radii, Spacing, TypographyScale};
    use crate::widgets::primitives::{
        draw_button, draw_card, draw_divider, draw_edit_frame, draw_flyout_shell, draw_fuel_gauge,
        draw_rounded_box, draw_scrollbar, draw_semantic_pill, draw_text, draw_toggle_switch,
        expected_remaining_tick_ratio, measure_pill_width, ButtonVariant, FuelBarTone,
    };

    let theme = &scene.theme;
    let (w, h) = model.logical_size();
    let shell = RectDip::new(origin.x, origin.y, w, h);
    let draw_shadow = scene.outer_shadow_padding > 0.5;
    draw_flyout_shell(ctx, target, shell, theme, dpi, draw_shadow)?;

    let mut out = UiRenderOutput::new(w, h);
    let header_h = LayoutDimensions::FLYOUT_HEADER_HEIGHT;

    // -----------------------------------------------------------------------
    // Header (44 dip)
    // -----------------------------------------------------------------------
    let close_rect = RectDip::new(shell.right() - 36.0, shell.y + 9.0, 26.0, 26.0);
    match model.mode {
        UsageViewMode::Overview => {
            draw_text(
                ctx,
                target,
                "订阅额度",
                16,
                RectDip::new(shell.x + 14.0, shell.y + 10.0, 120.0, 24.0),
                TypographyScale::TITLE_FLYOUT,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;

            let refresh_rect = RectDip::new(close_rect.x - 30.0, shell.y + 9.0, 26.0, 26.0);
            let sources_rect = RectDip::new(refresh_rect.x - 86.0, shell.y + 10.0, 80.0, 24.0);
            draw_button(
                ctx,
                target,
                sources_rect,
                "来源与提醒",
                None,
                ButtonVariant::Tonal,
                Radii::PILL,
                theme,
                dpi,
                scene.interaction.is_hovered("usage_sources"),
                scene.interaction.is_keyboard_focused("usage_sources"),
            )?;
            draw_button(
                ctx,
                target,
                refresh_rect,
                "",
                Some(IconKind::Refresh),
                ButtonVariant::SubtleIcon,
                Radii::CONTROL,
                theme,
                dpi,
                scene.interaction.is_hovered("usage_refresh"),
                scene.interaction.is_keyboard_focused("usage_refresh"),
            )?;
            out.push_hit(
                "usage_sources",
                sources_rect,
                HitAction::UsageOpenSources,
                "打开来源排序与提醒配置",
            );
            out.push_hit(
                "usage_refresh",
                refresh_rect,
                HitAction::UsageRefresh,
                "刷新全部额度",
            );
        }
        UsageViewMode::SourcesAndAlerts => {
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
                scene.interaction.is_hovered("usage_back"),
                scene.interaction.is_keyboard_focused("usage_back"),
            )?;
            out.push_hit(
                "usage_back",
                back_rect,
                HitAction::UsageBackToOverview,
                "返回订阅额度总览",
            );
            draw_text(
                ctx,
                target,
                "来源与提醒",
                20,
                RectDip::new(back_rect.right() + 4.0, shell.y + 10.0, 160.0, 24.0),
                TypographyScale::TITLE_FLYOUT,
                theme.palette.ink_primary,
                TextAlign::Leading,
                TextVAlign::Center,
                false,
                false,
            )?;
        }
    }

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
        scene.interaction.is_hovered("usage_close"),
        scene.interaction.is_keyboard_focused("usage_close"),
    )?;
    out.push_hit("usage_close", close_rect, HitAction::Close, "关闭订阅额度面板");
    draw_divider(ctx, target, shell.x + 12.0, shell.right() - 12.0, shell.y + header_h, theme, dpi)?;

    // -----------------------------------------------------------------------
    // Viewport
    // -----------------------------------------------------------------------
    let vp_rect = RectDip::new(
        shell.x + 12.0,
        shell.y + header_h + 10.0,
        shell.width - 24.0,
        (shell.height - header_h - 20.0).max(40.0),
    );

    match model.mode {
        UsageViewMode::Overview => {
            let mut cursor_y = 0.0_f32;
            let gap = Spacing::SM;
            let card_heights: Vec<f32> = model
                .providers
                .iter()
                .map(|p| {
                    if matches!(
                        p.freshness,
                        UsageFreshness::Unconfigured | UsageFreshness::AuthExpired | UsageFreshness::Error
                    ) && p.remaining_percent.is_none()
                    {
                        74.0
                    } else {
                        88.0
                    }
                })
                .collect();
            let total_h = card_heights.iter().sum::<f32>()
                + (card_heights.len().saturating_sub(1) as f32) * gap;
            let viewport = ScrollViewport::new(vp_rect, total_h, model.scroll_offset);
            out.scroll_content_height = total_h;
            let card_w = if viewport.is_scrollable() {
                vp_rect.width - 8.0
            } else {
                vp_rect.width
            };

            unsafe {
                target.PushAxisAlignedClip(&vp_rect.to_d2d(), D2D1_ANTIALIAS_MODE_PER_PRIMITIVE);
            }

            for (idx, p) in model.providers.iter().enumerate() {
                let ch = card_heights[idx];
                let card = RectDip::new(vp_rect.x, vp_rect.y + cursor_y - viewport.scroll_offset, card_w, ch);
                cursor_y += ch + gap;
                if card.bottom() < vp_rect.y - 4.0 || card.y > vp_rect.bottom() + 4.0 {
                    continue;
                }

                let is_stale = matches!(
                    p.freshness,
                    UsageFreshness::Stale | UsageFreshness::RateLimited
                );
                let is_error_card = matches!(
                    p.freshness,
                    UsageFreshness::Unconfigured | UsageFreshness::AuthExpired | UsageFreshness::Error
                ) && p.remaining_percent.is_none();

                draw_card(ctx, target, card, theme, dpi, false, false)?;

                if is_error_card {
                    // 未配置 / 登录过期 / 错误引导卡
                    let (badge_text, tone) = match p.freshness {
                        UsageFreshness::AuthExpired => ("登录已过期", theme.semantic.waiting),
                        UsageFreshness::Error => ("获取失败", theme.semantic.critical),
                        _ => (
                            p.stale_badge.as_deref().unwrap_or("未配置"),
                            theme.semantic.stale,
                        ),
                    };
                    let badge_w = measure_pill_width(ctx, badge_text, false, 56.0, 112.0)?;
                    draw_text(
                        ctx,
                        target,
                        &p.display_name,
                        32,
                        RectDip::new(
                            card.x + 12.0,
                            card.y + 10.0,
                            (card.width - 28.0 - badge_w).max(80.0),
                            20.0,
                        ),
                        TypographyScale::BODY_PRIMARY,
                        theme.palette.ink_primary,
                        TextAlign::Leading,
                        TextVAlign::Center,
                        false,
                        true,
                    )?;
                    draw_semantic_pill(
                        ctx,
                        target,
                        RectDip::new(card.right() - 12.0 - badge_w, card.y + 10.0, badge_w, 19.0),
                        badge_text,
                        tone,
                        false,
                        dpi,
                    )?;
                    draw_text(
                        ctx,
                        target,
                        &p.subtitle,
                        64,
                        RectDip::new(card.x + 12.0, card.y + 38.0, card.width - 112.0, 24.0),
                        TypographyScale::CAPTION_META,
                        theme.palette.ink_secondary,
                        TextAlign::Leading,
                        TextVAlign::Center,
                        false,
                        true,
                    )?;
                    if let Some(cta) = &p.cta_label {
                        let cta_id = format!("usage_cta_{idx}");
                        let cta_rect = RectDip::new(card.right() - 92.0, card.y + 38.0, 80.0, 24.0);
                        draw_button(
                            ctx,
                            target,
                            cta_rect,
                            cta,
                            None,
                            ButtonVariant::Tonal,
                            Radii::PILL,
                            theme,
                            dpi,
                            scene.interaction.is_hovered(&cta_id),
                            scene.interaction.is_keyboard_focused(&cta_id),
                        )?;
                        out.push_hit(
                            cta_id,
                            cta_rect,
                            HitAction::UsageOpenProviderDrawer(p.provider_id.clone()),
                            format!("{}：{}", p.display_name, cta),
                        );
                    }
                    continue;
                }

                // Row 1: 来源名 + Plan Chip + [周期切换胶囊] + Tabular 主读数
                let (name_w, _) = ctx.measure_text(
                    &p.display_name,
                    TypographyScale::BODY_PRIMARY,
                    140.0,
                    false,
                )?;
                let name_rect = RectDip::new(card.x + 12.0, card.y + 10.0, name_w.min(130.0) + 2.0, 20.0);
                draw_text(
                    ctx,
                    target,
                    &p.display_name,
                    32,
                    name_rect,
                    TypographyScale::BODY_PRIMARY,
                    theme.palette.ink_primary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;

                if let Some(plan) = &p.plan_chip {
                    let pw = measure_pill_width(ctx, plan, false, 34.0, 68.0)?;
                    let prect = RectDip::new(name_rect.right() + 6.0, card.y + 11.0, pw, 18.0);
                    draw_semantic_pill(ctx, target, prect, plan, theme.semantic.working, false, dpi)?;
                }

                // 右侧：周期切换胶囊（点击原位切窗口）+ 等宽读数
                let mut right_edge = card.right() - 12.0;
                if let Some(cycle) = &p.cycle_pill {
                    let cw = measure_pill_width(ctx, cycle, false, 60.0, 88.0)?;
                    let cycle_rect = RectDip::new(right_edge - cw, card.y + 10.0, cw, 20.0);
                    let cid = format!("usage_cycle_{idx}");
                    draw_button(
                        ctx,
                        target,
                        cycle_rect,
                        cycle,
                        None,
                        ButtonVariant::Tonal,
                        Radii::PILL,
                        theme,
                        dpi,
                        scene.interaction.is_hovered(&cid),
                        scene.interaction.is_keyboard_focused(&cid),
                    )?;
                    out.push_hit(
                        cid,
                        cycle_rect,
                        HitAction::UsageCycleWindow(p.provider_id.clone()),
                        format!("切换 {} 额度窗口", p.display_name),
                    );
                    right_edge = cycle_rect.x - 6.0;
                }

                let tone = p.remaining_percent.map_or(FuelBarTone::Healthy, |rem| {
                    FuelBarTone::from_remaining_percent(rem, is_stale)
                });
                let metric_color = match tone {
                    FuelBarTone::Healthy => theme.palette.ink_primary,
                    FuelBarTone::Warning => theme.semantic.waiting.text,
                    FuelBarTone::Critical => theme.semantic.critical.text,
                    FuelBarTone::Stale => theme.semantic.stale.text,
                };
                draw_text(
                    ctx,
                    target,
                    &p.primary_readout,
                    16,
                    RectDip::new(right_edge - 64.0, card.y + 10.0, 64.0, 20.0),
                    TypographyScale::METRIC_QUOTA,
                    metric_color,
                    TextAlign::Trailing,
                    TextVAlign::Center,
                    false,
                    false,
                )?;

                // Row 2: Direct2D 燃料进度条（6 dip 高 + 2px 预期剩余垂直标尺，与剩余条共享同向坐标）
                if let Some(rem) = p.remaining_percent {
                    let gauge_rect = RectDip::new(
                        card.x + 12.0,
                        card.y + 40.0,
                        card.width - 24.0,
                        LayoutDimensions::FUEL_GAUGE_HEIGHT,
                    );
                    draw_fuel_gauge(
                        ctx,
                        target,
                        gauge_rect,
                        (rem / 100.0).clamp(0.0, 1.0),
                        tone,
                        p.elapsed_ratio.map(expected_remaining_tick_ratio),
                        theme,
                        dpi,
                    )?;
                } else {
                    // 纯金额来源（如 OpenRouter 无限额密钥）：不虚构百分比，绘制清晰水平分隔基线
                    draw_divider(
                        ctx,
                        target,
                        card.x + 12.0,
                        card.right() - 12.0,
                        card.y + 43.0,
                        theme,
                        dpi,
                    )?;
                }

                // Row 3: 重置倒计时 + 右对齐 消耗偏快 / 上次 语义徽章（精确文本测宽，零省略号）
                let mut badge_w_used = 0.0_f32;
                if let Some(stale) = &p.stale_badge {
                    let bw = measure_pill_width(ctx, stale, false, 72.0, 128.0)?;
                    draw_semantic_pill(
                        ctx,
                        target,
                        RectDip::new(card.right() - 12.0 - bw, card.y + 58.0, bw, 19.0),
                        stale,
                        theme.semantic.stale,
                        false,
                        dpi,
                    )?;
                    badge_w_used = bw + 6.0;
                } else if p.pace_fast {
                    let bw = measure_pill_width(ctx, "消耗偏快", true, 66.0, 96.0)?;
                    draw_semantic_pill(
                        ctx,
                        target,
                        RectDip::new(card.right() - 12.0 - bw, card.y + 58.0, bw, 19.0),
                        "消耗偏快",
                        theme.semantic.waiting,
                        true,
                        dpi,
                    )?;
                    badge_w_used = bw + 6.0;
                }

                draw_text(
                    ctx,
                    target,
                    &p.subtitle,
                    60,
                    RectDip::new(
                        card.x + 12.0,
                        card.y + 58.0,
                        (card.width - 24.0 - badge_w_used).max(40.0),
                        19.0,
                    ),
                    TypographyScale::CAPTION_META,
                    theme.palette.ink_secondary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;
            }

            unsafe {
                target.PopAxisAlignedClip();
            }
            draw_scrollbar(ctx, target, &viewport, theme)?;
        }

        UsageViewMode::SourcesAndAlerts => {
            // 扁平排序列表 + 内联 API-Key 保存即测抽屉
            let drawer_h = model.active_drawer.as_ref().map_or(0.0, |d| {
                if d.test_result.is_some() { 196.0 } else { 154.0 }
            });
            let row_h = 46.0;
            let gap = 6.0;
            let total_h = (model.providers.len() as f32) * (row_h + gap) + drawer_h;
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
            for (idx, p) in model.providers.iter().enumerate() {
                let row = RectDip::new(vp_rect.x, cy, row_w, row_h);
                cy += row_h + gap;
                let is_drawer_open = model
                    .active_drawer
                    .as_ref()
                    .is_some_and(|d| d.provider_id == p.provider_id);

                draw_card(ctx, target, row, theme, dpi, is_drawer_open, false)?;

                // [↑] [↓] 直接排序按钮
                let up_rect = RectDip::new(row.x + 8.0, row.y + 11.0, 22.0, 24.0);
                let dn_rect = RectDip::new(up_rect.right() + 2.0, row.y + 11.0, 22.0, 24.0);
                draw_button(
                    ctx,
                    target,
                    up_rect,
                    "",
                    Some(IconKind::ArrowUp),
                    ButtonVariant::SubtleIcon,
                    6.0,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("up_{idx}")),
                    false,
                )?;
                draw_button(
                    ctx,
                    target,
                    dn_rect,
                    "",
                    Some(IconKind::ArrowDown),
                    ButtonVariant::SubtleIcon,
                    6.0,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("dn_{idx}")),
                    false,
                )?;
                out.push_hit(
                    format!("up_{idx}"),
                    up_rect,
                    HitAction::UsageMoveProviderUp(p.provider_id.clone()),
                    format!("上移 {}", p.display_name),
                );
                out.push_hit(
                    format!("dn_{idx}"),
                    dn_rect,
                    HitAction::UsageMoveProviderDown(p.provider_id.clone()),
                    format!("下移 {}", p.display_name),
                );

                // 来源名 + 类型副标题
                draw_text(
                    ctx,
                    target,
                    &p.display_name,
                    24,
                    RectDip::new(dn_rect.right() + 6.0, row.y + 7.0, 120.0, 18.0),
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
                    &p.kind_subtitle,
                    24,
                    RectDip::new(dn_rect.right() + 6.0, row.y + 24.0, 120.0, 15.0),
                    TypographyScale::CAPTION_META,
                    theme.palette.ink_tertiary,
                    TextAlign::Leading,
                    TextVAlign::Center,
                    false,
                    true,
                )?;

                // 右侧：低额度提醒拨动开关 + [配置] 按钮
                let cfg_rect = RectDip::new(row.right() - 56.0, row.y + 11.0, 46.0, 24.0);
                draw_button(
                    ctx,
                    target,
                    cfg_rect,
                    "配置",
                    None,
                    ButtonVariant::Ghost,
                    Radii::CONTROL,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("cfg_{idx}")),
                    false,
                )?;
                out.push_hit(
                    format!("cfg_{idx}"),
                    cfg_rect,
                    HitAction::UsageOpenProviderDrawer(p.provider_id.clone()),
                    format!("配置 {}", p.display_name),
                );

                let toggle_rect = draw_toggle_switch(
                    ctx,
                    target,
                    cfg_rect.x - 44.0,
                    row.y + 13.0,
                    p.alert_enabled,
                    theme,
                    dpi,
                    scene.interaction.is_hovered(&format!("alert_{idx}")),
                    scene.interaction.is_keyboard_focused(&format!("alert_{idx}")),
                )?;
                out.push_hit(
                    format!("alert_{idx}"),
                    toggle_rect,
                    HitAction::UsageToggleAlert(p.provider_id.clone()),
                    format!("{} 低额度提醒开关", p.display_name),
                );

                // 若当前来源展开内联 API-Key 抽屉，紧贴其下绘制
                if is_drawer_open {
                    if let Some(drawer) = &model.active_drawer {
                        let dh = if drawer.test_result.is_some() { 190.0 } else { 148.0 };
                        let drect = RectDip::new(vp_rect.x, cy, row_w, dh);
                        cy += dh + gap;

                        draw_rounded_box(
                            ctx,
                            target,
                            drect,
                            Radii::CARD,
                            Some(theme.palette.surface_tonal.with_alpha(0.65)),
                            Some((theme.palette.accent_primary.with_alpha(0.5), 1.2)),
                            dpi,
                        )?;

                        let title = format!("配置 {} 密钥（仅存本机 0600 文件）", drawer.provider_name);
                        draw_text(
                            ctx,
                            target,
                            &title,
                            48,
                            RectDip::new(drect.x + 12.0, drect.y + 10.0, drect.width - 24.0, 18.0),
                            TypographyScale::CAPTION_META,
                            theme.palette.ink_secondary,
                            TextAlign::Leading,
                            TextVAlign::Center,
                            false,
                            true,
                        )?;

                        // D2D 边框包装的密码输入框（注册 EditFrameRect 给无边框 Win32 EDIT）
                        let edit_rect = RectDip::new(drect.x + 12.0, drect.y + 32.0, drect.width - 24.0, 36.0);
                        let frame = draw_edit_frame(
                            ctx,
                            target,
                            "usage_api_key_edit",
                            edit_rect,
                            &drawer.key_preview,
                            "输入官方 API 密钥（如 sk-...）",
                            true,
                            drawer.show_secret,
                            drawer.key_focused,
                            theme,
                            dpi,
                        )?;
                        out.push_edit_frame(frame);

                        let eye_rect = RectDip::new(edit_rect.right() - 30.0, edit_rect.y + 6.0, 24.0, 24.0);
                        draw_button(
                            ctx,
                            target,
                            eye_rect,
                            "",
                            Some(if drawer.show_secret {
                                IconKind::EyeOff
                            } else {
                                IconKind::WatchEye
                            }),
                            ButtonVariant::SubtleIcon,
                            6.0,
                            theme,
                            dpi,
                            scene.interaction.is_hovered("drawer_eye"),
                            false,
                        )?;
                        out.push_hit(
                            "drawer_eye",
                            eye_rect,
                            HitAction::UsageDrawerToggleSecret,
                            "切换密钥显示或隐藏",
                        );

                        // 区域分段切换（自动 | 国内 | 海外）
                        let mut next_y = edit_rect.bottom() + 8.0;
                        if drawer.supports_region {
                            let reg_box = RectDip::new(drect.x + 12.0, next_y, drect.width - 24.0, 26.0);
                            draw_rounded_box(
                                ctx,
                                target,
                                reg_box,
                                Radii::CONTROL,
                                Some(theme.palette.surface_card),
                                Some((theme.palette.border_subtle, hairline_width_dip(dpi))),
                                dpi,
                            )?;
                            let seg_w = (reg_box.width - 4.0) / 3.0;
                            for (ri, (choice, rlabel)) in [
                                (UsageRegionChoice::Auto, "自动区域"),
                                (UsageRegionChoice::Cn, "国内"),
                                (UsageRegionChoice::Global, "海外"),
                            ]
                            .into_iter()
                            .enumerate()
                            {
                                let r = RectDip::new(
                                    reg_box.x + 2.0 + (ri as f32) * seg_w,
                                    reg_box.y + 2.0,
                                    seg_w,
                                    22.0,
                                );
                                let active = drawer.region == choice;
                                if active {
                                    draw_rounded_box(
                                        ctx,
                                        target,
                                        r,
                                        6.0,
                                        Some(theme.palette.surface_tonal),
                                        None,
                                        dpi,
                                    )?;
                                }
                                draw_text(
                                    ctx,
                                    target,
                                    rlabel,
                                    12,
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
                                out.push_hit(
                                    format!("drawer_reg_{ri}"),
                                    r,
                                    HitAction::UsageDrawerSelectRegion(choice),
                                    format!("切换区域：{rlabel}"),
                                );
                            }
                            next_y = reg_box.bottom() + 8.0;
                        }

                        // 主操作：保存并测试连接 + 取消
                        let save_rect = RectDip::new(drect.x + 12.0, next_y, drect.width - 90.0, 28.0);
                        let cancel_rect = RectDip::new(save_rect.right() + 6.0, next_y, 60.0, 28.0);
                        draw_button(
                            ctx,
                            target,
                            save_rect,
                            "保存并测试连接",
                            Some(IconKind::CheckCircle),
                            ButtonVariant::Primary,
                            Radii::CONTROL,
                            theme,
                            dpi,
                            scene.interaction.is_hovered("drawer_save"),
                            scene.interaction.is_keyboard_focused("drawer_save"),
                        )?;
                        draw_button(
                            ctx,
                            target,
                            cancel_rect,
                            "取消",
                            None,
                            ButtonVariant::Ghost,
                            Radii::CONTROL,
                            theme,
                            dpi,
                            scene.interaction.is_hovered("drawer_cancel"),
                            false,
                        )?;
                        out.push_hit(
                            "drawer_save",
                            save_rect,
                            HitAction::UsageDrawerSaveAndTest,
                            "保存并测试连接",
                        );
                        out.push_hit(
                            "drawer_cancel",
                            cancel_rect,
                            HitAction::UsageDrawerClose,
                            "取消配置",
                        );

                        // 同抽屉内联实时连接测试结果横幅
                        if let Some(res) = &drawer.test_result {
                            let (tone, msg) = match res {
                                ApiDrawerTestResult::Success(m) => (theme.semantic.healthy, m.as_str()),
                                ApiDrawerTestResult::InvalidKey(m) => (theme.semantic.critical, m.as_str()),
                                ApiDrawerTestResult::RegionMismatch(m) => (theme.semantic.waiting, m.as_str()),
                            };
                            let banner = RectDip::new(
                                drect.x + 12.0,
                                save_rect.bottom() + 8.0,
                                drect.width - 24.0,
                                32.0,
                            );
                            draw_rounded_box(
                                ctx,
                                target,
                                banner,
                                Radii::CONTROL,
                                Some(tone.fill),
                                Some((tone.border, hairline_width_dip(dpi))),
                                dpi,
                            )?;
                            draw_text(
                                ctx,
                                target,
                                msg,
                                64,
                                banner.inset(8.0, 2.0),
                                TypographyScale::CAPTION_META,
                                tone.text,
                                TextAlign::Leading,
                                TextVAlign::Center,
                                true,
                                true,
                            )?;
                        }
                    }
                }
            }

            unsafe {
                target.PopAxisAlignedClip();
            }
            draw_scrollbar(ctx, target, &viewport, theme)?;
        }
    }

    Ok(out)
}
