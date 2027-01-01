//! 纯 Rust 桌面交互控制器（全 5 条闭环旅程 + 两步初次引导 + 快捷键/托盘调度）。
//!
//! 架构亮点：
//! - 零 Win32 / 网络直接 IO 耦合：所有外部副作用一律以强类型 [`DesktopEffect`] 返回，
//!   由 `bridge.rs` / `windows_ui.rs` 执行，或由单元测试直接断言验证；
//! - 完整覆盖 Loop A（待答切窗与回退卡片）、Loop B（额度周期与 API Key 保存即测）、
//!   Loop C（宿主接入与测试招手实时 WS 到达）、Loop D（健康诊断、两步撤销与脱敏导出）、
//!   Loop E（三角色形象/陪伴/偏好与可跳过两步初次引导卡）。

use maneki_cli::setup::HostDoctorInspection;
use maneki_core::routine::{AppearanceMode, DesktopMotionMode, RoutineFrequency, RoutineView};
use maneki_core::{
    move_usage_provider, sanitize_plain_text, AgentUsageReason, AuditEvent, CompanionCharacter,
    CompanionMode, CompanionUtterance, HostRegistry,
    ObservationHost, ObservationPhase, SessionBoardRow, SessionObservationSource,
    UsageProviderConfigSummary, UsageProviderId, UsageRegion, USAGE_PROVIDERS,
};
use maneki_platform_win::{
    FocusOutcome, HostDetectionMap, HostFocusRequest, HotkeyStatus, SystemTheme, TrayAction,
};
use maneki_protocol::{
    AssistantSessionsViewResponse, AssistantSnapshotResponse, ClientInfo, DiagnosticsResponse,
    ExpressionPlayPayload, ExpressionSayPayload, TestPingPayload, TypedWsEvent,
    WaitingClearedPayload, WaitingObservationPayload,
};
use maneki_render::theme::CharacterThemeId;
use maneki_render::widgets::{
    ApiDrawerTestResult, AuditFilterKind, BubbleTone, HitAction, SettingsTab, UsageRegionChoice,
    UsageViewMode, WelcomeStep,
};
use maneki_storage::{is_valid_api_key, pref_keys, NativePreferences};

use crate::state::{
    appearance_mode_str, host_display_name, host_next_step_guidance, persist_usage_provider_order,
    pet_size_str, row_project_display, short_id_of, ActiveBubble, ActiveFallback, ActiveFlyout,
    ApiDrawerState, BubbleContext, CachedUsageReading, DesktopAppState,
};

/// 控制器向异步回环桥与 Win32 原生壳派发的副作用指令。
#[derive(Debug, Clone, PartialEq)]
pub enum DesktopEffect {
    /// 持久化白名单本地偏好至 `native-preferences.json`。
    SavePreferences(NativePreferences),
    /// 播放桌宠单次动作（如 `"wave"`, `"click-response"`, `"dance"`）。
    PlayPetAction(String),
    PlayShow(maneki_render::widgets::StageShow),
    /// 更新桌宠窗口基础状态 / 角色 / 尺寸 / 置顶。
    SyncPetVisual,
    /// 将桌宠恢复到显示器工作区可见位置并显示。
    RestoreAndShowPet,
    /// 请求 Runtime 刷新完整助理快照（`GET /v1/assistant/snapshot`）。
    FetchFullSnapshot,
    /// 请求 Runtime 刷新轻量守夜会话快照（`GET /v1/assistant/snapshot?view=sessions`）。
    FetchSessionsSnapshot,
    /// 切窗前复核目标 `selectionId` 并执行 L1 聚焦（或 Codex 官方协议直达）。
    VerifyAndFocusSession {
        selection_id: Option<String>,
        client_id: String,
        source_id: String,
        host: ObservationHost,
        session_id: String,
        project_name: String,
        project_display: String,
        sequence: u64,
        pid: Option<u32>,
        focus_pid_at: Option<u64>,
        app: Option<String>,
    },
    /// 直接重试切窗聚焦（用于 Fallback Card 点击「重试切窗」）。
    ExecuteHostFocus {
        selection_id: String,
        session_id: String,
        request: HostFocusRequest,
    },
    /// 发送 `POST /v1/observations/ack`（强制携带 `selectionId`）。
    AckObservation {
        selection_id: String,
        client_id: String,
        source_id: String,
        host: ObservationHost,
        session_id: String,
        sequence: u64,
    },
    /// 发送 `POST /v1/observations/dismiss`。
    DismissObservation {
        selection_id: Option<String>,
        client_id: String,
        source_id: String,
        host: ObservationHost,
        session_id: String,
        sequence: u64,
    },
    /// 重试一条失败的提醒（`POST /v1/assistant/mutations` `reminder.retry`）。
    RetryReminder {
        reminder_id: String,
        version: u64,
    },
    /// 切换 Runtime 勿扰状态（`POST /v1/dnd`）。
    SetDnd(bool),
    /// 触发一次主动轻陪伴「来一句」（`POST /v1/assistant/companion/say`）。
    RequestCompanionSay,
    SetMurmurEnabled(bool),
    /// 静默自动轻陪伴 2 小时（`POST /v1/assistant/mutations` `companion.snooze`）。
    SnoozeCompanion2h,
    /// 更新日常陪伴配置（`PUT /v1/assistant/routine`）。
    UpdateRoutine {
        version: u64,
        frequency: Option<RoutineFrequency>,
        hourly: Option<bool>,
        break_minutes: Option<u16>,
    },
    /// 刷新额度配置摘要与各来源缓存/刷新。
    FetchUsageOverview { force_refresh: bool },
    /// 仅读取 Claude Code 推送缓存（供 3 秒轮询）。
    PollClaudeUsageCache,
    /// 闭环保存 API Key 并立即触发刷新测试（`PUT config` -> `POST refresh`）。
    SaveAndTestUsageApiKey {
        provider: UsageProviderId,
        api_key: String,
        region: Option<UsageRegion>,
        target_balance: Option<Option<f64>>,
    },
    /// 复制 Claude Code 状态栏接入命令（进程内调用 `maneki_cli`）。
    CopyClaudeStatuslineCommand,
    /// 扫描本机只读宿主线索与托管配置状态（≤ 2 并发）。
    RefreshConnections,
    /// 进程内执行 `maneki setup <host>`。
    InstallWatchdogHost { host_id: String },
    /// 进程内执行 `maneki setup <host> --uninstall`。
    UninstallWatchdogHost { host_id: String },
    /// 进程内执行 `maneki test-ping --host <host>` 真实凭证闭环自检。
    RunTestPing { host_id: String, from_welcome: bool },
    /// 进程内生成外部 Bot MCP 配置并复制至剪贴板（零明文 token）。
    GenerateBotMcpConfig { name: String, preset: String },
    /// 拉取诊断与脱敏审计（`/v1/assistant/diagnostics` + `/v1/clients` + `/v1/assistant/audit`）。
    RefreshDiagnostics { filter: AuditFilterKind },
    /// 撤销指定已配对客户端（`POST /v1/clients/revoke`）。
    RevokeClient { client_id: String },
    /// 打开原生保存对话框导出 `maneki-diagnostics-v1` JSON。
    ExportDiagnosticsDialog,
    /// 写入系统 Unicode 剪贴板。
    CopyToClipboard(String),
    /// 切换 Windows HKCU 开机自启（仅 `Standard` 模式生效）。
    SetAutostart(bool),
    /// 经确认后优雅停服 Runtime 并退出整个桌面进程（托盘「退出助理」）。
    RequestQuitAssistant,
    /// 关闭当前桌宠进程（保留 `maneki-runtime.exe` 后台继续调度提醒）。
    CloseDesktopOnly,
}

/// 纯 Rust 桌面交互控制器。
#[derive(Debug, Clone)]
pub struct DesktopController {
    pub state: DesktopAppState,
    /// 等待切窗复核结果的目标请求。
    pending_focus: Option<PendingFocusTarget>,
    /// 内部状态变更标记（供 Win32 渲染层决定是否重绘）。
    pub dirty: bool,
}

#[derive(Debug, Clone)]
struct PendingFocusTarget {
    selection_id: Option<String>,
    client_id: String,
    source_id: String,
    host: ObservationHost,
    session_id: String,
    project_name: String,
    project_display: String,
    sequence: u64,
    pid: Option<u32>,
    focus_pid_at: Option<u64>,
    app: Option<String>,
}

impl DesktopController {
    pub fn new(state: DesktopAppState) -> Self {
        Self {
            state,
            pending_focus: None,
            dirty: true,
        }
    }

    /// 首次启动初始化：决定是展示 Alpha.8 温和升级气泡、还是全新安装两步引导卡、还是直接静默待机。
    pub fn on_startup(
        &mut self,
        migration_welcome_msg: Option<String>,
        open_progress_on_launch: bool,
        open_menu_on_launch: bool,
        now_ms: i64,
    ) -> Vec<DesktopEffect> {
        // 桥在每次 WS 建连后主动读取第一份完整快照。
        let effects = vec![DesktopEffect::RefreshConnections];

        if let Some(msg) = migration_welcome_msg {
            self.show_bubble(
                BubbleTone::Companion,
                "小招 v3 升级完成",
                msg,
                Some("查看诊断".to_string()),
                None,
                None,
                BubbleContext::MigrationWelcome,
                6_000,
            );
        } else if open_progress_on_launch {
            self.open_flyout(ActiveFlyout::Progress);
        } else if open_menu_on_launch {
            self.open_arc_dock();
        } else if self.state.should_show_welcome_onboarding() {
            self.state.welcome_step = WelcomeStep::ChooseCharacter;
            self.state.rebuild_welcome_host_options();
            self.open_flyout(ActiveFlyout::Welcome);
        }

        let _ = now_ms;
        self.dirty = true;
        effects
    }

    /// 周期性时间推进（气泡倒计时与悬停暂停、3 秒状态预览到期、复制反馈复位）。
    pub fn tick(&mut self, dt_ms: u64, now_ms: i64) -> Vec<DesktopEffect> {
        let mut effects = Vec::new();

        if self.state.active_bubble.as_ref().is_some_and(|b| {
            matches!(b.context, BubbleContext::AutomaticCompanion)
                && (!self.allow_automatic_companion(now_ms) || self.state.has_busy_or_waiting()
                    || self.state.active_pet_clip_name() != "idle")
        }) {
            self.state.active_bubble = None;
            self.dirty = true;
        }

        if self.state.preview_until_ms.is_some_and(|until| now_ms >= until
            || self.state.active_flyout != Some(ActiveFlyout::Settings)) && self.cancel_preview()
        {
            effects.push(DesktopEffect::SyncPetVisual);
        }

        if let Some(bubble) = self.state.active_bubble.as_mut() {
            if !bubble.reading_paused {
                bubble.elapsed_ms = bubble.elapsed_ms.saturating_add(dt_ms);
                if bubble.is_expired() {
                    self.state.active_bubble = None;
                    self.dirty = true;
                } else {
                    self.dirty = true;
                }
            }
        }

        // 面板关闭、全屏退出、提醒结束后均可继续展示下一条有效待答。
        if !self.state.queued_waitings.is_empty() {
            self.try_dequeue_next_waiting(&mut effects);
        }
        if self
            .state
            .copied_session_id
            .as_ref()
            .is_some_and(|(_, u)| now_ms >= *u)
        {
            self.state.copied_session_id = None;
            self.dirty = true;
        }
        if self
            .state
            .active_fallback
            .as_ref()
            .and_then(|fb| fb.copied_until_ms)
            .is_some_and(|u| now_ms >= u)
        {
            if let Some(fb) = self.state.active_fallback.as_mut() {
                fb.copied_until_ms = None;
            }
            self.dirty = true;
        }
        if self
            .state
            .diagnostics_summary_copied_until_ms
            .is_some_and(|u| now_ms >= u)
        {
            self.state.diagnostics_summary_copied_until_ms = None;
            self.dirty = true;
        }

        effects
    }

    // -----------------------------------------------------------------------
    // 统一交互入口：Win32 命中测试 / 快捷键 / 托盘 / 点击桌宠
    // -----------------------------------------------------------------------

    /// 轻点桌宠：任务进行或待答时打开进度看板，否则原地播放互动动作。
    pub fn on_pet_clicked(&mut self) -> Vec<DesktopEffect> {
        if self.state.has_busy_or_waiting() {
            self.open_flyout(ActiveFlyout::Progress);
            return vec![DesktopEffect::FetchSessionsSnapshot];
        }
        vec![DesktopEffect::PlayPetAction("click-response".to_string())]
    }

    /// 右键桌宠或按 `Shift+F10`：开关「星弧浮坞 · Arc Dock」。
    pub fn on_pet_context_menu(&mut self) -> Vec<DesktopEffect> {
        if self.state.arc_dock_open {
            self.state.arc_dock_open = false;
            self.dirty = true;
        } else {
            self.open_arc_dock();
        }
        self.cancel_preview().then_some(DesktopEffect::SyncPetVisual).into_iter().collect()
    }

    /// 全局快捷键 `Ctrl+Alt+M` / `Ctrl+Alt+Shift+M` 触发（§4.2 严格优先级）。
    pub fn on_global_hotkey(&mut self) -> Vec<DesktopEffect> {
        // 优先级：未看见在线待答 -> 已看见在线待答 -> 在线进行中（board_rows 已按此顺序排列）
        let candidate = self.state.board_rows.iter().find(|r| {
            r.connected
                && matches!(
                    r.session.phase,
                    ObservationPhase::WaitingInput
                        | ObservationPhase::Working
                        | ObservationPhase::Thinking
                )
        });
        if let Some(row) = candidate.cloned() {
            self.start_verify_and_focus_for_row(&row)
        } else {
            self.open_flyout(ActiveFlyout::Progress);
            vec![
                DesktopEffect::RestoreAndShowPet,
                DesktopEffect::FetchSessionsSnapshot,
            ]
        }
    }

