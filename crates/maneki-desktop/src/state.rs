//! 纯 Rust 桌面应用状态模型与「笺纸星阁 · Atelier Folio」四层场景投影器。
//!
//! 将 Runtime 推送的快照、额度、宿主探测、托管检查、诊断与本地偏好投影为
//! `maneki_render::widgets::*` 声明式视图模型，100% 脱离 Win32 依赖以便完整单测。

use std::collections::{BTreeMap, HashMap, VecDeque};

use maneki_cli::setup::{drop_reason_label_zh, HostDoctorInspection};
use maneki_core::routine::{AppearanceMode, DesktopMotionMode, PetSize, RoutineView};
use maneki_core::{
    arbitrate_pet_state, build_session_board, calculate_pace, has_quota_ratio,
    normalize_usage_provider_order, sanitize_plain_text, select_tightest_window, session_location,
    sort_windows_lowest_remaining_first, AgentUsageReason, AgentUsageStatus, AgentUsageView,
    AuditCategory, AuditEvent, AuditKind, CompanionBusyReason, CompanionCharacter,
    CompanionDisplayState, FreshnessState, HostRegistry, ObservationHost,
    ObservationPhase, PersonalReminder, PetState, SessionBoardRow, SessionObservationSource,
    UsageProviderConfigSummary, UsageProviderId, UsageRegion, USAGE_PROVIDERS,
};
use maneki_platform_win::{HostDetectionHint, HostDetectionMap, HotkeyStatus, SystemTheme};
use maneki_protocol::{
    ClientInfo, DesktopDiagnosticsMetrics, DiagnosticsExportBundle, DiagnosticsResponse,
    HostDetectionStatus, RuntimeMode, WaitingObservationPayload,
};
use maneki_render::motion::ArcDockMotion;
use maneki_render::theme::{CharacterThemeId, ThemeTokens};
use maneki_render::widgets::{
    ActionCategory, ActionGridItem, AmbientPhase, AmbientPillModel, ApiDrawerTestResult,
    ApiKeyDrawerModel, ArcDockModel, AuditFilterKind, AuditTimelineRow, BubbleModel, BubbleTone,
    CompanionshipSettingsModel, ConnectionHostRow, ConnectionHostStatus, DiagnosticsHealthStrip,
    DiagnosticsSettingsModel, FallbackCardModel, HostDetailModel, InteractionState,
    PairedClientCard, PairedClientGroup, PreferenceSettingsModel, ProgressFlyoutModel,
    ProgressGroupMode, SessionCardModel, SessionPhaseBadge, SettingsFlyoutModel, SettingsTab,
    UiScene, UiView, UsageFlyoutModel, UsageFreshness, UsageProviderCard, UsageRegionChoice,
    UsageViewMode, WelcomeCardModel, WelcomeHostOption, WelcomeStep,
};
use maneki_storage::{pref_keys, NativePreferences, RunMode};
use serde::{Deserialize, Serialize};

/// 当前激活的 Tier 3 浮出面板类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveFlyout {
    Progress,
    Usage,
    Settings,
    Welcome,
}

/// 气泡来源与关联的会话/动作上下文。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BubbleContext {
    Waiting {
        waiting_id: String,
        selection_id: Option<String>,
        client_id: String,
        source_id: String,
        host: ObservationHost,
        project_name: String,
        session_id: String,
        waiting_count: usize,
    },
    QuotaAlert {
        provider_id: Option<UsageProviderId>,
    },
    Reminder,
    Companion,
    AutomaticCompanion,
    Expression,
    FocusConfirmation,
    MigrationWelcome,
    TestPing,
    Notice,
}

impl BubbleContext {
    pub fn is_companion(&self) -> bool {
        matches!(self, Self::Companion | Self::AutomaticCompanion)
    }

    pub fn is_important(&self) -> bool {
        matches!(self, Self::Reminder | Self::Waiting { .. } | Self::QuotaAlert { .. })
    }
}

/// 内存中活跃展示的 Tier 1 气泡状态。
#[derive(Debug, Clone)]
pub struct ActiveBubble {
    pub id: u64,
    pub tone: BubbleTone,
    pub source_tag: String,
    pub body: String,
    pub primary_action: Option<String>,
    pub secondary_action: Option<String>,
    pub overflow_link: Option<String>,
    pub context: BubbleContext,
    pub ttl_ms: u64,
    pub elapsed_ms: u64,
    pub reading_paused: bool,
}

impl ActiveBubble {
    pub fn countdown_progress(&self) -> Option<f32> {
        if self.ttl_ms == 0 {
            return None;
        }
        let rem = 1.0 - (self.elapsed_ms as f32 / self.ttl_ms as f32);
        Some(rem.clamp(0.0, 1.0))
    }

    pub fn is_expired(&self) -> bool {
        self.ttl_ms > 0 && self.elapsed_ms >= self.ttl_ms
    }

    pub fn to_widget_model(&self) -> BubbleModel {
        BubbleModel {
            tone: self.tone,
            illustrated: self.context.is_companion(),
            source_tag: self.source_tag.clone(),
            body: self.body.clone(),
            primary_action_label: self.primary_action.clone(),
            secondary_action_label: self.secondary_action.clone(),
            overflow_link_label: self.overflow_link.clone(),
            countdown_progress: self.countdown_progress(),
            reading_paused: self.reading_paused,
            tail_ratio: 0.5,
        }
    }
}

/// 切窗回退卡片绑定的目标会话快照。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveFallback {
    pub selection_id: String,
    pub client_id: String,
    pub source_id: String,
    pub host: ObservationHost,
    pub host_label: String,
    pub project_display: String,
    pub project_name: String,
    pub session_id: String,
    pub short_id: String,
    pub sequence: u64,
    pub pid: Option<u32>,
    pub focus_pid_at: Option<u64>,
    pub app: Option<String>,
    pub reason: String,
    pub copied_until_ms: Option<i64>,
}

impl ActiveFallback {
    pub fn copy_text(&self) -> String {
        format!("{} · {} · #{}", self.host_label, self.project_display, self.short_id)
    }
}

/// 单来源额度缓存与保鲜读数（从 Runtime `/v1/usage/:provider` 反序列化）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedUsageReading {
    #[serde(flatten)]
    pub view: AgentUsageView,
    #[serde(default = "default_freshness")]
    pub freshness: FreshnessState,
    #[serde(default)]
    pub last_success_at: Option<i64>,
    #[serde(default)]
    pub last_attempt_at: Option<i64>,
}

fn default_freshness() -> FreshnessState {
    FreshnessState::Fresh
}

/// API-Key 抽屉正在编辑的状态（纯内存，关闭即清除未提交密钥）。
#[derive(Debug, Clone)]
pub struct ApiDrawerState {
    pub provider_id: UsageProviderId,
    pub key_input: String,
    pub show_secret: bool,
    pub key_focused: bool,
    pub region: UsageRegion,
    pub target_balance_input: String,
    pub test_result: Option<ApiDrawerTestResult>,
    pub testing: bool,
}

/// 单宿主在「设置 → 连接」页的融合观测与验证状态。
#[derive(Debug, Clone, Default)]
pub struct HostConnectionState {
    pub detection: HostDetectionHint,
    pub inspection: Option<HostDoctorInspection>,
    pub test_ping_latency_ms: Option<u64>,
    pub test_ping_verified_at_ms: Option<i64>,
    pub test_ping_error: Option<String>,
    pub last_real_event_at_ms: Option<i64>,
    pub copy_feedback_until_ms: Option<i64>,
}

/// 提醒记录子视图开关（进度页底部「提醒记录 (N)」切换）。
#[derive(Debug, Clone, Default)]
pub struct ReminderDrawerState {
    pub open: bool,
    pub items: Vec<PersonalReminder>,
}

/// 完整纯 Rust 桌面状态容器。
#[derive(Debug, Clone)]
pub struct DesktopAppState {
    pub run_mode: RunMode,
    pub port: u16,
    pub runtime_connected: bool,
    pub ws_connected: bool,
    /// 当前事件连接是否已收到会话快照，防止重连窗口误发主动陪伴。
    pub sessions_synced: bool,
    pub dnd_enabled: bool,
    pub reduce_motion: bool,
    pub system_theme: SystemTheme,
    pub hotkey_status: HotkeyStatus,
    pub dpi_scale_percent: u32,
    pub desktop_private_bytes: u64,

    // 本地偏好
    pub preferences: NativePreferences,
    pub autostart_enabled: bool,

    // 桌宠表现与预览状态
    pub expression_state: PetState,
    pub active_preview_clip: Option<String>,
    pub preview_until_ms: Option<i64>,
    pub busy_since_ms: Option<i64>,
    pub pet_visible: bool,
    pub pet_fullscreen_paused: bool,

