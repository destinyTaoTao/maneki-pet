//! 统一存储层错误类型定义。

use thiserror::Error;

use crate::instance_lock::LockHolder;

/// `maneki-storage` 统一结果类型。
pub type StorageResult<T> = Result<T, StorageError>;

/// `maneki-storage` 统一错误枚举。
#[derive(Debug, Error)]
pub enum StorageError {
    /// 数据库架构版本高于当前支持的 SQLite v6，拒绝打开或盲写。
    #[error(
        "database schema version {found} is newer than supported {supported}; refusing to write"
    )]
    UnsupportedSchemaVersion { found: i64, supported: u32 },

    /// 数据库迁移或备份失败（已回滚事务，保留原状态）。
    #[error("sqlite migration failed: {0}")]
    MigrationFailed(String),

    /// 底层 SQLite 操作错误。
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    /// 文件系统 IO 错误。
    #[error("storage io error: {0}")]
    Io(#[from] std::io::Error),

    /// JSON 序列化或解析错误。
    #[error("storage json error: {0}")]
    Json(#[from] serde_json::Error),

    /// 单实例内核锁已被另一进程持有。
    #[error(
        "runtime instance lock is held by pid {} since {}; a user config dir allows one runtime",
        .0.pid,
        .0.held_since
    )]
    LockBusy(LockHolder),

    /// 锁文件元数据损坏或超过 4 KiB 限制，拒绝覆盖未核验持有者。
    #[error("instance lock metadata invalid: {0}")]
    LockMetadataInvalid(String),

    /// 操作已关闭的单实例锁句柄。
    #[error("instance lock is closed")]
    LockClosed,

    /// 客户端名称冲突（活动客户端已占用该名称）。
    #[error("active client name conflict: {0}")]
    ClientNameConflict(String),

    /// 受保护身份（如 `root`）不允许被撤销。
    #[error("protected client cannot be revoked: {0}")]
    ProtectedClient(String),

    /// 客户端不存在。
    #[error("client not found: {0}")]
    ClientNotFound(String),

    /// 活动单次提醒数量达到上限（200 项）。
    #[error("active reminder capacity reached ({active}/{cap})")]
    ReminderLimitReached { active: usize, cap: usize },

    /// 乐观锁版本冲突。
    #[error("version conflict: expected {expected}, actual {actual}")]
    VersionConflict { expected: u64, actual: u64 },

    /// 同一 `(client_id, request_id)` 携带了不同的请求哈希。
    #[error("request_id conflict: payload hash mismatch")]
    RequestIdConflict,

    /// 指定记录不存在。
    #[error("record not found: {0}")]
    NotFound(String),

    /// 配置文件格式、版本或字段约束不合法。
    #[error("invalid config: {0}")]
    InvalidConfig(String),

    /// 订阅额度 API 平台配置校验或落盘错误（保留 v2 错误码与状态码）。
    #[error("usage config error ({status}): {code}")]
    InvalidUsageConfig { code: &'static str, status: u16 },

    /// 文件体积超过安全上限。
    #[error("file exceeds size limit: {actual} > {limit} bytes")]
    FileTooLarge { limit: u64, actual: u64 },

    /// 持久化数据损坏或不符合协议约束。
    #[error("corrupt persisted data: {0}")]
    CorruptData(String),

    /// 提醒或操作配额已超限。
    #[error("quota exceeded: {0}")]
    QuotaExceeded(String),
}
