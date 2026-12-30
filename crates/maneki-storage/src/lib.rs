//! Maneki SQLite v6 持久化、单实例锁与原子配置仓库（Phase 3B 占位壳）。

pub use maneki_core as core;

/// 兼容 SQLite 数据库架构版本。
pub const SQLITE_SCHEMA_VERSION: u32 = 6;