    // 活跃观察快照与等待队列
    pub observation_sources: Vec<SessionObservationSource>,
    pub board_rows: Vec<SessionBoardRow>,
    // 看板只展示前 20 行；计数和常驻动画必须按完整快照仲裁。
    board_waiting: u32,
    board_active: u32,
    board_state: PetState,
    pub queued_waitings: VecDeque<WaitingObservationPayload>,
    pub reminders: Vec<PersonalReminder>,
    pub show_reminders_view: bool,

    // Tier 1 气泡 / Tier 2 星弧浮坞 / Tier 3 浮出面板
    pub active_bubble: Option<ActiveBubble>,
    pub next_bubble_id: u64,
    pub arc_dock_open: bool,
    pub arc_dock_motion: ArcDockMotion,
    pub active_flyout: Option<ActiveFlyout>,
    pub interaction: InteractionState,

    // Tier 3 — Progress 状态
    pub progress_group_mode: ProgressGroupMode,
    pub progress_scroll: f32,
    pub active_fallback: Option<ActiveFallback>,
    pub copied_session_id: Option<(String, i64)>,
    pub stale_session_notice: Option<String>,

    // Tier 3 — Usage 状态
    pub usage_view_mode: UsageViewMode,
    pub usage_scroll: f32,
    pub usage_configs: HashMap<UsageProviderId, UsageProviderConfigSummary>,
    pub usage_readings: HashMap<UsageProviderId, CachedUsageReading>,
    pub usage_window_indices: HashMap<UsageProviderId, usize>,
    pub usage_drawer: Option<ApiDrawerState>,
    pub usage_refreshing: bool,
    pub claude_statusline_copied_until_ms: Option<i64>,

    // Tier 3 — Settings 状态
    pub settings_tab: SettingsTab,
    pub settings_scroll: f32,
    pub action_category: ActionCategory,
    pub active_action_id: Option<String>,
    pub routine: RoutineView,
    pub murmur_enabled: bool,
    pub murmur_snoozed_until_ms: Option<i64>,
    pub weather_expanded: bool,
    pub weather_query: String,
    pub connections: BTreeMap<String, HostConnectionState>,
    pub open_host_detail_id: Option<String>,
    pub bot_name_input: String,
    pub bot_preset_index: usize,
    pub bot_mcp_feedback: Option<String>,

    // Tier 3 — Diagnostics 状态
    pub diagnostics: Option<DiagnosticsResponse>,
    pub clients: Vec<ClientInfo>,
    pub audit_entries: Vec<AuditEvent>,
    pub audit_filter: AuditFilterKind,
    pub pending_revoke_client_id: Option<String>,
    pub diagnostics_summary_copied_until_ms: Option<i64>,

    // Tier 3 — First-Run Welcome Card 状态
    pub welcome_step: WelcomeStep,
    pub welcome_hosts: Vec<WelcomeHostOption>,
    pub welcome_next_step_note: Option<String>,
    pub welcome_test_ping_verified: bool,
    pub welcome_test_ping_message: Option<String>,

    // 每日去重与久坐状态
    pub continuous_active_ms: u64,
    pub last_idle_reset_ms: i64,
}

impl DesktopAppState {
    pub fn new(
        run_mode: RunMode,
        port: u16,
        preferences: NativePreferences,
        system_theme: SystemTheme,
        reduce_motion: bool,
    ) -> Self {
        let mut connections = BTreeMap::new();
        for spec in HostRegistry::builtin().watchdog_hosts() {
            connections.insert(spec.id.clone(), HostConnectionState::default());
        }
        Self {
            run_mode,
            port,
            runtime_connected: false,
            ws_connected: false,
            sessions_synced: false,
            dnd_enabled: false,
            reduce_motion,
            system_theme,
            hotkey_status: HotkeyStatus::Unavailable,
            dpi_scale_percent: 100,
            desktop_private_bytes: 0,
            preferences,
            autostart_enabled: false,
            expression_state: PetState::Idle,
            active_preview_clip: None,
            preview_until_ms: None,
            busy_since_ms: None,
            pet_visible: true,
            pet_fullscreen_paused: false,
            observation_sources: Vec::new(),
            board_rows: Vec::new(),
            board_waiting: 0,
            board_active: 0,
            board_state: PetState::Idle,
            queued_waitings: VecDeque::new(),
            reminders: Vec::new(),
            show_reminders_view: false,
            active_bubble: None,
            next_bubble_id: 1,
            arc_dock_open: false,
            arc_dock_motion: ArcDockMotion::settled_open(),
            active_flyout: None,
            interaction: InteractionState::default(),
            progress_group_mode: ProgressGroupMode::ByStatus,
            progress_scroll: 0.0,
            active_fallback: None,
            copied_session_id: None,
            stale_session_notice: None,
            usage_view_mode: UsageViewMode::Overview,
            usage_scroll: 0.0,
            usage_configs: HashMap::new(),
            usage_readings: HashMap::new(),
            usage_window_indices: HashMap::new(),
            usage_drawer: None,
            usage_refreshing: false,
            claude_statusline_copied_until_ms: None,
            settings_tab: SettingsTab::Character,
            settings_scroll: 0.0,
            action_category: ActionCategory::Interact,
            active_action_id: None,
            routine: RoutineView::default(),
            murmur_enabled: true,
            murmur_snoozed_until_ms: None,
            weather_expanded: false,
            weather_query: String::new(),
            connections,
            open_host_detail_id: None,
            bot_name_input: String::new(),
            bot_preset_index: 0,
            bot_mcp_feedback: None,
            diagnostics: None,
            clients: Vec::new(),
            audit_entries: Vec::new(),
            audit_filter: AuditFilterKind::All,
            pending_revoke_client_id: None,
            diagnostics_summary_copied_until_ms: None,
            welcome_step: WelcomeStep::ChooseCharacter,
            welcome_hosts: Vec::new(),
            welcome_next_step_note: None,
            welcome_test_ping_verified: false,
            welcome_test_ping_message: None,
            continuous_active_ms: 0,
            last_idle_reset_ms: 0,
        }
    }

    pub fn selected_character(&self) -> CharacterThemeId {
        CharacterThemeId::from_pack_id(self.preferences.selected_pack())
    }

    pub fn appearance_mode(&self) -> AppearanceMode {
        self.preferences.appearance_mode()
    }

    pub fn pet_size(&self) -> PetSize {
        self.preferences.pet_size()
    }

    pub fn motion_mode(&self) -> DesktopMotionMode {
        self.preferences.desktop_motion()
    }

    pub fn effective_theme(&self) -> ThemeTokens {
        let polarity = maneki_platform_win::resolve_theme(self.appearance_mode(), self.system_theme);
        ThemeTokens::new(self.selected_character(), polarity)
    }

    /// 仲裁当前桌宠实际应展示的持续动画状态（结合观察快照 + 外部表达 + 勿扰睡眠）。
    pub fn arbitrated_pet_state(&self) -> PetState {
        arbitrate_pet_state([self.expression_state, self.board_state]
            .into_iter().chain(self.dnd_enabled.then_some(PetState::Sleeping)))
    }