    /// 托盘弹出菜单动作分发。
    pub fn on_tray_action(&mut self, action: TrayAction) -> Vec<DesktopEffect> {
        match action {
            TrayAction::Progress => {
                self.open_flyout(ActiveFlyout::Progress);
                vec![
                    DesktopEffect::RestoreAndShowPet,
                    DesktopEffect::FetchSessionsSnapshot,
                ]
            }
            TrayAction::Usage => {
                self.open_flyout(ActiveFlyout::Usage);
                vec![
                    DesktopEffect::RestoreAndShowPet,
                    DesktopEffect::FetchUsageOverview { force_refresh: false },
                ]
            }
            TrayAction::Say => {
                self.close_popups();
                vec![DesktopEffect::RequestCompanionSay]
            }
            TrayAction::ToggleDnd => {
                let next = !self.state.dnd_enabled;
                self.state.dnd_enabled = next;
                if next {
                    self.state.queued_waitings.clear();
                    if self
                        .state
                        .active_bubble
                        .as_ref()
                        .is_some_and(|b| matches!(b.context, BubbleContext::Waiting { .. }))
                    {
                        self.state.active_bubble = None;
                    }
                }
                self.dirty = true;
                vec![DesktopEffect::SetDnd(next), DesktopEffect::SyncPetVisual]
            }
            TrayAction::Settings => {
                self.state.settings_tab = SettingsTab::Character;
                self.state.open_host_detail_id = None;
                self.open_flyout(ActiveFlyout::Settings);
                vec![DesktopEffect::RestoreAndShowPet]
            }
            TrayAction::Diagnostics => {
                self.state.settings_tab = SettingsTab::Diagnostics;
                self.state.open_host_detail_id = None;
                self.open_flyout(ActiveFlyout::Settings);
                vec![
                    DesktopEffect::RestoreAndShowPet,
                    DesktopEffect::RefreshDiagnostics {
                        filter: self.state.audit_filter,
                    },
                ]
            }
            TrayAction::RestorePet => vec![DesktopEffect::RestoreAndShowPet],
            TrayAction::QuitAssistant => vec![DesktopEffect::RequestQuitAssistant],
        }
    }

    /// 键盘 `Esc` 逐层返回或关闭（绝不残留未提交密钥）。
    pub fn on_escape(&mut self) -> Vec<DesktopEffect> {
        if self.state.arc_dock_open {
            self.state.arc_dock_open = false;
            self.dirty = true;
            return Vec::new();
        }
        match self.state.active_flyout {
            Some(ActiveFlyout::Progress) => {
                if self.state.active_fallback.take().is_some() {
                    self.dirty = true;
                    return Vec::new();
                }
                if self.state.show_reminders_view {
                    self.state.show_reminders_view = false;
                    self.dirty = true;
                    return Vec::new();
                }
                self.close_flyout()
            }
            Some(ActiveFlyout::Usage) => {
                if self.state.usage_drawer.take().is_some() {
                    self.dirty = true;
                    return Vec::new();
                }
                if self.state.usage_view_mode == UsageViewMode::SourcesAndAlerts {
                    self.state.usage_view_mode = UsageViewMode::Overview;
                    self.state.usage_scroll = 0.0;
                    self.dirty = true;
                    return Vec::new();
                }
                self.close_flyout()
            }
            Some(ActiveFlyout::Settings) => {
                if self.state.open_host_detail_id.take().is_some() {
                    self.dirty = true;
                    return Vec::new();
                }
                if self.state.pending_revoke_client_id.take().is_some() {
                    self.dirty = true;
                    return Vec::new();
                }
                self.close_flyout()
            }
            Some(ActiveFlyout::Welcome) => self.complete_or_skip_welcome(),
            None => {
                if self.state.active_bubble.take().is_some() {
                    self.dirty = true;
                }
                Vec::new()
            }
        }
    }

    /// 更新当前打开的原生无边框 `EDIT` 输入框正文（API Key / Bot 名称）。
    pub fn on_edit_text_changed(&mut self, edit_id: &str, text: String) {
        match edit_id {
            "usage_api_key_edit" => {
                if let Some(drawer) = self.state.usage_drawer.as_mut() {
                    drawer.key_input = text;
                    drawer.key_focused = true;
                    self.dirty = true;
                }
            }
            "settings_bot_name_edit" => {
                self.state.bot_name_input = text;
                self.dirty = true;
            }
            _ => {}
        }
    }

    /// 更新气泡悬停/聚焦阅读态（鼠标停留在气泡上立即冻结倒计时细线）。
    pub fn set_bubble_reading_paused(&mut self, paused: bool) {
        if let Some(bubble) = self.state.active_bubble.as_mut() {
            if bubble.reading_paused != paused {
                bubble.reading_paused = paused;
                self.dirty = true;
            }
        }
    }

