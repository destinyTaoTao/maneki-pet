//! Maneki 共享本机回环 Runtime（Phase 3B 占位壳）。

pub use maneki_core as core;
pub use maneki_protocol as protocol;
pub use maneki_storage as storage;

/// 默认本机回环监听端口。
pub const DEFAULT_LOOPBACK_PORT: u16 = 18100;