    /// 返回当前桌宠主画布应播放的循环基础片段名（含 3 秒状态预览优先覆盖）。
    pub fn active_pet_clip_name(&self) -> &'static str {
        if let Some(preview) = self.active_preview_clip.as_deref() {
            return match preview {
                "thinking" => "thinking",
                "working" => "working",
                "waiting" | "waiting_input" => "waiting",
                "celebrating" => "celebrating",
                "error" => "error",
                "sleeping" => "sleeping",
                _ => "idle",
            };
        }
        match self.arbitrated_pet_state() {
            PetState::Idle => "idle",
            PetState::Thinking => "thinking",
            PetState::Working => "working",
            PetState::WaitingInput => "waiting",
            PetState::Celebrating => "celebrating",
            PetState::Error => "error",
            PetState::Sleeping => "sleeping",
        }
    }

    pub fn waiting_count(&self) -> u32 {
        self.board_waiting
    }

    pub fn active_working_count(&self) -> u32 {
        self.board_active
    }

    pub fn has_busy_or_waiting(&self) -> bool {
        self.waiting_count() > 0 || self.active_working_count() > 0
    }

    pub fn companion_character(&self) -> CompanionCharacter {
        match self.selected_character() {
            CharacterThemeId::StarlightNeko => CompanionCharacter::Starlight,
            CharacterThemeId::MomoMonkey => CompanionCharacter::Monkey,
            CharacterThemeId::TaroDragon => CompanionCharacter::Dragon,
        }
    }

    pub fn important_bubble(&self) -> bool {
        self.active_bubble.as_ref().is_some_and(|b| b.context.is_important())
    }

    pub fn companion_display(&self, activity_seq: u64, dragging: bool, playing: bool) -> CompanionDisplayState {
        let mut busy_reasons = Vec::new();
        if dragging {
            busy_reasons.push(CompanionBusyReason::Drag);
        }
        if self.arc_dock_open || self.active_flyout.is_some() {
            busy_reasons.push(CompanionBusyReason::Panel);
        }
        if !self.sessions_synced || playing || self.active_bubble.is_some() || !self.queued_waitings.is_empty()
            || self.dnd_enabled || self.active_pet_clip_name() != "idle" || self.has_busy_or_waiting()
        {
            busy_reasons.push(CompanionBusyReason::Important);
        }
        CompanionDisplayState {
            visible: self.pet_visible && !self.pet_fullscreen_paused,
            activity_seq,
            busy_reasons,
            character: Some(self.companion_character()),
        }
    }

    /// 判断是否应在首次启动时弹出可跳过两步初次引导卡（见 `docs/architecture.md §10.7`）。
    ///
    /// 仅在全新安装触发：`onboardingCompleted` 缺失、无任何已配置守夜宿主、且非 Trial 模式强制跳过判断外。
    pub fn should_show_welcome_onboarding(&self) -> bool {
        if self.preferences.onboarding_completed().is_some() {
            return false;
        }
        let any_configured = self.connections.values().any(|c| {
            c.inspection
                .as_ref()
                .is_some_and(|insp| insp.report.configured || insp.report.installed_events > 0)
        });
        !any_configured
    }

    /// 本地分组不参与待答撤回判定。WS 消息可能早于对应的快照。
    pub(crate) fn regroup_session_board(&mut self) {
        self.board_rows = build_session_board(&self.observation_sources, None).visible;
        self.sort_board_rows();
    }

    fn sort_board_rows(&mut self) {
        if self.progress_group_mode == ProgressGroupMode::ByHost {
            self.board_rows.sort_by(|a, b| {
                a.host
                    .as_str()
                    .cmp(b.host.as_str())
                    .then_with(|| a.rank.cmp(&b.rank))
                    .then_with(|| b.session.observed_at.cmp(&a.session.observed_at))
            });
        }
    }

    /// 只在应用新快照或断开连接时刷新业务状态，避免分组和可见行截断影响待答。
    pub fn rebuild_session_board(&mut self, now_ms: i64) {
        let view = build_session_board(&self.observation_sources, None);
        self.board_rows = view.visible;
        self.sort_board_rows();
        self.board_waiting = view.waiting as u32;
        self.board_active = view.active as u32;
        self.board_state = arbitrate_pet_state(view.rows.iter().filter(|row| row.connected)
            .filter_map(|row| match row.session.phase {
                ObservationPhase::WaitingInput => Some(PetState::WaitingInput),
                ObservationPhase::Working => Some(PetState::Working),
                ObservationPhase::Thinking => Some(PetState::Thinking),
                ObservationPhase::Failed | ObservationPhase::Completed | ObservationPhase::Cancelled => None,
            }));
        self.queued_waitings.retain(|w| {
            view.rows.iter().any(|row| {
                row.connected && row.session.phase == ObservationPhase::WaitingInput
                    && row.session.acknowledged != Some(true)
                    && row.client_id == w.client_id && row.source_id == w.source_id
                    && row.host == w.host && row.session.session_id == w.session_id
                    && w.selection_id.as_ref().map_or(true, |id| row.session.selection_id.as_ref() == Some(id))
            }) || self.observation_sources.iter().any(|source| {
                source.connected && source.truncated && source.client_id == w.client_id
                    && source.source_id == w.source_id && !source.sessions.iter().any(|s| s.session_id == w.session_id)
            })
        });
        if self.active_working_count() > 0 || self.waiting_count() > 0 {
            self.busy_since_ms.get_or_insert(now_ms);
        } else {
            self.busy_since_ms = None;
        }
    }

    /// 写入只读宿主探测线索映射，同步刷新连接页与引导页。
    pub fn apply_host_detection(&mut self, map: &HostDetectionMap) {
        for (host_id, &hint) in &map.0 {
            self.connections
                .entry(host_id.clone())
                .or_default()
                .detection = hint;
        }
        self.rebuild_welcome_host_options();
    }

    /// 构建两步引导卡 Step 2 的扫描结果列表（已检测到排在最前并默认勾选）。
    pub fn rebuild_welcome_host_options(&mut self) {
        let registry = HostRegistry::builtin();
        let mut opts: Vec<WelcomeHostOption> = registry
            .watchdog_hosts()
            .into_iter()
            .map(|spec| {
                let conn = self.connections.get(&spec.id);
                let hint = conn.map_or(HostDetectionHint::Unknown, |c| c.detection);
                let detected = matches!(
                    hint,
                    HostDetectionHint::Command | HostDetectionHint::Settings
                );
                let installed_ok = conn
                    .and_then(|c| c.inspection.as_ref())
                    .is_some_and(|i| i.report.configured);
                let note = match hint {
                    HostDetectionHint::Command => "检测到本机命令".to_string(),
                    HostDetectionHint::Settings => "检测到本地配置".to_string(),
                    HostDetectionHint::Unknown => "未检测到".to_string(),
                };
                let prev = self.welcome_hosts.iter().find(|h| h.host_id == spec.id);
                let checked = match prev {
                    Some(p) if !p.detected && detected => true,
                    Some(p) => p.checked,
                    None => detected,
                };
                WelcomeHostOption {
                    host_id: spec.id.clone(),
                    display_name: spec.display_name.clone(),
                    detection_note: note,
                    detected,
                    checked,
                    installed_ok,
                }
            })
            .collect();
        // 已检测到的宿主优先排在前面
        opts.sort_by_key(|a| std::cmp::Reverse(a.detected));
        self.welcome_hosts = opts;
    }

    /// 查询某额度来源是否开启了 ≤10% 低额度告警。
    pub fn usage_alert_enabled(&self, provider: UsageProviderId) -> bool {
        let key = usage_alert_pref_key(provider);
        self.preferences.get(key) == Some("true")
    }

    /// 切换某额度来源的低额度告警偏好。
    pub fn toggle_usage_alert(&mut self, provider: UsageProviderId) -> bool {
        let key = usage_alert_pref_key(provider);
        let next = !self.usage_alert_enabled(provider);
        self.preferences
            .set(key, if next { "true" } else { "false" });
        next
    }

    /// 任一监控额度来源是否处于 ≤10% 告急状态或认证过期警告状态（用于星弧浮坞徽章点）。
    pub fn usage_dock_indicators(&self, now_ms: i64) -> (bool, bool) {
        let mut critical = false;
        let mut warning = false;
        for &provider in USAGE_PROVIDERS {
            let Some(reading) = self.usage_readings.get(&provider) else {
                continue;
            };
            if matches!(
                reading.freshness,
                FreshnessState::AuthExpired | FreshnessState::RateLimited
            ) {
                warning = true;
            }
            if let Some(snap) = &reading.view.snapshot {
                let fresh = now_ms.saturating_sub(snap.observed_at) <= 5 * 60 * 1000;
                if fresh {
                    if let Some(tight) = select_tightest_window(
                        provider,
                        reading.view.balance_target_configured,
                        &snap.windows,
                        now_ms,
                    ) {
                        if has_quota_ratio(provider, reading.view.balance_target_configured, &tight)
                        {
                            let rem = (100.0 - tight.used_percent).clamp(0.0, 100.0);
                            if rem <= 10.0 {
                                critical = true;
                            }
                        }
                    }
                }
            }
        }
        (critical, warning)
    }

    /// 设置图标是否应展示警告提示点（存在 `staleManaged` / `legacyPreToolUse` 或 Runtime 断连）。
    pub fn settings_needs_attention(&self) -> bool {
        if !self.runtime_connected {
            return true;
        }
        self.connections.values().any(|c| {
            c.inspection.as_ref().is_some_and(|i| {
                i.report.stale_managed == Some(true) || i.report.legacy_pre_tool_use
            })
        })
    }

    // -----------------------------------------------------------------------
    // 四层声明式场景构建器（直连 `maneki-render`）
    // -----------------------------------------------------------------------

    /// Tier 0：环境状态胶囊（仅在线、菜单收起、无气泡、处于 thinking/working/waiting 时返回 `Some`）。
    pub fn build_ambient_pill_scene(&self, now_ms: i64, pulse_phase: f32) -> Option<UiScene> {
        if !self.runtime_connected
            || self.arc_dock_open
            || self.active_flyout.is_some()
            || self.active_bubble.is_some()
        {
            return None;
        }
        let waiting = self.waiting_count();
        let active = self.active_working_count();
        let (phase, text) = if waiting > 0 {
            (AmbientPhase::WaitingInput, format!("{waiting} 项待答"))
        } else if active > 0 {
            let mins = self
                .busy_since_ms
                .map(|since| now_ms.saturating_sub(since) / 60_000)
                .unwrap_or(0);
            let label = if mins >= 5 {
                format!("已忙碌 {mins}m")
            } else if matches!(self.arbitrated_pet_state(), PetState::Thinking) {
                "思考中".to_string()
            } else {
                format!("{active} 项进行中")
            };
            let amb_phase = if matches!(self.arbitrated_pet_state(), PetState::Thinking) {
                AmbientPhase::Thinking
            } else {
                AmbientPhase::Working
            };
            (amb_phase, label)
        } else {
            return None;
        };

        Some(
            UiScene::new(
                self.effective_theme(),
                UiView::AmbientPill(AmbientPillModel {
                    phase,
                    text,
                    pulse_phase,
                }),
            )
            .with_interaction(self.interaction.clone()),
        )
    }

    /// Tier 1：气泡场景。
    pub fn build_bubble_scene(&self) -> Option<UiScene> {
        let bubble = self.active_bubble.as_ref()?;
        Some(
            UiScene::new(
                self.effective_theme(),
                UiView::Bubble(bubble.to_widget_model()),
            )
            .with_interaction(self.interaction.clone()),
        )
    }

    /// Tier 2：标志性「星弧浮坞 · Arc Dock」场景。
    pub fn build_arc_dock_scene(&self, now_ms: i64) -> UiScene {
        let (quota_critical, quota_warning) = self.usage_dock_indicators(now_ms);
        let model = ArcDockModel {
            waiting_count: self.waiting_count(),
            has_working: self.active_working_count() > 0,
            quota_critical,
            quota_warning,
            dnd_active: self.dnd_enabled,
            settings_attention: self.settings_needs_attention(),
            motion: self.arc_dock_motion.clone(),
        };
        UiScene::new(self.effective_theme(), UiView::ArcDock(model))
            .with_interaction(self.interaction.clone())
    }

    /// Tier 3：根据 `active_flyout` 构建对应功能浮出面板场景。
    pub fn build_active_flyout_scene(&self, now_ms: i64) -> Option<UiScene> {
        let view = match self.active_flyout? {
            ActiveFlyout::Progress => UiView::Progress(self.build_progress_model(now_ms)),
            ActiveFlyout::Usage => UiView::Usage(self.build_usage_model(now_ms)),
            ActiveFlyout::Settings => UiView::Settings(Box::new(self.build_settings_model(now_ms))),
            ActiveFlyout::Welcome => UiView::Welcome(self.build_welcome_model()),
        };
        Some(
            UiScene::new(self.effective_theme(), view)
                .with_interaction(self.interaction.clone()),
        )
    }

    pub fn build_progress_model(&self, now_ms: i64) -> ProgressFlyoutModel {
        let sessions: Vec<SessionCardModel> = if self.show_reminders_view {
            // 提醒记录折叠展开视图：复用紧凑卡片展示纯文本提醒记录与状态
            self.reminders
                .iter()
                .take(20)
                .map(|r| {
                    let status_label = match r.status {
                        maneki_core::ReminderStatus::Pending => SessionPhaseBadge::Working,
                        maneki_core::ReminderStatus::Sending => SessionPhaseBadge::Thinking,
                        maneki_core::ReminderStatus::Failed => SessionPhaseBadge::Error,
                        _ => SessionPhaseBadge::WaitingInput,
                    };
                    SessionCardModel {
                        selection_id: format!("reminder:{}", r.id),
                        host_label: "提醒".to_string(),
                        project_display: format!("计划 {}", r.remind_at),
                        short_id: r.id.chars().take(6).collect(),
                        phase: status_label,
                        summary: sanitize_plain_text(&r.message, 120),
                        relative_age: format!("v{}", r.version),
                        copied_recently: false,
                    }
                })
                .collect()
        } else {
            self.board_rows
                .iter()
                .enumerate()
                .map(|(idx, row)| {
                    let phase = match row.session.phase {
                        ObservationPhase::WaitingInput => SessionPhaseBadge::WaitingInput,
                        ObservationPhase::Working => SessionPhaseBadge::Working,
                        ObservationPhase::Thinking => SessionPhaseBadge::Thinking,
                        ObservationPhase::Failed => SessionPhaseBadge::Error,
                        ObservationPhase::Completed | ObservationPhase::Cancelled => {
                            SessionPhaseBadge::Working
                        }
                    };
                    let sel_id = row
                        .session
                        .selection_id
                        .clone()
                        .unwrap_or_else(|| format!("{}:{}", row.source_id, row.session.session_id));
                    let copied_recently = self
                        .copied_session_id
                        .as_ref()
                        .is_some_and(|(id, until)| id == &sel_id && now_ms < *until);
                    let acked = row.session.acknowledged == Some(true);
                    let mut summary = row
                        .session
                        .summary
                        .as_deref()
                        .map(|s| sanitize_plain_text(s, 120))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| default_phase_summary(row.session.phase, acked));
                    if acked && row.session.phase == ObservationPhase::WaitingInput {
                        summary = format!("[已看] {summary}");
                    }
                    if let Some(notice) = &self.stale_session_notice {
                        if row.session.phase == ObservationPhase::WaitingInput {
                            summary = format!("{notice} · {summary}");
                        }
                    }
                    let loc = session_location(idx, &self.board_rows);
                    SessionCardModel {
                        selection_id: sel_id,
                        host_label: host_display_name(row.host),
                        project_display: loc.project,
                        short_id: short_id_of(&row.session.session_id),
                        phase,
                        summary,
                        relative_age: format_relative_age(now_ms, row.session.observed_at),
                        copied_recently,
                    }
                })
                .collect()
        };

        let fallback = self.active_fallback.as_ref().map(|fb| FallbackCardModel {
            reason: fb.reason.clone(),
            host_label: fb.host_label.clone(),
            project_display: fb.project_display.clone(),
            short_id: fb.short_id.clone(),
            copied_recently: fb.copied_until_ms.is_some_and(|until| now_ms < until),
        });

        let hotkey_label = self
            .hotkey_status
            .shortcut_label()
            .unwrap_or("快捷键未注册")
            .to_string();

        let height_dip = if fallback.is_some() {
            340.0
        } else if sessions.is_empty() {
            268.0
        } else {
            (92.0 + (sessions.len().min(3) as f32) * 116.0).clamp(268.0, 468.0)
        };

        ProgressFlyoutModel {
            waiting_count: self.waiting_count(),
            active_count: self.active_working_count(),
            group_mode: self.progress_group_mode,
            sessions,
            fallback,
            hotkey_label,
            reminder_count: self.reminders.len(),
            scroll_offset: self.progress_scroll,
            height_dip,
        }
    }

    pub fn build_usage_model(&self, now_ms: i64) -> UsageFlyoutModel {
        let order = self.preferences.usage_provider_order();
        let mut cards = Vec::with_capacity(order.len());

        for provider in order {
            let spec = provider.spec();
            let reading = self.usage_readings.get(&provider);
            let cfg = self.usage_configs.get(&provider);
            let alert_enabled = self.usage_alert_enabled(provider);
            let kind_subtitle = match spec.kind {
                maneki_core::ProviderKind::LocalCli => "本机 CLI",
                maneki_core::ProviderKind::PushCache => "终端状态栏推送",
                maneki_core::ProviderKind::ApiKey => "官方 API 密钥",
            }
            .to_string();

            // 在 Overview 中，未配置的 API 平台仍以温和引导卡列出（或已配置显示数据）
            let card = build_usage_provider_card(
                provider,
                &spec.label,
                kind_subtitle,
                reading,
                cfg,
                self.usage_window_indices.get(&provider).copied().unwrap_or(0),
                alert_enabled,
                now_ms,
                self.claude_statusline_copied_until_ms
                    .is_some_and(|u| now_ms < u),
            );
            cards.push(card);
        }

        let active_drawer = self.usage_drawer.as_ref().map(|d| ApiKeyDrawerModel {
            provider_id: d.provider_id.as_str().to_string(),
            provider_name: d.provider_id.spec().label.to_string(),
            key_preview: if d.show_secret {
                d.key_input.clone()
            } else {
                "•".repeat(d.key_input.chars().count().min(28))
            },
            show_secret: d.show_secret,
            key_focused: d.key_focused,
            region: match d.region {
                UsageRegion::Auto => UsageRegionChoice::Auto,
                UsageRegion::Cn => UsageRegionChoice::Cn,
                UsageRegion::Global => UsageRegionChoice::Global,
            },
            supports_region: matches!(
                d.provider_id,
                UsageProviderId::KimiCode | UsageProviderId::Glm
            ),
            test_result: d.test_result.clone(),
        });

        UsageFlyoutModel {
            mode: self.usage_view_mode,
            providers: cards,
            active_drawer,
            scroll_offset: self.usage_scroll,
            height_dip: 452.0,
        }
    }

    pub fn build_settings_model(&self, now_ms: i64) -> SettingsFlyoutModel {
        let actions = build_actions_for_category(self.action_category, self.active_action_id.as_deref());

        let murmur_hours = self.routine.frequency.hours() as u8;
        let murmur_snoozed = self
            .murmur_snoozed_until_ms
            .is_some_and(|until| now_ms < until);
        let weather_summary = match (&self.routine.place, &self.routine.forecast) {
            (Some(place), Some(fc)) if self.weather_expanded => {
                let rain = fc.precipitation.map_or_else(String::new, |p| format!(" · 降水概率 {p:.0}%"));
                format!("{} · {} · {:.0}–{:.0}°C{rain}", place.name, fc.date, fc.low, fc.high)
            }
            (Some(place), None) if self.weather_expanded => format!("{} · 暂无预报，等待下次刷新", place.name),
            (None, _) if self.weather_expanded => "还没有选择城市，小招不会自动获取你的位置。".into(),
            (Some(place), Some(fc)) => format!("{} {:.0}°–{:.0}°C", place.name, fc.low, fc.high),
            (Some(place), None) => format!("{} · 待刷新", place.name),
            (None, _) => "未启用".to_string(),
        };

        let companionship = CompanionshipSettingsModel {
            dance_with_music: self.preferences.music_dance(),
            auto_murmur: self.murmur_enabled,
            murmur_interval_hours: murmur_hours,
            murmur_snoozed,
            hourly_chime: self.routine.hourly,
            break_minutes: self.routine.break_minutes,
            motion_mode: self.motion_mode().as_str().to_string(),
            weather_summary,
            weather_expanded: self.weather_expanded,
        };

        let registry = HostRegistry::builtin();
        let mut connection_hosts = Vec::new();
        for spec in registry.watchdog_hosts() {
            let conn = self.connections.get(&spec.id);
            let (status, status_label, detail_hint) = summarize_host_connection(spec, conn, now_ms);
            connection_hosts.push(ConnectionHostRow {
                host_id: spec.id.clone(),
                display_name: spec.display_name.clone(),
                status,
                status_label,
                detail_hint,
            });
        }

        let host_detail = self.open_host_detail_id.as_deref().and_then(|host_id| {
            let spec = registry.get(host_id)?;
            let conn = self.connections.get(host_id);
            Some(build_host_detail_model(spec, conn, now_ms))
        });

        let preferences = PreferenceSettingsModel {
            appearance_mode: self.appearance_mode(),
            pet_size: self.pet_size(),
            autostart_enabled: self.autostart_enabled,
            always_on_top: self.preferences.always_on_top(),
            hotkey_display: self
                .hotkey_status
                .shortcut_label()
                .unwrap_or("未注册")
                .to_string(),
            hotkey_registered: matches!(
                self.hotkey_status,
                HotkeyStatus::Primary | HotkeyStatus::Alternate
            ),
        };

        let diagnostics = self.build_diagnostics_settings_model(now_ms);

        SettingsFlyoutModel {
            active_tab: self.settings_tab,
            selected_character: self.selected_character(),
            action_category: self.action_category,
            actions,
            companionship,
            connection_hosts,
            host_detail,
            bot_name_preview: self.bot_name_input.clone(),
            bot_preset_index: self.bot_preset_index,
            preferences,
            diagnostics,
            scroll_offset: self.settings_scroll,
            height_dip: 496.0,
        }
    }

    pub fn build_diagnostics_settings_model(&self, now_ms: i64) -> DiagnosticsSettingsModel {
        let mode_label = match self.run_mode {
            RunMode::Standard => "标准模式",
            RunMode::Trial => "试用模式",
            RunMode::Portable => "便携模式",
        }
        .to_string();

        let (uptime_label, rt_mem, sqlite_ok) = if let Some(d) = &self.diagnostics {
            (
                format_uptime(d.uptime_seconds),
                d.memory_private_bytes,
                d.sqlite.healthy,
            )
        } else {
            ("0m".to_string(), 0, true)
        };

        let total_mem_mib =
            ((self.desktop_private_bytes.saturating_add(rt_mem)) as f64 / (1024.0 * 1024.0)) as f32;
        let ws_label = if self.ws_connected { "WS 已连" } else { "WS 断开" };
        let db_label = if sqlite_ok { "SQLite v6 正常" } else { "SQLite 异常" };

        let health = DiagnosticsHealthStrip {
            runtime_online: self.runtime_connected,
            mode_label,
            port: self.port,
            uptime_label,
            memory_mib: total_mem_mib,
            memory_budget_mib: 300.0,
            hotkey_label: self
                .hotkey_status
                .shortcut_label()
                .unwrap_or("未注册")
                .to_string(),
            hotkey_ok: matches!(
                self.hotkey_status,
                HotkeyStatus::Primary | HotkeyStatus::Alternate
            ),
            sqlite_ws_summary: format!("{db_label} · {ws_label}\n仅回环 127.0.0.1"),
        };

        let clients: Vec<PairedClientCard> = self
            .clients
            .iter()
            .filter(|c| {
                c.revoked_at.is_none()
                    && c.client_id != "root"
                    && !c.scopes.is_empty()
                    && c.scopes.iter().all(|s| {
                        matches!(s.as_str(), "observe" | "express" | "briefing" | "remind")
                    })
            })
            .map(|c| {
                let is_managed = c.name.ends_with("-watchdog")
                    || c.name == "claude-code-usage"
                    || c.name.starts_with("dsh-");
                let last_active = c
                    .last_seen_at
                    .map(|ts| format_relative_age(now_ms, ts))
                    .unwrap_or_else(|| "尚未活跃".to_string());
                PairedClientCard {
                    client_id: c.client_id.clone(),
                    name: sanitize_plain_text(&c.name, 48),
                    short_id: short_id_of(&c.client_id),
                    group: if is_managed {
                        PairedClientGroup::ManagedWatchdog
                    } else {
                        PairedClientGroup::ExternalBotMcp
                    },
                    scopes: c.scopes.clone(),
                    last_active,
                    revocable: true,
                }
            })
            .collect();

        let audit_rows: Vec<AuditTimelineRow> = self
            .audit_entries
            .iter()
            .filter(|e| match self.audit_filter {
                AuditFilterKind::All => true,
                AuditFilterKind::Session => e.category == AuditCategory::Session,
                AuditFilterKind::DropOrAlert => e.category == AuditCategory::Drop,
                AuditFilterKind::Reminder => e.category == AuditCategory::Reminder,
            })
            .take(50)
            .map(|e| {
                let ts = format_hms_utc_ms(e.occurred_at);
                let host_or_subject = if let Some(host_id) = e.host.as_deref() {
                    ObservationHost::parse(host_id)
                        .map(host_display_name)
                        .unwrap_or_else(|| host_id.to_string())
                } else if let Some(client) =
                    self.clients.iter().find(|c| c.client_id == e.subject)
                {
                    client.name.clone()
                } else if e.subject.starts_with("client-") {
                    format!("#{}", short_id_of(&e.subject))
                } else {
                    e.subject.clone()
                };
                let is_warning = e.category == AuditCategory::Drop || e.reason.is_some();
                let event_label = e
                    .phase
                    .as_deref()
                    .and_then(phase_label_zh)
                    .map(str::to_string)
                    .or_else(|| e.reason.clone())
                    .unwrap_or_else(|| audit_kind_label_zh(&e.kind).to_string());
                let latency_or_code = if let Some(ms) = e.latency_ms {
                    format!("{ms}ms")
                } else if is_warning {
                    "告警".to_string()
                } else {
                    "✓".to_string()
                };
                AuditTimelineRow {
                    timestamp: ts,
                    host_or_subject: sanitize_plain_text(&host_or_subject, 24),
                    event_label: sanitize_plain_text(&event_label, 36),
                    latency_or_code,
                    is_warning,
                }
            })
            .collect();

        DiagnosticsSettingsModel {
            health,
            clients,
            pending_revoke_client_id: self.pending_revoke_client_id.clone(),
            audit_filter: self.audit_filter,
            audit_rows,
            summary_copied: self
                .diagnostics_summary_copied_until_ms
                .is_some_and(|u| now_ms < u),
        }
    }

    pub fn build_welcome_model(&self) -> WelcomeCardModel {
        WelcomeCardModel {
            step: self.welcome_step,
            selected_character: self.selected_character(),
            appearance_mode: self.appearance_mode(),
            autostart_enabled: self.autostart_enabled,
            hosts: self.welcome_hosts.clone(),
            next_step_note: self.welcome_next_step_note.clone(),
            test_ping_verified: self.welcome_test_ping_verified,
            test_ping_message: self.welcome_test_ping_message.clone(),
        }
    }

    /// 构造隐私安全脱敏诊断包（`schema: "maneki-diagnostics-v1"`，严格零密钥/令牌/路径/正文）。
    pub fn build_privacy_safe_diagnostics_export(
        &self,
        exported_at_rfc3339: &str,
    ) -> DiagnosticsExportBundle {
        let runtime = self.diagnostics.clone().unwrap_or_else(|| DiagnosticsResponse {
            schema_version: 1,
            version: env!("CARGO_PKG_VERSION").to_string(),
            protocol_version: maneki_protocol::PROTOCOL_VERSION,
            capabilities: maneki_protocol::V3_CAPABILITIES
                .iter()
                .map(|s| (*s).to_string())
                .collect(),
            mode: match self.run_mode {
                RunMode::Standard => RuntimeMode::Standard,
                RunMode::Trial => RuntimeMode::Trial,
                RunMode::Portable => RuntimeMode::Portable,
            },
            bound_port: self.port,
            uptime_seconds: 0,
            memory_private_bytes: 0,
            sqlite: maneki_protocol::SqliteDiagnostics {
                schema_version: 6,
                healthy: self.runtime_connected,
            },
            ws_clients: usize::from(self.ws_connected),
            paired_clients: maneki_protocol::PairedClientsDiagnostics {
                active_count: self.clients.iter().filter(|c| c.revoked_at.is_none()).count(),
                revoked_count: self.clients.iter().filter(|c| c.revoked_at.is_some()).count(),
                items: self.clients.clone(),
            },
            observations: maneki_protocol::ObservationsDiagnostics {
                online_sources: self.observation_sources.iter().filter(|s| s.connected).count(),
                offline_sources: self
                    .observation_sources
                    .iter()
                    .filter(|s| !s.connected)
                    .count(),
                active_sessions: self.active_working_count() as usize,
                waiting_sessions: self.waiting_count() as usize,
            },
            hook_drops: BTreeMap::new(),
        });

        let mut detected_hosts = BTreeMap::new();
        for (host_id, conn) in &self.connections {
            let st = match conn.detection {
                HostDetectionHint::Command => HostDetectionStatus::Command,
                HostDetectionHint::Settings => HostDetectionStatus::Settings,
                HostDetectionHint::Unknown => HostDetectionStatus::Unknown,
            };
            detected_hosts.insert(host_id.clone(), st);
        }

        let desktop_metrics = DesktopDiagnosticsMetrics {
            hotkey_status: match self.hotkey_status {
                HotkeyStatus::Primary => "primary",
                HotkeyStatus::Alternate => "alternate",
                HotkeyStatus::Unavailable => "unavailable",
                HotkeyStatus::Unsupported => "unsupported",
            }
            .to_string(),
            desktop_memory_private_bytes: self.desktop_private_bytes,
            process_tree_memory_private_bytes: self
                .desktop_private_bytes
                .saturating_add(runtime.memory_private_bytes),
            dpi_scale_percent: self.dpi_scale_percent,
            appearance_mode: self.appearance_mode(),
            selected_pack_id: self.selected_character().pack_id().to_string(),
            detected_hosts,
        };

        DiagnosticsExportBundle::new_redacted(
            exported_at_rfc3339,
            runtime,
            self.audit_entries.clone(),
            Some(desktop_metrics),
        )
    }

    /// 构造用于剪贴板一键复制的脱敏环境摘要文本（零密钥/路径/正文）。
    pub fn build_privacy_safe_summary_text(&self) -> String {
        let rt_mem_mib = self
            .diagnostics
            .as_ref()
            .map_or(0.0, |d| d.memory_private_bytes as f64 / (1024.0 * 1024.0));
        let desk_mem_mib = self.desktop_private_bytes as f64 / (1024.0 * 1024.0);
        format!(
            "Maneki v{} ({}) | 127.0.0.1:{} | Runtime={} WS={} | 内存 {:.1} MiB (桌面 {:.1} + 后台 {:.1}) | 快捷键={} | 角色={} | 活跃会话={} 待答={}",
            env!("CARGO_PKG_VERSION"),
            self.run_mode.as_str(),
            self.port,
            if self.runtime_connected { "在线" } else { "离线" },
            if self.ws_connected { "已连" } else { "断开" },
            rt_mem_mib + desk_mem_mib,
            desk_mem_mib,
            rt_mem_mib,
            self.hotkey_status.shortcut_label().unwrap_or("未注册"),
            self.selected_character().pack_id(),
            self.active_working_count(),
            self.waiting_count(),
        )
    }
}

