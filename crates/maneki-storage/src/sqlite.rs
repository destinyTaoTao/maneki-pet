//! SQLite v6 单一拥有者仓库（严格保持与 alpha.8 / alpha.10 `runtime.db` 100% 兼容）。
//!
//! 关键不变量（见 `docs/architecture.md §7、§10.2、§10.4`）：
//! - 拒绝打开架构版本 `> 6` 的数据库（不修改原文件、不切换日志模式）；
//! - 升级或初始化已有非空 `< 6` 文件库前，先创建原子备份 `<dbPath>.bak-<cur>`；
//! - 所有待执行的 v1→v6 建表、变更与版本记录在单个 `BEGIN IMMEDIATE` 事务内原子提交；
//! - 完整保留全部 12 张 v6 表与 `assistant_reminders_due(status, remind_at)` 索引；
//! - 审计写入与查询双层脱敏，绝不将密钥、令牌、绝对路径或正文落盘或返回给桌面。

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::DateTime;
use rusqlite::{backup::Backup, params, Connection, OptionalExtension};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use maneki_core::{
    is_canonical_uuid, is_valid_reminder_request_id, redact_for_audit, redact_json_value,
    AgentReminderReceipt, AgentReminderSummary, AuditCategory, AuditEvent, AuditKind, BriefingTodo,
    ClientScope, CompanionBudget, CompanionPreferences, PersonalReminder, PersonalTodo,
    QuotaLedger, ReminderStatus, ACTIVE_REMINDER_CAP, MAX_AGENT_REMINDER_LIST_ITEMS,
};

use crate::error::{StorageError, StorageResult};
use crate::files::{format_utc_millis, now_rfc3339};

/// 支持的 SQLite 数据库架构版本。
pub const SQLITE_SCHEMA_VERSION: u32 = 6;

/// 默认审计事件保留条数上限（按自增 ID 保留最新 5,000 条）。
pub const DEFAULT_AUDIT_RETENTION_ROWS: usize = 5_000;

/// 桌面快照单次提醒历史上限（与 `packages/runtime/src/assistant-store.ts` 一致）。
pub const MAX_REMINDER_HISTORY: usize = 200;

/// 默认待办列表查询上限。
pub const DEFAULT_TODO_LIMIT: usize = 200;

/// 全部 12 张 SQLite v6 兼容表名称常量（便于测试与诊断核验）。
pub const SQLITE_V6_TABLES: &[&str] = &[
    "schema_migrations",
    "clients",
    "audit_events",
    "quota_usage",
    "runtime_kv",
    "broker_tasks",
    "assistant_todos",
    "assistant_reminders",
    "assistant_messages",
    "assistant_requests",
    "assistant_mutations",
    "assistant_voice_requests",
];

/// v2 兼容 `runtime_kv` 规范化键名常量（100% 保持原键名）。
pub mod kv_keys {
    pub const INSTANCE_ID: &str = "instanceId";
    pub const DND: &str = "dnd";

    pub const ASSISTANT_SETTINGS: &str = "assistant.settings";
    pub const ASSISTANT_EPOCH: &str = "assistant.epoch";
    pub const ASSISTANT_REVISION: &str = "assistant.revision";
    pub const ASSISTANT_SUMMARY: &str = "assistant.summary";
    pub const ASSISTANT_LAST_REMINDER_BATCH: &str = "assistant.lastReminderBatch";
    pub const ASSISTANT_ROUTINE: &str = "assistant.routine.v1";

    pub const COMPANION_PREFERENCES: &str = "assistant.companion.preferences";
    pub const COMPANION_BUDGET: &str = "assistant.companion.budget";
    pub const COMPANION_REFERENCE_PREFIX: &str = "assistant.companion.reference.";

    pub const DAILY_REMINDERS: &str = "assistant.dailyReminders.v1";
    pub const DAILY_REMINDER_VERSIONS: &str = "assistant.dailyReminderVersions.v1";
    pub const WEEKDAY_REMINDERS: &str = "assistant.weekdayReminders.v1";
    pub const WEEKDAY_REMINDER_VERSIONS: &str = "assistant.weekdayReminderVersions.v1";
    pub const WEEKLY_REMINDERS: &str = "assistant.weeklyReminders.v1";
    pub const WEEKLY_REMINDER_VERSIONS: &str = "assistant.weeklyReminderVersions.v1";
    pub const WEEKLY_REMINDER_DATE_FLOORS: &str = "assistant.weeklyReminderDateFloors.v1";

    pub fn reminder_creation_quota(client_id: &str) -> String {
        format!("assistant.reminderCreationQuota.{client_id}")
    }

    pub fn reminder_reschedule_quota(client_id: &str) -> String {
        format!("assistant.reminderRescheduleQuota.{client_id}")
    }

    pub fn daily_reminder_creation_quota(client_id: &str) -> String {
        format!("assistant.dailyReminderCreationQuota.v1.{client_id}")
    }

    pub fn daily_reminder_reschedule_quota(client_id: &str) -> String {
        format!("assistant.dailyReminderRescheduleQuota.v1.{client_id}")
    }

    pub fn companion_reference(epoch: u64, user_seq: i64) -> String {
        format!("{COMPANION_REFERENCE_PREFIX}{epoch}.{user_seq}")
    }
}

/// 客户端授权记录（对应 `clients` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientRecord {
    pub client_id: String,
    pub name: String,
    pub token_hash: String,
    pub scopes: Vec<String>,
    pub created_at: String,
    pub revoked_at: Option<String>,
}

impl ClientRecord {
    /// 是否尚未被撤销。
    pub fn is_active(&self) -> bool {
        self.revoked_at.is_none()
    }

    /// 是否为受保护的安装根身份。
    pub fn is_root(&self) -> bool {
        self.client_id == "root"
    }

    /// 将字符串 scope 列表解析为已知 `ClientScope` 集合。
    pub fn parsed_scopes(&self) -> Vec<ClientScope> {
        self.scopes
            .iter()
            .filter_map(|s| ClientScope::parse(s))
            .collect()
    }
}

/// 助手消息记录（对应 `assistant_messages` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantMessageRecord {
    pub seq: i64,
    pub epoch: u64,
    pub role: String,
    pub text: String,
    pub created_at: String,
}

/// 助手请求记录（对应 `assistant_requests` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AssistantRequestRecord {
    pub client_id: String,
    pub request_id: String,
    pub hash: String,
    pub epoch: u64,
    pub status: String,
    pub user_seq: Option<i64>,
    pub reply_seq: Option<i64>,
    pub code: Option<String>,
}

/// 幂等变更回执记录（对应 `assistant_mutations` 表）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MutationRecord {
    pub client_id: String,
    pub request_id: String,
    pub hash: String,
    pub result: String,
}

/// 幂等请求校验结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MutationCheck {
    /// 首次请求，允许继续执行写入。
    New,
    /// 相同 `(client_id, request_id)` 且请求哈希一致，返回已存储的回执 JSON。
    Replay { result: String },
    /// 相同 `(client_id, request_id)` 但请求哈希不一致，必须返回 409 冲突。
    Conflict,
}

/// SQLite 健康与完整性诊断结果（供 `/v1/assistant/diagnostics` 与 `maneki doctor` 消费）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqliteHealth {
    pub schema_version: u32,
    pub healthy: bool,
    pub integrity_messages: Vec<String>,
    pub foreign_key_violations: usize,
}

/// SQLite v6 单一拥有者仓库。
#[derive(Debug)]
pub struct SqliteStore {
    conn: Connection,
    path: Option<PathBuf>,
    audit_retention_rows: usize,
}

const SELECT_CLIENT_COLS: &str =
    "SELECT client_id, name, token_hash, scopes, created_at, revoked_at FROM clients";

const SELECT_REMINDER_COLS: &str =
    "id, todo_id, message, remind_at, time_zone, status, attempts, code, version, seen_at";

const SCHEMA_V1: &str = r#"
CREATE TABLE clients (
  client_id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  token_hash TEXT NOT NULL UNIQUE,
  scopes TEXT NOT NULL,
  created_at TEXT NOT NULL,
  revoked_at TEXT
);
CREATE TABLE audit_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  occurred_at TEXT NOT NULL,
  kind TEXT NOT NULL,
  subject TEXT NOT NULL,
  detail TEXT NOT NULL
);
CREATE TABLE quota_usage (
  day_key TEXT PRIMARY KEY,
  tokens INTEGER NOT NULL
);
CREATE TABLE runtime_kv (
  key TEXT PRIMARY KEY,
  value TEXT NOT NULL
);
"#;

