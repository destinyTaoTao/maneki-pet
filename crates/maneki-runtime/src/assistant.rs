//! 助理服务：设置、快照/历史、无 LLM 确定性快捷指令、待办/提醒变更与两步清空（对标 `assistant-service.ts`）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use maneki_core::{
    is_valid_reminder_request_id, local_time_to_utc, parse_personal_intent, session_progress_reply,
    todo_text, valid_date_only, valid_time_zone, Clock, CompanionPreferences, ListEntity,
    ListFilter, PersonalIntent, PersonalReminder, PersonalTodo, ReminderStatus,
};
use maneki_protocol::{
    AssistantMessage, AssistantMessageRole, AssistantSessionsViewResponse, AssistantSettingsView,
    AssistantSnapshotResponse, WS_EVENT_ASSISTANT_CHANGED,
};
use maneki_storage::{kv_keys, AssistantMessageRecord, MutationCheck, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::clock::{detect_default_time_zone, format_local_datetime_zh, format_utc_millis};
use crate::companion::CompanionService;
use crate::error::ApiError;
use crate::events::EventFeed;
use crate::observations::SessionObservations;
use crate::reminders::{fingerprint_value, ReminderScheduler};

const DEFAULT_PERSONA: &str = "你是小招，一位简洁、可靠的桌面守夜人与本机提醒助手。";
const MAX_TODOS: usize = 200;
const CONFIRMATION_TTL_MS: i64 = 60_000;
const MAX_CONFIRMATIONS: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredAssistantSettings {
    pub schema_version: u32,
    pub version: u64,
    pub time_zone: String,
    pub persona: String,
}

impl StoredAssistantSettings {
    pub fn default_with_tz(default_tz: &str) -> Self {
        let tz = if valid_time_zone(default_tz) {
            default_tz.to_string()
        } else {
            detect_default_time_zone()
        };
        Self {
            schema_version: 1,
            version: 0,
            time_zone: tz,
            persona: DEFAULT_PERSONA.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
struct ClearConfirmation {
    client_id: String,
    scope: ClearScope,
    revision: u64,
    epoch: u64,
    expires_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ClearScope {
    History,
    Todos,
}

impl ClearScope {
    const fn as_str(self) -> &'static str {
        match self {
            Self::History => "history",
            Self::Todos => "todos",
        }
    }

    fn parse(raw: Option<&str>) -> Option<Self> {
        match raw {
            Some("history") => Some(Self::History),
            Some("todos") => Some(Self::Todos),
            _ => None,
        }
    }
}

/// 助理核心服务（共享 SQLite 单一拥有者）。
pub struct AssistantService {
    store: Arc<Mutex<SqliteStore>>,
    clock: Arc<dyn Clock>,
    feed: Arc<EventFeed>,
    observations: Arc<SessionObservations>,
    scheduler: Arc<ReminderScheduler>,
    default_time_zone: String,
    confirmations: Mutex<HashMap<String, ClearConfirmation>>,
    companion: Mutex<Option<Arc<CompanionService>>>,
}

impl AssistantService {
    pub fn new(
        store: Arc<Mutex<SqliteStore>>,
        clock: Arc<dyn Clock>,
        feed: Arc<EventFeed>,
        observations: Arc<SessionObservations>,
        scheduler: Arc<ReminderScheduler>,
        default_time_zone: Option<String>,
    ) -> Self {
        let tz = default_time_zone
            .filter(|z| valid_time_zone(z))
            .unwrap_or_else(detect_default_time_zone);
        Self {
            store,
            clock,
            feed,
            observations,
            scheduler,
            default_time_zone: tz,
            confirmations: Mutex::new(HashMap::new()),
            companion: Mutex::new(None),
        }
    }

    pub fn attach_companion(&self, companion: Arc<CompanionService>) {
        if let Ok(mut guard) = self.companion.lock() {
            *guard = Some(companion);
        }
    }

    fn companion(&self) -> Option<Arc<CompanionService>> {
        self.companion.lock().ok().and_then(|g| g.clone())
    }

    pub fn read_settings_from_store(&self, store: &SqliteStore) -> Result<StoredAssistantSettings, ApiError> {
        let Some(raw) = store.kv_get(kv_keys::ASSISTANT_SETTINGS)? else {
            return Ok(StoredAssistantSettings::default_with_tz(
                &self.default_time_zone,
            ));
        };
        let parsed: StoredAssistantSettings =
            serde_json::from_str(&raw).map_err(|_| ApiError::service_unavailable("settings_invalid"))?;
        if parsed.schema_version != 1
            || !valid_time_zone(&parsed.time_zone)
            || parsed.persona.encode_utf16().count() > 500
        {
            return Err(ApiError::service_unavailable("settings_invalid"));
        }
        Ok(parsed)
    }

    pub fn current_time_zone(&self) -> Result<String, ApiError> {
        let store = self.store.lock().expect("sqlite mutex poisoned");
        Ok(self.read_settings_from_store(&store)?.time_zone)
    }

    /// `GET /v1/assistant/settings`
    pub fn settings_view(&self) -> Result<AssistantSettingsView, ApiError> {
        let store = self.store.lock().expect("sqlite mutex poisoned");
        let s = self.read_settings_from_store(&store)?;
        let companion_prefs = store.get_companion_preferences().ok().flatten();
        Ok(AssistantSettingsView {
            schema_version: s.schema_version,
            version: s.version,
            time_zone: s.time_zone,
            persona: s.persona,
            companion: companion_prefs,
        })
    }

    /// `PUT /v1/assistant/settings`
    pub fn update_settings(&self, body: &Map<String, Value>) -> Result<AssistantSettingsView, ApiError> {
        let (view, revision) = {
            let store = self.store.lock().expect("sqlite mutex poisoned");
            let mut api_err: Option<ApiError> = None;
            let res = store.with_immediate_transaction(|tx| {
                let current = match self.read_settings_from_store(tx) {
                    Ok(s) => s,
                    Err(e) => {
                        api_err = Some(e);
                        return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                    }
                };
                if body.get("version").and_then(Value::as_u64) != Some(current.version) {
                    api_err = Some(ApiError::conflict("settings_version_conflict"));
                    return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                }
                let time_zone = match body.get("timeZone") {
                    None => current.time_zone.clone(),
                    Some(v) => match v.as_str() {
                        Some(z) if valid_time_zone(z) => z.to_string(),
                        _ => {
                            api_err = Some(ApiError::bad_request("timezone_invalid"));
                            return Err(maneki_storage::StorageError::InvalidConfig(
                                "abort".into(),
                            ));
                        }
                    },
                };
                let persona = match body.get("persona") {
                    None => current.persona.clone(),
                    Some(v) => match v.as_str() {
                        Some(p) if p.encode_utf16().count() <= 500 => p.to_string(),
                        _ => {
                            api_err = Some(ApiError::bad_request("persona_invalid"));
                            return Err(maneki_storage::StorageError::InvalidConfig(
                                "abort".into(),
                            ));
                        }
                    },
                };

                if let Some(comp_val) = body.get("companion") {
                    let Some(comp_obj) = comp_val.as_object() else {
                        api_err = Some(ApiError::bad_request("companion_settings_invalid"));
                        return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                    };
                    let cur_prefs = tx.get_companion_preferences()?.unwrap_or_default();
                    let murmur_enabled = match comp_obj.get("murmurEnabled") {
                        None => cur_prefs.murmur_enabled,
                        Some(v) => match v.as_bool() {
                            Some(b) => b,
                            None => {
                                api_err = Some(ApiError::bad_request("companion_settings_invalid"));
                                return Err(maneki_storage::StorageError::InvalidConfig(
                                    "abort".into(),
                                ));
                            }
                        },
                    };
                    let murmur_snoozed_until = match comp_obj.get("murmurSnoozedUntil") {
                        None => cur_prefs.murmur_snoozed_until,
                        Some(Value::Null) => None,
                        Some(v) => match v.as_i64() {
                            Some(ts) if ts >= 0 => Some(ts),
                            _ => {
                                api_err = Some(ApiError::bad_request("companion_settings_invalid"));
                                return Err(maneki_storage::StorageError::InvalidConfig(
                                    "abort".into(),
                                ));
                            }
                        },
                    };
                    tx.set_companion_preferences(&CompanionPreferences {
                        murmur_enabled,
                        murmur_snoozed_until,
                    })?;
                }

                let next = StoredAssistantSettings {
                    schema_version: 1,
                    version: current.version.saturating_add(1),
                    time_zone,
                    persona,
                };
                tx.kv_set_json(kv_keys::ASSISTANT_SETTINGS, &next)?;
                let rev = tx.bump_assistant_revision()?;
                let companion_prefs = tx.get_companion_preferences().ok().flatten();
                Ok((
                    AssistantSettingsView {
                        schema_version: next.schema_version,
                        version: next.version,
                        time_zone: next.time_zone,
                        persona: next.persona,
                        companion: companion_prefs,
                    },
                    rev,
                ))
            });
            if let Some(e) = api_err {
                return Err(e);
            }
            res?
        };

        self.notify_changed(revision);
        if let Some(comp) = self.companion() {
            comp.policy_changed();
        }
        Ok(view)
    }

    /// `GET /v1/assistant/snapshot?view=sessions`
    pub fn session_snapshot(&self) -> AssistantSessionsViewResponse {
        AssistantSessionsViewResponse {
            observation_report: self.observations.latest_report(),
            observations: Some(self.observations.snapshot()),
        }
    }

    /// `GET /v1/assistant/snapshot`
    pub fn full_snapshot(&self) -> Result<AssistantSnapshotResponse, ApiError> {
        let sessions = self.session_snapshot();
        let store = self.store.lock().expect("sqlite mutex poisoned");
        let s = self.read_settings_from_store(&store)?;
        let companion_prefs = store.get_companion_preferences().ok().flatten();
        let revision = store.assistant_revision()?;
        let epoch = store.assistant_epoch()?;
        let todos = store.list_todos(MAX_TODOS)?;
        let reminders = store.list_reminders()?;
        let messages = store
            .list_messages(None, 24)?
            .into_iter()
            .map(convert_message)
            .collect();
        Ok(AssistantSnapshotResponse {
            revision,
            epoch,
            settings: AssistantSettingsView {
                schema_version: s.schema_version,
                version: s.version,
                time_zone: s.time_zone,
                persona: s.persona,
                companion: companion_prefs,
            },
            todos,
            reminders,
            messages,
            observation_report: sessions.observation_report,
            observations: sessions.observations,
        })
    }

    /// `GET /v1/assistant/history?before=`
    pub fn history(&self, before: Option<i64>) -> Result<Value, ApiError> {
        if let Some(b) = before {
            if b < 1 {
                return Err(ApiError::bad_request("cursor_invalid"));
            }
        }
        let store = self.store.lock().expect("sqlite mutex poisoned");
        let messages: Vec<AssistantMessage> = store
            .list_messages(before, 24)?
            .into_iter()
            .map(convert_message)
            .collect();
        Ok(json!({ "messages": messages }))
    }

    /// `POST /v1/assistant/chat`（零 LLM 确定性快捷指令）
    pub fn submit_chat(&self, client_id: &str, body: &Map<String, Value>) -> Result<Value, ApiError> {
        let req_id = body
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_valid_reminder_request_id(s))
            .ok_or_else(|| ApiError::bad_request("request_id_invalid"))?;
        let raw_text = body
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 512)
            .ok_or_else(|| ApiError::bad_request("text_invalid"))?;

        let hash = fingerprint_value(&json!({ "text": raw_text }));

        // 幂等重放检查
        {
            let store = self.store.lock().expect("sqlite mutex poisoned");
            if let Some(existing) = store.get_request(client_id, req_id)? {
                if existing.hash != hash {
                    return Err(ApiError::conflict("request_id_conflict"));
                }
                let reply = existing
                    .reply_seq
                    .and_then(|seq| store.get_message(seq).ok().flatten())
                    .map(convert_message);
                return Ok(json!({
                    "requestId": req_id,
                    "status": existing.status,
                    "reply": reply,
                }));
            }
        }

        let reply_text = self.execute_quick_command(client_id, req_id, raw_text)?;
        let now_iso = format_utc_millis(self.clock.wall_utc_ms());

        let (reply, revision) = {
            let store = self.store.lock().expect("sqlite mutex poisoned");
            store.with_immediate_transaction(|tx| {
                let user_seq = tx.append_message("user", raw_text, &now_iso)?;
                tx.create_request(client_id, req_id, &hash, user_seq)?;
                let reply_seq = tx.append_message("assistant", &reply_text, &now_iso)?;
                tx.settle_request(client_id, req_id, "completed", Some(reply_seq), None)?;
                let rev = tx.bump_assistant_revision()?;
                let msg = tx.get_message(reply_seq)?.map(convert_message);
                Ok((msg, rev))
            })?
        };

        self.notify_changed(revision);
        Ok(json!({
            "requestId": req_id,
            "status": "completed",
            "reply": reply,
        }))
    }

    /// `GET /v1/assistant/chat/{requestId}`
    pub fn get_chat_request(&self, client_id: &str, req_id: &str) -> Result<Value, ApiError> {
        if !is_valid_reminder_request_id(req_id) {
            return Err(ApiError::bad_request("request_id_invalid"));
        }
        let store = self.store.lock().expect("sqlite mutex poisoned");
        let row = store
            .get_request(client_id, req_id)?
            .ok_or_else(|| ApiError::not_found("request_not_found"))?;
        let reply = row
            .reply_seq
            .and_then(|seq| store.get_message(seq).ok().flatten())
            .map(convert_message);
        Ok(json!({
            "requestId": row.request_id,
            "status": row.status,
            "code": row.code,
            "reply": reply,
        }))
    }

    fn execute_quick_command(
        &self,
        client_id: &str,
        req_id: &str,
        input: &str,
    ) -> Result<String, ApiError> {
        let obs = self.observations.snapshot();
        if let Some(progress) = session_progress_reply(input, &obs) {
            return Ok(progress);
        }
        let tz = self.current_time_zone()?;
        let now = self.clock.wall_utc_ms();
        match parse_personal_intent(input, now, &tz) {
            PersonalIntent::Todo { title, due_date } => {
                let mut m = Map::new();
                m.insert("requestId".into(), json!(format!("{req_id}-todo")));
                m.insert("action".into(), json!("todo.create"));
                m.insert("title".into(), json!(title));
                if let Some(ref d) = due_date {
                    m.insert("dueDate".into(), json!(d));
                }
                let _ = self.apply_mutation(client_id, &m)?;
                Ok(match due_date {
                    Some(d) => format!("已记录待办：「{title}」（截止 {d}）。"),
                    None => format!("已记录待办：「{title}」。"),
                })
            }
            PersonalIntent::Reminder { message, remind_at } => {
                let mut m = Map::new();
                m.insert("requestId".into(), json!(format!("{req_id}-rem")));
                m.insert("action".into(), json!("reminder.create"));
                m.insert("message".into(), json!(message));
                m.insert("remindAt".into(), json!(remind_at));
                let _ = self.apply_mutation(client_id, &m)?;
                let formatted = format_local_datetime_zh(remind_at, &tz);
                Ok(format!("已安排提醒：「{message}」（{formatted}）。"))
            }
            PersonalIntent::List { entity, filter } => {
                let store = self.store.lock().expect("sqlite mutex poisoned");
                if entity == ListEntity::Todo {
                    let items: Vec<PersonalTodo> = store
                        .list_todos(MAX_TODOS)?
                        .into_iter()
                        .filter(|item| match filter {
                            ListFilter::Completed => item.completed,
                            ListFilter::Open | ListFilter::TodayOpen => !item.completed,
                            _ => true,
                        })
                        .collect();
                    if items.is_empty() {
                        return Ok("当前没有符合条件的待办。".to_string());
                    }
                    let lines: Vec<String> = items
                        .iter()
                        .take(15)
                        .map(|item| {
                            let mark = if item.completed { "x" } else { " " };
                            match &item.due_date {
                                Some(d) => format!("- [{mark}] {}（{d}）", item.title),
                                None => format!("- [{mark}] {}", item.title),
                            }
                        })
                        .collect();
                    return Ok(lines.join("\n"));
                }
                let reminders = store.due_reminders(i64::MAX)?;
                if reminders.is_empty() {
                    return Ok("当前没有待触发的提醒。".to_string());
                }
                let lines: Vec<String> = reminders
                    .iter()
                    .take(15)
                    .map(|r| {
                        format!(
                            "- {}（{}）",
                            r.message,
                            format_local_datetime_zh(r.remind_at, &r.time_zone)
                        )
                    })
                    .collect();
                Ok(lines.join("\n"))
            }
            PersonalIntent::Complete { title } => {
                let matches: Vec<PersonalTodo> = {
                    let store = self.store.lock().expect("sqlite mutex poisoned");
                    store
                        .list_todos(MAX_TODOS)?
                        .into_iter()
                        .filter(|t| !t.completed && t.title.contains(&title))
                        .collect()
                };
                if matches.len() != 1 {
                    return Ok(if matches.is_empty() {
                        "未找到对应的待办。".to_string()
                    } else {
                        "找到多条同名待办，请在面板里直接勾选。".to_string()
                    });
                }
                let target = &matches[0];
                let mut m = Map::new();
                m.insert("requestId".into(), json!(format!("{req_id}-done")));
                m.insert("action".into(), json!("todo.update"));
                m.insert("id".into(), json!(target.id));
                m.insert("version".into(), json!(target.version));
                m.insert("completed".into(), json!(true));
                let _ = self.apply_mutation(client_id, &m)?;
                Ok(format!("已完成待办：「{}」。", target.title))
            }
            PersonalIntent::Delete { title } => {
                let matches: Vec<PersonalTodo> = {
                    let store = self.store.lock().expect("sqlite mutex poisoned");
                    store
                        .list_todos(MAX_TODOS)?
                        .into_iter()
                        .filter(|t| t.title.contains(&title))
                        .collect()
                };
                if matches.len() != 1 {
                    return Ok(if matches.is_empty() {
                        "未找到对应的待办。".to_string()
                    } else {
                        "找到多条同名待办，请在面板里确认删除。".to_string()
                    });
                }
                let target = &matches[0];
                let mut m = Map::new();
                m.insert("requestId".into(), json!(format!("{req_id}-del")));
                m.insert("action".into(), json!("todo.delete"));
                m.insert("id".into(), json!(target.id));
                m.insert("version".into(), json!(target.version));
                let _ = self.apply_mutation(client_id, &m)?;
                Ok(format!("已删除待办：「{}」。", target.title))
            }
            PersonalIntent::ReminderCancel { title } => {
                let matches: Vec<PersonalReminder> = {
                    let store = self.store.lock().expect("sqlite mutex poisoned");
                    store
                        .due_reminders(i64::MAX)?
                        .into_iter()
                        .filter(|r| r.message.contains(&title))
                        .collect()
                };
                if matches.len() != 1 {
                    return Ok(if matches.is_empty() {
                        "未找到对应的待触发提醒。".to_string()
                    } else {
                        "找到多条同名提醒，请在面板里确认取消。".to_string()
                    });
                }
                let target = &matches[0];
                let mut m = Map::new();
                m.insert("requestId".into(), json!(format!("{req_id}-rcancel")));
                m.insert("action".into(), json!("reminder.delete"));
                m.insert("id".into(), json!(target.id));
                m.insert("version".into(), json!(target.version));
                let _ = self.apply_mutation(client_id, &m)?;
                Ok(format!("已取消提醒：「{}」。", target.message))
            }
            PersonalIntent::Clarify { text, .. } => Ok(text),
            _ => Ok("我是守夜人与提醒助手（无内置大模型）。可以输入：「半小时后提醒我休息」、「待办：明天交周报」、「哪个会话在等我」或「查看会话进度」；深度对话请交给你的 Bot 或编程 Agent。".to_string()),
        }
    }

    /// `POST /v1/assistant/mutations`
    pub fn apply_mutation(
        &self,
        client_id: &str,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        let req_id = body
            .get("requestId")
            .and_then(Value::as_str)
            .filter(|s| is_valid_reminder_request_id(s))
            .ok_or_else(|| ApiError::bad_request("request_id_invalid"))?;
        let action = body
            .get("action")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad_request("mutation_invalid"))?;

        let hash = fingerprint_value(&Value::Object(body.clone()));
        let now = self.clock.wall_utc_ms();

        // 幂等重放快速检查
        {
            let store = self.store.lock().expect("sqlite mutex poisoned");
            match store.check_mutation(client_id, req_id, &hash)? {
                MutationCheck::Conflict => return Err(ApiError::conflict("request_id_conflict")),
                MutationCheck::Replay { result } => {
                    return serde_json::from_str(&result)
                        .map_err(|_| ApiError::service_unavailable("storage_unavailable"));
                }
                MutationCheck::New => {}
            }
        }

        if action == "companion.snooze" {
            if body.len() != 3 {
                return Err(ApiError::bad_request("mutation_invalid"));
            }
            let expected_version = body
                .get("version")
                .and_then(Value::as_u64)
                .ok_or_else(|| ApiError::bad_request("mutation_invalid"))?;

            let (out, revision) = {
                let store = self.store.lock().expect("sqlite mutex poisoned");
                let mut api_err: Option<ApiError> = None;
                let res = store.with_immediate_transaction(|tx| {
                    let mut settings = match self.read_settings_from_store(tx) {
                        Ok(s) => s,
                        Err(e) => {
                            api_err = Some(e);
                            return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                        }
                    };
                    if settings.version != expected_version {
                        api_err = Some(ApiError::conflict("settings_conflict"));
                        return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                    }
                    let prefs = tx.get_companion_preferences()?.unwrap_or_default();
                    let snoozed_until = maneki_core::snooze_two_hours_until(now);
                    tx.set_companion_preferences(&CompanionPreferences {
                        murmur_enabled: prefs.murmur_enabled,
                        murmur_snoozed_until: Some(snoozed_until),
                    })?;
                    settings.version = settings.version.saturating_add(1);
                    tx.kv_set_json(kv_keys::ASSISTANT_SETTINGS, &settings)?;
                    let out = json!({
                        "murmurSnoozedUntil": snoozed_until,
                        "settingsVersion": settings.version,
                    });
                    tx.remember_mutation(client_id, req_id, &hash, &out.to_string())?;
                    let rev = tx.bump_assistant_revision()?;
                    Ok((out, rev))
                });
                if let Some(e) = api_err {
                    return Err(e);
                }
                res?
            };
            self.notify_changed(revision);
            if let Some(comp) = self.companion() {
                comp.policy_changed();
            }
            return Ok(out);
        }

        let allowed_actions = [
            "todo.create",
            "todo.update",
            "todo.delete",
            "reminder.create",
            "reminder.update",
            "reminder.delete",
            "reminder.ack",
            "reminder.retry",
        ];
        if !allowed_actions.contains(&action) {
            return Err(ApiError::bad_request("mutation_invalid"));
        }
        let allowed_keys = [
            "requestId",
            "action",
            "id",
            "version",
            "title",
            "notes",
            "dueDate",
            "completed",
            "message",
            "todoId",
            "remindLocal",
            "remindAt",
        ];
        if body.keys().any(|k| !allowed_keys.contains(&k.as_str())) {
            return Err(ApiError::bad_request("mutation_invalid"));
        }
        if matches!(action, "reminder.ack" | "reminder.retry")
            && body
                .keys()
                .any(|k| !matches!(k.as_str(), "requestId" | "action" | "id" | "version"))
        {
            return Err(ApiError::bad_request("mutation_invalid"));
        }

        let (out, revision) = {
            let store = self.store.lock().expect("sqlite mutex poisoned");
            let mut api_err: Option<ApiError> = None;
            let tx_res = store.with_immediate_transaction(|tx| {
                let settings = match self.read_settings_from_store(tx) {
                    Ok(s) => s,
                    Err(e) => {
                        api_err = Some(e);
                        return Err(maneki_storage::StorageError::InvalidConfig("abort".into()));
                    }
                };
                let out = if action.starts_with("todo.") {
                    match apply_todo_mutation(tx, action, body, now, &settings.time_zone) {
                        Ok(v) => v,
                        Err(e) => {
                            api_err = Some(e);
                            return Err(maneki_storage::StorageError::InvalidConfig(
                                "abort".into(),
                            ));
                        }
                    }
                } else {
                    match apply_reminder_mutation(tx, action, body, now, &settings.time_zone) {
                        Ok(v) => v,
                        Err(e) => {
                            api_err = Some(e);
                            return Err(maneki_storage::StorageError::InvalidConfig(
                                "abort".into(),
                            ));
                        }
                    }
                };
                tx.remember_mutation(client_id, req_id, &hash, &out.to_string())?;
                let rev = tx.bump_assistant_revision()?;
                Ok((out, rev))
            });
            if let Some(e) = api_err {
                return Err(e);
            }
            tx_res?
        };

        self.notify_changed(revision);
        Ok(out)
    }

    /// `POST /v1/assistant/clear/preview`
    pub fn preview_clear(
        &self,
        client_id: &str,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        let scope = ClearScope::parse(body.get("scope").and_then(Value::as_str))
            .ok_or_else(|| ApiError::bad_request("clear_scope_invalid"))?;
        let now = self.clock.wall_utc_ms();

        let (revision, epoch, count) = {
            let store = self.store.lock().expect("sqlite mutex poisoned");
            let rev = store.assistant_revision()?;
            let ep = store.assistant_epoch()?;
            let cnt = match scope {
                ClearScope::Todos => store.list_todos(MAX_TODOS)?.len() as u64,
                ClearScope::History => store.message_count()?,
            };
            (rev, ep, cnt)
        };

        let mut map = self.confirmations.lock().expect("confirmations mutex poisoned");
        map.retain(|_, v| v.expires_at >= now);
        if map.len() >= MAX_CONFIRMATIONS {
            return Err(ApiError::too_many_requests("confirmation_limit"));
        }
        let confirmation_id = Uuid::new_v4().to_string();
        let expires_at = now.saturating_add(CONFIRMATION_TTL_MS);
        map.insert(
            confirmation_id.clone(),
            ClearConfirmation {
                client_id: client_id.to_string(),
                scope,
                revision,
                epoch,
                expires_at,
            },
        );
        Ok(json!({
            "confirmationId": confirmation_id,
            "scope": scope.as_str(),
            "count": count,
            "expiresAt": expires_at,
        }))
    }

    /// `POST /v1/assistant/clear`
    pub fn execute_clear(
        &self,
        client_id: &str,
        body: &Map<String, Value>,
    ) -> Result<Value, ApiError> {
        let id = body
            .get("confirmationId")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad_request("confirmation_invalid"))?;
        let now = self.clock.wall_utc_ms();

        let confirmation = {
            let mut map = self.confirmations.lock().expect("confirmations mutex poisoned");
            map.remove(id)
        };
        let Some(conf) = confirmation else {
            return Err(ApiError::conflict("confirmation_expired"));
        };
        if conf.client_id != client_id || conf.expires_at < now {
            return Err(ApiError::conflict("confirmation_expired"));
        }

        let (revision, epoch) = {
            let store = self.store.lock().expect("sqlite mutex poisoned");
            if conf.revision != store.assistant_revision()?
                || conf.epoch != store.assistant_epoch()?
            {
                return Err(ApiError::conflict("state_changed"));
            }
            match conf.scope {
                ClearScope::Todos => {
                    store.with_immediate_transaction(|tx| {
                        tx.clear_todos()?;
                        Ok(())
                    })?;
                }
                ClearScope::History => {
                    store.clear_history()?;
                }
            }
            (store.assistant_revision()?, store.assistant_epoch()?)
        };

        if conf.scope == ClearScope::History {
            if let Some(comp) = self.companion() {
                comp.history_cleared();
            }
        }
        self.notify_changed(revision);
        Ok(json!({
            "cleared": conf.scope.as_str(),
            "revision": revision,
            "epoch": epoch,
        }))
    }

    fn notify_changed(&self, revision: u64) {
        self.feed
            .publish(WS_EVENT_ASSISTANT_CHANGED, json!({ "revision": revision }));
        self.scheduler.wake();
    }
}