// ---------------------------------------------------------------------------
// Projection Helpers
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn build_usage_provider_card(
    provider: UsageProviderId,
    display_name: &str,
    kind_subtitle: String,
    reading: Option<&CachedUsageReading>,
    cfg: Option<&UsageProviderConfigSummary>,
    window_index: usize,
    alert_enabled: bool,
    now_ms: i64,
    claude_copied: bool,
) -> UsageProviderCard {
    let is_api = provider.is_api_provider();
    let configured = if is_api {
        cfg.is_some_and(|c| c.configured)
    } else {
        true
    };

    if is_api && !configured && reading.and_then(|r| r.view.snapshot.as_ref()).is_none() {
        return UsageProviderCard {
            provider_id: provider.as_str().to_string(),
            display_name: display_name.to_string(),
            plan_chip: None,
            primary_readout: "--".to_string(),
            remaining_percent: None,
            elapsed_ratio: None,
            pace_fast: false,
            cycle_pill: None,
            subtitle: "默认关闭 · 配置官方 API 密钥后按需查询".to_string(),
            freshness: UsageFreshness::Unconfigured,
            stale_badge: None,
            cta_label: Some("配置密钥".to_string()),
            alert_enabled,
            kind_subtitle,
        };
    }

    let Some(reading) = reading else {
        let (subtitle, cta) = match provider {
            UsageProviderId::ClaudeCode => (
                "等待终端 statusLine 推送 5h/7d 读数".to_string(),
                Some(if claude_copied { "已复制 ✓" } else { "复制命令" }.to_string()),
            ),
            _ => ("尚未采集 · 点击刷新读取".to_string(), Some("立即刷新".to_string())),
        };
        let idle_cli_badge =
            (provider.spec().kind == maneki_core::ProviderKind::LocalCli).then(|| "待采集".to_string());
        return UsageProviderCard {
            provider_id: provider.as_str().to_string(),
            display_name: display_name.to_string(),
            plan_chip: None,
            primary_readout: "--".to_string(),
            remaining_percent: None,
            elapsed_ratio: None,
            pace_fast: false,
            cycle_pill: None,
            subtitle,
            freshness: UsageFreshness::Unconfigured,
            stale_badge: idle_cli_badge,
            cta_label: cta,
            alert_enabled,
            kind_subtitle,
        };
    };

    let ui_freshness = match reading.freshness {
        FreshnessState::Fresh => UsageFreshness::Fresh,
        FreshnessState::Stale => UsageFreshness::Stale,
        FreshnessState::AuthExpired => UsageFreshness::AuthExpired,
        FreshnessState::RateLimited => UsageFreshness::RateLimited,
        FreshnessState::Error => {
            if reading.view.reason == Some(AgentUsageReason::NotConfigured) {
                UsageFreshness::Unconfigured
            } else {
                UsageFreshness::Error
            }
        }
    };

    if let Some(snap) = &reading.view.snapshot {
        let sorted = sort_windows_lowest_remaining_first(
            provider,
            reading.view.balance_target_configured,
            &snap.windows,
            now_ms,
        );
        if !sorted.is_empty() {
            let idx = window_index % sorted.len();
            let win = &sorted[idx];
            let ratio_ok = has_quota_ratio(provider, reading.view.balance_target_configured, win);
            let remaining = ratio_ok.then(|| (100.0 - win.used_percent).clamp(0.0, 100.0) as f32);
            let primary_readout = if let Some(val_text) = &win.value_text {
                val_text.clone()
            } else if let Some(rem) = remaining {
                format!("{:.0}%", rem.round())
            } else {
                "--".to_string()
            };

            let pace = calculate_pace(win, now_ms, ratio_ok);
            let elapsed_ratio = pace.map(|p| p.elapsed_ratio as f32);
            let pace_fast = pace.is_some_and(|p| p.status == maneki_core::PaceStatus::Fast);

            let period_tag = format_window_period_short(win.duration_minutes, win.label.as_deref());
            let cycle_pill = if sorted.len() > 1 {
                Some(format!("{period_tag} {}/{} ⇄", idx + 1, sorted.len()))
            } else {
                None
            };

            let subtitle = format_window_subtitle(win, now_ms);
            let is_stale_age = now_ms.saturating_sub(snap.observed_at) > 5 * 60 * 1000
                || win.resets_at.is_some_and(|r| now_ms >= r)
                || matches!(
                    reading.freshness,
                    FreshnessState::Stale | FreshnessState::RateLimited | FreshnessState::Error
                );
            let stale_badge = if is_stale_age {
                Some(format!("上次 · {}", format_relative_age(now_ms, snap.observed_at)))
            } else {
                None
            };

            return UsageProviderCard {
                provider_id: provider.as_str().to_string(),
                display_name: display_name.to_string(),
                plan_chip: reading.view.plan.clone(),
                primary_readout,
                remaining_percent: remaining,
                elapsed_ratio,
                pace_fast,
                cycle_pill,
                subtitle,
                freshness: if is_stale_age {
                    UsageFreshness::Stale
                } else {
                    UsageFreshness::Fresh
                },
                stale_badge,
                cta_label: None,
                alert_enabled,
                kind_subtitle,
            };
        }
    }

    // 无有效快照时的引导卡
    let (subtitle, cta) = match reading.view.reason {
        Some(AgentUsageReason::AuthRequired) => (
            if provider == UsageProviderId::Antigravity {
                "请在终端运行 agy login 完成登录".to_string()
            } else {
                "宿主登录已过期，请重新登录后刷新".to_string()
            },
            Some("重试".to_string()),
        ),
        Some(AgentUsageReason::InvalidKey) => (
            "API 密钥无效或缺少额度权限".to_string(),
            Some("重新配置".to_string()),
        ),
        Some(AgentUsageReason::NotInstalled) => (
            "未检测到本机 CLI 可执行文件".to_string(),
            Some("重试".to_string()),
        ),
        Some(AgentUsageReason::RateLimited) => (
            "官方接口暂时限流，稍后可再试".to_string(),
            Some("重试".to_string()),
        ),
        Some(AgentUsageReason::NotConfigured) => (
            "未配置官方 API 密钥".to_string(),
            Some("配置密钥".to_string()),
        ),
        _ => match reading.view.status {
            AgentUsageStatus::Idle => (
                if provider == UsageProviderId::ClaudeCode {
                    "等待 Claude Code 终端上报".to_string()
                } else {
                    "点击刷新读取当前额度".to_string()
                },
                Some(
                    if provider == UsageProviderId::ClaudeCode {
                        if claude_copied { "已复制 ✓" } else { "复制命令" }
                    } else {
                        "刷新"
                    }
                    .to_string(),
                ),
            ),
            _ => ("暂时无法获取额度读数".to_string(), Some("重试".to_string())),
        },
    };

    let idle_cli_badge = (provider.spec().kind == maneki_core::ProviderKind::LocalCli
        && reading.view.reason.is_none())
    .then(|| "待采集".to_string());

    UsageProviderCard {
        provider_id: provider.as_str().to_string(),
        display_name: display_name.to_string(),
        plan_chip: reading.view.plan.clone(),
        primary_readout: "--".to_string(),
        remaining_percent: None,
        elapsed_ratio: None,
        pace_fast: false,
        cycle_pill: None,
        subtitle,
        freshness: ui_freshness,
        stale_badge: idle_cli_badge,
        cta_label: cta,
        alert_enabled,
        kind_subtitle,
    }
}