const SCHEMA_V2: &str = r#"
CREATE TABLE broker_tasks (
  broker_request_id TEXT PRIMARY KEY,
  client_request_id TEXT NOT NULL,
  prompt TEXT NOT NULL,
  workdir TEXT NOT NULL,
  status TEXT NOT NULL,
  session_id TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
"#;

const SCHEMA_V3: &str = "ALTER TABLE broker_tasks ADD COLUMN client_id TEXT;";

const SCHEMA_V4: &str = r#"
CREATE TABLE assistant_todos(id TEXT PRIMARY KEY,title TEXT NOT NULL,notes TEXT NOT NULL,due_date TEXT,completed INTEGER NOT NULL DEFAULT 0,version INTEGER NOT NULL DEFAULT 1,created_at TEXT NOT NULL,updated_at TEXT NOT NULL);
CREATE TABLE assistant_reminders(id TEXT PRIMARY KEY,todo_id TEXT UNIQUE REFERENCES assistant_todos(id) ON DELETE CASCADE,message TEXT NOT NULL,remind_at INTEGER NOT NULL,time_zone TEXT NOT NULL,status TEXT NOT NULL DEFAULT 'pending',attempts INTEGER NOT NULL DEFAULT 0,code TEXT,version INTEGER NOT NULL DEFAULT 1,delivery_id TEXT);
CREATE INDEX assistant_reminders_due ON assistant_reminders(status,remind_at);
CREATE TABLE assistant_messages(seq INTEGER PRIMARY KEY AUTOINCREMENT,epoch INTEGER NOT NULL,role TEXT NOT NULL,text TEXT NOT NULL,created_at TEXT NOT NULL);
CREATE TABLE assistant_requests(client_id TEXT NOT NULL,request_id TEXT NOT NULL,hash TEXT NOT NULL,epoch INTEGER NOT NULL,status TEXT NOT NULL,user_seq INTEGER,reply_seq INTEGER,code TEXT,PRIMARY KEY(client_id,request_id));
CREATE TABLE assistant_mutations(client_id TEXT NOT NULL,request_id TEXT NOT NULL,hash TEXT NOT NULL,result TEXT NOT NULL,PRIMARY KEY(client_id,request_id));
"#;

const SCHEMA_V5: &str = "CREATE TABLE assistant_voice_requests(client_id TEXT NOT NULL,request_id TEXT NOT NULL,hash TEXT NOT NULL,epoch INTEGER NOT NULL,status TEXT NOT NULL,code TEXT,PRIMARY KEY(client_id,request_id));";

const SCHEMA_V6: &str = "ALTER TABLE assistant_reminders ADD COLUMN seen_at INTEGER;";

impl SqliteStore {
    /// 打开或初始化文件型 SQLite v6 数据库（单拥有者、安全备份迁移、WAL 与约束配置）。
    pub fn open(path: impl AsRef<Path>) -> StorageResult<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)?;
            }
        }
        let pre_existing_non_empty = fs::metadata(&path).map(|m| m.len() > 0).unwrap_or(false);
        let conn = Connection::open(&path)?;
        Self::initialize(conn, Some(path), pre_existing_non_empty)
    }

    /// 打开内存型 SQLite v6 数据库（用于纯单元/集成测试，不写入备份文件）。
    pub fn open_in_memory() -> StorageResult<Self> {
        let conn = Connection::open_in_memory()?;
        Self::initialize(conn, None, false)
    }

    fn initialize(
        conn: Connection,
        path: Option<PathBuf>,
        pre_existing_non_empty: bool,
    ) -> StorageResult<Self> {
        conn.execute_batch("PRAGMA foreign_keys = ON; PRAGMA busy_timeout = 3000;")?;

        // 若版本表已存在，先只读核对版本号；高于 v6 时零写入立即拒绝。
        let has_migrations_table: bool = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'schema_migrations'",
                [],
                |_| Ok(()),
            )
            .optional()?
            .is_some();

        let current: i64 = if has_migrations_table {
            conn.query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |row| row.get(0),
            )?
        } else {
            0
        };

        if current > SQLITE_SCHEMA_VERSION as i64 {
            return Err(StorageError::UnsupportedSchemaVersion {
                found: current,
                supported: SQLITE_SCHEMA_VERSION,
            });
        }

        if current < SQLITE_SCHEMA_VERSION as i64 {
            // 迁移既有非空文件库前创建原子备份 `<dbPath>.bak-<cur>`。
            if let Some(ref db_path) = path {
                if pre_existing_non_empty {
                    create_atomic_sqlite_backup(&conn, db_path, current)?;
                }
            }

            if !has_migrations_table {
                conn.execute_batch(
                    "CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);",
                )?;
            }

            apply_migrations(&conn, current)?;
        }

        // 版本校验与迁移全部通过后，启用全部运行时 PRAGMA。
        conn.execute_batch(
            "PRAGMA foreign_keys = ON;\
             PRAGMA journal_mode = WAL;\
             PRAGMA synchronous = NORMAL;\
             PRAGMA cache_size = -2000;\
             PRAGMA busy_timeout = 3000;",
        )?;

        Ok(Self {
            conn,
            path,
            audit_retention_rows: DEFAULT_AUDIT_RETENTION_ROWS,
        })
    }

    /// 返回数据库文件路径（内存库返回 `None`）。
    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// 调整审计表保留上限（最少保留 1 条）。
    pub fn set_audit_retention_rows(&mut self, max_rows: usize) {
        self.audit_retention_rows = max_rows.max(1);
    }

    /// 获取当前审计表保留上限。
    pub fn audit_retention_rows(&self) -> usize {
        self.audit_retention_rows
    }

    /// 在单个 `BEGIN IMMEDIATE` 事务中执行多表原子操作，出错自动回滚。
    pub fn with_immediate_transaction<T, F>(&self, body: F) -> StorageResult<T>
    where
        F: FnOnce(&Self) -> StorageResult<T>,
    {
        self.conn.execute_batch("BEGIN IMMEDIATE")?;
        match body(self) {
            Ok(value) => {
                self.conn.execute_batch("COMMIT")?;
                Ok(value)
            }
            Err(err) => {
                if !self.conn.is_autocommit() {
                    let _ = self.conn.execute_batch("ROLLBACK");
                }
                Err(err)
            }
        }
    }

    /// 执行 SQLite 完整性与外键一致性诊断（用于 `/v1/assistant/diagnostics` 与 `maneki doctor`）。
    pub fn integrity_check(&self) -> StorageResult<SqliteHealth> {
        let mut stmt = self.conn.prepare("PRAGMA integrity_check")?;
        let integrity_messages: Vec<String> = stmt
            .query_map([], |row| row.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;

        let mut fk_stmt = self.conn.prepare("PRAGMA foreign_key_check")?;
        let foreign_key_violations = fk_stmt.query_map([], |_| Ok(()))?.count();

        let schema_version: u32 = self
            .conn
            .query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |row| row.get::<_, i64>(0),
            )?
            .try_into()
            .unwrap_or(0);

        let integrity_ok =
            integrity_messages.len() == 1 && integrity_messages[0].eq_ignore_ascii_case("ok");
        let healthy = integrity_ok
            && foreign_key_violations == 0
            && schema_version == SQLITE_SCHEMA_VERSION;

        Ok(SqliteHealth {
            schema_version,
            healthy,
            integrity_messages,
            foreign_key_violations,
        })
    }

    // -----------------------------------------------------------------------
    // clients 仓库
    // -----------------------------------------------------------------------

    /// 插入新客户端记录。
    pub fn create_client(&self, client: &ClientRecord) -> StorageResult<()> {
        let scopes_json = serde_json::to_string(&client.scopes)?;
        self.conn.execute(
            "INSERT INTO clients (client_id, name, token_hash, scopes, created_at, revoked_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                client.client_id,
                client.name,
                client.token_hash,
                scopes_json,
                client.created_at,
                client.revoked_at
            ],
        )?;
        Ok(())
    }

    /// 事务内校验活动客户端名称唯一性并插入（供 `/v1/pair` 的 `uniqueName: true` 使用）。
    pub fn create_client_unique_name(&self, client: &ClientRecord) -> StorageResult<()> {
        self.with_immediate_transaction(|store| {
            if store.has_active_client_name(&client.name)? {
                return Err(StorageError::ClientNameConflict(client.name.clone()));
            }
            store.create_client(client)
        })
    }

    /// 按 `client_id` 插入或更新客户端记录（用于 `root` 初始化或显式更新）。
    pub fn upsert_client(&self, client: &ClientRecord) -> StorageResult<()> {
        let scopes_json = serde_json::to_string(&client.scopes)?;
        self.conn.execute(
            "INSERT INTO clients (client_id, name, token_hash, scopes, created_at, revoked_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(client_id) DO UPDATE SET \
               name = excluded.name, \
               token_hash = excluded.token_hash, \
               scopes = excluded.scopes, \
               created_at = excluded.created_at, \
               revoked_at = excluded.revoked_at",
            params![
                client.client_id,
                client.name,
                client.token_hash,
                scopes_json,
                client.created_at,
                client.revoked_at
            ],
        )?;
        Ok(())
    }

    /// 按 `token_hash` 查找客户端（复用连接级预编译语句缓存）。
    pub fn find_client_by_token_hash(&self, token_hash: &str) -> StorageResult<Option<ClientRecord>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("{SELECT_CLIENT_COLS} WHERE token_hash = ?1"))?;
        stmt.query_row([token_hash], row_to_client)
            .optional()
            .map_err(StorageError::from)
    }

    /// 按 `client_id` 查找客户端（复用连接级预编译语句缓存）。
    pub fn find_client(&self, client_id: &str) -> StorageResult<Option<ClientRecord>> {
        let mut stmt = self
            .conn
            .prepare_cached(&format!("{SELECT_CLIENT_COLS} WHERE client_id = ?1"))?;
        stmt.query_row([client_id], row_to_client)
            .optional()
            .map_err(StorageError::from)
    }

    /// 按名称查找最新一条未撤销的活动客户端。
    pub fn find_active_client_by_name(&self, name: &str) -> StorageResult<Option<ClientRecord>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "{SELECT_CLIENT_COLS} WHERE name = ?1 AND revoked_at IS NULL ORDER BY created_at DESC LIMIT 1"
        ))?;
        stmt.query_row([name], row_to_client)
            .optional()
            .map_err(StorageError::from)
    }

    /// 按名称查找最新一条客户端（含已撤销）。
    pub fn find_latest_client_by_name(&self, name: &str) -> StorageResult<Option<ClientRecord>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "{SELECT_CLIENT_COLS} WHERE name = ?1 ORDER BY created_at DESC LIMIT 1"
        ))?;
        stmt.query_row([name], row_to_client)
            .optional()
            .map_err(StorageError::from)
    }

    /// 检查是否存在同名活动客户端。
    pub fn has_active_client_name(&self, name: &str) -> StorageResult<bool> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT 1 FROM clients WHERE name = ?1 AND revoked_at IS NULL LIMIT 1",
        )?;
        Ok(stmt.query_row([name], |_| Ok(())).optional()?.is_some())
    }

    /// 列出全部或仅活动客户端（按创建时间升序）。
    pub fn list_clients(&self, active_only: bool) -> StorageResult<Vec<ClientRecord>> {
        let sql = if active_only {
            format!("{SELECT_CLIENT_COLS} WHERE revoked_at IS NULL ORDER BY created_at")
        } else {
            format!("{SELECT_CLIENT_COLS} ORDER BY created_at")
        };
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], row_to_client)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// 按 `client_id` 撤销客户端；受保护的 `root` 身份永远不可被撤销。
    pub fn revoke_client(&self, client_id: &str, revoked_at: &str) -> StorageResult<ClientRecord> {
        if client_id == "root" {
            return Err(StorageError::ProtectedClient("root".to_string()));
        }
        let existing = self
            .find_client(client_id)?
            .ok_or_else(|| StorageError::ClientNotFound(client_id.to_string()))?;
        if existing.revoked_at.is_none() {
            self.conn.execute(
                "UPDATE clients SET revoked_at = ?1 WHERE client_id = ?2 AND client_id != 'root'",
                params![revoked_at, client_id],
            )?;
        }
        self.find_client(client_id)?
            .ok_or_else(|| StorageError::ClientNotFound(client_id.to_string()))
    }

    /// 按客户端名称撤销最新活动（或同名）客户端；永远拒绝撤销 `root`。
    pub fn revoke_client_by_name(
        &self,
        name: &str,
        revoked_at: &str,
    ) -> StorageResult<ClientRecord> {
        let target = match self.find_active_client_by_name(name)? {
            Some(c) => c,
            None => self
                .find_latest_client_by_name(name)?
                .ok_or_else(|| StorageError::ClientNotFound(name.to_string()))?,
        };
        if target.is_root() {
            return Err(StorageError::ProtectedClient(target.client_id));
        }
        self.revoke_client(&target.client_id, revoked_at)
    }

    // -----------------------------------------------------------------------
    // audit_events 仓库（写入脱敏 + 保留上限 + v3 结构化倒序查询）
    // -----------------------------------------------------------------------

    /// 追加一条 v2 兼容原始审计记录（写入前强制通过 `maneki-core` 隐私过滤器脱敏）。
    pub fn append_audit_raw(
        &self,
        kind: &str,
        subject: &str,
        detail: &Value,
        occurred_at: &str,
    ) -> StorageResult<i64> {
        let clean_kind = redact_for_audit(kind);
        let clean_subject = redact_for_audit(subject);
        let clean_detail = redact_json_value(detail);
        let detail_json = serde_json::to_string(&clean_detail)?;
        self.insert_audit_row(occurred_at, &clean_kind, &clean_subject, &detail_json)
    }

    /// 追加一条 v3 结构化 `AuditEvent`（写入前强制脱敏并受保留行数上限约束）。
    pub fn append_audit_event(&self, event: &AuditEvent) -> StorageResult<i64> {
        let scrubbed = AuditEvent::new_redacted(
            &event.id,
            event.occurred_at,
            event.category,
            event.kind.clone(),
            &event.subject,
            event.host.as_deref(),
            event.phase.as_deref(),
            event.reason.as_deref(),
            event.latency_ms,
            event.detail.as_ref(),
        );
        let occurred_at = format_utc_millis(scrubbed.occurred_at);
        let kind_str = audit_kind_to_string(&scrubbed.kind);

        let mut payload = match scrubbed.detail {
            Some(Value::Object(map)) => map,
            Some(other) => {
                let mut m = Map::new();
                m.insert("value".to_string(), other);
                m
            }
            None => Map::new(),
        };
        payload.insert(
            "_category".to_string(),
            Value::String(audit_category_to_str(scrubbed.category).to_string()),
        );
        if let Some(host) = scrubbed.host {
            payload.insert("host".to_string(), Value::String(host));
        }
        if let Some(phase) = scrubbed.phase {
            payload.insert("phase".to_string(), Value::String(phase));
        }
        if let Some(reason) = scrubbed.reason {
            payload.insert("reason".to_string(), Value::String(reason));
        }
        if let Some(latency_ms) = scrubbed.latency_ms {
            payload.insert("latencyMs".to_string(), Value::from(latency_ms));
        }

        let detail_json = serde_json::to_string(&Value::Object(payload))?;
        self.insert_audit_row(&occurred_at, &kind_str, &scrubbed.subject, &detail_json)
    }

    fn insert_audit_row(
        &self,
        occurred_at: &str,
        kind: &str,
        subject: &str,
        detail_json: &str,
    ) -> StorageResult<i64> {
        self.conn.execute(
            "INSERT INTO audit_events (occurred_at, kind, subject, detail) VALUES (?1, ?2, ?3, ?4)",
            params![occurred_at, kind, subject, detail_json],
        )?;
        let row_id = self.conn.last_insert_rowid();
        self.enforce_audit_retention()?;
        Ok(row_id)
    }

    fn enforce_audit_retention(&self) -> StorageResult<()> {
        let cap = self.audit_retention_rows as i64;
        self.conn.execute(
            "DELETE FROM audit_events WHERE id NOT IN (SELECT id FROM audit_events ORDER BY id DESC LIMIT ?1)",
            [cap],
        )?;
        Ok(())
    }

    /// 返回当前 `audit_events` 表行数。
    pub fn audit_count(&self) -> StorageResult<u64> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM audit_events", [], |row| row.get(0))?;
        Ok(count.max(0) as u64)
    }

    /// v3 新增脱敏审计查询（按时间倒序返回，支持按 `AuditCategory` 过滤，兼容 v2 历史行）。
    pub fn query_audit_events(
        &self,
        limit: usize,
        kind_filter: Option<AuditCategory>,
    ) -> StorageResult<Vec<AuditEvent>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut stmt = self.conn.prepare(
            "SELECT id, occurred_at, kind, subject, detail FROM audit_events ORDER BY id DESC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::with_capacity(limit.min(200));

        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            let occurred_at_raw: String = row.get(1)?;
            let kind_raw: String = row.get(2)?;
            let subject_raw: String = row.get(3)?;
            let detail_raw: String = row.get(4)?;

            let event = decode_and_redact_audit_row(
                id,
                &occurred_at_raw,
                &kind_raw,
                &subject_raw,
                &detail_raw,
            );
            if kind_filter.map_or(true, |cat| event.category == cat) {
                out.push(event);
                if out.len() >= limit {
                    break;
                }
            }
        }
        Ok(out)
    }

    // -----------------------------------------------------------------------
    // runtime_kv 仓库（保留全部 v2 键名与 JSON 结构）
    // -----------------------------------------------------------------------

    /// 读取 `runtime_kv` 字符串值（复用预编译语句缓存）。
    pub fn kv_get(&self, key: &str) -> StorageResult<Option<String>> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT value FROM runtime_kv WHERE key = ?1")?;
        stmt.query_row([key], |row| row.get::<_, String>(0))
            .optional()
            .map_err(StorageError::from)
    }

    /// 写入或覆盖 `runtime_kv` 字符串值。
    pub fn kv_set(&self, key: &str, value: &str) -> StorageResult<()> {
        self.conn.execute(
            "INSERT INTO runtime_kv (key, value) VALUES (?1, ?2) \
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    /// 删除指定 `runtime_kv` 键，返回是否实际删除了行。
    pub fn kv_delete(&self, key: &str) -> StorageResult<bool> {
        let changed = self
            .conn
            .execute("DELETE FROM runtime_kv WHERE key = ?1", [key])?;
        Ok(changed > 0)
    }

    /// 读取并反序列化 `runtime_kv` 中的 JSON 对象。
    pub fn kv_get_json<T: DeserializeOwned>(&self, key: &str) -> StorageResult<Option<T>> {
        let Some(raw) = self.kv_get(key)? else {
            return Ok(None);
        };
        let parsed = serde_json::from_str(&raw)?;
        Ok(Some(parsed))
    }

    /// 序列化并写入 `runtime_kv` 中的 JSON 对象。
    pub fn kv_set_json<T: Serialize>(&self, key: &str, value: &T) -> StorageResult<()> {
        let raw = serde_json::to_string(value)?;
        self.kv_set(key, &raw)
    }

    /// 按前缀列出 `runtime_kv` 键值对（按 key 升序）。
    pub fn kv_list_prefix(&self, prefix: &str) -> StorageResult<Vec<(String, String)>> {
        let upper = format!("{prefix}\u{FFFF}");
        let mut stmt = self.conn.prepare(
            "SELECT key, value FROM runtime_kv WHERE key >= ?1 AND key < ?2 ORDER BY key",
        )?;
        let rows = stmt.query_map(params![prefix, upper], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// 按前缀删除 `runtime_kv` 键（例如清理 `assistant.companion.reference.*`）。
    pub fn kv_delete_prefix(&self, prefix: &str) -> StorageResult<usize> {
        let upper = format!("{prefix}\u{FFFF}");
        let changed = self.conn.execute(
            "DELETE FROM runtime_kv WHERE key >= ?1 AND key < ?2",
            params![prefix, upper],
        )?;
        Ok(changed)
    }

    /// 读取 `instanceId`。
    pub fn get_instance_id(&self) -> StorageResult<Option<String>> {
        self.kv_get(kv_keys::INSTANCE_ID)
    }

    /// 写入 `instanceId`。
    pub fn set_instance_id(&self, instance_id: &str) -> StorageResult<()> {
        self.kv_set(kv_keys::INSTANCE_ID, instance_id)
    }

    /// 读取勿扰状态（`"1"` 为开启）。
    pub fn get_dnd(&self) -> StorageResult<bool> {
        Ok(self.kv_get(kv_keys::DND)?.as_deref() == Some("1"))
    }

    /// 写入勿扰状态（兼容 v2 `"1"` / `"0"`）。
    pub fn set_dnd(&self, enabled: bool) -> StorageResult<()> {
        self.kv_set(kv_keys::DND, if enabled { "1" } else { "0" })
    }

    /// 读取当前助手消息纪元 `assistant.epoch`（缺省为 0）。
    pub fn assistant_epoch(&self) -> StorageResult<u64> {
        Ok(self
            .kv_get(kv_keys::ASSISTANT_EPOCH)?
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0))
    }

    /// 读取当前助手数据修订号 `assistant.revision`（缺省为 0）。
    pub fn assistant_revision(&self) -> StorageResult<u64> {
        Ok(self
            .kv_get(kv_keys::ASSISTANT_REVISION)?
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0))
    }

    /// 递增 `assistant.revision` 并返回新修订号。
    pub fn bump_assistant_revision(&self) -> StorageResult<u64> {
        let next = self.assistant_revision()?.saturating_add(1);
        self.kv_set(kv_keys::ASSISTANT_REVISION, &next.to_string())?;
        Ok(next)
    }

    /// 读取轻陪伴偏好（兼容 v2 `{"formatVersion":1,"murmurEnabled":...,"murmurSnoozedUntil":...}`）。
    pub fn get_companion_preferences(&self) -> StorageResult<Option<CompanionPreferences>> {
        let Some(raw) = self.kv_get(kv_keys::COMPANION_PREFERENCES)? else {
            return Ok(None);
        };
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct StoredPref {
            format_version: u32,
            murmur_enabled: bool,
            murmur_snoozed_until: Option<i64>,
        }
        let parsed: StoredPref = serde_json::from_str(&raw)?;
        if parsed.format_version != 1 {
            return Err(StorageError::CorruptData(
                "unsupported companion preferences formatVersion".to_string(),
            ));
        }
        Ok(Some(CompanionPreferences {
            murmur_enabled: parsed.murmur_enabled,
            murmur_snoozed_until: parsed.murmur_snoozed_until,
        }))
    }

    /// 写入轻陪伴偏好（保持 v2 `formatVersion: 1` 封装）。
    pub fn set_companion_preferences(&self, prefs: &CompanionPreferences) -> StorageResult<()> {
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct StoredPref<'a> {
            format_version: u32,
            murmur_enabled: bool,
            murmur_snoozed_until: &'a Option<i64>,
        }
        self.kv_set_json(
            kv_keys::COMPANION_PREFERENCES,
            &StoredPref {
                format_version: 1,
                murmur_enabled: prefs.murmur_enabled,
                murmur_snoozed_until: &prefs.murmur_snoozed_until,
            },
        )
    }

    /// 读取轻陪伴预算。
    pub fn get_companion_budget(&self) -> StorageResult<Option<CompanionBudget>> {
        let Some(budget) = self.kv_get_json::<CompanionBudget>(kv_keys::COMPANION_BUDGET)? else {
            return Ok(None);
        };
        if budget.format_version != 1 {
            return Err(StorageError::CorruptData(
                "unsupported companion budget formatVersion".to_string(),
            ));
        }
        Ok(Some(budget))
    }

    /// 写入轻陪伴预算。
    pub fn set_companion_budget(&self, budget: &CompanionBudget) -> StorageResult<()> {
        self.kv_set_json(kv_keys::COMPANION_BUDGET, budget)
    }

    // -----------------------------------------------------------------------
    // quota_usage 仓库（每日配额记账）
    // -----------------------------------------------------------------------

    /// 查询指定 UTC 日键的已记录 token 总量。
    pub fn quota_total(&self, day_key: &str) -> StorageResult<u64> {
        let mut stmt = self
            .conn
            .prepare_cached("SELECT tokens FROM quota_usage WHERE day_key = ?1")?;
        let val = stmt
            .query_row([day_key], |row| row.get::<_, i64>(0))
            .optional()?;
        Ok(val.unwrap_or(0).max(0) as u64)
    }

    /// 累加指定 UTC 日键的 token 消耗并返回累加后的当日总量。
    pub fn quota_record(&self, day_key: &str, tokens: u64) -> StorageResult<u64> {
        let delta = i64::try_from(tokens).unwrap_or(i64::MAX);
        self.conn.execute(
            "INSERT INTO quota_usage (day_key, tokens) VALUES (?1, ?2) \
             ON CONFLICT(day_key) DO UPDATE SET tokens = tokens + excluded.tokens",
            params![day_key, delta],
        )?;
        self.quota_total(day_key)
    }

    // -----------------------------------------------------------------------
    // assistant_todos 仓库
    // -----------------------------------------------------------------------

    /// 列出个人待办（按创建时间倒序，上限默认 200）。
    pub fn list_todos(&self, limit: usize) -> StorageResult<Vec<PersonalTodo>> {
        let cap = limit.min(DEFAULT_TODO_LIMIT) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT id, title, notes, due_date, completed, version, created_at, updated_at \
             FROM assistant_todos ORDER BY created_at DESC, id LIMIT ?1",
        )?;
        let rows = stmt.query_map([cap], row_to_todo)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// 按 ID 查询单条待办。
    pub fn get_todo(&self, id: &str) -> StorageResult<Option<PersonalTodo>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT id, title, notes, due_date, completed, version, created_at, updated_at \
             FROM assistant_todos WHERE id = ?1",
        )?;
        stmt.query_row([id], row_to_todo)
            .optional()
            .map_err(StorageError::from)
    }

    /// 查询截止日期 `<= date` 的未完成待办（用于 `/v1/briefing`，返回 `(items, has_more)`）。
    pub fn due_todos(
        &self,
        date: &str,
        max_items: usize,
    ) -> StorageResult<(Vec<BriefingTodo>, bool)> {
        let fetch = (max_items.saturating_add(1)) as i64;
        let mut stmt = self.conn.prepare(
            "SELECT title, due_date FROM assistant_todos \
             WHERE completed = 0 AND due_date IS NOT NULL AND due_date <= ?1 \
             ORDER BY due_date, id LIMIT ?2",
        )?;
        let mut items: Vec<BriefingTodo> = stmt
            .query_map(params![date, fetch], |row| {
                Ok(BriefingTodo {
                    title: row.get(0)?,
                    due_date: row.get(1)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let has_more = items.len() > max_items;
        if has_more {
            items.truncate(max_items);
        }
        Ok((items, has_more))
    }

    /// 保存或更新待办；若标记为已完成，同步取消其关联的 `pending` 提醒（对标 `assistant-store.ts`）。
    pub fn save_todo(&self, item: &PersonalTodo) -> StorageResult<()> {
        self.conn.execute(
            "INSERT INTO assistant_todos (id, title, notes, due_date, completed, version, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8) \
             ON CONFLICT(id) DO UPDATE SET \
               title = excluded.title, \
               notes = excluded.notes, \
               due_date = excluded.due_date, \
               completed = excluded.completed, \
               version = excluded.version, \
               updated_at = excluded.updated_at",
            params![
                item.id,
                item.title,
                item.notes,
                item.due_date,
                i32::from(item.completed),
                item.version as i64,
                item.created_at,
                item.updated_at
            ],
        )?;
        if item.completed {
            self.conn.execute(
                "UPDATE assistant_reminders SET status = 'cancelled', version = version + 1 \
                 WHERE todo_id = ?1 AND status = 'pending'",
                [&item.id],
            )?;
        }
        Ok(())
    }

    /// 删除指定待办（经外键级联删除其关联提醒）。
    pub fn delete_todo(&self, id: &str) -> StorageResult<bool> {
        let changed = self
            .conn
            .execute("DELETE FROM assistant_todos WHERE id = ?1", [id])?;
        Ok(changed > 0)
    }

    /// 清空全部待办并递增 `assistant.revision`。
    pub fn clear_todos(&self) -> StorageResult<usize> {
        let changed = self.conn.execute("DELETE FROM assistant_todos", [])?;
        self.bump_assistant_revision()?;
        Ok(changed)
    }

    // -----------------------------------------------------------------------
    // assistant_reminders 仓库（活跃容量 <= 200、乐观锁 version、seen_at、delivery_id）
    // -----------------------------------------------------------------------

    /// 统计当前活动提醒数量（`pending` + `sending`）。
    pub fn active_reminder_count(&self) -> StorageResult<usize> {
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM assistant_reminders WHERE status IN ('pending', 'sending')",
            [],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as usize)
    }

    /// 检查是否仍有活动单次提醒容量（上限 200 项）。
    pub fn require_reminder_slot(&self) -> StorageResult<()> {
        let active = self.active_reminder_count()?;
        if active >= ACTIVE_REMINDER_CAP {
            return Err(StorageError::ReminderLimitReached {
                active,
                cap: ACTIVE_REMINDER_CAP,
            });
        }
        Ok(())
    }

    /// 判断某条待办是否已有提醒记录。
    pub fn has_reminder_for_todo(&self, todo_id: &str) -> StorageResult<bool> {
        let exists = self
            .conn
            .query_row(
                "SELECT 1 FROM assistant_reminders WHERE todo_id = ?1 LIMIT 1",
                [todo_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some();
        Ok(exists)
    }

    /// 按 ID 查询单条提醒。
    pub fn get_reminder(&self, id: &str) -> StorageResult<Option<PersonalReminder>> {
        let mut stmt = self.conn.prepare_cached(&format!(
            "SELECT {SELECT_REMINDER_COLS} FROM assistant_reminders WHERE id = ?1"
        ))?;
        stmt.query_row([id], row_to_reminder)
            .optional()
            .map_err(StorageError::from)
    }

    /// 列出全部活动提醒 + 最近批次置顶项（`latestDelivery: true`）+ 至多 200 条历史记录。
    pub fn list_reminders(&self) -> StorageResult<Vec<PersonalReminder>> {
        let mut active_stmt = self.conn.prepare(&format!(
            "SELECT {SELECT_REMINDER_COLS} FROM assistant_reminders \
             WHERE status IN ('pending', 'sending') ORDER BY remind_at, id"
        ))?;
        let active: Vec<PersonalReminder> = active_stmt
            .query_map([], row_to_reminder)?
            .collect::<Result<Vec<_>, _>>()?;

        let batch_ids: Vec<String> = self
            .kv_get(kv_keys::ASSISTANT_LAST_REMINDER_BATCH)?
            .and_then(|raw| serde_json::from_str::<Vec<String>>(&raw).ok())
            .unwrap_or_default();

        let mut latest = Vec::new();
        let mut pinned = HashSet::new();
        for id in batch_ids.into_iter().take(MAX_REMINDER_HISTORY) {
            if pinned.contains(&id) {
                continue;
            }
            if let Some(mut rem) = self.get_reminder(&id)? {
                if matches!(rem.status, ReminderStatus::Accepted | ReminderStatus::Failed) {
                    rem.latest_delivery = Some(true);
                    pinned.insert(rem.id.clone());
                    latest.push(rem);
                }
            }
        }
        latest.sort_by(|a, b| a.remind_at.cmp(&b.remind_at).then_with(|| a.id.cmp(&b.id)));

        let limit = MAX_REMINDER_HISTORY as i64;
        let history_sql = format!(
            "SELECT * FROM (SELECT {SELECT_REMINDER_COLS} FROM assistant_reminders WHERE status = 'accepted' ORDER BY remind_at DESC, id LIMIT ?1) \
             UNION ALL \
             SELECT * FROM (SELECT {SELECT_REMINDER_COLS} FROM assistant_reminders WHERE status = 'failed' ORDER BY remind_at DESC, id LIMIT ?1) \
             UNION ALL \
             SELECT * FROM (SELECT {SELECT_REMINDER_COLS} FROM assistant_reminders WHERE status = 'cancelled' ORDER BY remind_at DESC, id LIMIT ?1) \
             ORDER BY remind_at DESC, id LIMIT ?1"
        );
        let mut history_stmt = self.conn.prepare(&history_sql)?;
        let history_all: Vec<PersonalReminder> = history_stmt
            .query_map([limit], row_to_reminder)?
            .collect::<Result<Vec<_>, _>>()?;

        let remaining_budget = MAX_REMINDER_HISTORY.saturating_sub(latest.len());
        let mut result = Vec::with_capacity(active.len() + latest.len() + remaining_budget);
        result.extend(active);
        result.extend(latest);
        result.extend(
            history_all
                .into_iter()
                .filter(|r| !pinned.contains(&r.id))
                .take(remaining_budget),
        );
        Ok(result)
    }

    /// 事务内校验活动容量 `<= 200` 后插入新单次提醒。
    pub fn insert_reminder_checked(&self, item: &PersonalReminder) -> StorageResult<()> {
        self.with_immediate_transaction(|store| {
            if item.status.is_active() {
                store.require_reminder_slot()?;
            }
            store.save_reminder(item)
        })
    }

    /// 插入或更新单次提醒（保持 v6 全部字段与 `delivery_id = NULL` 重置语义）。
    pub fn save_reminder(&self, item: &PersonalReminder) -> StorageResult<()> {
        self.conn.execute(
            "INSERT INTO assistant_reminders \
             (id, todo_id, message, remind_at, time_zone, status, attempts, code, version, seen_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
             ON CONFLICT(id) DO UPDATE SET \
               message = excluded.message, \
               remind_at = excluded.remind_at, \
               time_zone = excluded.time_zone, \
               status = excluded.status, \
               code = excluded.code, \
               version = excluded.version, \
               seen_at = excluded.seen_at, \
               delivery_id = NULL",
            params![
                item.id,
                item.todo_id,
                item.message,
                item.remind_at,
                item.time_zone,
                reminder_status_to_str(item.status),
                item.attempts,
                item.code,
                item.version as i64,
                item.seen_at
            ],
        )?;
        Ok(())
    }

    /// 基于乐观锁 `version` 改期提醒（可选同时修改正文）；版本冲突返回 `VersionConflict`。
    pub fn update_reminder_optimistic(
        &self,
        id: &str,
        expected_version: u64,
        new_remind_at: i64,
        new_message: Option<&str>,
    ) -> StorageResult<PersonalReminder> {
        let changed = match new_message {
            Some(msg) => self.conn.execute(
                "UPDATE assistant_reminders \
                 SET remind_at = ?1, message = ?2, version = version + 1 \
                 WHERE id = ?3 AND version = ?4",
                params![new_remind_at, msg, id, expected_version as i64],
            )?,
            None => self.conn.execute(
                "UPDATE assistant_reminders \
                 SET remind_at = ?1, version = version + 1 \
                 WHERE id = ?2 AND version = ?3",
                params![new_remind_at, id, expected_version as i64],
            )?,
        };
        if changed == 0 {
            return Err(self.classify_reminder_conflict(id, expected_version)?);
        }
        self.get_reminder(id)?
            .ok_or_else(|| StorageError::NotFound(id.to_string()))
    }

    /// 基于乐观锁 `version` 取消处于 `pending` 状态的提醒。
    pub fn cancel_reminder_optimistic(
        &self,
        id: &str,
        expected_version: u64,
    ) -> StorageResult<PersonalReminder> {
        let changed = self.conn.execute(
            "UPDATE assistant_reminders \
             SET status = 'cancelled', version = version + 1 \
             WHERE id = ?1 AND version = ?2 AND status = 'pending'",
            params![id, expected_version as i64],
        )?;
        if changed == 0 {
            return Err(self.classify_reminder_conflict(id, expected_version)?);
        }
        self.get_reminder(id)?
            .ok_or_else(|| StorageError::NotFound(id.to_string()))
    }

    /// 标记已受理或失败的提醒为已看见（设置 `seen_at` 并递增 `version`）。
    pub fn acknowledge_reminder(&self, id: &str, seen_at: i64) -> StorageResult<bool> {
        let changed = self.conn.execute(
            "UPDATE assistant_reminders \
             SET seen_at = ?1, version = version + 1 \
             WHERE id = ?2 AND seen_at IS NULL AND status IN ('accepted', 'failed')",
            params![seen_at, id],
        )?;
        Ok(changed == 1)
    }

    /// 基于乐观锁与活动容量上限重试失败提醒（恢复为 `pending`，清空 `code`/`seen_at`/`delivery_id`）。
    pub fn retry_reminder(
        &self,
        id: &str,
        expected_version: u64,
    ) -> StorageResult<PersonalReminder> {
        self.with_immediate_transaction(|store| {
            store.require_reminder_slot()?;
            let changed = store.conn.execute(
                "UPDATE assistant_reminders \
                 SET status = 'pending', code = NULL, seen_at = NULL, delivery_id = NULL, version = version + 1 \
                 WHERE id = ?1 AND version = ?2 AND status = 'failed'",
                params![id, expected_version as i64],
            )?;
            if changed == 0 {
                return Err(store.classify_reminder_conflict(id, expected_version)?);
            }
            store
                .get_reminder(id)?
                .ok_or_else(|| StorageError::NotFound(id.to_string()))
        })
    }

    /// 查询最早一条待投递提醒的 `remind_at`（利用 `assistant_reminders_due` 索引）。
    pub fn next_due_reminder_at(&self) -> StorageResult<Option<i64>> {
        let next: Option<i64> = self.conn.query_row(
            "SELECT MIN(remind_at) FROM assistant_reminders WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )?;
        Ok(next)
    }

    /// 查询截止 `until_ms`（含）所有已到期的 `pending` 提醒（利用 `assistant_reminders_due` 索引）。
    pub fn due_reminders(&self, until_ms: i64) -> StorageResult<Vec<PersonalReminder>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {SELECT_REMINDER_COLS} FROM assistant_reminders \
             WHERE status = 'pending' AND remind_at <= ?1 ORDER BY remind_at, id"
        ))?;
        let rows = stmt.query_map([until_ms], row_to_reminder)?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(StorageError::from)
    }

    /// 读取提醒当前绑定的 `delivery_id`。
    pub fn reminder_delivery_id(&self, id: &str) -> StorageResult<Option<String>> {
        let res = self
            .conn
            .query_row(
                "SELECT delivery_id FROM assistant_reminders WHERE id = ?1",
                [id],
                |row| row.get::<_, Option<String>>(0),
            )
            .optional()?
            .flatten();
        Ok(res)
    }

    /// 原子认领一条 `pending` 提醒进入 `sending`，递增 `attempts` 与 `version` 并写入 `delivery_id`。
    pub fn claim_reminder(&self, id: &str, delivery_id: &str) -> StorageResult<bool> {
        let changed = self.conn.execute(
            "UPDATE assistant_reminders \
             SET status = 'sending', attempts = attempts + 1, version = version + 1, delivery_id = ?1 \
             WHERE id = ?2 AND status = 'pending'",
            params![delivery_id, id],
        )?;
        Ok(changed == 1)
    }

    /// 结算 `sending` 提醒的投递结果（`Accepted` 或 `Failed`），并递增 `assistant.revision`。
    pub fn finish_reminder_delivery(
        &self,
        id: &str,
        status: ReminderStatus,
        code: Option<&str>,
    ) -> StorageResult<bool> {
        if !matches!(status, ReminderStatus::Accepted | ReminderStatus::Failed) {
            return Err(StorageError::InvalidConfig(
                "finish_reminder_delivery only accepts Accepted or Failed".to_string(),
            ));
        }
        let changed = self.conn.execute(
            "UPDATE assistant_reminders \
             SET status = ?1, code = ?2, version = version + 1 \
             WHERE id = ?3 AND status = 'sending'",
            params![reminder_status_to_str(status), code, id],
        )?;
        if changed == 1 {
            self.bump_assistant_revision()?;
        }
        Ok(changed == 1)
    }

    /// 记录最近一次单次提醒投递批次 ID 数组（写入 `assistant.lastReminderBatch`，不存正文）。
    pub fn set_last_reminder_batch(&self, ids: &[String]) -> StorageResult<()> {
        let capped: Vec<&String> = ids.iter().take(MAX_REMINDER_HISTORY).collect();
        self.kv_set_json(kv_keys::ASSISTANT_LAST_REMINDER_BATCH, &capped)
    }

    /// 启动恢复：将进程异常中断时残留的 `sending` 提醒退回 `pending`（保留 `delivery_id` 与 `attempts`），
    /// 并将 `pending` 请求标为 `failed (runtime_restarted)`。
    pub fn recover_interrupted(&self) -> StorageResult<(usize, usize)> {
        let reminders = self.conn.execute(
            "UPDATE assistant_reminders SET status = 'pending' WHERE status = 'sending'",
            [],
        )?;
        let requests = self.conn.execute(
            "UPDATE assistant_requests SET status = 'failed', code = 'runtime_restarted' \
             WHERE status = 'pending'",
            [],
        )?;
        Ok((reminders, requests))
    }

    /// 按 ID 删除提醒。
    pub fn delete_reminder(&self, id: &str) -> StorageResult<bool> {
        let changed = self
            .conn
            .execute("DELETE FROM assistant_reminders WHERE id = ?1", [id])?;
        Ok(changed > 0)
    }

    /// 列出指定 Agent 客户端通过幂等回执创建的未认领单次提醒（对标 `assistant-store.ts`）。
    pub fn list_agent_reminders(
        &self,
        creator_id: &str,
    ) -> StorageResult<Vec<AgentReminderSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT r.id, r.message, r.remind_at, r.version, m.request_id, m.hash, m.result \
             FROM assistant_mutations m \
             JOIN assistant_reminders r \
               ON r.id = CASE WHEN json_valid(m.result) THEN json_extract(m.result, '$.reminderId') END \
             WHERE m.client_id = ?1 AND r.status = 'pending' AND r.attempts = 0 \
             ORDER BY r.remind_at, r.id",
        )?;
        let mut rows = stmt.query([creator_id])?;
        let mut by_id: HashMap<String, AgentReminderSummary> = HashMap::new();
        let mut order: Vec<String> = Vec::new();

        while let Some(row) = rows.next()? {
            let reminder_id: String = row.get(0)?;
            let message: String = row.get(1)?;
            let remind_at: i64 = row.get(2)?;
            let version: i64 = row.get(3)?;
            let request_id: String = row.get(4)?;
            let hash: String = row.get(5)?;
            let result_json: String = row.get(6)?;

            if !has_valid_creation_receipt(&request_id, &reminder_id, &hash, &result_json) {
                continue;
            }
            if !by_id.contains_key(&reminder_id) {
                order.push(reminder_id.clone());
            }
            by_id.insert(
                reminder_id.clone(),
                AgentReminderSummary {
                    reminder_id,
                    message,
                    remind_at,
                    version: version.max(1) as u64,
                },
            );
            if order.len() >= MAX_AGENT_REMINDER_LIST_ITEMS {
                break;
            }
        }
        Ok(order
            .into_iter()
            .filter_map(|id| by_id.remove(&id))
            .collect())
    }

    fn classify_reminder_conflict(
        &self,
        id: &str,
        expected_version: u64,
    ) -> StorageResult<StorageError> {
        match self.get_reminder(id)? {
            None => Ok(StorageError::NotFound(id.to_string())),
            Some(current) => Ok(StorageError::VersionConflict {
                expected: expected_version,
                actual: current.version,
            }),
        }
    }

    // -----------------------------------------------------------------------
    // assistant_messages 仓库（epoch + cursor before）
    // -----------------------------------------------------------------------

    /// 在当前 epoch 下追加一条消息并返回自增 `seq`。
    pub fn append_message(
        &self,
        role: &str,
        text: &str,
        created_at: &str,
    ) -> StorageResult<i64> {
        let epoch = self.assistant_epoch()? as i64;
        self.conn.execute(
            "INSERT INTO assistant_messages (epoch, role, text, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![epoch, role, text, created_at],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    /// 按 `seq` 查询当前 epoch 下的单条消息。
    pub fn get_message(&self, seq: i64) -> StorageResult<Option<AssistantMessageRecord>> {
        let epoch = self.assistant_epoch()? as i64;
        let mut stmt = self.conn.prepare_cached(
            "SELECT seq, epoch, role, text, created_at FROM assistant_messages \
             WHERE seq = ?1 AND epoch = ?2",
        )?;
        stmt.query_row(params![seq, epoch], row_to_message)
            .optional()
            .map_err(StorageError::from)
    }

    /// 分页读取当前 epoch 下 `seq < before` 的最近 `limit` 条消息（结果按 `seq` 升序返回）。
    pub fn list_messages(
        &self,
        before: Option<i64>,
        limit: usize,
    ) -> StorageResult<Vec<AssistantMessageRecord>> {
        let epoch = self.assistant_epoch()? as i64;
        let cursor = before.unwrap_or(i64::MAX);
        let lim = limit as i64;
        let mut stmt = self.conn.prepare(
            "SELECT seq, epoch, role, text, created_at FROM assistant_messages \
             WHERE epoch = ?1 AND seq < ?2 ORDER BY seq DESC LIMIT ?3",
        )?;
        let mut rows: Vec<AssistantMessageRecord> = stmt
            .query_map(params![epoch, cursor, lim], row_to_message)?
            .collect::<Result<Vec<_>, _>>()?;
        rows.reverse();
        Ok(rows)
    }

    /// 统计当前 epoch 下的消息数量。
    pub fn message_count(&self) -> StorageResult<u64> {
        let epoch = self.assistant_epoch()? as i64;
        let count: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM assistant_messages WHERE epoch = ?1",
            [epoch],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    }

    /// 清除对话历史并推进 `assistant.epoch`（精确对标 `assistant-store.ts` `clearHistory`）。
    pub fn clear_history(&self) -> StorageResult<u64> {
        self.with_immediate_transaction(|store| {
            store.kv_delete_prefix(kv_keys::COMPANION_REFERENCE_PREFIX)?;
            let next_epoch = store.assistant_epoch()?.saturating_add(1);
            store.kv_set(kv_keys::ASSISTANT_EPOCH, &next_epoch.to_string())?;
            store.conn.execute_batch(
                "DELETE FROM assistant_messages;\
                 UPDATE assistant_requests \
                   SET status = 'cleared', user_seq = NULL, reply_seq = NULL, \
                       code = CASE WHEN code IN ('memory_write_pending', 'memory_write_unknown') \
                                   THEN 'memory_write_unknown' ELSE 'history_cleared' END;\
                 UPDATE assistant_voice_requests SET status = 'cleared', code = 'history_cleared';\
                 DELETE FROM runtime_kv WHERE key = 'assistant.summary';",
            )?;
            store.bump_assistant_revision()?;
            Ok(next_epoch)
        })
    }

    // -----------------------------------------------------------------------
    // assistant_requests 仓库
    // -----------------------------------------------------------------------

    /// 按 `(client_id, request_id)` 查询助手请求记录。
    pub fn get_request(
        &self,
        client_id: &str,
        request_id: &str,
    ) -> StorageResult<Option<AssistantRequestRecord>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT client_id, request_id, hash, epoch, status, user_seq, reply_seq, code \
             FROM assistant_requests WHERE client_id = ?1 AND request_id = ?2",
        )?;
        stmt.query_row(params![client_id, request_id], row_to_request)
            .optional()
            .map_err(StorageError::from)
    }

    /// 在当前 epoch 下创建一条 `pending` 请求记录。
    pub fn create_request(
        &self,
        client_id: &str,
        request_id: &str,
        hash: &str,
        user_seq: i64,
    ) -> StorageResult<()> {
        let epoch = self.assistant_epoch()? as i64;
        self.conn.execute(
            "INSERT INTO assistant_requests \
             (client_id, request_id, hash, epoch, status, user_seq) \
             VALUES (?1, ?2, ?3, ?4, 'pending', ?5)",
            params![client_id, request_id, hash, epoch, user_seq],
        )?;
        Ok(())
    }

    /// 结算当前 epoch 下的 `pending` 请求。
    pub fn settle_request(
        &self,
        client_id: &str,
        request_id: &str,
        status: &str,
        reply_seq: Option<i64>,
        code: Option<&str>,
    ) -> StorageResult<bool> {
        let epoch = self.assistant_epoch()? as i64;
        let changed = self.conn.execute(
            "UPDATE assistant_requests \
             SET status = ?1, reply_seq = ?2, code = ?3 \
             WHERE client_id = ?4 AND request_id = ?5 AND status = 'pending' AND epoch = ?6",
            params![status, reply_seq, code, client_id, request_id, epoch],
        )?;
        Ok(changed == 1)
    }

    /// 标记当前 epoch 下的 `pending` 请求正在执行外部记忆写入。
    pub fn mark_memory_write_pending(
        &self,
        client_id: &str,
        request_id: &str,
    ) -> StorageResult<bool> {
        let epoch = self.assistant_epoch()? as i64;
        let changed = self.conn.execute(
            "UPDATE assistant_requests SET code = 'memory_write_pending' \
             WHERE client_id = ?1 AND request_id = ?2 AND status = 'pending' AND epoch = ?3",
            params![client_id, request_id, epoch],
        )?;
        Ok(changed == 1)
    }

    // -----------------------------------------------------------------------
    // assistant_mutations 仓库（幂等哈希校验与回执持久化）
    // -----------------------------------------------------------------------

    /// 读取已持久化的幂等变更回执。
    pub fn get_mutation(
        &self,
        client_id: &str,
        request_id: &str,
    ) -> StorageResult<Option<MutationRecord>> {
        let mut stmt = self.conn.prepare_cached(
            "SELECT client_id, request_id, hash, result FROM assistant_mutations \
             WHERE client_id = ?1 AND request_id = ?2",
        )?;
        stmt.query_row(params![client_id, request_id], |row| {
            Ok(MutationRecord {
                client_id: row.get(0)?,
                request_id: row.get(1)?,
                hash: row.get(2)?,
                result: row.get(3)?,
            })
        })
        .optional()
        .map_err(StorageError::from)
    }

    /// 校验 `(client_id, request_id)` 与请求摘要哈希：区分首次、幂等重放与 409 冲突。
    pub fn check_mutation(
        &self,
        client_id: &str,
        request_id: &str,
        expected_hash: &str,
    ) -> StorageResult<MutationCheck> {
        match self.get_mutation(client_id, request_id)? {
            None => Ok(MutationCheck::New),
            Some(existing) if existing.hash == expected_hash => Ok(MutationCheck::Replay {
                result: existing.result,
            }),
            Some(_) => Ok(MutationCheck::Conflict),
        }
    }

    /// 持久化幂等变更回执 JSON。
    pub fn remember_mutation(
        &self,
        client_id: &str,
        request_id: &str,
        hash: &str,
        result_json: &str,
    ) -> StorageResult<()> {
        self.conn.execute(
            "INSERT INTO assistant_mutations (client_id, request_id, hash, result) \
             VALUES (?1, ?2, ?3, ?4)",
            params![client_id, request_id, hash, result_json],
        )?;
        Ok(())
    }

    /// 原子执行幂等变更：检查哈希冲突 / 重放或执行 `apply` 并将回执与业务变更同事务提交。
    pub fn apply_idempotent_mutation<T, F>(
        &self,
        client_id: &str,
        request_id: &str,
        hash: &str,
        apply: F,
    ) -> StorageResult<(T, bool)>
    where
        T: Serialize + DeserializeOwned,
        F: FnOnce(&Self) -> StorageResult<T>,
    {
        self.with_immediate_transaction(|store| match store.check_mutation(client_id, request_id, hash)? {
            MutationCheck::Conflict => Err(StorageError::RequestIdConflict),
            MutationCheck::Replay { result } => {
                let decoded: T = serde_json::from_str(&result)?;
                Ok((decoded, false))
            }
            MutationCheck::New => {
                let value = apply(store)?;
                let serialized = serde_json::to_string(&value)?;
                store.remember_mutation(client_id, request_id, hash, &serialized)?;
                Ok((value, true))
            }
        })
    }
}

