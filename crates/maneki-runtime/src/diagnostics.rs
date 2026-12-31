//! v3 可观测性、双写脱敏审计仓库（SQLite + 512 内存环形缓冲）与隐私安全诊断聚合（§10.4）。

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use maneki_core::{
    AuditCategory, AuditEvent, AuditKind, AuditSink, MemoryAuditSink, WATCHDOG_HOSTS,
};
use maneki_protocol::{
    ClientInfo, DiagnosticsResponse, HookDropReason as ProtoDropReason,
    HookDropRecord as ProtoDropRecord, ObservationsDiagnostics, PairedClientsDiagnostics,
    RuntimeMode, SqliteDiagnostics, PROTOCOL_VERSION, V3_CAPABILITIES,
};
use maneki_storage::{
    HookDiagnosticsStore, HookDropReason as StorageDropReason, RunMode, SqliteStore,
};
use serde_json::Value;

/// 内存环形审计缓冲默认容量（architecture §10.4 固定为 512 条）。
pub const MEMORY_AUDIT_CAPACITY: usize = 512;

/// 双写脱敏审计接收器：
/// - 所有事件强制通过 `AuditEvent::new_redacted` 剥离令牌、密钥、绝对路径、PID 与正文；
/// - 同时写入 SQLite `audit_events` 与 512 条有界内存环形缓冲；
/// - 查询时自动合并内存与 SQLite（按 ID 去重、按时间倒序）。
pub struct DualAuditSink {
    memory: MemoryAuditSink,
    sqlite: Arc<Mutex<SqliteStore>>,
    fallback_seq: AtomicU64,
}

impl DualAuditSink {
    pub fn new(sqlite: Arc<Mutex<SqliteStore>>) -> Self {
        Self {
            memory: MemoryAuditSink::new(MEMORY_AUDIT_CAPACITY),
            sqlite,
            fallback_seq: AtomicU64::new(0),
        }
    }

    /// 便捷记录结构化脱敏审计事件。
    #[allow(clippy::too_many_arguments)]
    pub fn record_event(
        &self,
        occurred_at: i64,
        category: AuditCategory,
        kind: AuditKind,
        subject: &str,
        host: Option<&str>,
        phase: Option<&str>,
        reason: Option<&str>,
        latency_ms: Option<u64>,
        detail: Option<&Value>,
    ) {
        let event = AuditEvent::new_redacted(
            "",
            occurred_at,
            category,
            kind,
            subject,
            host,
            phase,
            reason,
            latency_ms,
            detail,
        );
        self.record(event);
    }
}

impl AuditSink for DualAuditSink {
    fn record(&self, event: AuditEvent) {
        let mut scrubbed = AuditEvent::new_redacted(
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

        let persisted_id = self
            .sqlite
            .lock()
            .ok()
            .and_then(|store| store.append_audit_event(&scrubbed).ok());

        scrubbed.id = match persisted_id {
            Some(row_id) => row_id.to_string(),
            None => {
                let seq = self.fallback_seq.fetch_add(1, Ordering::Relaxed) + 1;
                format!("mem-{seq}")
            }
        };
        self.memory.record(scrubbed);
    }

    fn recent(&self, limit: usize, category: Option<AuditCategory>) -> Vec<AuditEvent> {
        if limit == 0 {
            return Vec::new();
        }
        let mem_entries = self.memory.recent(limit, category);
        let db_entries = self
            .sqlite
            .lock()
            .ok()
            .and_then(|store| store.query_audit_events(limit, category).ok())
            .unwrap_or_default();

        let mut merged = Vec::with_capacity(limit.min(mem_entries.len() + db_entries.len()));
        let mut seen_ids = HashSet::with_capacity(mem_entries.len() + db_entries.len());

        // 优先纳入最新内存条目，再补齐重启前的 SQLite 历史行，按 ID 去重
        for entry in mem_entries.into_iter().chain(db_entries) {
            if seen_ids.insert(entry.id.clone()) {
                merged.push(entry);
            }
        }
        merged.sort_by(|a, b| {
            b.occurred_at
                .cmp(&a.occurred_at)
                .then_with(|| parse_numeric_id(&b.id).cmp(&parse_numeric_id(&a.id)))
                .then_with(|| b.id.cmp(&a.id))
        });
        merged.truncate(limit);
        merged
    }
}

fn parse_numeric_id(id: &str) -> i64 {
    id.parse::<i64>().unwrap_or(0)
}

/// 内存态客户端最近活跃时间戳记录表（绝不落盘，仅用于诊断投影）。
#[derive(Debug, Default)]
pub struct ClientActivityTracker {
    last_seen: Mutex<HashMap<String, i64>>,
}

impl ClientActivityTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn touch(&self, client_id: &str, now_ms: i64) {
        if let Ok(mut guard) = self.last_seen.lock() {
            guard.insert(client_id.to_string(), now_ms);
        }
    }

    pub fn get(&self, client_id: &str) -> Option<i64> {
        self.last_seen
            .lock()
            .ok()
            .and_then(|guard| guard.get(client_id).copied())
    }

