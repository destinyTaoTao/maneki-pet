//! `maneki-core` — Maneki v3 纯 Rust 领域核心库。
//!
//! 架构不变量：
//! - 零文件系统 IO、零网络调用、零 Win32 API、零 SQLite 依赖；
//! - 所有依赖由外层（`maneki-protocol` / `maneki-storage` / `maneki-runtime` /
//!   `maneki-cli` / `maneki-desktop`）向本 crate 收敛。

pub mod animation;
pub mod briefing;
pub mod companion;
pub mod host_registry;
pub mod observation;
pub mod pet_pack;
pub mod reminder;
pub mod routine;
pub mod security;
pub mod traits;
pub mod usage;

pub use animation::{
    arbitrate_pet_state, state_priority, AnimationChain, Playback, StatePreviewPolicy,
    DEFAULT_PREVIEW_DURATION_MS, PET_STATE_PRIORITY,
};
pub use briefing::{
    build_work_briefing, BriefingTodo, BriefingWaiting, WorkBriefing, MAX_BRIEFING_ITEMS,
};
pub use companion::{
    can_emit_automatic_murmur, companion_day_key, companion_templates_for, evaluate_companion,
    is_quiet_hour, quiet_hours_adjusted_interval_ms, select_companion_template,
    snooze_two_hours_until, CompanionAckRequest, CompanionAckResult, CompanionAcquireRequest,
    CompanionAttempt, CompanionAutomaticBlock, CompanionBudget, CompanionBusyReason,
    CompanionCharacter, CompanionDecision, CompanionDisplayState, CompanionLease, CompanionLimits,
    CompanionMode, CompanionPolicyEvent, CompanionPolicyInput, CompanionPreferences,
    CompanionReference, CompanionReleaseRequest, CompanionRenewRequest, CompanionReplyTo,
    CompanionSayRequest, CompanionSayResponse, CompanionStatus, CompanionTemplate,
    CompanionUsedTemplate, CompanionUtterance, InterruptionPriority, TemplateSelectionInput,
    CAT_TEMPLATES, COMPANION_CHARACTERS, COMPANION_LIMITS, DRAGON_TEMPLATES, MONKEY_TEMPLATES,
    STARLIGHT_TEMPLATES,
};
pub use host_registry::{
    focus_spec_for_app, AgentHostSpec, HostCapabilities, HostDetectionSpec, HostRegistry,
    HostSetupSpec, WindowFocusSpec,
};
pub use observation::{
    board_priority_rank, build_session_board, can_cross_source_merge, describe_observed_sessions,
    infer_focus_hint, is_canonical_uuid, is_codex_thread_uuid, is_observation_project_name,
    is_observation_project_parent, is_valid_session_id, is_valid_source_or_profile_id,
    is_valid_test_ping_session_id, logical_observation_key, observation_project_parent,
    sanitize_observation_summary, session_location, session_progress_reply,
    validate_and_sanitize_event, validate_snapshot_input, FocusHintApp, ObservationEventKind,
    ObservationHost, ObservationPhase, ObservationValidationError, ObservedSession,
    SessionBoardRow, SessionBoardView, SessionFocusHint, SessionGrouping, SessionLocationDisplay,
    SessionObservationEventInput, SessionObservationSource, SessionSnapshotInput,
    SessionSnapshotRowInput, TestPingRateLimiter, FOCUS_HINT_APPS, HOOK_HOSTS, OBSERVATION_HOSTS,
    OBSERVATION_PHASES, TEST_PING_MAX_PER_MINUTE, TEST_PING_PREFIX, WATCHDOG_HOSTS,
};
pub use pet_pack::{
    is_safe_asset_path, is_valid_sha256_hex, pet_variant_for_pack, preferred_pack_order,
    resolve_pack_id, validate_pet_pack, validate_pet_pack_json, AssetManifest, AssetManifestEntry,
    ClipSource, PetAction, PetClip, PetPack, PetState, SpritesheetSource, StateAnimation,
    ValidatedPetPack, ValidationIssue, VideoAlphaSource, APPROVED_PACKS, DEFAULT_PACK_ID,
    EXPRESSION_STATES, MAX_FILES, MAX_FILE_BYTES, MAX_PATH_LENGTH, MAX_TOTAL_BYTES, PET_STATES,
    RETIRED_PACK_ID,
};
pub use reminder::{
    has_active_reminder_capacity, is_valid_local_time, is_valid_reminder_request_id, local_parts,
    local_time_to_utc, next_recurring_occurrence, normalize_agent_reminder_cancel_json,
    normalize_agent_reminder_json, normalize_agent_reminder_message,
    normalize_agent_reminder_reschedule_json, normalize_daily_reminder_cancel_json,
    normalize_daily_reminder_json, normalize_daily_reminder_reschedule_json,
    normalize_weekly_reminder_days, normalize_weekly_reminder_json,
    normalize_weekly_reminder_reschedule_json, parse_personal_intent, parse_reminder_time,
    todo_text, valid_date_only, valid_time_zone, AgentReminderCancelInput, AgentReminderInput,
    AgentReminderReceipt, AgentReminderRescheduleInput, AgentReminderSummary,
    DailyReminderCancelInput, DailyReminderInput, DailyReminderRescheduleInput, ListEntity,
    ListFilter, LocalDateTimeParts, NotificationQuotaWindow, PersonalIntent, PersonalReminder,
    PersonalTodo, RecurringCadence, RecurringOccurrence, ReminderStatus, TodoPatch,
    WeeklyReminderInput, WeeklyReminderRescheduleInput, ACTIVE_REMINDER_CAP,
    DEFAULT_MAX_NOTIFICATIONS_PER_HOUR, MAX_AGENT_REMINDER_DELAY_SECONDS,
    MAX_AGENT_REMINDER_LIST_ITEMS, MAX_AGENT_REMINDER_MESSAGE_LENGTH, MAX_DAILY_REMINDERS,
    MAX_DAILY_REMINDERS_PER_CLIENT, MAX_WEEKLY_REMINDERS, MAX_WEEKLY_REMINDERS_PER_CLIENT,
};
pub use routine::{
    is_morning_brief_hour, is_valid_break_minutes, AppearanceMode, DailyForecast,
    DesktopMotionMode, PetSize, RoutineChanges, RoutineFrequency, RoutineView, WeatherPlace,
    DESKTOP_MOTION_MODES, ROUTINE_BREAK_MINUTES,
};
pub use security::{
    can_admin_revoke, can_desktop_revoke, contains_control_or_bidi, has_any_scope, has_scope,
    is_control_or_bidi_char, is_sensitive_audit_key, is_valid_client_name, redact_for_audit,
    redact_json_value, sanitize_plain_text, strip_control_and_bidi, ClientPreset, ClientScope,
    ALL_SCOPES, EXTERNAL_SCOPES,
};
pub use traits::{
    utc_day_key, AuditCategory, AuditEvent, AuditKind, AuditSink, Clock, DailyQuotaConfig,
    DailyQuotaPolicy, FakeClock, MemoryAuditSink, MemoryQuotaLedger, NotificationOutcome,
    NotificationPayload, NotificationStatus, ProviderKind, QuotaDecision, QuotaKind, QuotaLedger,
    SystemNotifier, UsageProviderSpec,
};
pub use usage::{
    antigravity_period_text, builtin_usage_provider_specs, calculate_pace, clamp_used_percent,
    has_quota_ratio, infer_duration_minutes, is_window_expired, move_usage_provider,
    normalize_and_dedupe_windows, normalize_usage_provider_order, reorder_usage_provider,
    select_tightest_window, sort_windows_lowest_remaining_first, AgentUsageReason,
    AgentUsageSnapshot, AgentUsageStatus, AgentUsageView, AgentUsageWindow, FreshnessState,
    PaceMetrics, PaceStatus, ProviderReading, RawUsageWindowInput, UsageProviderConfigSummary,
    UsageProviderId, UsageRegion, API_USAGE_PROVIDERS, CLAUDE_CODE_USAGE_CLIENT,
    LOCAL_USAGE_PROVIDERS, OPENROUTER_SPEND_LABEL, USAGE_ORDER_STORAGE_KEY, USAGE_PROVIDERS,
    USAGE_STALE_AFTER_MS,
};