fn summarize_host_connection(
    spec: &maneki_core::AgentHostSpec,
    conn: Option<&HostConnectionState>,
    now_ms: i64,
) -> (ConnectionHostStatus, String, String) {
    let Some(c) = conn else {
        return (
            ConnectionHostStatus::NotDetected,
            "未检测到".to_string(),
            "仍可手动点入接入".to_string(),
        );
    };

    if let Some(insp) = &c.inspection {
        let r = &insp.report;
        if r.legacy_pre_tool_use || r.stale_managed == Some(true) || (r.installed_events > 0 && !r.configured) {
            return (
                ConnectionHostStatus::NeedsUpdate,
                "需更新配置".to_string(),
                format!("已托管 {}/{} · 点击原位修复", r.installed_events, r.total_events),
            );
        }
        if r.configured {
            if let Some(last_real) = c.last_real_event_at_ms {
                return (
                    ConnectionHostStatus::Verified,
                    format!("已验证 · {}", format_relative_age(now_ms, last_real)),
                    format!("已托管 {}/{} · 实时事件正常", r.installed_events, r.total_events),
                );
            }
            if c.test_ping_verified_at_ms.is_some() {
                return (
                    ConnectionHostStatus::Verified,
                    "已验证 · 测试通过".to_string(),
                    format!("已托管 {}/{} · 等待宿主真实事件", r.installed_events, r.total_events),
                );
            }
            return (
                ConnectionHostStatus::ConfiguredPending,
                "已配置 · 待验证".to_string(),
                format!("已托管 {}/{} · 可发送测试招手", r.installed_events, r.total_events),
            );
        }
    }

    match c.detection {
        HostDetectionHint::Command => (
            ConnectionHostStatus::DetectedUnconfigured,
            "已检测到 · 未接入".to_string(),
            format!("检测到 {} 本机命令", spec.display_name),
        ),
        HostDetectionHint::Settings => (
            ConnectionHostStatus::DetectedUnconfigured,
            "已检测到 · 未接入".to_string(),
            format!("检测到 {} 本地配置目录", spec.display_name),
        ),
        HostDetectionHint::Unknown => (
            ConnectionHostStatus::NotDetected,
            "未检测到".to_string(),
            "未自动发现，可手动展开接入".to_string(),
        ),
    }
}