    /// 处理全部 `maneki_render::widgets::HitAction`。
    pub fn handle_hit_action(&mut self, action: HitAction, now_ms: i64) -> Vec<DesktopEffect> {
        self.dirty = true;
        match action {
            // ---------------- Tier 0 & Tier 2 ----------------
            HitAction::OpenProgress => {
                self.open_flyout(ActiveFlyout::Progress);
                vec![DesktopEffect::FetchSessionsSnapshot]
            }
            HitAction::OpenUsage => {
                self.open_flyout(ActiveFlyout::Usage);
                vec![DesktopEffect::FetchUsageOverview { force_refresh: false }]
            }
            HitAction::TriggerCompanionSay => {
                self.close_popups();
                vec![DesktopEffect::RequestCompanionSay]
            }
            HitAction::ToggleDnd => {
                self.state.arc_dock_open = false;
                self.on_tray_action(TrayAction::ToggleDnd)
            }
            HitAction::OpenSettings => {
                self.open_flyout(ActiveFlyout::Settings);
                match self.state.settings_tab {
                    SettingsTab::Connections => vec![DesktopEffect::RefreshConnections],
                    SettingsTab::Diagnostics => vec![DesktopEffect::RefreshDiagnostics {
                        filter: self.state.audit_filter,
                    }],
                    _ => Vec::new(),
                }
            }
            HitAction::Close => {
                if self.state.active_flyout.is_some() {
                    self.close_flyout()
                } else {
                    self.state.arc_dock_open = false;
                    self.state.active_bubble = None;
                    Vec::new()
                }
            }

            // ---------------- Tier 1 Bubble ----------------
            HitAction::BubbleFocusHost => {
                let Some(bubble) = self.state.active_bubble.clone() else {
                    return Vec::new();
                };
                match bubble.context {
                    BubbleContext::Waiting {
                        selection_id,
                        client_id,
                        source_id,
                        host,
                        project_name,
                        session_id,
                        ..
                    } => {
                        let matched_row = self.find_session_row(
                            selection_id.as_deref(),
                            &client_id,
                            &source_id,
                            host,
                            &session_id,
                        );
                        let (project_display, sequence, pid, focus_pid_at, app) =
                            if let Some(row) = matched_row {
                                (
                                    row_project_display(row, &self.state.board_rows),
                                    row.session.sequence,
                                    row.session.focus_hint.as_ref().and_then(|h| h.pid),
                                    row.session.focus_pid_at.and_then(|v| u64::try_from(v).ok()),
                                    row.session
                                        .focus_hint
                                        .as_ref()
                                        .and_then(|h| h.app.map(|a| a.as_str().to_string())),
                                )
                            } else {
                                (project_name.clone(), 0, None, None, None)
                            };
                        let target = PendingFocusTarget {
                            selection_id: selection_id.clone(),
                            client_id: client_id.clone(),
                            source_id: source_id.clone(),
                            host,
                            session_id: session_id.clone(),
                            project_name: project_name.clone(),
                            project_display: project_display.clone(),
                            sequence,
                            pid,
                            focus_pid_at,
                            app: app.clone(),
                        };
                        self.pending_focus = Some(target);
                        vec![DesktopEffect::VerifyAndFocusSession {
                            selection_id,
                            client_id,
                            source_id,
                            host,
                            session_id,
                            project_name,
                            project_display,
                            sequence,
                            pid,
                            focus_pid_at,
                            app,
                        }]
                    }
                    BubbleContext::QuotaAlert { .. } => {
                        self.state.active_bubble = None;
                        self.open_flyout(ActiveFlyout::Usage);
                        vec![DesktopEffect::FetchUsageOverview { force_refresh: false }]
                    }
                    BubbleContext::MigrationWelcome => {
                        self.state.active_bubble = None;
                        self.state.settings_tab = SettingsTab::Diagnostics;
                        self.open_flyout(ActiveFlyout::Settings);
                        vec![DesktopEffect::RefreshDiagnostics {
                            filter: self.state.audit_filter,
                        }]
                    }
                    _ => {
                        self.state.active_bubble = None;
                        Vec::new()
                    }
                }
            }
            HitAction::BubbleAck => {
                let Some(bubble) = self.state.active_bubble.take() else {
                    return Vec::new();
                };
                if let BubbleContext::Waiting {
                    selection_id,
                    client_id,
                    source_id,
                    host,
                    session_id,
                    ..
                } = bubble.context
                {
                    let row = self.find_session_row(
                        selection_id.as_deref(),
                        &client_id,
                        &source_id,
                        host,
                        &session_id,
                    );
                    let seq = row.map_or(0, |r| r.session.sequence);
                    let sel = selection_id
                        .or_else(|| row.and_then(|r| r.session.selection_id.clone()));
                    self.show_notice_bubble("已标记看见（宿主仍等待）", 2_000);
                    if let Some(selection_id) = sel {
                        return vec![DesktopEffect::AckObservation {
                            selection_id,
                            client_id,
                            source_id,
                            host,
                            session_id,
                            sequence: seq,
                        }];
                    }
                }
                Vec::new()
            }
            HitAction::BubbleOpenOverview => {
                self.state.active_bubble = None;
                self.open_flyout(ActiveFlyout::Progress);
                vec![DesktopEffect::FetchSessionsSnapshot]
            }

            // ---------------- Tier 3 Progress ----------------
            HitAction::ProgressSetGrouping(mode) => {
                self.state.progress_group_mode = mode;
                self.state.regroup_session_board();
                Vec::new()
            }
            HitAction::ProgressRefresh => vec![DesktopEffect::FetchSessionsSnapshot],
            HitAction::ProgressFocusSession(sel_id) => {
                if let Some(rem_id) = sel_id.strip_prefix("reminder:") {
                    if let Some(rem) = self
                        .state
                        .reminders
                        .iter()
                        .find(|r| r.id == rem_id)
                        .cloned()
                    {
                        if rem.status == maneki_core::ReminderStatus::Failed {
                            return vec![DesktopEffect::RetryReminder {
                                reminder_id: rem.id,
                                version: rem.version,
                            }];
                        }
                    }
                    return Vec::new();
                }
                if let Some(row) = self.find_row_by_selection_id(&sel_id).cloned() {
                    return self.start_verify_and_focus_for_row(&row);
                }
                Vec::new()
            }
            HitAction::ProgressAckSession(sel_id) => {
                if let Some(row) = self.find_row_by_selection_id(&sel_id).cloned() {
                    if let Some(selection_id) = row.session.selection_id.clone() {
                        return vec![DesktopEffect::AckObservation {
                            selection_id,
                            client_id: row.client_id,
                            source_id: row.source_id,
                            host: row.host,
                            session_id: row.session.session_id,
                            sequence: row.session.sequence,
                        }];
                    }
                }
                Vec::new()
            }
            HitAction::ProgressCopySession(sel_id) => {
                if let Some(row) = self.find_row_by_selection_id(&sel_id).cloned() {
                    let text = format!(
                        "{} · {} · #{}",
                        host_display_name(row.host),
                        row_project_display(&row, &self.state.board_rows),
                        short_id_of(&row.session.session_id)
                    );
                    self.state.copied_session_id = Some((sel_id, now_ms + 2_000));
                    return vec![DesktopEffect::CopyToClipboard(text)];
                }
                Vec::new()
            }
            HitAction::ProgressDismissSession(sel_id) => {
                if let Some(row) = self.find_row_by_selection_id(&sel_id).cloned() {
                    return vec![DesktopEffect::DismissObservation {
                        selection_id: row.session.selection_id,
                        client_id: row.client_id,
                        source_id: row.source_id,
                        host: row.host,
                        session_id: row.session.session_id,
                        sequence: row.session.sequence,
                    }];
                }
                Vec::new()
            }
            HitAction::ProgressFallbackCopy => {
                if let Some(fb) = self.state.active_fallback.as_mut() {
                    fb.copied_until_ms = Some(now_ms + 2_000);
                    let text = fb.copy_text();
                    return vec![DesktopEffect::CopyToClipboard(text)];
                }
                Vec::new()
            }
            HitAction::ProgressFallbackRetry => {
                if let Some(fb) = self.state.active_fallback.clone() {
                    return vec![DesktopEffect::ExecuteHostFocus {
                        selection_id: fb.selection_id,
                        session_id: fb.session_id,
                        request: HostFocusRequest {
                            host: fb.host.as_str().to_string(),
                            project_name: Some(fb.project_name),
                            pid: fb.pid,
                            focus_pid_at: fb.focus_pid_at,
                            app: fb.app,
                        },
                    }];
                }
                Vec::new()
            }
            HitAction::ProgressFallbackAck => {
                if let Some(fb) = self.state.active_fallback.take() {
                    return vec![DesktopEffect::AckObservation {
                        selection_id: fb.selection_id,
                        client_id: fb.client_id,
                        source_id: fb.source_id,
                        host: fb.host,
                        session_id: fb.session_id,
                        sequence: fb.sequence,
                    }];
                }
                Vec::new()
            }
            HitAction::ProgressFallbackDismiss => {
                if let Some(fb) = self.state.active_fallback.take() {
                    return vec![DesktopEffect::DismissObservation {
                        selection_id: Some(fb.selection_id),
                        client_id: fb.client_id,
                        source_id: fb.source_id,
                        host: fb.host,
                        session_id: fb.session_id,
                        sequence: fb.sequence,
                    }];
                }
                Vec::new()
            }
            HitAction::ProgressOpenReminders => {
                self.state.show_reminders_view = !self.state.show_reminders_view;
                self.state.active_fallback = None;
                self.state.progress_scroll = 0.0;
                Vec::new()
            }

            // ---------------- Tier 3 Usage ----------------
            HitAction::UsageOpenSources => {
                self.state.usage_view_mode = UsageViewMode::SourcesAndAlerts;
                self.state.usage_scroll = 0.0;
                Vec::new()
            }
            HitAction::UsageBackToOverview => {
                self.state.usage_drawer = None;
                self.state.usage_view_mode = UsageViewMode::Overview;
                self.state.usage_scroll = 0.0;
                Vec::new()
            }
            HitAction::UsageRefresh => {
                self.state.usage_refreshing = true;
                vec![DesktopEffect::FetchUsageOverview { force_refresh: true }]
            }
            HitAction::UsageCycleWindow(provider_str) => {
                if let Some(provider) = UsageProviderId::parse(&provider_str) {
                    let count = self
                        .state
                        .usage_readings
                        .get(&provider)
                        .and_then(|r| r.view.snapshot.as_ref())
                        .map_or(0, |s| s.windows.len());
                    if count > 1 {
                        let idx = self
                            .state
                            .usage_window_indices
                            .entry(provider)
                            .or_insert(0);
                        *idx = (*idx + 1) % count;
                    }
                }
                Vec::new()
            }
            HitAction::UsageOpenProviderDrawer(provider_str) => {
                let Some(provider) = UsageProviderId::parse(&provider_str) else {
                    return Vec::new();
                };
                if provider == UsageProviderId::ClaudeCode {
                    self.state.claude_statusline_copied_until_ms = Some(now_ms + 2_500);
                    return vec![
                        DesktopEffect::CopyClaudeStatuslineCommand,
                        DesktopEffect::PollClaudeUsageCache,
                    ];
                }
                if !provider.is_api_provider() {
                    return vec![DesktopEffect::FetchUsageOverview { force_refresh: true }];
                }
                self.state.active_flyout = Some(ActiveFlyout::Usage);
                self.state.usage_view_mode = UsageViewMode::SourcesAndAlerts;
                let region = self
                    .state
                    .usage_configs
                    .get(&provider)
                    .and_then(|c| c.region)
                    .unwrap_or(UsageRegion::Auto);
                self.state.usage_drawer = Some(ApiDrawerState {
                    provider_id: provider,
                    key_input: String::new(),
                    show_secret: false,
                    key_focused: true,
                    region,
                    target_balance_input: self
                        .state
                        .usage_configs
                        .get(&provider)
                        .and_then(|c| c.target_balance)
                        .map(|v| format!("{v}"))
                        .unwrap_or_default(),
                    test_result: None,
                    testing: false,
                });
                Vec::new()
            }
            HitAction::UsageMoveProviderUp(provider_str) => {
                self.reorder_usage_provider(&provider_str, -1)
            }
            HitAction::UsageMoveProviderDown(provider_str) => {
                self.reorder_usage_provider(&provider_str, 1)
            }
            HitAction::UsageToggleAlert(provider_str) => {
                if let Some(provider) = UsageProviderId::parse(&provider_str) {
                    self.state.toggle_usage_alert(provider);
                    return vec![DesktopEffect::SavePreferences(self.state.preferences.clone())];
                }
                Vec::new()
            }
            HitAction::UsageDrawerSelectRegion(choice) => {
                if let Some(drawer) = self.state.usage_drawer.as_mut() {
                    drawer.region = match choice {
                        UsageRegionChoice::Auto => UsageRegion::Auto,
                        UsageRegionChoice::Cn => UsageRegion::Cn,
                        UsageRegionChoice::Global => UsageRegion::Global,
                    };
                }
                Vec::new()
            }
            HitAction::UsageDrawerToggleSecret => {
                if let Some(drawer) = self.state.usage_drawer.as_mut() {
                    drawer.show_secret = !drawer.show_secret;
                }
                Vec::new()
            }
            HitAction::UsageDrawerSaveAndTest => {
                let Some(drawer) = self.state.usage_drawer.as_mut() else {
                    return Vec::new();
                };
                let trimmed = drawer.key_input.trim().to_string();
                if !is_valid_api_key(&trimmed) {
                    drawer.test_result = Some(ApiDrawerTestResult::InvalidKey(
                        "密钥格式无效：需为 8–512 位可见 ASCII 字符（无空格或换行）".to_string(),
                    ));
                    drawer.key_focused = true;
                    return Vec::new();
                }
                let supports_region = matches!(
                    drawer.provider_id,
                    UsageProviderId::KimiCode | UsageProviderId::Glm
                );
                let target_balance = if drawer.provider_id == UsageProviderId::Deepseek {
                    let s = drawer.target_balance_input.trim();
                    if s.is_empty() {
                        Some(None)
                    } else if let Ok(v) = s.parse::<f64>() {
                        if v.is_finite() && v > 0.0 && v <= 1_000_000.0 {
                            Some(Some(v))
                        } else {
                            drawer.test_result = Some(ApiDrawerTestResult::InvalidKey(
                                "目标余额需为正数（<= 1,000,000）".to_string(),
                            ));
                            return Vec::new();
                        }
                    } else {
                        drawer.test_result = Some(ApiDrawerTestResult::InvalidKey(
                            "目标余额需为有效数字".to_string(),
                        ));
                        return Vec::new();
                    }
                } else {
                    None
                };
                drawer.testing = true;
                drawer.test_result = None;
                vec![DesktopEffect::SaveAndTestUsageApiKey {
                    provider: drawer.provider_id,
                    api_key: trimmed,
                    region: supports_region.then_some(drawer.region),
                    target_balance,
                }]
            }
            HitAction::UsageDrawerClose => {
                // 收起即清除未提交密钥
                self.state.usage_drawer = None;
                Vec::new()
            }

            // ---------------- Tier 3 Settings ----------------
            HitAction::SettingsSelectTab(tab) => {
                self.state.settings_tab = tab;
                self.state.settings_scroll = 0.0;
                self.state.open_host_detail_id = None;
                self.state.pending_revoke_client_id = None;
                // 离开形象动作页自动取消 3 秒状态预览
                if tab != SettingsTab::Character {
                    self.cancel_preview();
                }
                let mut effects = match tab {
                    SettingsTab::Connections => vec![DesktopEffect::RefreshConnections],
                    SettingsTab::Diagnostics => vec![DesktopEffect::RefreshDiagnostics {
                        filter: self.state.audit_filter,
                    }],
                    _ => Vec::new(),
                };
                if tab != SettingsTab::Character {
                    effects.push(DesktopEffect::SyncPetVisual);
                }
                effects
            }
            HitAction::SettingsCycleAppearance => {
                let next = match self.state.appearance_mode() {
                    AppearanceMode::Auto => AppearanceMode::Light,
                    AppearanceMode::Light => AppearanceMode::Dark,
                    AppearanceMode::Dark => AppearanceMode::Auto,
                };
                self.state
                    .preferences
                    .set(pref_keys::APPEARANCE_MODE, appearance_mode_str(next));
                vec![DesktopEffect::SavePreferences(self.state.preferences.clone())]
            }
            HitAction::SettingsBack => {
                self.state.open_host_detail_id = None;
                self.state.settings_scroll = 0.0;
                Vec::new()
            }
            HitAction::SettingsSelectCharacter(char_id) => {
                self.select_character(char_id, true)
            }
            HitAction::SettingsSelectActionCategory(cat) => {
                self.state.action_category = cat;
                self.cancel_preview().then_some(DesktopEffect::SyncPetVisual).into_iter().collect()
            }
            HitAction::SettingsPlayShow(show) => {
                let mut effects = self.close_flyout();
                self.state.active_action_id = None;
                if !self.state.important_bubble() && self.state.waiting_count() == 0 {
                    effects.push(DesktopEffect::PlayShow(show));
                }
                effects
            }
            HitAction::SettingsPlayAction(action_id) => {
                self.state.active_action_id = Some(action_id.clone());
                if let Some(clip) = action_id.strip_prefix("preview:") {
                    self.state.active_preview_clip = Some(clip.to_string());
                    self.state.preview_until_ms = Some(now_ms + 3_000);
                    vec![DesktopEffect::SyncPetVisual]
                } else {
                    self.state.preview_until_ms = None;
                    self.state.active_preview_clip = None;
                    vec![DesktopEffect::SyncPetVisual, DesktopEffect::PlayPetAction(action_id)]
                }
            }
            HitAction::SettingsToggleMusicDance => {
                let next = !self.state.preferences.music_dance();
                self.state
                    .preferences
                    .set(pref_keys::MUSIC_DANCE, if next { "true" } else { "false" });
                vec![DesktopEffect::SavePreferences(self.state.preferences.clone())]
            }
            HitAction::SettingsToggleMurmur => {
                vec![DesktopEffect::SetMurmurEnabled(!self.state.murmur_enabled)]
            }
            HitAction::SettingsSelectMurmurHours(hours) => {
                let freq = match hours {
                    2 => RoutineFrequency::Often,
                    8 => RoutineFrequency::Quiet,
                    _ => RoutineFrequency::Normal,
                };
                vec![DesktopEffect::UpdateRoutine {
                    version: self.state.routine.version,
                    frequency: Some(freq),
                    hourly: None,
                    break_minutes: None,
                }]
            }
            HitAction::SettingsSnoozeMurmur2h => {
                vec![DesktopEffect::SnoozeCompanion2h]
            }
            HitAction::SettingsToggleHourlyChime => {
                let next = !self.state.routine.hourly;
                vec![DesktopEffect::UpdateRoutine {
                    version: self.state.routine.version,
                    frequency: None,
                    hourly: Some(next),
                    break_minutes: None,
                }]
            }
            HitAction::SettingsSelectBreakMinutes(mins) => {
                vec![DesktopEffect::UpdateRoutine {
                    version: self.state.routine.version,
                    frequency: None,
                    hourly: None,
                    break_minutes: Some(mins),
                }]
            }
            HitAction::SettingsSelectMotionMode(mode_str) => {
                let mode = DesktopMotionMode::parse_or_default(Some(&mode_str));
                self.state
                    .preferences
                    .set(pref_keys::DESKTOP_MOTION, mode.as_str());
                vec![
                    DesktopEffect::SavePreferences(self.state.preferences.clone()),
                    DesktopEffect::SyncPetVisual,
                ]
            }
            HitAction::SettingsToggleWeatherCard => {
                self.state.weather_expanded = !self.state.weather_expanded;
                Vec::new()
            }
            HitAction::SettingsOpenHostDetail(host_id) => {
                self.state.open_host_detail_id = Some(host_id);
                self.state.settings_scroll = 0.0;
                Vec::new()
            }
            HitAction::SettingsInstallHost(host_id) => {
                vec![DesktopEffect::InstallWatchdogHost { host_id }]
            }
            HitAction::SettingsUninstallHost(host_id) => {
                vec![DesktopEffect::UninstallWatchdogHost { host_id }]
            }
            HitAction::SettingsTestPingHost(host_id) => {
                if let Some(conn) = self.state.connections.get_mut(&host_id) {
                    conn.test_ping_error = None;
                }
                vec![DesktopEffect::RunTestPing {
                    host_id,
                    from_welcome: false,
                }]
            }
            HitAction::SettingsCopyNextStep(copy_text) => {
                if let Some(host_id) = &self.state.open_host_detail_id {
                    if let Some(conn) = self.state.connections.get_mut(host_id) {
                        conn.copy_feedback_until_ms = Some(now_ms + 2_000);
                    }
                }
                vec![DesktopEffect::CopyToClipboard(copy_text)]
            }
            HitAction::SettingsBotSelectPreset(idx) => {
                self.state.bot_preset_index = idx.min(1);
                Vec::new()
            }
            HitAction::SettingsBotGenerateMcp => {
                let name = self.state.bot_name_input.trim().to_string();
                let effective_name = if name.is_empty() {
                    "local-bot".to_string()
                } else {
                    name
                };
                let preset = if self.state.bot_preset_index == 0 {
                    "bot"
                } else {
                    "full"
                }
                .to_string();
                vec![DesktopEffect::GenerateBotMcpConfig {
                    name: effective_name,
                    preset,
                }]
            }
            HitAction::SettingsSelectAppearance(mode) => {
                self.state
                    .preferences
                    .set(pref_keys::APPEARANCE_MODE, appearance_mode_str(mode));
                vec![DesktopEffect::SavePreferences(self.state.preferences.clone())]
            }
            HitAction::SettingsSelectPetSize(sz) => {
                self.state
                    .preferences
                    .set(pref_keys::PET_SIZE, pet_size_str(sz));
                vec![
                    DesktopEffect::SavePreferences(self.state.preferences.clone()),
                    DesktopEffect::SyncPetVisual,
                ]
            }
            HitAction::SettingsToggleAutostart => {
                let next = !self.state.autostart_enabled;
                vec![DesktopEffect::SetAutostart(next)]
            }
            HitAction::SettingsToggleAlwaysOnTop => {
                let next = !self.state.preferences.always_on_top();
                self.state
                    .preferences
                    .set(pref_keys::ALWAYS_ON_TOP, if next { "true" } else { "false" });
                vec![
                    DesktopEffect::SavePreferences(self.state.preferences.clone()),
                    DesktopEffect::SyncPetVisual,
                ]
            }
            HitAction::SettingsAuditFilter(filter) => {
                self.state.audit_filter = filter;
                vec![DesktopEffect::RefreshDiagnostics { filter }]
            }
            HitAction::SettingsRevokeClientBegin(client_id) => {
                self.state.pending_revoke_client_id = Some(client_id);
                Vec::new()
            }
            HitAction::SettingsRevokeClientCancel => {
                self.state.pending_revoke_client_id = None;
                Vec::new()
            }
            HitAction::SettingsRevokeClientConfirm(client_id) => {
                self.state.pending_revoke_client_id = None;
                vec![DesktopEffect::RevokeClient { client_id }]
            }
            HitAction::SettingsExportDiagnostics => {
                vec![DesktopEffect::ExportDiagnosticsDialog]
            }
            HitAction::SettingsCopyDiagnosticsSummary => {
                self.state.diagnostics_summary_copied_until_ms = Some(now_ms + 2_000);
                let summary = self.state.build_privacy_safe_summary_text();
                vec![DesktopEffect::CopyToClipboard(summary)]
            }

            // ---------------- Tier 3 Welcome Card ----------------
            HitAction::WelcomeSkip => self.complete_or_skip_welcome(),
            HitAction::WelcomeSelectCharacter(char_id) => {
                self.select_character(char_id, true)
            }
            HitAction::WelcomeNextStep => {
                self.state.welcome_step = WelcomeStep::ConnectAgents;
                self.state.rebuild_welcome_host_options();
                vec![DesktopEffect::RefreshConnections]
            }
            HitAction::WelcomePrevStep => {
                self.state.welcome_step = WelcomeStep::ChooseCharacter;
                Vec::new()
            }
            HitAction::WelcomeToggleHost(host_id) => {
                if let Some(opt) = self
                    .state
                    .welcome_hosts
                    .iter_mut()
                    .find(|h| h.host_id == host_id)
                {
                    opt.checked = !opt.checked;
                }
                Vec::new()
            }
            HitAction::WelcomeConnectSelected => {
                let selected: Vec<String> = self
                    .state
                    .welcome_hosts
                    .iter()
                    .filter(|h| h.checked)
                    .map(|h| h.host_id.clone())
                    .collect();
                if selected.is_empty() {
                    return self.complete_or_skip_welcome();
                }
                self.state.welcome_step = WelcomeStep::VerificationComplete;
                if selected.iter().any(|h| h == "codex") {
                    self.state.welcome_next_step_note =
                        Some("下一步：在 Codex 输入 /hooks 审阅并信任 Maneki Hook".to_string());
                } else {
                    self.state.welcome_next_step_note =
                        Some("下一步：重启对应宿主会话并执行一次小任务即可自动同步状态".to_string());
                }
                selected
                    .into_iter()
                    .map(|host_id| DesktopEffect::InstallWatchdogHost { host_id })
                    .collect()
            }
            HitAction::WelcomeSendTestPing => {
                let target_host = self
                    .state
                    .welcome_hosts
                    .iter()
                    .find(|h| h.installed_ok || h.checked)
                    .map(|h| h.host_id.clone())
                    .unwrap_or_else(|| "codex".to_string());
                vec![DesktopEffect::RunTestPing {
                    host_id: target_host,
                    from_welcome: true,
                }]
            }
            HitAction::WelcomeFinish => self.complete_or_skip_welcome(),
        }
    }

