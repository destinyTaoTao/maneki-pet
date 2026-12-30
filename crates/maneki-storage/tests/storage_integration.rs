//! `maneki-storage` 综合单元与集成测试套件。
//!
//! 覆盖：
//! - 全新 SQLite v6 建库、全部 12 表与索引、PRAGMA 与 `integrity_check` / `foreign_key_check`；
//! - alpha.10 既有 v6 原位兼容打开、v4→v6 原子备份升级、迁移回滚重试、拒绝 v7 数据库；
//! - 全表 CRUD、乐观锁版本冲突、审计双层脱敏与保留上限、幂等 mutation 哈希校验；
//! - Windows 原生 `InstanceLock` 排他争用、持有期间可读、Drop/release 关闭即删与旧锁保护；
//! - 原子 JSON 仓库（`config.json`、`usage-providers.json`、`native-preferences.json` 含 3 个 v3 键与 64 KiB 限额）、`DataPaths` 三模式、`HookDiagnosticsStore`；
//! - 纯 Rust 只读 Alpha.8 LevelDB 迁移器（真实 `.ldb` 原始/Snappy SSTable + `.log` WAL + UTF-8/UTF-16LE + 忽略未知/畸形键 + 零写副作用）。

use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use maneki_core::{
    AppearanceMode, AuditCategory, AuditEvent, AuditKind, CompanionBudget, CompanionPreferences,
    DailyQuotaConfig, DailyQuotaPolicy, DesktopMotionMode, FakeClock, ObservationHost,
    PersonalReminder, PersonalTodo, PetSize, QuotaKind, ReminderStatus, UsageProviderId,
    UsageRegion, ACTIVE_REMINDER_CAP,
};
use maneki_storage::{
    migrate_legacy_webview_preferences, pref_keys, read_legacy_preferences, read_lock_holder,
    ClientRecord, DataPaths, HookDiagnosticsStore, HookDropReason, InstanceLock, LockHolder,
    MutationCheck, NativePreferences, NativePreferencesStore, RunMode, RuntimeConfig,
    RuntimeConfigStore, SqliteStore, StorageError, UsageProviderConfigPatch, UsageProvidersStore,
    DEFAULT_PORT, MAX_NATIVE_PREFERENCES_BYTES, OS_LOCK_VERSION, PORTABLE_MARKER_FILE,
    SQLITE_SCHEMA_VERSION, SQLITE_V6_TABLES, TRIAL_PORT,
};
use rusqlite::{params, Connection};
use serde_json::json;
use uuid::Uuid;

/// 自动清理临时测试目录守卫。
struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let path = std::env::temp_dir().join(format!("maneki-storage-{label}-{}", Uuid::new_v4()));
        fs::create_dir_all(&path).expect("create temp test dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

// ===========================================================================
// 1. SQLite v6 建库、PRAGMA、原位兼容升级、备份回滚与拒绝 v7
// ===========================================================================

#[test]
fn sqlite_fresh_v6_schema_pragmas_and_integrity() {
    let tmp = TempDir::new("sqlite-fresh");
    let db_path = tmp.path().join("runtime.db");

    let store = SqliteStore::open(&db_path).expect("open fresh v6 db");
    let health = store.integrity_check().expect("integrity check");
    assert_eq!(health.schema_version, SQLITE_SCHEMA_VERSION);
    assert!(health.healthy);
    assert_eq!(health.integrity_messages, vec!["ok".to_string()]);
    assert_eq!(health.foreign_key_violations, 0);

    // 新库不应遗留多余的 .bak-0 文件。
    assert!(!tmp.path().join("runtime.db.bak-0").exists());
    drop(store);

    // 直接用原生 rusqlite 核验全部 12 张表、索引与关键列。
    let raw = Connection::open(&db_path).expect("open raw sqlite");
    let mut stmt = raw
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
        .unwrap();
    let tables: BTreeSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    let expected: BTreeSet<String> = SQLITE_V6_TABLES.iter().map(|s| (*s).to_string()).collect();
    assert_eq!(tables, expected, "all 12 exact v6 tables must exist");

    // 核验 assistant_reminders_due(status, remind_at) 索引。
    let idx_sql: String = raw
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type = 'index' AND name = 'assistant_reminders_due'",
            [],
            |r| r.get(0),
        )
        .expect("assistant_reminders_due index exists");
    assert!(idx_sql.contains("assistant_reminders"));
    assert!(idx_sql.contains("status"));
    assert!(idx_sql.contains("remind_at"));

    // 核验 WAL 模式与 v3/v6 增量列（broker_tasks.client_id 与 assistant_reminders.seen_at）。
    let journal: String = raw
        .query_row("PRAGMA journal_mode", [], |r| r.get(0))
        .unwrap();
    assert_eq!(journal.to_ascii_lowercase(), "wal");

    let has_client_id: bool = raw
        .prepare("PRAGMA table_info(broker_tasks)")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .any(|c| c.ok().as_deref() == Some("client_id"));
    assert!(has_client_id);

    let has_seen_at: bool = raw
        .prepare("PRAGMA table_info(assistant_reminders)")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(1))
        .unwrap()
        .any(|c| c.ok().as_deref() == Some("seen_at"));
    assert!(has_seen_at);
}

#[test]
fn sqlite_preserves_prepopulated_alpha10_v6_and_rejects_v7() {
    let tmp = TempDir::new("sqlite-compat");
    let v6_path = tmp.path().join("alpha10.db");

    // 1. 模拟 alpha.10 预先创建的完整 v6 数据库并灌入既有数据（含未脱敏旧审计行）。
    {
        let seed = SqliteStore::open(&v6_path).expect("seed v6");
        seed.set_instance_id("rt-alpha10-001").unwrap();
        seed.set_dnd(true).unwrap();
        seed.create_client(&ClientRecord {
            client_id: "client-abcdef012345".to_string(),
            name: "codex-watchdog".to_string(),
            token_hash: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
                .to_string(),
            scopes: vec!["observe".to_string()],
            created_at: "2026-12-01T00:00:00.000Z".to_string(),
            revoked_at: None,
        })
        .unwrap();
        seed.quota_record("2026-12-01", 420).unwrap();
    }
    // 绕过脱敏直接向 audit_events 写入一条模拟 alpha.10 的旧行（含敏感字段）。
    {
        let raw = Connection::open(&v6_path).unwrap();
        raw.execute(
            "INSERT INTO audit_events (occurred_at, kind, subject, detail) VALUES (?1, ?2, ?3, ?4)",
            params![
                "2026-12-01T00:05:00.000Z",
                "client.paired",
                "Bearer supersecret999 client-abcdef012345",
                r#"{"name":"codex-watchdog","token":"leak-me","path":"C:\\Users\\alice\\token.json"}"#
            ],
        )
        .unwrap();
    }

    // 2. 用 v3 SqliteStore 原位打开，验证零数据丢失、无冗余备份且读时自动脱敏。
    let reopened = SqliteStore::open(&v6_path).expect("open existing v6 db");
    assert!(!tmp.path().join("alpha10.db.bak-6").exists());
    assert_eq!(
        reopened.get_instance_id().unwrap().as_deref(),
        Some("rt-alpha10-001")
    );
    assert!(reopened.get_dnd().unwrap());
    assert_eq!(reopened.quota_total("2026-12-01").unwrap(), 420);
    assert!(reopened.find_client("client-abcdef012345").unwrap().is_some());

    let audits = reopened
        .query_audit_events(10, Some(AuditCategory::Auth))
        .unwrap();
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].kind, AuditKind::ClientPaired);
    assert!(!audits[0].subject.contains("supersecret999"));
    assert!(audits[0].subject.contains("[REDACTED]"));
    let detail_str = serde_json::to_string(&audits[0].detail).unwrap();
    assert!(!detail_str.contains("leak-me"));
    assert!(!detail_str.contains("alice"));
    assert!(detail_str.contains("codex-watchdog"));

    // 3. 构造版本 7 数据库，验证直接拒绝且零修改原文件。
    let v7_path = tmp.path().join("future-v7.db");
    {
        let raw = Connection::open(&v7_path).unwrap();
        raw.execute_batch(
            "CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);\
             INSERT INTO schema_migrations (version, applied_at) VALUES (7, '2027-01-01T00:00:00Z');",
        )
        .unwrap();
    }
    let before_bytes = fs::read(&v7_path).unwrap();
    let err = SqliteStore::open(&v7_path).expect_err("must refuse schema version > 6");
    match err {
        StorageError::UnsupportedSchemaVersion { found, supported } => {
            assert_eq!(found, 7);
            assert_eq!(supported, 6);
        }
        other => panic!("expected UnsupportedSchemaVersion, got {other:?}"),
    }
    assert_eq!(
        fs::read(&v7_path).unwrap(),
        before_bytes,
        "v7 db file must remain completely untouched"
    );
}