fn build_host_detail_model(
    spec: &maneki_core::AgentHostSpec,
    conn: Option<&HostConnectionState>,
    now_ms: i64,
) -> HostDetailModel {
    let insp = conn.and_then(|c| c.inspection.as_ref());
    let installed = insp.is_some_and(|i| i.report.configured);
    let needs_update = insp.is_some_and(|i| {
        i.report.stale_managed == Some(true)
            || i.report.legacy_pre_tool_use
            || (i.report.installed_events > 0 && !i.report.configured)
    });
    let total = spec.total_managed_items();
    let installed_cnt = insp.map_or(0, |i| i.report.installed_events);
    let mode_text = match insp.and_then(|i| i.report.mode.as_deref()) {
        Some("mcp") => "MCP 桥",
        Some("plugin") => "只读插件",
        Some("command") => "命令 Hook",
        _ => "未配置",
    };
    let hook_summary = format!(
        "{} · 已托管 {installed_cnt}/{total} · 模式：{mode_text}",
        spec.display_name
    );

    let last_drop = insp.and_then(|i| i.report.last_drop.as_ref()).map(|d| {
        format!(
            "最近丢弃：{}（{}）",
            drop_reason_label_zh(d.reason),
            d.at
        )
    });

    let (next_step_banner, next_step_copy_text) = host_next_step_guidance(&spec.id, conn, now_ms);

    let test_ping_status = if let Some(err) = conn.and_then(|c| c.test_ping_error.as_deref()) {
        Some(format!("! 测试招手失败：{err}"))
    } else {
        conn.filter(|c| c.test_ping_verified_at_ms.is_some())
            .map(|c| match c.test_ping_latency_ms {
                Some(ms) => format!("✓ 本机通道正常（延迟 {ms} ms）"),
                None => "✓ 本机通道正常".to_string(),
            })
    };

    let (live_event_status, live_event_verified) =
        if let Some(ts) = conn.and_then(|c| c.last_real_event_at_ms) {
            (
                format!(
                    "✓ 已收到来自 {} 的真实事件（{}）",
                    spec.display_name,
                    format_relative_age(now_ms, ts)
                ),
                true,
            )
        } else {
            ("宿主真实事件：等待中…".to_string(), false)
        };

    HostDetailModel {
        host_id: spec.id.clone(),
        display_name: spec.display_name.clone(),
        installed,
        needs_update,
        hook_summary,
        last_drop,
        next_step_banner,
        next_step_copy_text,
        test_ping_status,
        live_event_status,
        live_event_verified,
    }
}