/// 实现 `maneki_core::QuotaLedger`，直接对接 `DailyQuotaPolicy`。
impl QuotaLedger for SqliteStore {
    fn total_for_day(&self, day_key: &str) -> u64 {
        self.quota_total(day_key).unwrap_or(0)
    }

    fn record(&mut self, day_key: &str, tokens: u64) {
        let _ = self.quota_record(day_key, tokens);
    }
}

// ---------------------------------------------------------------------------
// 内部迁移、备份与行映射辅助
// ---------------------------------------------------------------------------

fn create_atomic_sqlite_backup(conn: &Connection, db_path: &Path, current: i64) -> StorageResult<()> {
    let backup_path = PathBuf::from(format!("{}.bak-{current}", db_path.display()));
    let temp_path = PathBuf::from(format!(
        "{}.bak-{current}.tmp-{}",
        db_path.display(),
        Uuid::new_v4()
    ));

    let res = (|| -> StorageResult<()> {
        {
            let mut dst = Connection::open(&temp_path)?;
            let backup = Backup::new(conn, &mut dst)?;
            backup.run_to_completion(100, Duration::ZERO, None)?;
        }
        // 确保临时备份文件数据落盘后直接原子替换目标备份文件，避免大库额外整文件读入内存。
        if let Ok(file) = fs::File::open(&temp_path) {
            let _ = file.sync_all();
        }
        crate::files::replace_file_atomic(&temp_path, &backup_path)?;
        Ok(())
    })();

    if res.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    res.map_err(|e| StorageError::MigrationFailed(format!("backup before migration failed: {e}")))
}