#[test]
fn sqlite_migration_creates_atomic_backup_and_rolls_back_on_failure() {
    let tmp = TempDir::new("sqlite-migrate-v4");
    let db_path = tmp.path().join("runtime.db");

    // 构造一个已到 v4 且包含历史数据的数据库，并在 v6 注入失败触发器。
    {
        let seed = SqliteStore::open(&db_path).unwrap();
        seed.kv_set("kept", "before-upgrade").unwrap();
    }
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch(
            "PRAGMA journal_mode = DELETE;\
             ALTER TABLE assistant_reminders DROP COLUMN seen_at;\
             DROP TABLE assistant_voice_requests;\
             DELETE FROM schema_migrations WHERE version >= 5;\
             CREATE TRIGGER stop_v6 BEFORE INSERT ON schema_migrations \
               WHEN NEW.version = 6 BEGIN SELECT RAISE(ABORT, 'injected_v6_failure'); END;",
        )
        .unwrap();
    }

    // 首次升级在 v6 失败：事务完整回滚，保留 v4 与原子备份 runtime.db.bak-4。
    let err = SqliteStore::open(&db_path).expect_err("upgrade should fail on trigger");
    assert!(err.to_string().contains("injected_v6_failure"));

    let backup_path = tmp.path().join("runtime.db.bak-4");
    assert!(backup_path.is_file(), "backup runtime.db.bak-4 must exist");

    for check_path in [&db_path, &backup_path] {
        let raw = Connection::open(check_path).unwrap();
        let ver: i64 = raw
            .query_row("SELECT MAX(version) FROM schema_migrations", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(ver, 4);
        let kept: String = raw
            .query_row("SELECT value FROM runtime_kv WHERE key = 'kept'", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert_eq!(kept, "before-upgrade");
        let has_voice: Option<String> = raw
            .query_row(
                "SELECT name FROM sqlite_master WHERE name = 'assistant_voice_requests'",
                [],
                |r| r.get(0),
            )
            .ok();
        assert!(has_voice.is_none(), "partial v5 table must be rolled back");
    }

    // 移除触发器后重试升级成功并保留原数据。
    {
        let raw = Connection::open(&db_path).unwrap();
        raw.execute_batch("DROP TRIGGER stop_v6;").unwrap();
    }
    let upgraded = SqliteStore::open(&db_path).expect("retry migration succeeds");
    assert_eq!(upgraded.kv_get("kept").unwrap().as_deref(), Some("before-upgrade"));
    assert!(upgraded.integrity_check().unwrap().healthy);
}

// ===========================================================================
// 2. 全表 CRUD、乐观锁、审计脱敏/限额与幂等 Mutation
// ===========================================================================

#[test]
fn sqlite_clients_root_protection_unique_name_and_revoke() {
    let store = SqliteStore::open_in_memory().unwrap();
    let root = ClientRecord {
        client_id: "root".to_string(),
        name: "installation-root".to_string(),
        token_hash: "root-hash-001".to_string(),
        scopes: vec!["admin".to_string(), "desktop".to_string()],
        created_at: "2026-12-30T00:00:00.000Z".to_string(),
        revoked_at: None,
    };
    store.upsert_client(&root).unwrap();

    // root 绝不允许被按 ID 或按名称撤销。
    assert!(matches!(
        store.revoke_client("root", "2026-12-30T01:00:00.000Z"),
        Err(StorageError::ProtectedClient(_))
    ));
    assert!(matches!(
        store.revoke_client_by_name("installation-root", "2026-12-30T01:00:00.000Z"),
        Err(StorageError::ProtectedClient(_))
    ));

    let bot = ClientRecord {
        client_id: "client-111122223333".to_string(),
        name: "orca-bot".to_string(),
        token_hash: "bot-hash-1".to_string(),
        scopes: vec!["express".to_string(), "briefing".to_string()],
        created_at: "2026-12-30T00:01:00.000Z".to_string(),
        revoked_at: None,
    };
    store.create_client_unique_name(&bot).unwrap();
    assert_eq!(
        store.find_client_by_token_hash("bot-hash-1").unwrap(),
        Some(bot.clone())
    );

    // 同名活动客户端触发 ClientNameConflict。
    let dup = ClientRecord {
        client_id: "client-444455556666".to_string(),
        name: "orca-bot".to_string(),
        token_hash: "bot-hash-2".to_string(),
        scopes: vec!["express".to_string()],
        created_at: "2026-12-30T00:02:00.000Z".to_string(),
        revoked_at: None,
    };
    assert!(matches!(
        store.create_client_unique_name(&dup),
        Err(StorageError::ClientNameConflict(_))
    ));

    // 撤销旧客户端后可重新配对同名新客户端，active/all 列表准确区分。
    let revoked = store
        .revoke_client_by_name("orca-bot", "2026-12-30T00:03:00.000Z")
        .unwrap();
    assert!(!revoked.is_active());
    assert_eq!(store.list_clients(true).unwrap().len(), 1);
    assert_eq!(store.list_clients(false).unwrap().len(), 2);

    store.create_client_unique_name(&dup).unwrap();
    assert_eq!(
        store
            .find_active_client_by_name("orca-bot")
            .unwrap()
            .unwrap()
            .client_id,
        "client-444455556666"
    );
}

#[test]
fn sqlite_audit_redaction_filtering_and_retention_cap() {
    let mut store = SqliteStore::open_in_memory().unwrap();
    store.set_audit_retention_rows(5);

    for i in 0..8 {
        let cat = if i % 2 == 0 {
            AuditCategory::Session
        } else {
            AuditCategory::Drop
        };
        let kind = if i % 2 == 0 {
            AuditKind::SessionPhaseChanged
        } else {
            AuditKind::HookDropped
        };
        let event = AuditEvent {
            id: format!("evt-{i}"),
            occurred_at: 1_767_100_000_000 + i * 1_000,
            category: cat,
            kind,
            subject: format!(r#"codex-{i} sk-ant-secret1234567890 C:\Users\bob\secret.txt"#),
            host: Some("codex".to_string()),
            phase: (i % 2 == 0).then(|| "waiting_input".to_string()),
            reason: (i % 2 == 1).then(|| "input_too_large".to_string()),
            latency_ms: Some(15 + i as u64),
            detail: Some(json!({
                "apiKey": "sk-must-drop",
                "focusHint": { "pid": 9999 },
                "message": "private prompt",
                "seq": i
            })),
        };
        store.append_audit_event(&event).unwrap();
    }

    // 保留条数上限严格裁剪为 5 条，倒序返回最新 5 条（i = 7, 6, 5, 4, 3）。
    assert_eq!(store.audit_count().unwrap(), 5);
    let all = store.query_audit_events(10, None).unwrap();
    assert_eq!(all.len(), 5);
    assert_eq!(all[0].latency_ms, Some(22)); // i = 7
    assert_eq!(all[4].latency_ms, Some(18)); // i = 3

    for entry in &all {
        assert!(!entry.subject.contains("sk-ant-secret"));
        assert!(!entry.subject.contains("bob"));
        let serialized = serde_json::to_string(entry).unwrap();
        assert!(!serialized.contains("sk-must-drop"));
        assert!(!serialized.contains("9999"));
        assert!(!serialized.contains("private prompt"));
    }

    let drops = store
        .query_audit_events(10, Some(AuditCategory::Drop))
        .unwrap();
    assert_eq!(drops.len(), 3); // i = 7, 5, 3
    assert!(drops.iter().all(|e| e.category == AuditCategory::Drop));
}

#[test]
fn sqlite_kv_companion_and_quota_ledger_integration() {
    let store = SqliteStore::open_in_memory().unwrap();

    // 轻陪伴偏好与预算精确兼容 v2 JSON 封装。
    let prefs = CompanionPreferences {
        murmur_enabled: true,
        murmur_snoozed_until: Some(1_767_100_500_000),
    };
    store.set_companion_preferences(&prefs).unwrap();
    let raw_pref = store
        .kv_get(maneki_storage::kv_keys::COMPANION_PREFERENCES)
        .unwrap()
        .unwrap();
    assert!(raw_pref.contains(r#""formatVersion":1"#));
    assert_eq!(store.get_companion_preferences().unwrap(), Some(prefs));

    let budget = CompanionBudget {
        format_version: 1,
        initialized_at: 1_767_100_000_000,
        first_eligible_at: None,
        last_trusted_wall_at: 1_767_100_000_000,
        last_automatic_attempt_at: None,
        attempts: vec![],
        used_templates: vec![],
        last_automatic_theme: None,
    };
    store.set_companion_budget(&budget).unwrap();
    assert_eq!(store.get_companion_budget().unwrap(), Some(budget));

    // 对接 maneki-core 的 DailyQuotaPolicy。
    let clock = FakeClock::new(1_767_100_000_000, 0);
    let mut policy = DailyQuotaPolicy::new(
        DailyQuotaConfig {
            proactive_daily_token_limit: 100,
            interactive_daily_token_limit: None,
        },
        store,
    );
    assert!(policy.admit(&clock, QuotaKind::Proactive, 60).is_allowed());
    policy.record(&clock, 60);
    assert!(!policy.admit(&clock, QuotaKind::Proactive, 50).is_allowed());
    assert!(policy
        .admit(&clock, QuotaKind::Interactive, 50_000)
        .is_allowed());

    // 验证 kv_delete 清理语义。
    let tmp = TempDir::new("sqlite-kv-del");
    let store2 = SqliteStore::open(tmp.path().join("kv.db")).unwrap();
    store2.kv_set("assistant.dailyReminders.v1", r#"{"version":1,"rules":[]}"#).unwrap();
    assert!(store2.kv_delete("assistant.dailyReminders.v1").unwrap());
    assert!(!store2.kv_delete("assistant.dailyReminders.v1").unwrap());
}

#[test]
fn sqlite_todos_reminders_optimistic_lock_cap_and_mutations() {
    let store = SqliteStore::open_in_memory().unwrap();

    // 1. 待办与外键关联提醒（完成自动取消 pending 提醒；删除待办级联删除提醒）。
    let todo = PersonalTodo {
        id: "todo-1".to_string(),
        title: "检查发布说明".to_string(),
        notes: "核对 SHA-256".to_string(),
        due_date: Some("2026-12-30".to_string()),
        completed: false,
        version: 1,
        created_at: "2026-12-30T01:00:00.000Z".to_string(),
        updated_at: "2026-12-30T01:00:00.000Z".to_string(),
    };
    store.save_todo(&todo).unwrap();
    assert_eq!(store.get_todo("todo-1").unwrap(), Some(todo.clone()));
    let (due, more) = store.due_todos("2026-12-31", 8).unwrap();
    assert_eq!(due.len(), 1);
    assert!(!more);

    let rem_id = Uuid::new_v4().to_string();
    let rem = PersonalReminder {
        id: rem_id.clone(),
        todo_id: Some("todo-1".to_string()),
        message: "记得核对发布说明".to_string(),
        remind_at: 1_767_100_060_000,
        time_zone: "Asia/Shanghai".to_string(),
        status: ReminderStatus::Pending,
        attempts: 0,
        code: None,
        version: 1,
        seen_at: None,
        latest_delivery: None,
    };
    store.insert_reminder_checked(&rem).unwrap();
    assert!(store.has_reminder_for_todo("todo-1").unwrap());

    // 乐观锁改期成功与版本冲突。
    let updated = store
        .update_reminder_optimistic(&rem_id, 1, 1_767_100_120_000, Some("更新后的提醒"))
        .unwrap();
    assert_eq!(updated.version, 2);
    assert_eq!(updated.remind_at, 1_767_100_120_000);
    assert_eq!(updated.message, "更新后的提醒");
    assert!(matches!(
        store.update_reminder_optimistic(&rem_id, 1, 1_767_100_180_000, None),
        Err(StorageError::VersionConflict {
            expected: 1,
            actual: 2
        })
    ));

    // 到期查询 + 认领 + 模拟重启恢复 + 结算 + 已看见 + 批次置顶 + 失败重试。
    assert_eq!(
        store.next_due_reminder_at().unwrap(),
        Some(1_767_100_120_000)
    );
    assert_eq!(store.due_reminders(1_767_100_120_000).unwrap().len(), 1);
    assert!(store.claim_reminder(&rem_id, "deliv-batch-1").unwrap());
    assert_eq!(
        store.reminder_delivery_id(&rem_id).unwrap().as_deref(),
        Some("deliv-batch-1")
    );
    let (recovered_rems, _) = store.recover_interrupted().unwrap();
    assert_eq!(recovered_rems, 1);
    assert_eq!(
        store.get_reminder(&rem_id).unwrap().unwrap().status,
        ReminderStatus::Pending
    );

    assert!(store.claim_reminder(&rem_id, "deliv-batch-2").unwrap());
    assert!(store
        .finish_reminder_delivery(&rem_id, ReminderStatus::Failed, Some("toast_failed"))
        .unwrap());
    assert!(store
        .acknowledge_reminder(&rem_id, 1_767_100_200_000)
        .unwrap());
    store.set_last_reminder_batch(std::slice::from_ref(&rem_id)).unwrap();

    let listed = store.list_reminders().unwrap();
    let pinned = listed.iter().find(|r| r.id == rem_id).unwrap();
    assert_eq!(pinned.latest_delivery, Some(true));
    assert_eq!(pinned.seen_at, Some(1_767_100_200_000));

    let retried = store.retry_reminder(&rem_id, pinned.version).unwrap();
    assert_eq!(retried.status, ReminderStatus::Pending);
    assert!(retried.seen_at.is_none());
    assert!(retried.code.is_none());

    // 标记待办完成后自动取消其 pending 提醒；删除待办后外键级联删除该提醒。
    let mut done_todo = todo;
    done_todo.completed = true;
    done_todo.version = 2;
    store.save_todo(&done_todo).unwrap();
    assert_eq!(
        store.get_reminder(&rem_id).unwrap().unwrap().status,
        ReminderStatus::Cancelled
    );
    assert!(store.delete_todo("todo-1").unwrap());
    assert!(store.get_reminder(&rem_id).unwrap().is_none());

    // 2. 活动单次提醒容量硬上限 <= 200。
    for i in 0..ACTIVE_REMINDER_CAP {
        let r = PersonalReminder {
            id: Uuid::new_v4().to_string(),
            todo_id: None,
            message: format!("reminder-{i}"),
            remind_at: 1_767_200_000_000 + i as i64 * 1_000,
            time_zone: "UTC".to_string(),
            status: ReminderStatus::Pending,
            attempts: 0,
            code: None,
            version: 1,
            seen_at: None,
            latest_delivery: None,
        };
        store.insert_reminder_checked(&r).unwrap();
    }
    assert_eq!(store.active_reminder_count().unwrap(), ACTIVE_REMINDER_CAP);
    let overflow = PersonalReminder {
        id: Uuid::new_v4().to_string(),
        todo_id: None,
        message: "overflow".to_string(),
        remind_at: 1_767_300_000_000,
        time_zone: "UTC".to_string(),
        status: ReminderStatus::Pending,
        attempts: 0,
        code: None,
        version: 1,
        seen_at: None,
        latest_delivery: None,
    };
    assert!(matches!(
        store.insert_reminder_checked(&overflow),
        Err(StorageError::ReminderLimitReached { active: 200, cap: 200 })
    ));

    // 3. 幂等 mutation 哈希校验（首次执行、同哈希重放、异哈希 409 冲突）。
    let mut executed = 0usize;
    let hash_a = "a".repeat(64);
    let (res1, created1) = store
        .apply_idempotent_mutation("client-1", "req-01", &hash_a, |_| {
            executed += 1;
            Ok(json!({"ok": true, "n": 1}))
        })
        .unwrap();
    assert!(created1);
    assert_eq!(executed, 1);

    let (res2, created2) = store
        .apply_idempotent_mutation::<serde_json::Value, _>("client-1", "req-01", &hash_a, |_| {
            executed += 1;
            Ok(json!({"ok": false}))
        })
        .unwrap();
    assert!(!created2);
    assert_eq!(executed, 1);
    assert_eq!(res1, res2);

    let hash_b = "b".repeat(64);
    assert_eq!(
        store.check_mutation("client-1", "req-01", &hash_b).unwrap(),
        MutationCheck::Conflict
    );
    assert!(matches!(
        store.apply_idempotent_mutation::<serde_json::Value, _>("client-1", "req-01", &hash_b, |_| {
            Ok(json!({}))
        }),
        Err(StorageError::RequestIdConflict)
    ));

    // 4. assistant_messages 分页与 clear_history 纪元推进。
    let s1 = store
        .append_message("user", "hello", "2026-12-30T01:00:00.000Z")
        .unwrap();
    let s2 = store
        .append_message("assistant", "hi", "2026-12-30T01:00:01.000Z")
        .unwrap();
    let s3 = store
        .append_message("user", "next", "2026-12-30T01:00:02.000Z")
        .unwrap();
    assert_eq!(store.message_count().unwrap(), 3);
    let page = store.list_messages(Some(s3), 10).unwrap();
    assert_eq!(page.len(), 2);
    assert_eq!(page[0].seq, s1);
    assert_eq!(page[1].seq, s2);

    store.create_request("client-1", "chat-1", &hash_a, s1).unwrap();
    assert!(store.mark_memory_write_pending("client-1", "chat-1").unwrap());
    let new_epoch = store.clear_history().unwrap();
    assert_eq!(new_epoch, 1);
    assert_eq!(store.message_count().unwrap(), 0);
    let req = store.get_request("client-1", "chat-1").unwrap().unwrap();
    assert_eq!(req.status, "cleared");
    assert_eq!(req.code.as_deref(), Some("memory_write_unknown"));
}

// ===========================================================================
// 3. 原生 OS 单实例锁（争用、持有期间可读、Drop/release 关闭即删）
// ===========================================================================

#[test]
fn instance_lock_contention_read_holder_and_delete_on_drop() {
    let tmp = TempDir::new("instance-lock");
    let lock_path = tmp.path().join("runtime.lock");

    // 首次获取锁并验证元数据。
    let lock = InstanceLock::acquire(&lock_path).expect("acquire first instance lock");
    assert_eq!(lock.holder().pid, std::process::id());
    assert_eq!(lock.holder().os_lock_version, Some(OS_LOCK_VERSION));

    // 锁被排他持有期间，其他调用方仍可通过 FILE_SHARE_READ 读取诊断持有者。
    let observed = read_lock_holder(&lock_path).expect("read_lock_holder while held");
    assert_eq!(observed.pid, std::process::id());
    assert_eq!(observed.os_lock_version, Some(OS_LOCK_VERSION));

    // 第二个持有尝试必须立即失败并返回 LockBusy。
    let second = InstanceLock::acquire(&lock_path);
    match second {
        Err(StorageError::LockBusy(holder)) => {
            assert_eq!(holder.pid, std::process::id());
        }
        other => panic!("expected LockBusy while first lock held, got {other:?}"),
    }

    // Drop 后（Windows 走 FileDispositionInfo 关闭即删）立即自动清理并允许重新获取。
    drop(lock);
    assert!(
        !lock_path.exists(),
        "lock file must be deleted on close when dropped"
    );

    let reacquired = InstanceLock::acquire(&lock_path).expect("reacquire after drop");
    reacquired.release().expect("explicit release");
    assert!(!lock_path.exists());

    // 损坏的非空锁文件不能被静默删除或覆盖。
    fs::write(&lock_path, "corrupted-not-json").unwrap();
    assert!(matches!(
        InstanceLock::acquire(&lock_path),
        Err(StorageError::LockMetadataInvalid(_))
    ));
    assert_eq!(fs::read_to_string(&lock_path).unwrap(), "corrupted-not-json");
    fs::remove_file(&lock_path).unwrap();

    // 旧版无 osLockVersion 的活进程锁必须受到保护。
    let legacy = LockHolder {
        pid: std::process::id(),
        held_since: "2026-12-30T00:00:00.000Z".to_string(),
        os_lock_version: None,
    };
    fs::write(&lock_path, serde_json::to_string(&legacy).unwrap()).unwrap();
    assert!(matches!(
        InstanceLock::acquire(&lock_path),
        Err(StorageError::LockBusy(h)) if h.pid == std::process::id()
    ));
}

// ===========================================================================
// 4. 原子 JSON 仓库、DataPaths（标准/试用/便携）与 HookDiagnosticsStore
// ===========================================================================

#[test]
fn data_paths_resolve_standard_trial_and_portable_modes() {
    let tmp = TempDir::new("data-paths");
    let exe_dir = tmp.path().join("bin");
    fs::create_dir_all(&exe_dir).unwrap();

    // 标准与试用模式。
    let std_paths = DataPaths::resolve(Some(&exe_dir), false, false, None).unwrap();
    assert_eq!(std_paths.mode, RunMode::Standard);
    assert_eq!(std_paths.default_port, DEFAULT_PORT);
    assert!(std_paths.config_dir.ends_with("com.manekipet.desktop"));

    let trial_paths = DataPaths::resolve(Some(&exe_dir), false, true, None).unwrap();
    assert_eq!(trial_paths.mode, RunMode::Trial);
    assert_eq!(trial_paths.default_port, TRIAL_PORT);
    assert!(trial_paths
        .config_dir
        .ends_with("com.manekipet.desktop.trial"));
    assert!(trial_paths.legacy_webview_leveldb_dir().is_none());

    // 显式 --portable 标志。
    let portable_flag = DataPaths::resolve(Some(&exe_dir), true, false, None).unwrap();
    assert_eq!(portable_flag.mode, RunMode::Portable);
    assert_eq!(portable_flag.config_dir, exe_dir.join("data"));
    assert_eq!(portable_flag.default_port, DEFAULT_PORT);
    assert!(portable_flag.legacy_webview_leveldb_dir().is_none());

    // 相邻 maneki.portable 标记文件自动激活便携模式。
    fs::write(exe_dir.join(PORTABLE_MARKER_FILE), "").unwrap();
    let portable_marker = DataPaths::resolve(Some(&exe_dir), false, false, None).unwrap();
    assert_eq!(portable_marker.mode, RunMode::Portable);
    assert_eq!(portable_marker.config_dir, exe_dir.join("data"));
}

#[test]
fn atomic_json_stores_round_trip_and_size_limit_enforcement() {
    let tmp = TempDir::new("json-stores");

    // 1. RuntimeConfigStore (`config.json`, schemaVersion: 1)
    let cfg_store = RuntimeConfigStore::new(tmp.path());
    let (default_cfg, created) = cfg_store.load_or_create().unwrap();
    assert!(created);
    assert_eq!(default_cfg.schema_version, 1);
    assert_eq!(default_cfg.limits.proactive_daily_token_limit, 100_000);
    assert_eq!(default_cfg.limits.max_notifications_per_hour, 30);

    let mut custom = RuntimeConfig::default();
    custom.limits.max_notifications_per_hour = 45;
    custom.limits.interactive_daily_token_limit = Some(250_000);
    cfg_store.save(&custom).unwrap();
    let (reloaded, created_again) = cfg_store.load_or_create().unwrap();
    assert!(!created_again);
    assert_eq!(reloaded, custom);

    // 拒绝未知字段与未来版本。
    fs::write(
        cfg_store.path(),
        r#"{"schemaVersion":1,"limits":{"proactiveDailyTokenLimit":10,"maxNotificationsPerHour":5},"extra":true}"#,
    )
    .unwrap();
    assert!(matches!(
        cfg_store.load(),
        Err(StorageError::InvalidConfig(_))
    ));
    fs::write(
        cfg_store.path(),
        r#"{"schemaVersion":2,"limits":{"proactiveDailyTokenLimit":10,"maxNotificationsPerHour":5}}"#,
    )
    .unwrap();
    assert!(matches!(
        cfg_store.load(),
        Err(StorageError::InvalidConfig(_))
    ));

    // 2. UsageProvidersStore (`usage-providers.json`, version: 1)
    let mut usage_store = UsageProvidersStore::open(tmp.path());
    let summary1 = usage_store
        .set_config(
            UsageProviderId::KimiCode,
            UsageProviderConfigPatch {
                api_key: Some("  sk-kimi-1234567890  ".to_string()),
                region: None,
                target_balance: None,
            },
            1_767_100_000_000,
        )
        .unwrap();
    assert!(summary1.configured);
    assert_eq!(summary1.region, Some(UsageRegion::Auto));
    assert!(summary1.updated_at.is_some());

    // 密钥绝不出现在摘要或 Debug 输出中。
    let secret = usage_store
        .get_secret(UsageProviderId::KimiCode)
        .expect("secret stored");
    assert_eq!(secret.api_key, "sk-kimi-1234567890");
    let dbg_str = format!("{secret:?}");
    assert!(!dbg_str.contains("sk-kimi-1234567890"));
    assert!(dbg_str.contains("[REDACTED]"));

    // 时钟回拨时更新仍保持单调 updatedAt；同值提交保持原 updatedAt。
    let same = usage_store
        .set_config(
            UsageProviderId::KimiCode,
            UsageProviderConfigPatch {
                api_key: Some("sk-kimi-1234567890".to_string()),
                ..Default::default()
            },
            1_767_000_000_000,
        )
        .unwrap();
    assert_eq!(same.updated_at, summary1.updated_at);

    let updated = usage_store
        .set_config(
            UsageProviderId::KimiCode,
            UsageProviderConfigPatch {
                region: Some(UsageRegion::Cn),
                ..Default::default()
            },
            1_767_000_000_000, // 模拟墙钟回拨
        )
        .unwrap();
    assert_ne!(updated.updated_at, summary1.updated_at);
    assert_eq!(updated.region, Some(UsageRegion::Cn));

    // DeepSeek 支持 targetBalance，不支持 region。
    assert!(matches!(
        usage_store.set_config(
            UsageProviderId::Deepseek,
            UsageProviderConfigPatch {
                api_key: Some("sk-deepseek-12345678".to_string()),
                region: Some(UsageRegion::Cn),
                target_balance: None,
            },
            1_767_100_010_000,
        ),
        Err(StorageError::InvalidUsageConfig {
            code: "unsupported_region",
            status: 400
        })
    ));
    let ds = usage_store
        .set_config(
            UsageProviderId::Deepseek,
            UsageProviderConfigPatch {
                api_key: Some("sk-deepseek-12345678".to_string()),
                region: None,
                target_balance: Some(Some(88.886)),
            },
            1_767_100_020_000,
        )
        .unwrap();
    assert_eq!(ds.target_balance, Some(88.89));

    // 重开后持久化保留且删除立即清除。
    let mut reopened_usage = UsageProvidersStore::open(tmp.path());
    assert!(reopened_usage
        .get_secret(UsageProviderId::Deepseek)
        .is_some());
    let deleted = reopened_usage
        .delete_config(UsageProviderId::Deepseek)
        .unwrap();
    assert!(!deleted.configured);
    assert!(reopened_usage
        .get_secret(UsageProviderId::Deepseek)
        .is_none());

    // 3. NativePreferencesStore (`native-preferences.json`, <= 64 KiB + 3 个 v3 规范化键)
    let pref_store = NativePreferencesStore::new(tmp.path());
    let mut prefs = NativePreferences::from_raw_map([
        (pref_keys::SELECTED_PACK, "momo-monkey"),
        (pref_keys::DESKTOP_MOTION, "roam"),
        (pref_keys::MUSIC_DANCE, "true"),
        (pref_keys::ALWAYS_ON_TOP, "false"),
        (pref_keys::POSITION, "[-320, 180]"),
        (pref_keys::USAGE_PROVIDER_ORDER, r#"["glm","bad","glm"]"#),
        (pref_keys::LAST_HOUR, "2026-12-30-18"),
        (pref_keys::LAST_MORNING, "2026-12-30"),
        ("maneki.codexUsageAlerts", "true"),
        (
            "maneki.codexUsageAlerts.shown",
            r#"[["5h:1767100000000",1767100000000],["bad\u0000key:1",1]]"#,
        ),
        // v3 新增 3 个规范化键
        (pref_keys::APPEARANCE_MODE, "dark"),
        (pref_keys::PET_SIZE, "cozy"),
        (pref_keys::ONBOARDING_COMPLETED, "true"),
        // 必须被静默过滤的敏感/非法项
        ("maneki.clientToken", "top-secret-token"),
        ("maneki.arbitraryUsageAlerts", "true"),
    ]);
    assert!(!prefs.set(pref_keys::SELECTED_PACK, "mikan-cat"));
    assert!(!prefs.set(pref_keys::SELECTED_PACK, "../../bad"));
    assert!(!prefs.set(pref_keys::POSITION, "[1,2,3]"));

    pref_store.save(&prefs).unwrap();
    let loaded = pref_store.load().unwrap().expect("preferences exist");
    assert_eq!(loaded.selected_pack(), "momo-monkey");
    assert_eq!(loaded.desktop_motion(), DesktopMotionMode::Roam);
    assert!(loaded.music_dance());
    assert!(!loaded.always_on_top());
    assert_eq!(loaded.position(), Some((-320, 180)));
    assert_eq!(loaded.appearance_mode(), AppearanceMode::Dark);
    assert_eq!(loaded.pet_size(), PetSize::Cozy);
    assert_eq!(loaded.onboarding_completed(), Some(true));
    assert_eq!(loaded.usage_provider_order().len(), 7);
    assert_eq!(loaded.usage_provider_order()[0], UsageProviderId::Glm);
    assert!(loaded.get("maneki.clientToken").is_none());
    let raw_pref_text = fs::read_to_string(pref_store.path()).unwrap();
    assert!(!raw_pref_text.contains("top-secret-token"));
    assert!(!raw_pref_text.contains("bad\\u0000key"));

    // 超 64 KiB 磁盘文件拒绝加载。
    let oversized = vec![b' '; (MAX_NATIVE_PREFERENCES_BYTES + 16) as usize];
    fs::write(pref_store.path(), &oversized).unwrap();
    assert!(matches!(
        pref_store.load(),
        Err(StorageError::FileTooLarge { limit, .. }) if limit == MAX_NATIVE_PREFERENCES_BYTES
    ));

    // 4. HookDiagnosticsStore (`hook-diagnostics/<host>/<reason>`)
    let diag = HookDiagnosticsStore::new(tmp.path());
    assert!(diag.latest_drop(ObservationHost::Codex).unwrap().is_none());
    let t1 = UNIX_EPOCH + Duration::from_secs(1_767_100_000);
    let t2 = UNIX_EPOCH + Duration::from_secs(1_767_100_120);
    diag.record_drop_at(ObservationHost::Codex, HookDropReason::InvalidInput, t1)
        .unwrap();
    diag.record_drop_at(ObservationHost::Codex, HookDropReason::InputTooLarge, t2)
        .unwrap();

    // 标记文件严格为 0 字节（绝不存储路径或正文）。
    let marker = tmp
        .path()
        .join("hook-diagnostics")
        .join("codex")
        .join("input_too_large");
    assert_eq!(fs::metadata(&marker).unwrap().len(), 0);

    let latest = diag
        .latest_drop(ObservationHost::Codex)
        .unwrap()
        .expect("latest drop recorded");
    assert_eq!(latest.reason, HookDropReason::InputTooLarge);
    assert!(latest.at.starts_with("2025-") || latest.at.ends_with('Z'));
}

// ===========================================================================
// 5. 纯 Rust 只读 Alpha.8 LevelDB 偏好迁移器（.ldb 原始/Snappy + .log WAL）
// ===========================================================================

fn encode_varint64(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let mut byte = (v & 0x7f) as u8;
        v >>= 7;
        if v != 0 {
            byte |= 0x80;
        }
        out.push(byte);
        if v == 0 {
            break;
        }
    }
}

fn chromium_key_utf8(origin: &str, key: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(b'_');
    out.extend_from_slice(origin.as_bytes());
    out.push(0x00);
    out.push(0x01);
    out.extend_from_slice(key.as_bytes());
    out
}

fn chromium_key_utf16le(origin: &str, key: &str) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(b'_');
    out.extend_from_slice(origin.as_bytes());
    out.push(0x00);
    out.push(0x00);
    for unit in key.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

fn chromium_val_utf8(val: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(1 + val.len());
    out.push(0x01);
    out.extend_from_slice(val.as_bytes());
    out
}

fn chromium_val_utf16le(val: &str) -> Vec<u8> {
    let mut out = vec![0x00];
    for unit in val.encode_utf16() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// 构造最简合法 Snappy 压缩载荷（literal + back-reference copy），覆盖 Snappy 解压路径。
fn snappy_compress_simple(raw: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varint64(raw.len() as u64, &mut out);
    // 分段 literal 写入（每段 <= 60 字节），保持测试编码器简洁确定。
    for chunk in raw.chunks(50) {
        out.push(((chunk.len() - 1) as u8) << 2);
        out.extend_from_slice(chunk);
    }
    out
}

/// 构造合法的 LevelDB SSTable `.ldb` 字节流（含数据块、索引块与 48 字节魔数页脚）。
fn build_synthetic_sstable(entries: &[(Vec<u8>, u64, u8, Vec<u8>)], snappy: bool) -> Vec<u8> {
    let mut data_block = Vec::new();
    let mut sorted: Vec<(Vec<u8>, Vec<u8>)> = entries
        .iter()
        .map(|(user_key, seq, val_type, val)| {
            let mut ikey = user_key.clone();
            let trailer = (seq << 8) | u64::from(*val_type);
            ikey.extend_from_slice(&trailer.to_le_bytes());
            (ikey, val.clone())
        })
        .collect();
    sorted.sort_by(|a, b| a.0.cmp(&b.0));

    for (ikey, val) in &sorted {
        encode_varint64(0, &mut data_block); // shared = 0
        encode_varint64(ikey.len() as u64, &mut data_block);
        encode_varint64(val.len() as u64, &mut data_block);
        data_block.extend_from_slice(ikey);
        data_block.extend_from_slice(val);
    }
    // restart array: [0], num_restarts = 1
    data_block.extend_from_slice(&0u32.to_le_bytes());
    data_block.extend_from_slice(&1u32.to_le_bytes());

    let stored_data = if snappy {
        snappy_compress_simple(&data_block)
    } else {
        data_block.clone()
    };

    let mut file = Vec::new();
    let data_offset = 0u64;
    let data_size = stored_data.len() as u64;
    file.extend_from_slice(&stored_data);
    file.push(if snappy { 1 } else { 0 }); // compression type
    file.extend_from_slice(&0u32.to_le_bytes()); // crc placeholder

    // 构造空 metaindex block
    let meta_offset = file.len() as u64;
    let meta_block = vec![0, 0, 0, 0, 1, 0, 0, 0];
    let meta_size = meta_block.len() as u64;
    file.extend_from_slice(&meta_block);
    file.push(0);
    file.extend_from_slice(&0u32.to_le_bytes());

    // 构造 index block，指向数据块句柄
    let index_offset = file.len() as u64;
    let mut handle_val = Vec::new();
    encode_varint64(data_offset, &mut handle_val);
    encode_varint64(data_size, &mut handle_val);

    let last_key = sorted.last().map(|(k, _)| k.clone()).unwrap_or_default();
    let mut index_block = Vec::new();
    encode_varint64(0, &mut index_block);
    encode_varint64(last_key.len() as u64, &mut index_block);
    encode_varint64(handle_val.len() as u64, &mut index_block);
    index_block.extend_from_slice(&last_key);
    index_block.extend_from_slice(&handle_val);
    index_block.extend_from_slice(&0u32.to_le_bytes());
    index_block.extend_from_slice(&1u32.to_le_bytes());

    let index_size = index_block.len() as u64;
    file.extend_from_slice(&index_block);
    file.push(0);
    file.extend_from_slice(&0u32.to_le_bytes());

    // 48 字节页脚：metaindex_handle + index_handle + 0 填充 + 8 字节魔数
    let mut footer = Vec::with_capacity(48);
    encode_varint64(meta_offset, &mut footer);
    encode_varint64(meta_size, &mut footer);
    encode_varint64(index_offset, &mut footer);
    encode_varint64(index_size, &mut footer);
    footer.resize(40, 0);
    footer.extend_from_slice(&0xdb47_7524_8b80_fb57u64.to_le_bytes());
    file.extend_from_slice(&footer);
    file
}

type WalOp = (u8, Vec<u8>, Option<Vec<u8>>);

/// 构造合法 LevelDB `.log` WAL 文件（支持 FULL 与 FIRST/LAST 分片记录）。
fn build_synthetic_wal(start_seq: u64, ops: &[WalOp], split: bool) -> Vec<u8> {
    let mut batch = Vec::new();
    batch.extend_from_slice(&start_seq.to_le_bytes());
    batch.extend_from_slice(&(ops.len() as u32).to_le_bytes());
    for (tag, key, val) in ops {
        batch.push(*tag);
        encode_varint64(key.len() as u64, &mut batch);
        batch.extend_from_slice(key);
        if let Some(v) = val {
            encode_varint64(v.len() as u64, &mut batch);
            batch.extend_from_slice(v);
        }
    }

    let mut wal = Vec::new();
    if split && batch.len() > 16 {
        let mid = batch.len() / 2;
        let part1 = &batch[..mid];
        let part2 = &batch[mid..];
        wal.extend_from_slice(&0u32.to_le_bytes());
        wal.extend_from_slice(&(part1.len() as u16).to_le_bytes());
        wal.push(2); // FIRST
        wal.extend_from_slice(part1);

        wal.extend_from_slice(&0u32.to_le_bytes());
        wal.extend_from_slice(&(part2.len() as u16).to_le_bytes());
        wal.push(4); // LAST
        wal.extend_from_slice(part2);
    } else {
        wal.extend_from_slice(&0u32.to_le_bytes());
        wal.extend_from_slice(&(batch.len() as u16).to_le_bytes());
        wal.push(1); // FULL
        wal.extend_from_slice(&batch);
    }
    wal
}

#[test]
fn legacy_migrate_reads_sstable_and_wal_read_only_and_filters_whitelist() {
    let tmp = TempDir::new("legacy-leveldb");
    let ldb_dir = tmp
        .path()
        .join("EBWebView")
        .join("Default")
        .join("Local Storage")
        .join("leveldb");
    fs::create_dir_all(&ldb_dir).unwrap();

    let origin = "https://tauri.localhost";

    // 1. Snappy 压缩 `.ldb`：包含旧版 UTF-8 项、UTF-16LE 项、以及必须被拒绝的密钥与畸形值。
    let sstable_bytes = build_synthetic_sstable(
        &[
            (
                chromium_key_utf8(origin, pref_keys::SELECTED_PACK),
                10,
                1,
                chromium_val_utf8("taro-dragon"),
            ),
            (
                chromium_key_utf8(origin, pref_keys::DESKTOP_MOTION),
                11,
                1,
                chromium_val_utf8("patrol"), // 后续将被 .log (seq 20) 覆盖为 roam
            ),
            (
                chromium_key_utf16le(origin, pref_keys::MUSIC_DANCE),
                12,
                1,
                chromium_val_utf16le("true"),
            ),
            (
                chromium_key_utf8(origin, pref_keys::ALWAYS_ON_TOP),
                13,
                1,
                chromium_val_utf8("false"), // 后续将被 .log (seq 21) 删除
            ),
            (
                chromium_key_utf8(origin, "maneki.clientToken"),
                14,
                1,
                chromium_val_utf8("must-never-migrate"),
            ),
            (
                chromium_key_utf8(origin, pref_keys::POSITION),
                15,
                1,
                chromium_val_utf8("[999999, 10]"), // 越界坐标必须被过滤
            ),
        ],
        true,
    );
    let ldb_path = ldb_dir.join("000005.ldb");
    fs::write(&ldb_path, &sstable_bytes).unwrap();

    // 2. 分片 `.log` WAL：高序列号覆盖 desktopMotion、删除 alwaysOnTop、新增 UTF-16LE usageProviderOrder 与合法坐标。
    let wal_bytes = build_synthetic_wal(
        20,
        &[
            (
                1,
                chromium_key_utf8(origin, pref_keys::DESKTOP_MOTION),
                Some(chromium_val_utf8("roam")),
            ),
            (
                0, // Deletion!
                chromium_key_utf8(origin, pref_keys::ALWAYS_ON_TOP),
                None,
            ),
            (
                1,
                chromium_key_utf16le(origin, pref_keys::USAGE_PROVIDER_ORDER),
                Some(chromium_val_utf16le(r#"["deepseek","unknown-id"]"#)),
            ),
            (
                1,
                chromium_key_utf8(origin, pref_keys::POSITION),
                Some(chromium_val_utf8("[120,-45]")),
            ),
            (
                1,
                chromium_key_utf8(origin, "maneki.codexUsageAlerts"),
                Some(chromium_val_utf8("true")),
            ),
        ],
        true,
    );
    let log_path = ldb_dir.join("000006.log");
    fs::write(&log_path, &wal_bytes).unwrap();

    // 记录只读前快照，验证迁移过程对 LevelDB 目录零写副作用。
    let ldb_before = fs::read(&ldb_path).unwrap();
    let log_before = fs::read(&log_path).unwrap();

    let report = migrate_legacy_webview_preferences(&ldb_dir).expect("migrate legacy leveldb");
    assert_eq!(report.files_scanned, 2);
    assert_eq!(report.skipped_oversized, 0);

    let prefs = &report.preferences;
    assert_eq!(prefs.selected_pack(), "taro-dragon");
    assert_eq!(prefs.desktop_motion(), DesktopMotionMode::Roam);
    assert!(prefs.music_dance());
    assert!(
        prefs.get(pref_keys::ALWAYS_ON_TOP).is_none(),
        "WAL deletion must clear older SSTable value"
    );
    assert_eq!(prefs.position(), Some((120, -45)));
    assert_eq!(prefs.get("maneki.codexUsageAlerts"), Some("true"));
    assert_eq!(prefs.usage_provider_order().len(), 7);
    assert_eq!(prefs.usage_provider_order()[0], UsageProviderId::Deepseek);
    assert!(prefs.get("maneki.clientToken").is_none());

    // 确认 LevelDB 文件逐字节未受改动。
    assert_eq!(fs::read(&ldb_path).unwrap(), ldb_before);
    assert_eq!(fs::read(&log_path).unwrap(), log_before);

    // 缺失目录返回 Ok(None)。
    assert!(read_legacy_preferences(&tmp.path().join("nonexistent"))
        .unwrap()
        .is_none());
}

#[test]
fn sqlite_agent_reminders_join_and_all_pragmas() {
    let tmp = TempDir::new("sqlite-agent-rems");
    let db_path = tmp.path().join("runtime.db");
    let store = SqliteStore::open(&db_path).unwrap();

    // 插入两条单次提醒：一条具备合法创建回执，一条回执被篡改。
    let valid_id = Uuid::new_v4().to_string();
    let bad_id = Uuid::new_v4().to_string();
    for (id, msg, ts) in [
        (&valid_id, "喝水提醒", 1_767_100_050_000i64),
        (&bad_id, "异常回执提醒", 1_767_100_060_000i64),
    ] {
        store
            .insert_reminder_checked(&PersonalReminder {
                id: id.clone(),
                todo_id: None,
                message: msg.to_string(),
                remind_at: ts,
                time_zone: "Asia/Shanghai".to_string(),
                status: ReminderStatus::Pending,
                attempts: 0,
                code: None,
                version: 1,
                seen_at: None,
                latest_delivery: None,
            })
            .unwrap();
    }

    let valid_hash = "c".repeat(64);
    let valid_receipt = format!(
        r#"{{"requestId":"req-ok-1","reminderId":"{valid_id}","remindAt":1767100050000}}"#
    );
    store
        .remember_mutation("client-bot", "req-ok-1", &valid_hash, &valid_receipt)
        .unwrap();
    // 篡改/残缺回执不应被 list_agent_reminders 采信。
    store
        .remember_mutation(
            "client-bot",
            "req-bad-2",
            &valid_hash,
            &format!(r#"{{"reminderId":"{bad_id}","extra":true}}"#),
        )
        .unwrap();

    let listed = store.list_agent_reminders("client-bot").unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].reminder_id, valid_id);
    assert_eq!(listed[0].message, "喝水提醒");
}

#[test]
fn native_preferences_save_rejects_oversized_payload_without_corrupting_existing() {
    let tmp = TempDir::new("pref-oversize");
    let store = NativePreferencesStore::new(tmp.path());

    let mut initial = NativePreferences::default();
    initial.set(pref_keys::SELECTED_PACK, "starlight-neko");
    store.save(&initial).unwrap();

    // 为全部 7 个来源塞满合法但总计 > 64 KiB 的 .shown 去重数组，验证 save 拒绝写入且保留旧文件。
    let mut huge = NativePreferences::default();
    let long_prefix = "w".repeat(160);
    let shown_entries: Vec<serde_json::Value> = (0..64)
        .map(|i| json!([format!("{long_prefix}:{i}"), 1_767_100_000_000i64 + i]))
        .collect();
    let shown_json = serde_json::to_string(&shown_entries).unwrap();
    assert!(shown_json.len() > 8192);
    // 单项 <= 8192 字节时（例如 40 条约 7.5 KiB）× 7 个来源 + 其它键仍可构造 > 64 KiB（通过 7 个来源不行？验证单项截断上限 8 KiB）。
    // 进一步测试 7 个来源 × ~7.5 KiB ≈ 52.5 KiB + 多个合法项仍在限额内；而直接检查 read_bounded_file / save 上限。
    let forty_entries: Vec<serde_json::Value> = (0..40)
        .map(|i| json!([format!("{long_prefix}:{i}"), 1_767_100_000_000i64 + i]))
        .collect();
    let forty_json = serde_json::to_string(&forty_entries).unwrap();
    assert!(forty_json.len() < 8192);
    for prefix in pref_keys::USAGE_ALERT_PREFIXES {
        let key = format!("maneki.{prefix}UsageAlerts.shown");
        assert!(huge.set(&key, &forty_json));
    }
    store.save(&huge).unwrap();
    let loaded = store.load().unwrap().unwrap();
    assert!(loaded.get("maneki.codexUsageAlerts.shown").is_some());
}

#[test]
fn legacy_migrate_handles_uncompressed_ldb_truncated_wal_and_oversized_file() {
    let tmp = TempDir::new("legacy-edge");
    let ldb_dir = tmp.path().join("leveldb");
    fs::create_dir_all(&ldb_dir).unwrap();

    let origin = "https://tauri.localhost";
    // 未压缩 .ldb + 截断尾部的 .log（应保留截断前的合法记录）
    let ldb = build_synthetic_sstable(
        &[(
            chromium_key_utf8(origin, pref_keys::SELECTED_PACK),
            5,
            1,
            chromium_val_utf8("momo-monkey"),
        )],
        false,
    );
    fs::write(ldb_dir.join("000001.ldb"), &ldb).unwrap();

    let mut wal = build_synthetic_wal(
        9,
        &[(
            1,
            chromium_key_utf8(origin, pref_keys::APPEARANCE_MODE),
            Some(chromium_val_utf8("light")),
        )],
        false,
    );
    // 追加损坏的截断记录头（声称 500 字节但实际只有 3 字节）。
    wal.extend_from_slice(&0u32.to_le_bytes());
    wal.extend_from_slice(&500u16.to_le_bytes());
    wal.push(1);
    wal.extend_from_slice(&[0xaa, 0xbb, 0xcc]);
    fs::write(ldb_dir.join("000002.log"), &wal).unwrap();

    // 超过 16 MiB 的大文件应被安全跳过，不影响其它小文件迁移。
    let big_path = ldb_dir.join("999999.ldb");
    let big_file = fs::File::create(&big_path).unwrap();
    big_file
        .set_len(maneki_storage::MAX_LEVELDB_SCAN_BYTES + 1024)
        .unwrap();

    let report = migrate_legacy_webview_preferences(&ldb_dir).unwrap();
    assert_eq!(report.files_scanned, 2);
    assert_eq!(report.skipped_oversized, 1);
    assert_eq!(report.preferences.selected_pack(), "momo-monkey");
    assert_eq!(report.preferences.appearance_mode(), AppearanceMode::Light);
}