    // -----------------------------------------------------------------------
    // 异步后端事件回流处理（Runtime WS / HTTP / CLI 结果）
    // -----------------------------------------------------------------------

    pub fn on_runtime_connection_changed(
        &mut self,
        runtime_connected: bool,
        ws_connected: bool,
    ) {
        self.state.runtime_connected = runtime_connected;
        self.state.ws_connected = ws_connected;
        if !ws_connected || !runtime_connected {
            self.pending_focus = None;
            self.state.sessions_synced = false;
            self.state.expression_state = maneki_core::PetState::Idle;
            self.state.queued_waitings.clear();
            if self.state.active_bubble.as_ref().is_some_and(|b|
                matches!(b.context, BubbleContext::Waiting { .. } | BubbleContext::AutomaticCompanion))
            {
                self.state.active_bubble = None;
            }
            for source in &mut self.state.observation_sources {
                source.connected = false;
            }
            self.state.rebuild_session_board(0);
        }
        self.dirty = true;
    }

    pub fn on_full_snapshot(&mut self, snap: AssistantSnapshotResponse, now_ms: i64) -> Vec<DesktopEffect> {
        self.state.runtime_connected = true;
        self.state.reminders = snap.reminders;
        self.dirty = true;
        self.on_sessions_snapshot(AssistantSessionsViewResponse {
            observation_report: snap.observation_report,
            observations: snap.observations,
        }, now_ms)
    }

    pub fn on_sessions_snapshot(&mut self, snap: AssistantSessionsViewResponse, now_ms: i64) -> Vec<DesktopEffect> {
        self.state.runtime_connected = true;
        let Some(sources) = snap.observations else {
            self.state.sessions_synced = false;
            return Vec::new();
        };
        self.state.sessions_synced = self.state.ws_connected;
        // 不把定期刷新、心跳或排序变化误判为新任务。只在短暂预览期间检查会话与阶段。
        if self.state.active_preview_clip.is_some() && sources.iter().filter(|s| s.connected).any(|source| {
            let previous = self.state.observation_sources.iter().find(|s| s.connected
                && s.client_id == source.client_id && s.source_id == source.source_id);
            source.sessions.iter().any(|session| !session.phase.is_terminal()
                && !previous.is_some_and(|s| s.sessions.iter().any(|old|
                    old.session_id == session.session_id && old.phase == session.phase)))
        }) {
            self.cancel_preview();
        }
        self.record_real_events_from_sources(&sources);
        self.state.observation_sources = sources;
        self.state.rebuild_session_board(now_ms);
        self.dirty = true;

        // 若有等待切窗前 `selectionId` 复核的请求，立即核对！
        if let Some(pending) = self.pending_focus.take() {
            return self.complete_selection_verification(pending);
        }
        Vec::new()
    }

    /// 处理切窗前复核结果（独立公开，便于集成与单测直接驱动）。
    pub fn on_focus_outcome(
        &mut self,
        selection_id: &str,
        outcome: FocusOutcome,
        now_ms: i64,
    ) -> Vec<DesktopEffect> {
        self.dirty = true;
        match outcome {
            FocusOutcome::Focused { .. } => {
                // Loop A 成功：关闭气泡 + 桌宠轻点头 + 1.2s 非侵入确认胶囊
                let (host_label, project_display) = self
                    .find_row_by_selection_id(selection_id)
                    .map(|r| {
                        (
                            host_display_name(r.host),
                            row_project_display(r, &self.state.board_rows),
                        )
                    })
                    .or_else(|| {
                        self.state
                            .active_fallback
                            .as_ref()
                            .map(|f| (f.host_label.clone(), f.project_display.clone()))
                    })
                    .unwrap_or_else(|| ("宿主".to_string(), "当前项目".to_string()));
                self.state.active_bubble = None;
                self.state.active_fallback = None;
                self.show_bubble(
                    BubbleTone::Companion,
                    "已切回宿主",
                    format!("已切回 {host_label} · {project_display}"),
                    None,
                    None,
                    None,
                    BubbleContext::FocusConfirmation,
                    1_200,
                );
                vec![DesktopEffect::PlayPetAction("click-response".to_string())]
            }
            other => {
                // Loop A 失败/歧义：打开 Progress 内的单屏 Fallback Card
                let reason = match other {
                    FocusOutcome::Ambiguous { count } => {
                        format!("找到 {count} 个同名窗口，请手动切回对应终端")
                    }
                    FocusOutcome::NotFound => {
                        "未匹配到对应宿主窗口（可能已最小化到其他桌面或使用独立终端）".to_string()
                    }
                    FocusOutcome::ProtocolUnavailable => {
                        "未检测到官方 Codex 协议处理器，请手动切回".to_string()
                    }
                    FocusOutcome::ActivationFailed => {
                        "Windows 阻止了窗口切至前台，请手动点击任务栏切换".to_string()
                    }
                    FocusOutcome::InvalidRequest | FocusOutcome::Unsupported => {
                        "当前会话缺少可定位线索，请复制信息手动切回".to_string()
                    }
                    FocusOutcome::Focused { .. } => unreachable!(),
                };
                if let Some(row) = self.find_row_by_selection_id(selection_id).cloned() {
                    let project_display = row_project_display(&row, &self.state.board_rows);
                    self.state.active_fallback = Some(ActiveFallback {
                        selection_id: selection_id.to_string(),
                        client_id: row.client_id,
                        source_id: row.source_id,
                        host: row.host,
                        host_label: host_display_name(row.host),
                        project_display,
                        project_name: row.session.project_name,
                        session_id: row.session.session_id.clone(),
                        short_id: short_id_of(&row.session.session_id),
                        sequence: row.session.sequence,
                        pid: row.session.focus_hint.as_ref().and_then(|h| h.pid),
                        focus_pid_at: row.session.focus_pid_at.and_then(|v| u64::try_from(v).ok()),
                        app: row
                            .session
                            .focus_hint
                            .as_ref()
                            .and_then(|h| h.app.map(|a| a.as_str().to_string())),
                        reason,
                        copied_until_ms: None,
                    });
                } else if let Some(fb) = self.state.active_fallback.as_mut() {
                    fb.reason = reason;
                }
                self.state.active_bubble = None;
                self.state.show_reminders_view = false;
                self.open_flyout(ActiveFlyout::Progress);
                let _ = now_ms;
                Vec::new()
            }
        }
    }