fn apply_migrations(conn: &Connection, current: i64) -> StorageResult<()> {
    conn.execute_batch("BEGIN IMMEDIATE")
        .map_err(|e| StorageError::MigrationFailed(e.to_string()))?;

    let step_res = (|| -> Result<(), rusqlite::Error> {
        let now = now_rfc3339();
        let record_version = |v: i64| -> Result<(), rusqlite::Error> {
            conn.execute(
                "INSERT INTO schema_migrations (version, applied_at) VALUES (?1, ?2)",
                params![v, &now],
            )?;
            Ok(())
        };

        if current < 1 {
            conn.execute_batch(SCHEMA_V1)?;
            record_version(1)?;
        }
        if current < 2 {
            conn.execute_batch(SCHEMA_V2)?;
            record_version(2)?;
        }
        if current < 3 {
            conn.execute_batch(SCHEMA_V3)?;
            record_version(3)?;
        }
        if current < 4 {
            conn.execute_batch(SCHEMA_V4)?;
            record_version(4)?;
        }
        if current < 5 {
            conn.execute_batch(SCHEMA_V5)?;
            record_version(5)?;
        }
        if current < 6 {
            conn.execute_batch(SCHEMA_V6)?;
            record_version(6)?;
        }
        conn.execute_batch("COMMIT")?;
        Ok(())
    })();

    if let Err(err) = step_res {
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        return Err(StorageError::MigrationFailed(err.to_string()));
    }
    Ok(())
}