fn apply_todo_mutation(
    tx: &SqliteStore,
    action: &str,
    body: &Map<String, Value>,
    now_ms: i64,
    time_zone: &str,
) -> Result<Value, ApiError> {
    let creating = action == "todo.create";
    let current = if creating {
        None
    } else {
        let id = body
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad_request("mutation_invalid"))?;
        Some(
            tx.get_todo(id)?
                .ok_or_else(|| ApiError::not_found("todo_not_found"))?,
        )
    };
    if let Some(ref cur) = current {
        if body.get("version").and_then(Value::as_u64) != Some(cur.version) {
            return Err(ApiError::conflict("version_conflict"));
        }
    }
    if action == "todo.delete" {
        let cur = current.expect("todo exists");
        tx.delete_todo(&cur.id)?;
        return Ok(json!({ "todoId": cur.id, "deleted": true }));
    }
    if creating && tx.list_todos(MAX_TODOS)?.len() >= MAX_TODOS {
        return Err(ApiError::conflict("todo_limit"));
    }

    let raw_title = match body.get("title") {
        Some(v) => v
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 200)
            .ok_or_else(|| ApiError::bad_request("text_invalid"))?
            .to_string(),
        None => current
            .as_ref()
            .map(|c| c.title.clone())
            .ok_or_else(|| ApiError::bad_request("text_invalid"))?,
    };
    let (parsed_title, parsed_due) = todo_text(&raw_title, now_ms, time_zone);
    let final_title = parsed_title.trim().to_string();
    if final_title.is_empty() || final_title.encode_utf16().count() > 200 {
        return Err(ApiError::bad_request("text_invalid"));
    }

    let due_date = match body.get("dueDate") {
        None => current
            .as_ref()
            .and_then(|c| c.due_date.clone())
            .or(parsed_due),
        Some(Value::Null) => None,
        Some(v) => match v.as_str() {
            Some("") => None,
            Some(s) if valid_date_only(s) => Some(s.to_string()),
            _ => return Err(ApiError::bad_request("date_invalid")),
        },
    };
    let notes = match body.get("notes") {
        None => current
            .as_ref()
            .map(|c| c.notes.clone())
            .unwrap_or_default(),
        Some(v) => v
            .as_str()
            .filter(|s| s.encode_utf16().count() <= 2000)
            .ok_or_else(|| ApiError::bad_request("mutation_invalid"))?
            .to_string(),
    };
    let completed = match body.get("completed") {
        None => current.as_ref().is_some_and(|c| c.completed),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| ApiError::bad_request("mutation_invalid"))?,
    };

    let now_iso = format_utc_millis(now_ms);
    let item = PersonalTodo {
        id: current
            .as_ref()
            .map(|c| c.id.clone())
            .unwrap_or_else(|| Uuid::new_v4().to_string()),
        title: final_title,
        notes,
        due_date,
        completed,
        version: current.as_ref().map_or(0, |c| c.version).saturating_add(1),
        created_at: current
            .as_ref()
            .map(|c| c.created_at.clone())
            .unwrap_or_else(|| now_iso.clone()),
        updated_at: now_iso,
    };
    tx.save_todo(&item)?;
    Ok(json!({ "todoId": item.id }))
}