    /// 处理单条实时 WebSocket 强类型事件。
    pub fn on_ws_event(&mut self, event: TypedWsEvent, now_ms: i64) -> Vec<DesktopEffect> {
        self.dirty = true;
        match event {
            TypedWsEvent::ObservationsWaiting(payload) => {
                self.state.sessions_synced = false;
                let mut effects = self.handle_waiting_event(payload, now_ms);
                if self.cancel_preview() {
                    effects.insert(0, DesktopEffect::SyncPetVisual);
                }
                effects
            }
            TypedWsEvent::ObservationsWaitingCleared(payload) => {
                self.state.sessions_synced = false;
                self.handle_waiting_cleared(payload)
            }
            TypedWsEvent::ObservationsTestPing(payload) => {
                self.handle_test_ping_ws_event(payload, now_ms)
            }
            TypedWsEvent::ExpressionState(st) => {
                if st.state != self.state.expression_state {
                    self.cancel_preview();
                }
                self.state.expression_state = st.state;
                vec![DesktopEffect::SyncPetVisual]
            }
            TypedWsEvent::ExpressionSay(say) => self.handle_expression_say(say),
            TypedWsEvent::ExpressionPlay(play) => self.handle_expression_play(play),
            TypedWsEvent::DndChanged(dnd) => {
                self.state.dnd_enabled = dnd.enabled;
                if dnd.enabled {
                    self.state.queued_waitings.clear();
                    if self
                        .state
                        .active_bubble
                        .as_ref()
                        .is_some_and(|b| matches!(b.context, BubbleContext::Waiting { .. }))
                    {
                        self.state.active_bubble = None;
                    }
                }
                vec![DesktopEffect::SyncPetVisual]
            }
            // 这些事件由桥先使在途响应失效并请求刷新，UI 不再重复发起相同的 GET。
            TypedWsEvent::AssistantChanged(_) => Vec::new(),
            TypedWsEvent::AssistantObservationsChanged => {
                self.state.sessions_synced = false;
                Vec::new()
            }
            TypedWsEvent::Unknown { kind, payload } => {
                if kind == maneki_protocol::WS_EVENT_ASSISTANT_REMINDER {
                    let body = payload
                        .get("body")
                        .or_else(|| payload.get("text"))
                        .or_else(|| payload.get("message"))
                        .and_then(|v| v.as_str())
                        .map(|s| sanitize_plain_text(s, 140))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "有一条定时提醒到期啦".to_string());
                    self.show_bubble(
                        BubbleTone::Reminder,
                        "小招提醒",
                        body,
                        None,
                        None,
                        None,
                        BubbleContext::Reminder,
                        10_000,
                    );
                    let mut effects = vec![DesktopEffect::FetchFullSnapshot];
                    if !self.state.reduce_motion && !self.state.dnd_enabled {
                        effects.push(DesktopEffect::PlayPetAction("wave".to_string()));
                    }
                    return effects;
                }
                Vec::new()
            }
        }
    }

    pub fn on_usage_configs_loaded(&mut self, configs: Vec<UsageProviderConfigSummary>) {
        self.state.usage_configs.clear();
        for cfg in configs {
            self.state.usage_configs.insert(cfg.provider, cfg);
        }
        self.dirty = true;
    }

    pub fn on_usage_reading_loaded(
        &mut self,
        provider: UsageProviderId,
        reading: CachedUsageReading,
    ) {
        self.state.usage_readings.insert(provider, reading);
        self.state.usage_refreshing = false;
        self.dirty = true;
    }

    /// Loop B API-Key「保存并测试连接」闭环回流结果。
    pub fn on_usage_api_key_test_result(
        &mut self,
        provider: UsageProviderId,
        result: Result<CachedUsageReading, (u16, String)>,
        now_ms: i64,
    ) {
        self.dirty = true;
        match result {
            Ok(reading) => {
                let banner = match reading.view.reason {
                    Some(AgentUsageReason::InvalidKey) => ApiDrawerTestResult::InvalidKey(
                        "密钥无效或无额度查询权限，请核对后重试".to_string(),
                    ),
                    Some(AgentUsageReason::NetworkError) => ApiDrawerTestResult::RegionMismatch(
                        "连接超时或区域不匹配，可切换「国内 / 海外」区域后重试".to_string(),
                    ),
                    Some(AgentUsageReason::RateLimited) => ApiDrawerTestResult::RegionMismatch(
                        "密钥已保存，但官方接口当前限流，稍后自动恢复".to_string(),
                    ),
                    _ => {
                        let summary = reading
                            .view
                            .snapshot
                            .as_ref()
                            .and_then(|s| {
                                maneki_core::select_tightest_window(
                                    provider,
                                    reading.view.balance_target_configured,
                                    &s.windows,
                                    now_ms,
                                )
                            })
                            .map(|w| {
                                if let Some(vt) = &w.value_text {
                                    format!("当前 {vt}")
                                } else {
                                    format!("当前剩余 {:.0}%", (100.0 - w.used_percent).clamp(0.0, 100.0))
                                }
                            })
                            .unwrap_or_else(|| "连接正常".to_string());
                        ApiDrawerTestResult::Success(format!(
                            "✓ 连接正常 · {summary}（已保存至本机）"
                        ))
                    }
                };
                self.state.usage_readings.insert(provider, reading);
                if let Some(drawer) = self.state.usage_drawer.as_mut() {
                    if drawer.provider_id == provider {
                        drawer.testing = false;
                        drawer.test_result = Some(banner);
                    }
                }
            }
            Err((status, code)) => {
                let banner = if status == 401
                    || status == 403
                    || code == "invalid_api_key"
                    || code == "invalid_key"
                {
                    ApiDrawerTestResult::InvalidKey(
                        "密钥无效或无额度权限，请核对后重试".to_string(),
                    )
                } else {
                    ApiDrawerTestResult::RegionMismatch(format!(
                        "保存或探测失败（{code}），请检查网络或切换区域后重试"
                    ))
                };
                if let Some(drawer) = self.state.usage_drawer.as_mut() {
                    if drawer.provider_id == provider {
                        drawer.testing = false;
                        drawer.key_focused = true;
                        drawer.test_result = Some(banner);
                    }
                }
            }
        }
    }

    pub fn on_connections_refreshed(
        &mut self,
        detection: HostDetectionMap,
        inspections: Vec<(String, HostDoctorInspection)>,
    ) {
        self.state.apply_host_detection(&detection);
        for (host_id, insp) in inspections {
            self.state
                .connections
                .entry(host_id)
                .or_default()
                .inspection = Some(insp);
        }
        self.state.rebuild_welcome_host_options();
        self.dirty = true;
    }

    pub fn on_host_setup_finished(&mut self, host_id: &str, ok: bool, message: Option<String>) -> Vec<DesktopEffect> {
        self.dirty = true;
        if let Some(opt) = self
            .state
            .welcome_hosts
            .iter_mut()
            .find(|h| h.host_id == host_id)
        {
            opt.installed_ok = ok;
        }
        if !ok {
            if let Some(msg) = message {
                self.show_notice_bubble(msg, 4_000);
            }
        }
        vec![DesktopEffect::RefreshConnections]
    }

    pub fn on_test_ping_cli_result(
        &mut self,
        host_id: &str,
        from_welcome: bool,
        result: Result<u64, String>,
        now_ms: i64,
    ) {
        self.dirty = true;
        match result {
            Ok(latency_ms) => {
                let conn = self.state.connections.entry(host_id.to_string()).or_default();
                conn.test_ping_latency_ms = Some(latency_ms);
                conn.test_ping_verified_at_ms = Some(now_ms);
                conn.test_ping_error = None;
                if from_welcome {
                    self.state.welcome_test_ping_verified = true;
                    self.state.welcome_test_ping_message =
                        Some(format!("✓ 验证通过 · 本机延迟 {latency_ms} ms"));
                }
            }
            Err(err) => {
                let conn = self.state.connections.entry(host_id.to_string()).or_default();
                conn.test_ping_error = Some(err.clone());
                conn.test_ping_latency_ms = None;
                conn.test_ping_verified_at_ms = None;
                if from_welcome {
                    self.state.welcome_test_ping_verified = false;
                    self.state.welcome_test_ping_message = Some(format!("! 验证失败：{err}"));
                }
            }
        }
    }

    pub fn on_diagnostics_loaded(
        &mut self,
        diagnostics: DiagnosticsResponse,
        clients: Vec<ClientInfo>,
        audit_entries: Vec<AuditEvent>,
    ) {
        self.state.runtime_connected = true;
        self.state.diagnostics = Some(diagnostics);
        self.state.clients = clients;
        self.state.audit_entries = audit_entries;
        self.dirty = true;
    }

    pub fn on_routine_loaded(&mut self, routine: RoutineView) {
        self.state.routine = routine;
        self.dirty = true;
    }

    pub fn on_autostart_updated(&mut self, enabled: bool) {
        self.state.autostart_enabled = enabled;
        self.dirty = true;
    }

    pub fn on_system_theme_changed(&mut self, theme: SystemTheme) {
        if self.state.system_theme != theme {
            self.state.system_theme = theme;
            self.dirty = true;
        }
    }

    pub fn on_reduce_motion_changed(&mut self, reduced: bool) {
        if self.state.reduce_motion != reduced {
            self.state.reduce_motion = reduced;
            self.dirty = true;
        }
    }

    pub fn on_hotkey_status(&mut self, status: HotkeyStatus) {
        self.state.hotkey_status = status;
        self.dirty = true;
    }

    pub fn on_bot_mcp_generated(&mut self, result: Result<String, String>) -> Vec<DesktopEffect> {
        self.dirty = true;
        match result {
            Ok(json_config) => {
                self.state.bot_mcp_feedback = Some("✓ 已复制，粘贴至宿主后即可在诊断页看到上线状态".to_string());
                self.show_notice_bubble("✓ MCP 配置已复制（仅含凭证路径，不含明文令牌）", 3_500);
                vec![
                    DesktopEffect::CopyToClipboard(json_config),
                    DesktopEffect::RefreshDiagnostics {
                        filter: self.state.audit_filter,
                    },
                ]
            }
            Err(err) => {
                self.state.bot_mcp_feedback = Some(format!("生成失败：{err}"));
                self.show_notice_bubble(format!("生成 MCP 配置失败：{err}"), 3_500);
                Vec::new()
            }
        }
    }

    fn allow_automatic_companion(&self, now_ms: i64) -> bool {
        self.state.runtime_connected && self.state.ws_connected && self.state.sessions_synced && !self.state.dnd_enabled
            && self.state.murmur_enabled && self.state.pet_visible && !self.state.pet_fullscreen_paused
            && !self.state.murmur_snoozed_until_ms.is_some_and(|until| until > now_ms)
    }

    /// 桥校验租约，UI 在提交前复核角色、时效及消息优先级。返回气泡 ID 供首帧回执匹配。
    pub fn offer_companion(&mut self, line: &CompanionUtterance, now_ms: i64,
        display: &maneki_core::CompanionDisplayState) -> Option<u64> {
        let expected = self.state.companion_character();
        let automatic = line.mode == CompanionMode::Automatic;
        let clean = sanitize_plain_text(&line.text, 160);
        if !self.state.ws_connected || !display.visible || clean.is_empty() || now_ms >= line.expires_at
            || self.state.important_bubble() || self.state.waiting_count() > 0
            || !self.state.queued_waitings.is_empty()
            || display.busy_reasons.contains(&maneki_core::CompanionBusyReason::Drag)
            || line.character.is_some_and(|c| c != expected
                && !(c == CompanionCharacter::Cat && expected == CompanionCharacter::Starlight))
            || (automatic && (!self.allow_automatic_companion(now_ms) || !display.busy_reasons.is_empty()))
        {
            return None;
        }
        self.show_bubble(
            BubbleTone::Companion, self.state.selected_character().display_name(), clean,
            None, None, None,
            if automatic { BubbleContext::AutomaticCompanion } else { BubbleContext::Companion },
            line.display_duration_ms.clamp(2_000, 15_000),
        );
        self.state.active_bubble.as_ref().map(|b| b.id)
    }

    // -----------------------------------------------------------------------
    // Internal Helpers
    // -----------------------------------------------------------------------

    fn open_arc_dock(&mut self) {
        self.state.active_flyout = None;
        self.state.usage_drawer = None;
        self.state.arc_dock_open = true;
        self.state
            .arc_dock_motion
            .trigger_bloom(self.state.reduce_motion);
        self.dirty = true;
    }

    fn open_flyout(&mut self, flyout: ActiveFlyout) {
        self.state.arc_dock_open = false;
        self.state.active_flyout = Some(flyout);
        self.state.interaction = Default::default();
        self.dirty = true;
    }

    fn cancel_preview(&mut self) -> bool {
        if self.state.active_preview_clip.take().is_none() {
            return false;
        }
        self.state.preview_until_ms = None;
        self.state.active_action_id = None;
        self.dirty = true;
        true
    }

    pub(crate) fn close_flyout(&mut self) -> Vec<DesktopEffect> {
        self.state.active_flyout = None;
        // 收起时清除未提交的 API 密钥、选择与状态预览
        self.state.usage_drawer = None;
        self.state.pending_revoke_client_id = None;
        let mut effects = Vec::new();
        if self.cancel_preview() {
            effects.push(DesktopEffect::SyncPetVisual);
        }
        self.dirty = true;
        effects
    }

    fn close_popups(&mut self) {
        self.state.arc_dock_open = false;
        self.state.active_flyout = None;
        self.state.usage_drawer = None;
        self.dirty = true;
    }

    fn select_character(&mut self, char_id: CharacterThemeId, greeting_wave: bool) -> Vec<DesktopEffect> {
        self.state
            .preferences
            .set(pref_keys::SELECTED_PACK, char_id.pack_id());
        // 切换角色仅撤下原角色的轻陪伴气泡，保留待答/提醒/告急气泡
        if self
            .state
            .active_bubble
            .as_ref()
            .is_some_and(|b| b.context.is_companion())
        {
            self.state.active_bubble = None;
        }
        let mut effects = vec![
            DesktopEffect::SavePreferences(self.state.preferences.clone()),
            DesktopEffect::SyncPetVisual,
        ];
        if greeting_wave && !self.state.reduce_motion {
            effects.push(DesktopEffect::PlayPetAction("wave".to_string()));
        }
        effects
    }

    fn complete_or_skip_welcome(&mut self) -> Vec<DesktopEffect> {
        self.state
            .preferences
            .set(pref_keys::ONBOARDING_COMPLETED, "true");
        self.state.active_flyout = None;
        self.dirty = true;
        vec![DesktopEffect::SavePreferences(self.state.preferences.clone())]
    }

    fn reorder_usage_provider(&mut self, provider_str: &str, delta: i32) -> Vec<DesktopEffect> {
        let Some(provider) = UsageProviderId::parse(provider_str) else {
            return Vec::new();
        };
        let current = self.state.preferences.usage_provider_order();
        let next = move_usage_provider(&current, provider, delta < 0, None);
        persist_usage_provider_order(&mut self.state.preferences, &next);
        vec![DesktopEffect::SavePreferences(self.state.preferences.clone())]
    }

    fn start_verify_and_focus_for_row(&mut self, row: &SessionBoardRow) -> Vec<DesktopEffect> {
        let project_display = row_project_display(row, &self.state.board_rows);
        let target = PendingFocusTarget {
            selection_id: row.session.selection_id.clone(),
            client_id: row.client_id.clone(),
            source_id: row.source_id.clone(),
            host: row.host,
            session_id: row.session.session_id.clone(),
            project_name: row.session.project_name.clone(),
            project_display,
            sequence: row.session.sequence,
            pid: row.session.focus_hint.as_ref().and_then(|h| h.pid),
            focus_pid_at: row.session.focus_pid_at.and_then(|v| u64::try_from(v).ok()),
            app: row
                .session
                .focus_hint
                .as_ref()
                .and_then(|h| h.app.map(|a| a.as_str().to_string())),
        };
        let eff = DesktopEffect::VerifyAndFocusSession {
            selection_id: target.selection_id.clone(),
            client_id: target.client_id.clone(),
            source_id: target.source_id.clone(),
            host: target.host,
            session_id: target.session_id.clone(),
            project_name: target.project_name.clone(),
            project_display: target.project_display.clone(),
            sequence: target.sequence,
            pid: target.pid,
            focus_pid_at: target.focus_pid_at,
            app: target.app.clone(),
        };
        self.pending_focus = Some(target);
        vec![eff]
    }

    /// 收到最新 `view=sessions` 快照后核验 `selectionId`，防误切已换轮会话。
    fn complete_selection_verification(&mut self, pending: PendingFocusTarget) -> Vec<DesktopEffect> {
        let latest = self.find_session_row(
            pending.selection_id.as_deref(),
            &pending.client_id,
            &pending.source_id,
            pending.host,
            &pending.session_id,
        );

        let Some(row) = latest.cloned() else {
            // 同源同会话是否换轮仍在等待？
            let same_session_new_turn = self.state.board_rows.iter().any(|r| {
                r.connected
                    && r.client_id == pending.client_id
                    && r.source_id == pending.source_id
                    && r.host == pending.host
                    && r.session.session_id == pending.session_id
            });
            self.state.stale_session_notice = Some(if same_session_new_turn {
                "该会话已更新".to_string()
            } else {
                "原待答会话已结束".to_string()
            });
            self.state.active_bubble = None;
            self.state.active_fallback = None;
            self.open_flyout(ActiveFlyout::Progress);
            return Vec::new();
        };

        // 若调用方持有明确的 selectionId 且已与最新快照不匹配 -> 判定换轮过期，拒绝盲切
        if let Some(expected_sel) = pending.selection_id.as_deref() {
            if row.session.selection_id.as_deref() != Some(expected_sel) {
                self.state.stale_session_notice = Some("该会话已更新".to_string());
                self.state.active_bubble = None;
                self.state.active_fallback = None;
                self.open_flyout(ActiveFlyout::Progress);
                return Vec::new();
            }
        }

        if !row.connected {
            self.state.stale_session_notice = Some("原会话已离线".to_string());
            self.open_flyout(ActiveFlyout::Progress);
            return Vec::new();
        }

        self.state.stale_session_notice = None;
        let sel_id = row
            .session
            .selection_id
            .clone()
            .unwrap_or_else(|| format!("{}:{}", row.source_id, row.session.session_id));
        vec![DesktopEffect::ExecuteHostFocus {
            selection_id: sel_id,
            session_id: row.session.session_id,
            request: HostFocusRequest {
                host: row.host.as_str().to_string(),
                project_name: Some(row.session.project_name),
                pid: row.session.focus_hint.as_ref().and_then(|h| h.pid),
                focus_pid_at: row.session.focus_pid_at.and_then(|v| u64::try_from(v).ok()),
                app: row
                    .session
                    .focus_hint
                    .as_ref()
                    .and_then(|h| h.app.map(|a| a.as_str().to_string())),
            },
        }]
    }

    fn handle_waiting_event(
        &mut self,
        payload: WaitingObservationPayload,
        now_ms: i64,
    ) -> Vec<DesktopEffect> {
        let host_id = payload.host.as_str().to_string();
        self.state
            .connections
            .entry(host_id)
            .or_default()
            .last_real_event_at_ms = Some(now_ms);

        if self.state.dnd_enabled {
            return Vec::new();
        }

        if !self.state.pet_visible || self.state.pet_fullscreen_paused
            || self.state.active_flyout.is_some() || self.state.arc_dock_open
            || self.state.important_bubble()
        {
            self.enqueue_waiting(payload);
            return Vec::new();
        }

        self.present_waiting_bubble(payload);
        let mut effects = Vec::new();
        if !self.state.reduce_motion {
            effects.push(DesktopEffect::PlayPetAction("wave".to_string()));
        }
        effects
    }

    fn handle_waiting_cleared(&mut self, payload: WaitingClearedPayload) -> Vec<DesktopEffect> {
        self.state
            .queued_waitings
            .retain(|w| w.waiting_id != payload.waiting_id);
        let cleared_active = self.state.active_bubble.as_ref().is_some_and(|b| {
            matches!(&b.context, BubbleContext::Waiting { waiting_id, .. } if waiting_id == &payload.waiting_id)
        });
        let mut effects = Vec::new();
        if cleared_active {
            self.state.active_bubble = None;
            self.try_dequeue_next_waiting(&mut effects);
        }
        effects
    }

    fn handle_test_ping_ws_event(
        &mut self,
        payload: TestPingPayload,
        now_ms: i64,
    ) -> Vec<DesktopEffect> {
        let host_id = payload.host.as_str().to_string();
        let conn = self.state.connections.entry(host_id).or_default();
        // WS 只有服务端接收时间。本次 CLI 结果可能先到，后到的同次回执应保留实测值。
        if conn.test_ping_verified_at_ms < Some(payload.received_at) {
            conn.test_ping_latency_ms = None;
            conn.test_ping_verified_at_ms = Some(payload.received_at);
        }
        conn.test_ping_error = None;
        let is_welcome = self.state.active_flyout == Some(ActiveFlyout::Welcome);
        if is_welcome {
            self.state.welcome_test_ping_verified = true;
            self.state.welcome_test_ping_message = Some(match conn.test_ping_latency_ms {
                Some(ms) => format!("✓ 验证通过 · 本机延迟 {ms} ms"),
                None => "✓ 本机通道正常".into(),
            });
        }

        // 卡片始终回执，过期的动画不要补播，也不要打断重要提醒。
        if !self.state.dnd_enabled && !self.state.important_bubble() && self.state.waiting_count() == 0
            && now_ms.saturating_sub(payload.received_at) < 3_000
        {
            let shortcut = self
                .state
                .hotkey_status
                .shortcut_label()
                .unwrap_or("Ctrl+Alt+M");
            let body = if is_welcome {
                format!("你好！通路已就绪，按 {shortcut} 可随时回到等待你的窗口")
            } else {
                format!("✓ 本机通道正常（{}）", host_display_name(payload.host))
            };
            self.show_bubble(
                BubbleTone::Companion,
                "测试招手验证通过",
                body,
                None,
                None,
                None,
                BubbleContext::TestPing,
                4_500,
            );
            if !self.state.reduce_motion {
                return vec![DesktopEffect::PlayPetAction("wave".to_string())];
            }
        }
        Vec::new()
    }

    fn handle_expression_say(&mut self, say: ExpressionSayPayload) -> Vec<DesktopEffect> {
        if self.state.dnd_enabled || self.state.important_bubble() {
            return Vec::new();
        }
        let body = sanitize_plain_text(&say.text, 160);
        if body.is_empty() {
            return Vec::new();
        }
        let source = say
            .source_name
            .as_deref()
            .map(|s| sanitize_plain_text(s, 32))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.state.selected_character().display_name().to_string());
        let ttl = u64::from(say.ttl_ms.clamp(2_000, 15_000));
        self.show_bubble(
            BubbleTone::Companion,
            source,
            body,
            None,
            None,
            None,
            BubbleContext::Expression,
            ttl,
        );
        // §7 结果反馈动作：仅成功/失败原因且空闲时播放一次动作
        if !self.state.reduce_motion && !self.state.has_busy_or_waiting() {
            match say.reason.as_deref() {
                Some("session_completed") => {
                    return vec![DesktopEffect::PlayPetAction("clap".to_string())];
                }
                Some("session_failed") => {
                    return vec![DesktopEffect::PlayPetAction("head-tilt".to_string())];
                }
                _ => {}
            }
        }
        Vec::new()
    }

    fn handle_expression_play(&mut self, play: ExpressionPlayPayload) -> Vec<DesktopEffect> {
        // 外部点播不能盖住任务状态
        if self.state.has_busy_or_waiting() || self.state.important_bubble()
            || self.state.dnd_enabled || self.state.reduce_motion
            || self.state.active_pet_clip_name() != "idle"
        {
            return Vec::new();
        }
        let action = play.action.trim();
        if action.is_empty() || action.len() > 32 {
            return Vec::new();
        }
        vec![DesktopEffect::PlayPetAction(action.to_string())]
    }

    fn enqueue_waiting(&mut self, payload: WaitingObservationPayload) {
        self.state
            .queued_waitings
            .retain(|w| w.waiting_id != payload.waiting_id);
        if self.state.queued_waitings.len() >= 16 {
            self.state.queued_waitings.pop_front();
        }
        self.state.queued_waitings.push_back(payload);
    }

    fn try_dequeue_next_waiting(&mut self, effects: &mut Vec<DesktopEffect>) {
        if self.state.dnd_enabled
            || self.state.active_bubble.is_some()
            || self.state.active_flyout.is_some()
            || self.state.arc_dock_open
            || self.state.pet_fullscreen_paused
            || !self.state.pet_visible
        {
            return;
        }
        if let Some(next) = self.state.queued_waitings.pop_front() {
            self.present_waiting_bubble(next);
            if !self.state.reduce_motion {
                effects.push(DesktopEffect::PlayPetAction("wave".to_string()));
            }
        }
    }

    fn present_waiting_bubble(&mut self, payload: WaitingObservationPayload) {
        let host_label = host_display_name(payload.host);
        let project = sanitize_plain_text(&payload.project_name, 40);
        let source_tag = format!("{host_label} · {project}");
        let body = payload
            .summary
            .as_deref()
            .map(|s| sanitize_plain_text(s, 140))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "正在等待你的确认或回复".to_string());
        let overflow = if payload.waiting_count > 1 {
            Some(format!("另有 {} 项", payload.waiting_count - 1))
        } else {
            Some("概览".to_string())
        };
        self.show_bubble(
            BubbleTone::Waiting,
            source_tag,
            body,
            Some("切回宿主".to_string()),
            Some("已看".to_string()),
            overflow,
            BubbleContext::Waiting {
                waiting_id: payload.waiting_id,
                selection_id: payload.selection_id,
                client_id: payload.client_id,
                source_id: payload.source_id,
                host: payload.host,
                project_name: payload.project_name,
                session_id: payload.session_id,
                waiting_count: payload.waiting_count,
            },
            12_000,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn show_bubble(
        &mut self,
        tone: BubbleTone,
        source_tag: impl Into<String>,
        body: impl Into<String>,
        primary_action: Option<String>,
        secondary_action: Option<String>,
        overflow_link: Option<String>,
        context: BubbleContext,
        ttl_ms: u64,
    ) {
        if self.state.important_bubble() && !context.is_important() {
            return;
        }
        self.dirty = true;
        let id = self.state.next_bubble_id;
        self.state.next_bubble_id = self.state.next_bubble_id.saturating_add(1);
        self.state.active_bubble = Some(ActiveBubble {
            id,
            tone,
            source_tag: sanitize_plain_text(&source_tag.into(), 48),
            body: sanitize_plain_text(&body.into(), 160),
            primary_action,
            secondary_action,
            overflow_link,
            context,
            ttl_ms,
            elapsed_ms: 0,
            reading_paused: false,
        });
    }

    pub fn show_notice_bubble(&mut self, text: impl Into<String>, ttl_ms: u64) {
        self.show_bubble(
            BubbleTone::Companion,
            "小招",
            text,
            None,
            None,
            None,
            BubbleContext::Notice,
            ttl_ms,
        );
    }

    fn find_row_by_selection_id(&self, sel_id: &str) -> Option<&SessionBoardRow> {
        self.state.board_rows.iter().find(|r| {
            r.session.selection_id.as_deref() == Some(sel_id)
                || format!("{}:{}", r.source_id, r.session.session_id) == sel_id
        })
    }

    fn find_session_row(
        &self,
        selection_id: Option<&str>,
        client_id: &str,
        source_id: &str,
        host: ObservationHost,
        session_id: &str,
    ) -> Option<&SessionBoardRow> {
        if let Some(sel) = selection_id {
            if let Some(r) = self
                .state
                .board_rows
                .iter()
                .find(|r| r.session.selection_id.as_deref() == Some(sel))
            {
                return Some(r);
            }
        }
        self.state.board_rows.iter().find(|r| {
            r.client_id == client_id
                && r.source_id == source_id
                && r.host == host
                && r.session.session_id == session_id
        })
    }

    fn record_real_events_from_sources(&mut self, sources: &[SessionObservationSource]) {
        for src in sources {
            if !src.connected {
                continue;
            }
            for sess in &src.sessions {
                let host_id = sess
                    .host
                    .or(src.host)
                    .unwrap_or(ObservationHost::Dsh)
                    .as_str()
                    .to_string();
                let entry = self.state.connections.entry(host_id).or_default();
                let next_ts = sess.observed_at;
                if entry
                    .last_real_event_at_ms
                    .map_or(true, |prev| next_ts > prev)
                {
                    entry.last_real_event_at_ms = Some(next_ts);
                }
            }
        }
    }
}