fn row_to_client(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClientRecord> {
    let scopes_raw: String = row.get(3)?;
    let scopes: Vec<String> = serde_json::from_str(&scopes_raw).unwrap_or_default();
    Ok(ClientRecord {
        client_id: row.get(0)?,
        name: row.get(1)?,
        token_hash: row.get(2)?,
        scopes,
        created_at: row.get(4)?,
        revoked_at: row.get(5)?,
    })
}

fn row_to_todo(row: &rusqlite::Row<'_>) -> rusqlite::Result<PersonalTodo> {
    let completed: i64 = row.get(4)?;
    let version: i64 = row.get(5)?;
    Ok(PersonalTodo {
        id: row.get(0)?,
        title: row.get(1)?,
        notes: row.get(2)?,
        due_date: row.get(3)?,
        completed: completed == 1,
        version: version.max(1) as u64,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
    })
}

fn row_to_reminder(row: &rusqlite::Row<'_>) -> rusqlite::Result<PersonalReminder> {
    let status_str: String = row.get(5)?;
    let attempts: i64 = row.get(6)?;
    let version: i64 = row.get(8)?;
    Ok(PersonalReminder {
        id: row.get(0)?,
        todo_id: row.get(1)?,
        message: row.get(2)?,
        remind_at: row.get(3)?,
        time_zone: row.get(4)?,
        status: parse_reminder_status(&status_str),
        attempts: attempts.max(0) as u32,
        code: row.get(7)?,
        version: version.max(1) as u64,
        seen_at: row.get(9)?,
        latest_delivery: None,
    })
}

fn row_to_message(row: &rusqlite::Row<'_>) -> rusqlite::Result<AssistantMessageRecord> {
    let epoch: i64 = row.get(1)?;
    Ok(AssistantMessageRecord {
        seq: row.get(0)?,
        epoch: epoch.max(0) as u64,
        role: row.get(2)?,
        text: row.get(3)?,
        created_at: row.get(4)?,
    })
}

fn row_to_request(row: &rusqlite::Row<'_>) -> rusqlite::Result<AssistantRequestRecord> {
    let epoch: i64 = row.get(3)?;
    Ok(AssistantRequestRecord {
        client_id: row.get(0)?,
        request_id: row.get(1)?,
        hash: row.get(2)?,
        epoch: epoch.max(0) as u64,
        status: row.get(4)?,
        user_seq: row.get(5)?,
        reply_seq: row.get(6)?,
        code: row.get(7)?,
    })
}

fn reminder_status_to_str(status: ReminderStatus) -> &'static str {
    match status {
        ReminderStatus::Pending => "pending",
        ReminderStatus::Sending => "sending",
        ReminderStatus::Accepted => "accepted",
        ReminderStatus::Failed => "failed",
        ReminderStatus::Cancelled => "cancelled",
    }
}