fn apply_reminder_mutation(
    tx: &SqliteStore,
    action: &str,
    body: &Map<String, Value>,
    now_ms: i64,
    time_zone: &str,
) -> Result<Value, ApiError> {
    let creating = action == "reminder.create";
    let current = if creating {
        None
    } else {
        let id = body
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| ApiError::bad_request("mutation_invalid"))?;
        Some(
            tx.get_reminder(id)?
                .ok_or_else(|| ApiError::not_found("reminder_not_found"))?,
        )
    };
    if let Some(ref cur) = current {
        if body.get("version").and_then(Value::as_u64) != Some(cur.version) {
            return Err(ApiError::conflict("version_conflict"));
        }
    }

    match action {
        "reminder.delete" => {
            let cur = current.expect("reminder exists");
            tx.delete_reminder(&cur.id)?;
            Ok(json!({ "reminderId": cur.id, "deleted": true }))
        }
        "reminder.ack" => {
            let cur = current.expect("reminder exists");
            if !matches!(cur.status, ReminderStatus::Accepted | ReminderStatus::Failed) {
                return Err(ApiError::conflict("reminder_not_delivered"));
            }
            let seen_at = cur.seen_at.unwrap_or(now_ms);
            let _ = tx.acknowledge_reminder(&cur.id, seen_at)?;
            Ok(json!({ "reminderId": cur.id, "seenAt": seen_at }))
        }
        "reminder.retry" => {
            let cur = current.expect("reminder exists");
            if cur.status != ReminderStatus::Failed {
                return Err(ApiError::conflict("reminder_not_failed"));
            }
            if let Some(ref tid) = cur.todo_id {
                let todo = tx.get_todo(tid)?;
                if todo.map_or(true, |t| t.completed) {
                    return Err(ApiError::conflict("todo_unavailable"));
                }
            }
            tx.require_reminder_slot()?;
            // 事务内直接以 save_reminder 恢复 pending（避免嵌套 BEGIN IMMEDIATE）
            let retried = PersonalReminder {
                status: ReminderStatus::Pending,
                code: None,
                seen_at: None,
                version: cur.version.saturating_add(1),
                ..cur.clone()
            };
            tx.save_reminder(&retried)?;
            Ok(json!({ "reminderId": cur.id, "retried": true }))
        }
        _ => {
            // reminder.create | reminder.update
            if let Some(ref cur) = current {
                if cur.status != ReminderStatus::Pending {
                    return Err(ApiError::conflict("reminder_not_pending"));
                }
            } else {
                tx.require_reminder_slot()?;
            }

            let todo_id = current.as_ref().and_then(|c| c.todo_id.clone()).or_else(|| {
                body.get("todoId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            });
            if let Some(ref tid) = todo_id {
                let todo = tx.get_todo(tid)?;
                if todo.map_or(true, |t| t.completed) {
                    return Err(ApiError::conflict("todo_unavailable"));
                }
                if creating && tx.has_reminder_for_todo(tid)? {
                    return Err(ApiError::conflict("reminder_already_linked"));
                }
            }

            if body.contains_key("remindAt") && body.contains_key("remindLocal") {
                return Err(ApiError::bad_request("time_invalid"));
            }
            let remind_at = if let Some(local_v) = body.get("remindLocal") {
                let s = local_v
                    .as_str()
                    .ok_or_else(|| ApiError::bad_request("future_time_required"))?;
                local_time_to_utc(s, time_zone)
            } else if let Some(at_v) = body.get("remindAt") {
                at_v.as_i64()
            } else {
                current.as_ref().map(|c| c.remind_at)
            };

            let max_future = now_ms.saturating_add(366 * 86_400_000);
            let Some(remind_at) = remind_at else {
                return Err(ApiError::bad_request("future_time_required"));
            };
            if remind_at <= now_ms || remind_at > max_future {
                return Err(ApiError::bad_request("future_time_required"));
            }

            let message = match body.get("message") {
                Some(v) => v
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && s.encode_utf16().count() <= 512)
                    .ok_or_else(|| ApiError::bad_request("text_invalid"))?
                    .to_string(),
                None => current
                    .as_ref()
                    .map(|c| c.message.clone())
                    .ok_or_else(|| ApiError::bad_request("text_invalid"))?,
            };

            let item = PersonalReminder {
                id: current
                    .as_ref()
                    .map(|c| c.id.clone())
                    .unwrap_or_else(|| Uuid::new_v4().to_string()),
                todo_id,
                message,
                remind_at,
                time_zone: time_zone.to_string(),
                status: ReminderStatus::Pending,
                attempts: current.as_ref().map_or(0, |c| c.attempts),
                code: None,
                version: current.as_ref().map_or(0, |c| c.version).saturating_add(1),
                seen_at: None,
                latest_delivery: None,
            };
            tx.save_reminder(&item)?;
            Ok(json!({ "reminderId": item.id }))
        }
    }
}

fn convert_message(rec: AssistantMessageRecord) -> AssistantMessage {
    AssistantMessage {
        seq: rec.seq.max(0) as u64,
        role: if rec.role == "user" {
            AssistantMessageRole::User
        } else {
            AssistantMessageRole::Assistant
        },
        text: rec.text,
        created_at: rec.created_at,
        companion_reference: None,
        companion_reference_unavailable: None,
    }
}