/// 验证并构建全部内置宿主与初始状态辅助。
pub fn default_watchdog_host_ids() -> Vec<String> {
    HostRegistry::builtin()
        .watchdog_hosts()
        .into_iter()
        .map(|s| s.id.clone())
        .collect()
}

/// 读取当前宿主下一步指引文案（供外部或测试断言复用）。
pub fn next_step_for_host(host_id: &str) -> (Option<String>, Option<String>) {
    host_next_step_guidance(host_id, None, 0)
}

/// 返回全部受支持额度来源列表（按固定默认序）。
pub fn all_usage_providers() -> &'static [UsageProviderId] {
    USAGE_PROVIDERS
}

#[cfg(test)]
mod tests {
    use super::*;
    use maneki_cli::setup::HostSetupCheckReport;
    use maneki_core::{
        AgentUsageSnapshot, AgentUsageStatus, AgentUsageView, AgentUsageWindow, AuditCategory,
        AuditKind, FreshnessState, ObservedSession, SessionFocusHint,
    };
    use maneki_platform_win::FocusMethod;
    use maneki_storage::RunMode;

    fn make_controller() -> DesktopController {
        let mut prefs = NativePreferences::default();
        prefs.set(pref_keys::ONBOARDING_COMPLETED, "true");
        let state = DesktopAppState::new(
            RunMode::Standard,
            18100,
            prefs,
            SystemTheme::Light,
            false,
        );
        let mut ctrl = DesktopController::new(state);
        ctrl.on_runtime_connection_changed(true, true);
        ctrl
    }

    fn sample_waiting_source(sel_id: &str, session_id: &str, now_ms: i64) -> SessionObservationSource {
        SessionObservationSource {
            client_id: "c-codex".to_string(),
            source_id: "hook-codex".to_string(),
            profile_id: "default".to_string(),
            host: Some(ObservationHost::Codex),
            connected: true,
            truncated: false,
            last_seen_at: now_ms,
            sessions: vec![ObservedSession {
                host: Some(ObservationHost::Codex),
                session_id: session_id.to_string(),
                project_name: "maneki-pet".to_string(),
                project_parent: Some("worktrees".to_string()),
                phase: ObservationPhase::WaitingInput,
                summary: Some("等待确认运行 cargo test".to_string()),
                observed_at: now_ms,
                sequence: 5,
                wait_start_sequence: Some(5),
                acknowledged: Some(false),
                selection_id: Some(sel_id.to_string()),
                focus_hint: Some(SessionFocusHint {
                    pid: Some(4242),
                    app: Some(maneki_core::FocusHintApp::WindowsTerminal),
                }),
                focus_pid_at: Some(now_ms),
            }],
        }
    }

    #[test]
    fn terminal_history_does_not_block_idle_or_murmurs_and_reconnect_requires_fresh_snapshot() {
        let mut ctrl = make_controller();
        assert!(!ctrl.state.companion_display(0, false, false).busy_reasons.is_empty());
        for phase in [ObservationPhase::Completed, ObservationPhase::Failed, ObservationPhase::Cancelled] {
            let mut source = sample_waiting_source("sel", "session", 500);
            source.sessions[0].phase = phase;
            ctrl.on_sessions_snapshot(AssistantSessionsViewResponse {
                observation_report: None, observations: Some(vec![source])
            }, 500);
            assert_eq!(ctrl.state.active_pet_clip_name(), "idle");
            assert!(ctrl.state.companion_display(0, false, false).busy_reasons.is_empty());
        }
        ctrl.on_runtime_connection_changed(false, false);
        ctrl.on_runtime_connection_changed(true, true);
        assert!(!ctrl.state.sessions_synced);
        assert!(!ctrl.state.companion_display(0, false, false).busy_reasons.is_empty());
    }

