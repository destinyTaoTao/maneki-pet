//! `maneki-storage` — Maneki v3 SQLite v6 持久化、原生 OS 单实例锁、原子 JSON 仓库与 Alpha.8 只读偏好迁移器。
//!
//! 架构不变量：
//! - 仅依赖 `maneki-core` 与基础存储/平台库，零 `maneki-protocol` 或 HTTP/WS 依赖；
//! - 完整保持 SQLite v6 全部 12 张表与索引、`runtime_kv` 键、原子配置格式与 Win32 内核锁语义兼容。

pub mod error;
pub mod files;
pub mod instance_lock;
pub mod legacy_migrate;
pub mod sqlite;

pub use maneki_core as core;

pub use error::{StorageError, StorageResult};
pub use files::{
    atomic_write_bytes, clean_preference_entry, is_valid_api_key, is_whitelisted_preference_key,
    pref_keys, read_bounded_file, BrokerConfig, DataPaths, DshGatewayConfig, ExternalMemoryConfig,
    HookDiagnosticsStore, HookDropReason, HookDropRecord, NativePreferences,
    NativePreferencesStore, RunMode, RuntimeConfig, RuntimeConfigStore, RuntimeLimits,
    StoredUsageProviderConfig, UsageProviderConfigPatch, UsageProvidersStore, DEFAULT_PORT,
    MAX_NATIVE_PREFERENCES_BYTES, MAX_PREFERENCE_VALUE_BYTES, MAX_RUNTIME_CONFIG_BYTES,
    MAX_USAGE_PROVIDERS_BYTES, PORTABLE_MARKER_FILE, STANDARD_APP_DIR_NAME, TRIAL_APP_DIR_NAME,
    TRIAL_PORT,
};
pub use instance_lock::{
    read_lock_holder, InstanceLock, LockHolder, MAX_LOCK_METADATA_BYTES, OS_LOCK_VERSION,
};
pub use legacy_migrate::{
    migrate_legacy_webview_preferences, read_legacy_preferences, LegacyMigrationReport,
    MAX_LEVELDB_FILES, MAX_LEVELDB_SCAN_BYTES,
};
pub use sqlite::{
    kv_keys, AssistantMessageRecord, AssistantRequestRecord, ClientRecord, MutationCheck,
    MutationRecord, SqliteHealth, SqliteStore, DEFAULT_AUDIT_RETENTION_ROWS, DEFAULT_TODO_LIMIT,
    MAX_REMINDER_HISTORY, SQLITE_SCHEMA_VERSION, SQLITE_V6_TABLES,
};