    pub fn remove(&self, client_id: &str) {
        if let Ok(mut guard) = self.last_seen.lock() {
            guard.remove(client_id);
        }
    }
}

/// 查询当前 Runtime 进程私有内存提交字节数（Windows `PrivateUsage`）。
#[cfg(windows)]
pub fn current_process_private_bytes() -> u64 {
    use windows::Win32::System::ProcessStatus::{
        GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX,
    };
    use windows::Win32::System::Threading::GetCurrentProcess;

    let mut counters = PROCESS_MEMORY_COUNTERS_EX::default();
    let cb = std::mem::size_of::<PROCESS_MEMORY_COUNTERS_EX>() as u32;
    counters.cb = cb;

    // SAFETY: `GetCurrentProcess()` 返回当前进程伪句柄，`counters` 为栈上合法缓冲区且大小正确。
    let ok = unsafe {
        GetProcessMemoryInfo(
            GetCurrentProcess(),
            (&mut counters as *mut PROCESS_MEMORY_COUNTERS_EX).cast::<PROCESS_MEMORY_COUNTERS>(),
            cb,
        )
    };
    if ok.is_ok() {
        counters.PrivateUsage as u64
    } else {
        0
    }
}

/// 非 Windows 平台进程私有内存查询回退实现（尝试读取 `/proc/self/statm`，不可用时返回 0）。
#[cfg(not(windows))]
pub fn current_process_private_bytes() -> u64 {
    let Ok(statm) = std::fs::read_to_string("/proc/self/statm") else {
        return 0;
    };
    let resident_pages = statm
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    resident_pages.saturating_mul(4096)
}

/// 将存储层 `RunMode` 映射为线协议 `RuntimeMode`。
pub const fn map_run_mode(mode: RunMode) -> RuntimeMode {
    match mode {
        RunMode::Standard => RuntimeMode::Standard,
        RunMode::Trial => RuntimeMode::Trial,
        RunMode::Portable => RuntimeMode::Portable,
    }
}

/// 组装 `GET /v1/assistant/diagnostics` 脱敏只读诊断响应（零令牌、零路径、零正文）。
#[allow(clippy::too_many_arguments)]
pub fn build_diagnostics_response(
    version: &str,
    mode: RunMode,
    bound_port: u16,
    uptime_seconds: u64,
    store: &SqliteStore,
    ws_clients: usize,
    observations: ObservationsDiagnostics,
    activity: &ClientActivityTracker,
    hook_diagnostics: &HookDiagnosticsStore,
) -> DiagnosticsResponse {
    let sqlite = match store.integrity_check() {
        Ok(health) => SqliteDiagnostics {
            schema_version: health.schema_version,
            healthy: health.healthy,
        },
        Err(_) => SqliteDiagnostics {
            schema_version: maneki_storage::SQLITE_SCHEMA_VERSION,
            healthy: false,
        },
    };

    let mut active_count = 0usize;
    let mut revoked_count = 0usize;
    let mut items = Vec::new();
    if let Ok(clients) = store.list_clients(false) {
        for rec in clients {
            if rec.is_root() {
                continue;
            }
            if rec.is_active() {
                active_count += 1;
            } else {
                revoked_count += 1;
            }
            items.push(ClientInfo {
                last_seen_at: activity.get(&rec.client_id),
                client_id: rec.client_id,
                name: rec.name,
                scopes: rec.scopes,
                created_at: rec.created_at,
                revoked_at: rec.revoked_at,
            });
        }
    }

    let mut hook_drops: BTreeMap<String, Option<ProtoDropRecord>> = BTreeMap::new();
    if let Ok(raw_drops) = hook_diagnostics.all_latest_drops(WATCHDOG_HOSTS) {
        for (host, rec) in raw_drops {
            hook_drops.insert(
                host,
                rec.map(|r| ProtoDropRecord {
                    at: r.at,
                    reason: map_drop_reason(r.reason),
                }),
            );
        }
    }

    DiagnosticsResponse {
        schema_version: 1,
        version: version.to_string(),
        protocol_version: PROTOCOL_VERSION,
        capabilities: V3_CAPABILITIES.iter().map(|s| (*s).to_string()).collect(),
        mode: map_run_mode(mode),
        bound_port,
        uptime_seconds,
        memory_private_bytes: current_process_private_bytes(),
        sqlite,
        ws_clients,
        paired_clients: PairedClientsDiagnostics {
            active_count,
            revoked_count,
            items,
        },
        observations,
        hook_drops,
    }
}

const fn map_drop_reason(reason: StorageDropReason) -> ProtoDropReason {
    match reason {
        StorageDropReason::InputTooLarge => ProtoDropReason::InputTooLarge,
        StorageDropReason::InvalidInput => ProtoDropReason::InvalidInput,
        StorageDropReason::MissingCredential => ProtoDropReason::MissingCredential,
        StorageDropReason::ReportFailed => ProtoDropReason::ReportFailed,
    }
}