    #[test]
    fn regrouping_and_twenty_row_limit_do_not_acknowledge_an_unseen_waiting() {
        let mut ctrl = make_controller();
        ctrl.handle_hit_action(HitAction::OpenSettings, 100);
        ctrl.on_ws_event(TypedWsEvent::ObservationsWaiting(WaitingObservationPayload {
            client_id: "c-codex".into(), source_id: "hook-codex".into(), host: ObservationHost::Codex,
            project_name: "maneki-pet".into(), session_id: "session".into(), waiting_id: "w".into(),
            selection_id: Some("sel".into()), summary: None, waiting_count: 1,
        }), 101);
        // WS 比下一份 HTTP 快照先到，此时只是切换本地分组。
        ctrl.handle_hit_action(HitAction::ProgressSetGrouping(
            maneki_render::widgets::ProgressGroupMode::ByHost,
        ), 102);
        assert_eq!(ctrl.state.queued_waitings.len(), 1);
        let mut source = sample_waiting_source("sel", "session", 101);
        for i in 0..20 {
            let mut row = source.sessions[0].clone();
            row.session_id = format!("another-{i}");
            row.selection_id = Some(format!("sel-{i}"));
            row.observed_at += 1 + i;
            source.sessions.push(row);
        }
        let snapshot = |s| AssistantSessionsViewResponse { observation_report: None, observations: Some(vec![s]) };
        ctrl.on_sessions_snapshot(snapshot(source.clone()), 150);
        assert_eq!(ctrl.state.board_rows.len(), 20);
        assert_eq!(ctrl.state.waiting_count(), 21);
        assert_eq!(ctrl.state.queued_waitings.len(), 1);
        source.sessions[0].acknowledged = Some(true);
        ctrl.on_sessions_snapshot(snapshot(source), 160);
        assert!(ctrl.state.queued_waitings.is_empty());
    }

    #[test]
    fn new_task_and_leaving_the_action_grid_cancel_the_preview_immediately() {
        let mut ctrl = make_controller();
        let preview = |ctrl: &mut DesktopController| {
            ctrl.handle_hit_action(HitAction::OpenSettings, 100);
            ctrl.handle_hit_action(HitAction::SettingsPlayAction("preview:error".into()), 101);
            assert_eq!(ctrl.state.active_pet_clip_name(), "error");
        };
        preview(&mut ctrl);
        ctrl.on_ws_event(TypedWsEvent::ExpressionState(maneki_protocol::ExpressionStatePayload {
            state: maneki_core::PetState::Working,
        }), 102);
        assert_eq!(ctrl.state.active_pet_clip_name(), "working");
        assert!(ctrl.state.preview_until_ms.is_none());
        preview(&mut ctrl);
        let snapshot = || AssistantSessionsViewResponse {
            observation_report: None,
            observations: Some(vec![sample_waiting_source("sel", "session", 103)]),
        };
        ctrl.on_sessions_snapshot(snapshot(), 103);
        assert_eq!(ctrl.state.active_pet_clip_name(), "waiting");
        assert!(ctrl.state.active_action_id.is_none());
        preview(&mut ctrl);
        ctrl.on_sessions_snapshot(snapshot(), 105);
        assert_eq!(ctrl.state.active_pet_clip_name(), "error", "重复快照不能打断用户预览");
        assert!(ctrl.on_pet_context_menu().iter().any(|e| matches!(e, DesktopEffect::SyncPetVisual)));
        assert_eq!(ctrl.state.active_pet_clip_name(), "waiting");
    }

    #[test]
    fn waiting_for_a_fresh_board_inhibits_autoplay_without_a_second_request() {
        let mut ctrl = make_controller();
        let idle = || AssistantSessionsViewResponse {
            observation_report: None,
            observations: Some(Vec::new()),
        };
        ctrl.on_sessions_snapshot(idle(), 0);
        assert!(ctrl.state.sessions_synced);
        let effects = ctrl.on_ws_event(TypedWsEvent::AssistantObservationsChanged, 2);
        assert!(!ctrl.state.sessions_synced);
        assert!(effects.is_empty(), "桥已在投递 WS 事件前申请刷新");
        ctrl.on_sessions_snapshot(idle(), 3);
        assert!(ctrl.state.sessions_synced);
        ctrl.on_sessions_snapshot(AssistantSessionsViewResponse {
            observation_report: None, observations: None,
        }, 4);
        assert!(!ctrl.state.sessions_synced);
    }

    #[test]
    fn disconnect_invalidates_persistent_expression_and_sync() {
        let mut ctrl = make_controller();
        ctrl.state.sessions_synced = true;
        ctrl.state.expression_state = maneki_core::PetState::Working;
        ctrl.on_runtime_connection_changed(false, false);
        ctrl.on_runtime_connection_changed(true, true);
        assert_eq!(ctrl.state.active_pet_clip_name(), "idle");
        assert!(!ctrl.state.sessions_synced);
    }

    #[test]
    fn read_reminder_body_and_resume_valid_waiting_after_panel_and_reminder() {
        let mut ctrl = make_controller();
        ctrl.handle_hit_action(HitAction::OpenSettings, 100);
        ctrl.on_ws_event(TypedWsEvent::ObservationsWaiting(WaitingObservationPayload {
            client_id: "c-codex".into(), source_id: "hook-codex".into(), host: ObservationHost::Codex,
            project_name: "maneki-pet".into(), session_id: "session".into(), waiting_id: "w".into(),
            selection_id: Some("sel".into()), summary: None, waiting_count: 1,
        }), 101);
        ctrl.on_sessions_snapshot(AssistantSessionsViewResponse {
            observation_report: None, observations: Some(vec![sample_waiting_source("sel", "session", 101)])
        }, 102);
        ctrl.on_ws_event(TypedWsEvent::Unknown {
            kind: maneki_protocol::WS_EVENT_ASSISTANT_REMINDER.into(),
            payload: serde_json::json!({"body":"该喝水了", "text":"旧字段"}),
        }, 103);
        ctrl.on_escape();
        ctrl.show_notice_bubble("普通消息", 5000);
        ctrl.tick(500, 603);
        assert_eq!(ctrl.state.active_bubble.as_ref().unwrap().body, "该喝水了");
        ctrl.tick(9500, 10103);
        let current = &ctrl.state.active_bubble.as_ref().unwrap().context;
        assert!(matches!(current, BubbleContext::Waiting { waiting_id, .. } if waiting_id == "w"));
        ctrl.on_runtime_connection_changed(false, false);
        assert!(ctrl.state.active_bubble.is_none());
        assert_eq!(ctrl.state.waiting_count(), 0);
    }

    #[test]
    fn loop_a_waiting_focus_confirm_ambiguous_fallback_and_stale_selection_id() {
        let now = 1_767_088_800_000_i64;
        let mut ctrl = make_controller();
        ctrl.on_sessions_snapshot(
            AssistantSessionsViewResponse {
                observation_report: None,
                observations: Some(vec![sample_waiting_source("sel-turn-1", "sess-abc123", now)]),
            },
            now,
        );

        // 1. 收到 observations.waiting -> 展示气泡并悬停暂停倒计时
        let eff = ctrl.on_ws_event(
            TypedWsEvent::ObservationsWaiting(WaitingObservationPayload {
                waiting_id: "w-1".to_string(),
                client_id: "c-codex".to_string(),
                source_id: "hook-codex".to_string(),
                host: ObservationHost::Codex,
                project_name: "maneki-pet".to_string(),
                session_id: "sess-abc123".to_string(),
                selection_id: Some("sel-turn-1".to_string()),
                summary: Some("等待确认运行 cargo test".to_string()),
                waiting_count: 2,
            }),
            now,
        );
        assert!(ctrl.state.active_bubble.is_some());
        assert!(eff.iter().any(|e| matches!(e, DesktopEffect::PlayPetAction(a) if a == "wave")));

        // 悬停暂停后推进 20 秒不自动关闭
        ctrl.set_bubble_reading_paused(true);
        ctrl.tick(20_000, now + 20_000);
        assert!(ctrl.state.active_bubble.is_some());

        // 2. 点击「切回宿主」 -> 先发起 selectionId 复核；若快照仍是 sel-turn-1 -> ExecuteHostFocus
        let eff = ctrl.handle_hit_action(HitAction::BubbleFocusHost, now + 20_000);
        assert!(eff.iter().any(|e| matches!(
            e,
            DesktopEffect::VerifyAndFocusSession {
                selection_id: Some(ref s),
                ..
            } if s == "sel-turn-1"
        )));
        let eff = ctrl.on_sessions_snapshot(
            AssistantSessionsViewResponse {
                observation_report: None,
                observations: Some(vec![sample_waiting_source("sel-turn-1", "sess-abc123", now)]),
            },
            now + 20_100,
        );
        assert!(eff
            .iter()
            .any(|e| matches!(e, DesktopEffect::ExecuteHostFocus { selection_id, .. } if selection_id == "sel-turn-1")));

        // 3. 切窗返回 Ambiguous { count: 2 } -> 打开单屏 Fallback Card，支持一键复制与重试
        ctrl.on_focus_outcome(
            "sel-turn-1",
            FocusOutcome::Ambiguous { count: 2 },
            now + 20_200,
        );
        assert_eq!(ctrl.state.active_flyout, Some(ActiveFlyout::Progress));
        assert!(ctrl.state.active_fallback.is_some());
        assert!(ctrl
            .state
            .active_fallback
            .as_ref()
            .unwrap()
            .reason
            .contains("2 个同名窗口"));

        let copy_eff = ctrl.handle_hit_action(HitAction::ProgressFallbackCopy, now + 20_300);
        assert!(copy_eff.iter().any(|e| matches!(e, DesktopEffect::CopyToClipboard(t) if t.contains("maneki-pet"))));
        let prog_model = ctrl.state.build_progress_model(now + 20_400);
        assert!(prog_model.fallback.as_ref().unwrap().copied_recently);

        // 4. 重试切窗成功 -> 关闭 Fallback + 播放轻点头 + 1.2s 确认胶囊
        let ok_eff = ctrl.on_focus_outcome(
            "sel-turn-1",
            FocusOutcome::Focused {
                via: FocusMethod::PidAncestor,
            },
            now + 21_000,
        );
        assert!(ctrl.state.active_fallback.is_none());
        assert!(ok_eff.iter().any(|e| matches!(e, DesktopEffect::PlayPetAction(a) if a == "click-response")));
        assert_eq!(ctrl.state.active_bubble.as_ref().unwrap().ttl_ms, 1_200);

        // 5. 换轮过期 selectionId 拒绝盲切并打开「该会话已更新」看板
        ctrl.handle_hit_action(
            HitAction::ProgressFocusSession("sel-turn-1".to_string()),
            now + 22_000,
        );
        let stale_eff = ctrl.on_sessions_snapshot(
            AssistantSessionsViewResponse {
                observation_report: None,
                observations: Some(vec![sample_waiting_source("sel-turn-2", "sess-abc123", now + 22_000)]),
            },
            now + 22_100,
        );
        assert!(stale_eff.is_empty());
        assert_eq!(ctrl.state.active_flyout, Some(ActiveFlyout::Progress));
        assert_eq!(ctrl.state.stale_session_notice.as_deref(), Some("该会话已更新"));
    }

    #[test]
    fn loop_b_usage_cycle_switch_and_api_key_save_and_test_closed_loop() {
        let now = 1_767_088_800_000_i64;
        let mut ctrl = make_controller();
        ctrl.on_usage_reading_loaded(
            UsageProviderId::Codex,
            CachedUsageReading {
                view: AgentUsageView {
                    status: AgentUsageStatus::Ready,
                    reason: None,
                    plan: Some("Plus".to_string()),
                    source_tag: None,
                    snapshot: Some(AgentUsageSnapshot {
                        observed_at: now,
                        windows: vec![
                            AgentUsageWindow {
                                duration_minutes: Some(300),
                                used_percent: 82.0,
                                resets_at: Some(now + 120 * 60_000),
                                label: None,
                                value_text: None,
                                detail: None,
                            },
                            AgentUsageWindow {
                                duration_minutes: Some(10_080),
                                used_percent: 24.0,
                                resets_at: Some(now + 3 * 86_400_000),
                                label: None,
                                value_text: None,
                                detail: None,
                            },
                        ],
                    }),
                    config_updated_at: None,
                    balance_target_configured: None,
                },
                freshness: FreshnessState::Fresh,
                last_success_at: Some(now),
                last_attempt_at: Some(now),
            },
        );

        let before = ctrl.state.build_usage_model(now);
        let codex_0 = before.providers.iter().find(|p| p.provider_id == "codex").unwrap();
        assert_eq!(codex_0.cycle_pill.as_deref(), Some("5h 1/2 ⇄"));
        assert!(codex_0.elapsed_ratio.is_some());
        // 未采集的本机 CLI 来源（Antigravity）区分标记为「待采集」，未配置 API 来源保持 None
        let agy = before
            .providers
            .iter()
            .find(|p| p.provider_id == "antigravity")
            .unwrap();
        assert_eq!(agy.stale_badge.as_deref(), Some("待采集"));
        let kimi = before
            .providers
            .iter()
            .find(|p| p.provider_id == "kimi-code")
            .unwrap();
        assert_eq!(kimi.stale_badge, None);

        // 原位点击周期胶囊切换 1/2 -> 2/2（零网络调用）
        let cycle_eff = ctrl.handle_hit_action(HitAction::UsageCycleWindow("codex".into()), now);
        assert!(cycle_eff.is_empty());
        let after = ctrl.state.build_usage_model(now);
        let codex_1 = after.providers.iter().find(|p| p.provider_id == "codex").unwrap();
        assert_eq!(codex_1.cycle_pill.as_deref(), Some("7d 2/2 ⇄"));

        // 打开 Kimi API Key 抽屉：空密钥格式校验失败（红框内联提示，不发网络）
        ctrl.handle_hit_action(HitAction::UsageOpenProviderDrawer("kimi-code".into()), now);
        ctrl.on_edit_text_changed("usage_api_key_edit", "bad".into());
        let bad_eff = ctrl.handle_hit_action(HitAction::UsageDrawerSaveAndTest, now);
        assert!(bad_eff.is_empty());
        assert!(matches!(
            ctrl.state.usage_drawer.as_ref().unwrap().test_result,
            Some(ApiDrawerTestResult::InvalidKey(_))
        ));

        // 输入合法密钥 -> 触发 SaveAndTestUsageApiKey -> 收到成功结果内联绿标
        ctrl.on_edit_text_changed("usage_api_key_edit", "sk-kimi-valid-12345678".into());
        let save_eff = ctrl.handle_hit_action(HitAction::UsageDrawerSaveAndTest, now);
        assert!(save_eff
            .iter()
            .any(|e| matches!(e, DesktopEffect::SaveAndTestUsageApiKey { provider: UsageProviderId::KimiCode, .. })));

        ctrl.on_usage_api_key_test_result(
            UsageProviderId::KimiCode,
            Ok(CachedUsageReading {
                view: AgentUsageView {
                    status: AgentUsageStatus::Ready,
                    reason: None,
                    plan: None,
                    source_tag: None,
                    snapshot: Some(AgentUsageSnapshot {
                        observed_at: now,
                        windows: vec![AgentUsageWindow {
                            duration_minutes: Some(300),
                            used_percent: 16.0,
                            resets_at: Some(now + 180 * 60_000),
                            label: None,
                            value_text: None,
                            detail: None,
                        }],
                    }),
                    config_updated_at: None,
                    balance_target_configured: None,
                },
                freshness: FreshnessState::Fresh,
                last_success_at: Some(now),
                last_attempt_at: Some(now),
            }),
            now,
        );
        assert!(matches!(
            ctrl.state.usage_drawer.as_ref().unwrap().test_result,
            Some(ApiDrawerTestResult::Success(ref msg)) if msg.contains("84%")
        ));

        // Esc 收起抽屉立即清除内存中的密钥文本
        ctrl.on_escape();
        assert!(ctrl.state.usage_drawer.is_none());
    }