pub fn host_next_step_guidance(
    host_id: &str,
    conn: Option<&HostConnectionState>,
    now_ms: i64,
) -> (Option<String>, Option<String>) {
    let copied = conn
        .and_then(|c| c.copy_feedback_until_ms)
        .is_some_and(|u| now_ms < u);
    match host_id {
        "codex" => (
            Some("下一步：在 Codex 输入 /hooks 审阅并信任 Maneki Hook".to_string()),
            Some(if copied { "已复制 ✓" } else { "/hooks" }.to_string()),
        ),
        "cursor" => (
            Some("下一步：重载 Cursor 窗口并完成一次工具调用即可看到实时事件".to_string()),
            None,
        ),
        "claude-code" | "gemini-cli" | "copilot-cli" | "opencode" => (
            Some("下一步：重启对应宿主会话并跑一次小任务，小招会自动亮起绿标".to_string()),
            None,
        ),
        _ => (None, None),
    }
}

fn build_actions_for_category(category: ActionCategory, active_id: Option<&str>) -> Vec<ActionGridItem> {
    let items: &[(&str, &str)] = match category {
        ActionCategory::Interact => &[
            ("wave", "招手"),
            ("finger-heart", "比心"),
            ("nose-boop", "戳鼻"),
            ("click-response", "回应"),
            ("head-tilt", "歪头"),
            ("clap", "鼓掌"),
        ],
        ActionCategory::Play => &[
            ("dance", "起舞"),
            ("jump", "轻跳"),
            ("spin", "转圈"),
            ("knead", "踩奶"),
            ("rub-face", "揉脸"),
            ("stretch", "伸懒腰"),
        ],
        ActionCategory::Outing => &[
            ("walk", "散步"),
            ("run", "小跑"),
            ("skip", "蹦跳"),
            ("scout", "远眺"),
            ("look-around", "张望"),
            ("yawn", "打哈欠"),
        ],
        ActionCategory::StatePreview => &[
            ("preview:idle", "待机"),
            ("preview:thinking", "思考中"),
            ("preview:working", "工作中"),
            ("preview:waiting", "待答中"),
            ("preview:celebrating", "庆祝"),
            ("preview:error", "异常"),
        ],
    };
    items
        .iter()
        .map(|(id, label)| ActionGridItem {
            id: (*id).to_string(),
            label: (*label).to_string(),
            active: active_id == Some(*id),
        })
        .collect()
}