fn parse_reminder_status(raw: &str) -> ReminderStatus {
    match raw {
        "sending" => ReminderStatus::Sending,
        "accepted" => ReminderStatus::Accepted,
        "failed" => ReminderStatus::Failed,
        "cancelled" => ReminderStatus::Cancelled,
        _ => ReminderStatus::Pending,
    }
}

fn has_valid_creation_receipt(
    request_id: &str,
    reminder_id: &str,
    hash: &str,
    result_json: &str,
) -> bool {
    if !is_valid_reminder_request_id(request_id)
        || !is_canonical_uuid(reminder_id)
        || hash.len() != 64
        || !hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return false;
    }
    let Ok(receipt) = serde_json::from_str::<AgentReminderReceipt>(result_json) else {
        return false;
    };
    if receipt.request_id != request_id
        || receipt.reminder_id != reminder_id
        || receipt.remind_at <= 0
    {
        return false;
    }
    serde_json::to_string(&receipt).is_ok_and(|canonical| canonical == result_json)
}

fn audit_kind_to_string(kind: &AuditKind) -> String {
    serde_json::to_value(kind)
        .ok()
        .and_then(|v| v.as_str().map(ToString::to_string))
        .unwrap_or_else(|| "system.unknown".to_string())
}

fn audit_kind_from_str(raw: &str) -> AuditKind {
    serde_json::from_value(Value::String(raw.to_string()))
        .unwrap_or_else(|_| AuditKind::Other(raw.to_string()))
}