    #[test]
    fn test_ping_receipt_never_invents_latency_or_reuses_a_previous_sample() {
        let now = 1_767_088_800_000_i64;
        let mut ctrl = make_controller();
        let receipt = |received_at| TypedWsEvent::ObservationsTestPing(TestPingPayload {
            host: ObservationHost::Codex,
            client_id: "c-codex".into(),
            received_at,
        });
        ctrl.handle_hit_action(HitAction::SettingsSelectTab(SettingsTab::Connections), now);
        ctrl.handle_hit_action(HitAction::SettingsOpenHostDetail("codex".into()), now);
        ctrl.on_ws_event(receipt(now), now + 2);
        let body = &ctrl.state.active_bubble.as_ref().unwrap().body;
        assert!(body.contains("通道正常") && !body.contains("ms"), "{body}");
        let status = |ctrl: &DesktopController| {
            ctrl.state.build_settings_model(now).host_detail.unwrap().test_ping_status.unwrap()
        };
        assert_eq!(status(&ctrl), "✓ 本机通道正常");
        ctrl.on_test_ping_cli_result("codex", false, Ok(24), now + 24);
        assert!(status(&ctrl).contains("24 ms"));
        ctrl.on_ws_event(receipt(now + 5_000), now + 5_005);
        assert_eq!(status(&ctrl), "✓ 本机通道正常");
        assert!(!ctrl.state.active_bubble.as_ref().unwrap().body.contains("ms"));

        ctrl.on_test_ping_cli_result("codex", false, Err("连接超时".into()), now + 6_000);
        assert!(status(&ctrl).contains("连接超时"));
        assert!(ctrl.state.connections["codex"].test_ping_verified_at_ms.is_none());
    }

    #[test]
    fn test_ping_does_not_replace_a_reminder_or_reopen_a_finished_welcome() {
        let now = 1_767_088_800_000_i64;
        let mut ctrl = make_controller();
        let receipt = |received_at| TypedWsEvent::ObservationsTestPing(TestPingPayload {
            host: ObservationHost::Codex,
            client_id: "c-codex".into(),
            received_at,
        });
        ctrl.state.active_flyout = Some(ActiveFlyout::Welcome);
        ctrl.handle_hit_action(HitAction::WelcomeSendTestPing, now);
        ctrl.on_ws_event(receipt(now), now);
        assert!(ctrl.state.welcome_test_ping_verified);
        assert!(!ctrl.state.welcome_test_ping_message.as_deref().unwrap().contains("ms"));
        ctrl.handle_hit_action(HitAction::WelcomeFinish, now + 200);
        ctrl.on_ws_event(receipt(now + 1_000), now + 1_000);
        assert!(ctrl.state.active_bubble.as_ref().unwrap().body.contains("Codex"));
        ctrl.show_bubble(BubbleTone::Companion, "提醒", "喝水", None, None, None,
            BubbleContext::Reminder, 4_000);
        let effects = ctrl.on_ws_event(receipt(now + 2_000), now + 2_000);
        assert!(effects.is_empty());
        assert_eq!(ctrl.state.active_bubble.as_ref().unwrap().body, "喝水");
        assert_eq!(ctrl.state.connections["codex"].test_ping_verified_at_ms, Some(now + 2_000));
        ctrl.state.active_bubble = None;
        assert!(ctrl.on_ws_event(receipt(now + 3_000), now + 6_000).is_empty());
        assert!(ctrl.state.active_bubble.is_none(), "过期招手不能补播");
        assert_eq!(ctrl.state.connections["codex"].test_ping_verified_at_ms, Some(now + 3_000));
    }

    #[test]
    fn loop_c_connect_test_ping_ws_receipt_even_under_dnd() {
        let now = 1_767_088_800_000_i64;
        let mut ctrl = make_controller();
        ctrl.state.dnd_enabled = true; // 勿扰开启时也必须完成连接详情页的测试招手验证回执，但抑制气泡
        ctrl.handle_hit_action(HitAction::SettingsSelectTab(SettingsTab::Connections), now);
        ctrl.handle_hit_action(HitAction::SettingsOpenHostDetail("codex".into()), now);

        let ping_eff = ctrl.handle_hit_action(HitAction::SettingsTestPingHost("codex".into()), now);
        assert!(ping_eff.iter().any(|e| matches!(
            e,
            DesktopEffect::RunTestPing { host_id, from_welcome: false } if host_id == "codex"
        )));

        ctrl.on_test_ping_cli_result("codex", false, Ok(18), now + 18);
        let ws_eff = ctrl.on_ws_event(
            TypedWsEvent::ObservationsTestPing(TestPingPayload {
                host: ObservationHost::Codex,
                client_id: "c-codex".into(),
                received_at: now + 18,
            }),
            now + 20,
        );
        // 勿扰下不弹确认气泡、不强迫招手
        assert!(ws_eff.is_empty());
        assert!(ctrl.state.active_bubble.is_none());
        let settings_model = ctrl.state.build_settings_model(now + 30);
        let detail = settings_model.host_detail.unwrap();
        assert_eq!(
            detail.test_ping_status.as_deref(),
            Some("✓ 本机通道正常（延迟 18 ms）")
        );
    }

    #[test]
    fn loop_d_diagnostics_two_step_revoke_and_privacy_redaction() {
        let now = 1_767_088_800_000_i64;
        let mut ctrl = make_controller();
        ctrl.state.clients = vec![
            ClientInfo {
                client_id: "client-desk-internal".into(),
                name: "maneki-desktop".into(),
                scopes: vec!["desktop".into(), "assistant".into()],
                created_at: "2026-12-30T08:00:00Z".into(),
                revoked_at: None,
                last_seen_at: Some(now),
            },
            ClientInfo {
                client_id: "client-bot-1".into(),
                name: "orca-bot".into(),
                scopes: vec!["express".into(), "remind".into()],
                created_at: "2026-12-30T08:00:00Z".into(),
                revoked_at: None,
                last_seen_at: Some(now - 60_000),
            },
        ];
        // 内部 desktop/assistant 凭证必须从诊断「已配对客户端」列表过滤，仅展示外部客户端
        let diag_model = ctrl.state.build_diagnostics_settings_model(now);
        assert_eq!(diag_model.clients.len(), 1);
        assert_eq!(diag_model.clients[0].client_id, "client-bot-1");
        assert!(diag_model.health.sqlite_ws_summary.contains("\n仅回环 127.0.0.1"));
        ctrl.state.audit_entries = vec![AuditEvent {
            id: "a1".into(),
            occurred_at: now,
            category: AuditCategory::Auth,
            kind: AuditKind::ClientPaired,
            subject: r"Bearer SUPER_SECRET_TOKEN C:\Users\alice\secret.json".into(),
            host: Some("codex".into()),
            phase: None,
            reason: None,
            latency_ms: Some(12),
            detail: Some(serde_json::json!({ "apiKey": "sk-secret-99999999", "ok": true })),
        }];

        // 2 步内联撤销
        let eff1 = ctrl.handle_hit_action(
            HitAction::SettingsRevokeClientBegin("client-bot-1".into()),
            now,
        );
        assert!(eff1.is_empty());
        assert_eq!(
            ctrl.state.pending_revoke_client_id.as_deref(),
            Some("client-bot-1")
        );

        let eff2 = ctrl.handle_hit_action(
            HitAction::SettingsRevokeClientConfirm("client-bot-1".into()),
            now,
        );
        assert!(eff2.iter().any(|e| matches!(
            e,
            DesktopEffect::RevokeClient { client_id } if client_id == "client-bot-1"
        )));
        assert!(ctrl.state.pending_revoke_client_id.is_none());

        // 脱敏诊断导出绝不含密钥或用户路径
        let bundle = ctrl
            .state
            .build_privacy_safe_diagnostics_export("2026-12-31T00:00:00Z");
        let json = bundle.to_redacted_json_string().unwrap();
        assert!(json.contains("maneki-diagnostics-v1"));
        assert!(!json.contains("SUPER_SECRET_TOKEN"));
        assert!(!json.contains("sk-secret-99999999"));
        assert!(!json.contains("alice"));
    }

    #[test]
    fn first_run_welcome_card_step1_step2_verify_complete_and_alpha8_suppression() {
        let now = 1_767_088_800_000_i64;
        // 1. 全新安装触发两步引导
        let state = DesktopAppState::new(
            RunMode::Standard,
            18100,
            NativePreferences::default(),
            SystemTheme::Light,
            false,
        );
        let mut ctrl = DesktopController::new(state);
        ctrl.on_startup(None, false, false, now);
        assert_eq!(ctrl.state.active_flyout, Some(ActiveFlyout::Welcome));
        assert_eq!(ctrl.state.welcome_step, WelcomeStep::ChooseCharacter);

        // Step 1 点击桃桃猴：实时换装 + 招手
        let ch_eff = ctrl.handle_hit_action(
            HitAction::WelcomeSelectCharacter(CharacterThemeId::MomoMonkey),
            now,
        );
        assert_eq!(ctrl.state.selected_character(), CharacterThemeId::MomoMonkey);
        assert!(ch_eff.iter().any(|e| matches!(e, DesktopEffect::PlayPetAction(a) if a == "wave")));

        // 进入 Step 2：自动勾选检测到的宿主
        let mut det = HostDetectionMap::default();
        det.0.insert(
            "codex".into(),
            maneki_platform_win::HostDetectionHint::Command,
        );
        ctrl.on_connections_refreshed(det, Vec::new());
        ctrl.handle_hit_action(HitAction::WelcomeNextStep, now);
        assert_eq!(ctrl.state.welcome_step, WelcomeStep::ConnectAgents);
        assert!(ctrl.state.welcome_hosts.iter().any(|h| h.host_id == "codex" && h.checked));

        // 一键接入 -> 原位切至 VerificationComplete 并触发安装
        let inst_eff = ctrl.handle_hit_action(HitAction::WelcomeConnectSelected, now);
        assert_eq!(ctrl.state.welcome_step, WelcomeStep::VerificationComplete);
        assert!(inst_eff
            .iter()
            .any(|e| matches!(e, DesktopEffect::InstallWatchdogHost { host_id } if host_id == "codex")));

        // 测试招手 -> 绿标通过 -> 点击「开始使用小招」写入 onboardingCompleted=true
        ctrl.on_test_ping_cli_result("codex", true, Ok(14), now + 100);
        assert!(ctrl.state.welcome_test_ping_verified);
        let fin_eff = ctrl.handle_hit_action(HitAction::WelcomeFinish, now + 200);
        assert!(ctrl.state.active_flyout.is_none());
        assert_eq!(ctrl.state.preferences.onboarding_completed(), Some(true));
        assert!(fin_eff.iter().any(|e| matches!(e, DesktopEffect::SavePreferences(_))));

        // 2. 已有已配置宿主的旧安装 / Alpha.8 迁移不触发引导
        let mut migrated_prefs = NativePreferences::default();
        migrated_prefs.set(pref_keys::ONBOARDING_COMPLETED, "true");
        let mut mig_ctrl = DesktopController::new(DesktopAppState::new(
            RunMode::Standard,
            18100,
            migrated_prefs,
            SystemTheme::Dark,
            false,
        ));
        mig_ctrl.on_startup(
            Some("已升级至 v3 · 已继承原有偏好与 2 个连接".to_string()),
            false,
            false,
            now,
        );
        assert!(mig_ctrl.state.active_flyout.is_none());
        assert!(mig_ctrl
            .state
            .active_bubble
            .as_ref()
            .unwrap()
            .body
            .contains("已升级至 v3"));

        // 3. 缺少 onboardingCompleted 但已有已配置守夜宿主也不弹引导
        let mut existing_state = DesktopAppState::new(
            RunMode::Standard,
            18100,
            NativePreferences::default(),
            SystemTheme::Light,
            false,
        );
        existing_state
            .connections
            .entry("codex".into())
            .or_default()
            .inspection = Some(HostDoctorInspection {
            report: HostSetupCheckReport {
                configured: true,
                installed_events: 7,
                total_events: 7,
                legacy_pre_tool_use: false,
                mode: Some("command".into()),
                last_drop: None,
                stale_managed: None,
                post_tool_event: None,
            },
            config_exists: true,
            has_legacy_node_hooks: false,
            uses_mcp_post_tool: false,
        });
        assert!(!existing_state.should_show_welcome_onboarding());
    }
}