pub fn usage_alert_pref_key(provider: UsageProviderId) -> &'static str {
    match provider {
        UsageProviderId::Codex => "maneki.codexUsageAlerts",
        UsageProviderId::ClaudeCode => "maneki.claudeCodeUsageAlerts",
        UsageProviderId::Antigravity => "maneki.antigravityUsageAlerts",
        UsageProviderId::KimiCode => "maneki.kimiCodeUsageAlerts",
        UsageProviderId::Glm => "maneki.glmUsageAlerts",
        UsageProviderId::Deepseek => "maneki.deepseekUsageAlerts",
        UsageProviderId::Openrouter => "maneki.openrouterUsageAlerts",
    }
}

pub fn persist_usage_provider_order(prefs: &mut NativePreferences, order: &[UsageProviderId]) {
    let normalized = normalize_usage_provider_order(
        &order.iter().map(|p| p.as_str()).collect::<Vec<_>>(),
    );
    let raw: Vec<&str> = normalized.iter().map(|p| p.as_str()).collect();
    if let Ok(json) = serde_json::to_string(&raw) {
        prefs.set(pref_keys::USAGE_PROVIDER_ORDER, &json);
    }
}

pub fn host_display_name(host: ObservationHost) -> String {
    HostRegistry::builtin()
        .get(host.as_str())
        .map(|s| s.display_name.clone())
        .unwrap_or_else(|| host.as_str().to_string())
}

pub fn row_project_display(row: &SessionBoardRow, all_rows: &[SessionBoardRow]) -> String {
    if let Some(idx) = all_rows.iter().position(|r| {
        r.client_id == row.client_id
            && r.source_id == row.source_id
            && r.session.session_id == row.session.session_id
    }) {
        return session_location(idx, all_rows).project;
    }
    if row.session.project_name.is_empty() {
        "目录未知".to_string()
    } else if let Some(parent) = row.session.project_parent.as_deref() {
        format!("{parent}/{}", row.session.project_name)
    } else {
        row.session.project_name.clone()
    }
}

pub const fn appearance_mode_str(mode: AppearanceMode) -> &'static str {
    match mode {
        AppearanceMode::Auto => "auto",
        AppearanceMode::Light => "light",
        AppearanceMode::Dark => "dark",
    }
}

pub const fn pet_size_str(size: PetSize) -> &'static str {
    match size {
        PetSize::Compact => "compact",
        PetSize::Standard => "standard",
        PetSize::Cozy => "cozy",
    }
}

pub fn short_id_of(raw: &str) -> String {
    let trimmed = raw
        .strip_prefix("client-")
        .or_else(|| raw.strip_prefix("session-"))
        .or_else(|| raw.strip_prefix("sess-"))
        .or_else(|| raw.strip_prefix("reminder-"))
        .unwrap_or(raw);
    let clean: String = trimmed
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(6)
        .collect();
    if clean.is_empty() {
        "000000".to_string()
    } else {
        clean
    }
}

fn phase_label_zh(raw: &str) -> Option<&'static str> {
    match raw {
        "waiting_input" => Some("等待输入"),
        "working" => Some("工作中"),
        "thinking" => Some("思考中"),
        "completed" => Some("本轮完成"),
        "failed" => Some("执行异常"),
        "cancelled" => Some("已取消"),
        _ => None,
    }
}

fn audit_kind_label_zh(kind: &AuditKind) -> &str {
    match kind {
        AuditKind::ClientPaired => "新客户端配对",
        AuditKind::ClientRevoked => "撤销客户端",
        AuditKind::DndChanged => "勿扰状态变更",
        AuditKind::RuntimeStarted => "服务启动",
        AuditKind::RuntimeStopped => "服务停止",
        AuditKind::RuntimeShutdownRequested => "请求退出服务",
        AuditKind::SessionPhaseChanged => "会话状态变更",
        AuditKind::HookDropped => "Hook 事件丢弃",
        AuditKind::ReminderSettled => "提醒已触发",
        AuditKind::TestPingReceived => "测试招手通过",
        AuditKind::UsageConfigChanged => "额度配置已更新",
        AuditKind::Other(other) => other.as_str(),
    }
}

fn default_phase_summary(phase: ObservationPhase, acked: bool) -> String {
    match phase {
        ObservationPhase::WaitingInput if acked => "已标记看见，宿主仍在等待回复".to_string(),
        ObservationPhase::WaitingInput => "正在等待你的确认或回复".to_string(),
        ObservationPhase::Working => "正在执行任务".to_string(),
        ObservationPhase::Thinking => "正在思考下一步方案".to_string(),
        ObservationPhase::Completed => "本轮任务已完成".to_string(),
        ObservationPhase::Failed => "本轮任务发生异常".to_string(),
        ObservationPhase::Cancelled => "会话已取消或结束".to_string(),
    }
}

pub fn format_relative_age(now_ms: i64, then_ms: i64) -> String {
    let diff_s = now_ms.saturating_sub(then_ms).max(0) / 1000;
    if diff_s < 45 {
        "刚刚".to_string()
    } else if diff_s < 3600 {
        format!("{}m 前", diff_s / 60)
    } else if diff_s < 86400 {
        format!("{}h 前", diff_s / 3600)
    } else {
        format!("{}d 前", diff_s / 86400)
    }
}

fn format_window_period_short(duration_minutes: Option<u64>, label: Option<&str>) -> String {
    match duration_minutes {
        Some(300) => "5h".to_string(),
        Some(1440) => "24h".to_string(),
        Some(10_080) => "7d".to_string(),
        Some(m) if m >= 40_000 => "30d".to_string(),
        Some(m) if m >= 60 && m % 60 == 0 => format!("{}h", m / 60),
        Some(m) => format!("{m}m"),
        None => label
            .map(|l| sanitize_plain_text(l, 10))
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "余额".to_string()),
    }
}

fn format_window_subtitle(win: &maneki_core::AgentUsageWindow, now_ms: i64) -> String {
    let mut parts = Vec::new();
    if let Some(label) = win.label.as_deref().filter(|l| !l.trim().is_empty()) {
        parts.push(sanitize_plain_text(label, 24));
    }
    if let Some(resets_at) = win.resets_at {
        let rem_s = resets_at.saturating_sub(now_ms) / 1000;
        if rem_s <= 0 {
            parts.push("周期已重置".to_string());
        } else if rem_s < 3600 {
            parts.push(format!("{}m 后重置", (rem_s / 60).max(1)));
        } else if rem_s < 86400 {
            let h = rem_s / 3600;
            let m = (rem_s % 3600) / 60;
            parts.push(format!("{h}h {m:02}m 后重置"));
        } else {
            parts.push(format!("{}d {}h 后重置", rem_s / 86400, (rem_s % 86400) / 3600));
        }
    } else if let Some(detail) = win.detail.as_deref().filter(|d| !d.trim().is_empty()) {
        parts.push(sanitize_plain_text(detail, 36));
    }
    if parts.is_empty() {
        "按官方接口实时返回".to_string()
    } else {
        parts.join(" · ")
    }
}

fn format_uptime(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
    }
}

fn format_hms_utc_ms(ms: i64) -> String {
    use chrono::{Local, TimeZone};
    let dt = Local
        .timestamp_millis_opt(ms)
        .single()
        .unwrap_or_else(Local::now);
    dt.format("%H:%M:%S").to_string()
}