fn audit_category_to_str(cat: AuditCategory) -> &'static str {
    match cat {
        AuditCategory::Session => "session",
        AuditCategory::Drop => "drop",
        AuditCategory::Auth => "auth",
        AuditCategory::Reminder => "reminder",
        AuditCategory::System => "system",
    }
}

fn audit_category_from_str(raw: &str) -> Option<AuditCategory> {
    match raw {
        "session" => Some(AuditCategory::Session),
        "drop" => Some(AuditCategory::Drop),
        "auth" => Some(AuditCategory::Auth),
        "reminder" => Some(AuditCategory::Reminder),
        "system" => Some(AuditCategory::System),
        _ => None,
    }
}

fn infer_audit_category(kind: &str) -> AuditCategory {
    if kind.starts_with("client.") || kind.starts_with("auth.") {
        AuditCategory::Auth
    } else if kind.starts_with("session.") || kind.starts_with("observations.") {
        AuditCategory::Session
    } else if kind.starts_with("hook.") || kind.starts_with("drop.") {
        AuditCategory::Drop
    } else if kind.starts_with("reminder.") {
        AuditCategory::Reminder
    } else {
        AuditCategory::System
    }
}

fn decode_and_redact_audit_row(
    id: i64,
    occurred_at_raw: &str,
    kind_raw: &str,
    subject_raw: &str,
    detail_raw: &str,
) -> AuditEvent {
    let occurred_at = DateTime::parse_from_rfc3339(occurred_at_raw)
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(0);
    let kind = audit_kind_from_str(kind_raw);

    let mut parsed_detail = serde_json::from_str::<Value>(detail_raw).unwrap_or(Value::Null);
    let mut category = infer_audit_category(kind_raw);
    let mut host: Option<String> = None;
    let mut phase: Option<String> = None;
    let mut reason: Option<String> = None;
    let mut latency_ms: Option<u64> = None;

    if let Value::Object(ref mut map) = parsed_detail {
        if let Some(cat) = map
            .remove("_category")
            .and_then(|v| v.as_str().and_then(audit_category_from_str))
        {
            category = cat;
        }
        host = map
            .remove("host")
            .and_then(|v| v.as_str().map(ToString::to_string));
        phase = map
            .remove("phase")
            .and_then(|v| v.as_str().map(ToString::to_string));
        reason = map
            .remove("reason")
            .and_then(|v| v.as_str().map(ToString::to_string));
        latency_ms = map.remove("latencyMs").and_then(|v| v.as_u64());
    }

    let detail_opt = match &parsed_detail {
        Value::Null => None,
        Value::Object(m) if m.is_empty() => None,
        other => Some(other),
    };

    AuditEvent::new_redacted(
        id.to_string(),
        occurred_at,
        category,
        kind,
        subject_raw,
        host.as_deref(),
        phase.as_deref(),
        reason.as_deref(),
        latency_ms,
        detail_opt,
    )
}
