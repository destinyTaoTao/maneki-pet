//! `maneki-runtime` — Maneki v3 纯 Rust 共享本机回环 Runtime 后台。
//!
//! 关键不变量：
//! - 严格仅绑定 `127.0.0.1:<port>`，绝不监听 `0.0.0.0`；
//! - 使用单线程 `tokio`（`current_thread`）与单一 `SqliteStore` 拥有者，确保极低常驻内存；
//! - 100% 保持 v2 HTTP `/v1/*`、WS `/v1/events`、SQLite v6、HMAC 同连接身份证明与全部权限红线兼容；
//! - 完整实现 v3 `testPing: true` 闭环验证、双写脱敏审计、脱敏诊断接口与 Last-Known-Good 额度状态机。

pub use maneki_core as core;
pub use maneki_protocol as protocol;
pub use maneki_storage as storage;

pub mod assistant;
pub mod auth;
pub mod clock;
pub mod companion;
pub mod diagnostics;
pub mod error;
pub mod events;
pub mod expressions;
pub mod observations;
pub mod reminders;
pub mod routine;
pub mod server;
pub mod usage;
pub mod weather;
pub mod ws;

use std::collections::HashMap;
use std::ffi::OsString;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use maneki_core::{
    AuditCategory, AuditKind, AuditSink, Clock, NotificationQuotaWindow, SystemNotifier,
    UsageProviderId,
};
use maneki_protocol::{
    generate_instance_id, RootToken, WS_EVENT_ASSISTANT_CHANGED,
};
use maneki_storage::{
    HookDiagnosticsStore, InstanceLock, RunMode, RuntimeConfigStore, SqliteStore,
};
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::assistant::AssistantService;
use crate::auth::{build_origin_allowlist, ensure_root_token, ClientScopesLookup, TicketIssuer};
use crate::clock::SystemClock;
use crate::companion::{run_companion_loop, CompanionService, CompanionSettingsSnapshot};
use crate::diagnostics::{ClientActivityTracker, DualAuditSink};
use crate::error::{ApiError, RuntimeError};
use crate::events::EventFeed;
use crate::expressions::ExpressionStateFeed;
use crate::observations::SessionObservations;
use crate::reminders::{run_reminder_scheduler_loop, NoopSystemNotifier, ReminderScheduler};
use crate::routine::DailyRoutineService;
use crate::server::{build_router, RuntimeInner};
use crate::usage::{UsageManager, UsageProvider};
use crate::weather::{ReqwestWeatherFetcher, WeatherFetcher};
use crate::ws::{WsHub, DEFAULT_WS_AUTH_TIMEOUT};

/// 日用版默认回环端口。
pub const DEFAULT_LOOPBACK_PORT: u16 = 18100;

/// 试用模式默认回环端口。
pub const TRIAL_LOOPBACK_PORT: u16 = 18110;

/// v3 §10.2 旧版 alpha.10 `maneki-cli-bundle.mjs` 兼容分发钩子类型（Phase 4B 接入 `maneki-cli`）。
pub type LegacyCompatHandler = fn(&[OsString]) -> Option<i32>;

/// 旧版 `maneki-runtime.exe <path>/maneki-cli-bundle.mjs <subcmd> ...` 识别结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyBundleInvocation {
    pub subcommand: String,
    pub forwarded_args: Vec<OsString>,
}

/// 识别 alpha.10 原位升级后宿主仍调用的 `maneki-cli-bundle.mjs` 参数布局（见 `docs/architecture.md §10.2`）。
pub fn detect_legacy_bundle_invocation(args: &[OsString]) -> Option<LegacyBundleInvocation> {
    if args.len() < 3 {
        return None;
    }
    let script = args[1].to_string_lossy();
    let lower = script.to_ascii_lowercase();
    let matches_bundle = lower.ends_with("maneki-cli-bundle.mjs")
        && (lower.len() == "maneki-cli-bundle.mjs".len()
            || matches!(
                lower.as_bytes()[lower.len() - "maneki-cli-bundle.mjs".len() - 1],
                b'\\' | b'/'
            ));
    if !matches_bundle {
        return None;
    }
    let subcommand = args[2].to_string_lossy().into_owned();
    if !matches!(
        subcommand.as_str(),
        "hook" | "opencode-event" | "claude-usage" | "mcp"
    ) {
        return None;
    }
    let forwarded_args = args[2..].to_vec();
    Some(LegacyBundleInvocation {
        subcommand,
        forwarded_args,
    })
}

/// 启动共享本机 Runtime 所需的全部可配置参数与测试注入点。
pub struct RuntimeOptions {
    pub config_dir: PathBuf,
    /// 仅绑定 `127.0.0.1:<port>`；传 `0` 交由系统分配临时端口（适合集成测试）。
    pub port: u16,
    pub mode: RunMode,
    pub version: String,
    pub origin_allowlist: Vec<String>,
    pub ws_auth_timeout: Duration,
    pub default_time_zone: Option<String>,
    /// 是否获取 OS 单实例内核锁（生产默认 `true`，部分多实例测试可关闭）。
    pub acquire_instance_lock: bool,
    pub clock: Option<Arc<dyn Clock>>,
    pub notifier: Option<Arc<dyn SystemNotifier>>,
    pub weather_fetcher: Option<Arc<dyn WeatherFetcher>>,
    pub usage_provider_overrides: HashMap<UsageProviderId, Arc<dyn UsageProvider>>,
}

impl RuntimeOptions {
    pub fn new(config_dir: impl Into<PathBuf>) -> Self {
        Self {
            config_dir: config_dir.into(),
            port: DEFAULT_LOOPBACK_PORT,
            mode: RunMode::Standard,
            version: env!("CARGO_PKG_VERSION").to_string(),
            origin_allowlist: Vec::new(),
            ws_auth_timeout: DEFAULT_WS_AUTH_TIMEOUT,
            default_time_zone: None,
            acquire_instance_lock: true,
            clock: None,
            notifier: None,
            weather_fetcher: None,
            usage_provider_overrides: HashMap::new(),
        }
    }
}

/// 已启动的共享本机 Runtime 句柄（支持优雅停机、观测端口与测试驱动）。
pub struct StartedRuntime {
    pub port: u16,
    pub instance_id: String,
    pub root_token: RootToken,
    pub root_token_path: PathBuf,
    inner: Arc<RuntimeInner>,
    lock: Option<InstanceLock>,
    server_task: Option<JoinHandle<()>>,
    bg_tasks: Vec<JoinHandle<()>>,
    stopped: bool,
}

impl StartedRuntime {
    pub fn bound_addr(&self) -> SocketAddr {
        SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port))
    }

    pub fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }

    pub fn runtime_epoch(&self) -> &str {
        self.inner.ws.runtime_epoch()
    }

    pub fn shutdown_receiver(&self) -> watch::Receiver<bool> {
        self.inner.shutdown_tx.subscribe()
    }

    /// 供确定性集成测试直接驱动一次到期提醒投递与租约清理。
    pub async fn deliver_due_reminders_now(&self) {
        self.inner.scheduler.deliver_due_now().await;
    }

    /// 供确定性集成测试立即刷新观察租约与表达式租约。
    pub fn tick_leases_now(&self) {
        self.inner.observations.tick();
        self.inner.expressions.tick();
    }

    /// 供确定性集成测试直接评估一次自动轻陪伴。
    pub fn evaluate_companion_now(&self) -> Option<i64> {
        self.inner.companion.evaluate_and_emit_automatic()
    }

    /// 供测试核验 3 秒临时测试招手的自动过期状态。
    pub fn active_test_ping_count(&self) -> usize {
        self.inner.observations.active_test_ping_count()
    }

    /// 按确定性顺序优雅停机：
    /// 1. 标记 `stopping` 并通知 HTTP/WS 与后台循环退出；
    /// 2. 关闭所有 WS 连接、停止提醒/陪伴/日常/额度/观察/表达；
    /// 3. 写入 `runtime.stopped` 审计；
    /// 4. 释放 SQLite 与 OS 单实例锁。
    pub async fn stop(mut self) -> Result<(), RuntimeError> {
        self.stop_internal().await
    }

    async fn stop_internal(&mut self) -> Result<(), RuntimeError> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        self.inner.stopping.store(true, Ordering::Release);
        let _ = self.inner.shutdown_tx.send(true);

        self.inner.ws.close_all();
        self.inner.routine.stop();
        self.inner.companion.stop();
        self.inner.usage.close();
        self.inner.expressions.close();
        self.inner.observations.close();

        for handle in self.bg_tasks.drain(..) {
            let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        }
        if let Some(handle) = self.server_task.take() {
            let _ = tokio::time::timeout(Duration::from_secs(2), handle).await;
        }

        self.inner.audit.record_event(
            self.inner.clock.wall_utc_ms(),
            AuditCategory::System,
            AuditKind::RuntimeStopped,
            &self.instance_id,
            None,
            None,
            None,
            None,
            None,
        );

        if let Some(lock) = self.lock.take() {
            lock.release()?;
        }
        Ok(())
    }
}

impl Drop for StartedRuntime {
    fn drop(&mut self) {
        if !self.stopped {
            self.stopped = true;
            self.inner.stopping.store(true, Ordering::Release);
            let _ = self.inner.shutdown_tx.send(true);
            self.inner.ws.close_all();
            self.inner.routine.stop();
            self.inner.companion.stop();
            self.inner.usage.close();
            self.inner.expressions.close();
            self.inner.observations.close();
            for handle in self.bg_tasks.drain(..) {
                handle.abort();
            }
            if let Some(handle) = self.server_task.take() {
                handle.abort();
            }
        }
    }
}

/// 装配并启动共享本机回环 Runtime（严格仅绑定 `127.0.0.1`）。
pub async fn start_runtime(options: RuntimeOptions) -> Result<StartedRuntime, RuntimeError> {
    std::fs::create_dir_all(&options.config_dir)?;

    let lock = if options.acquire_instance_lock {
        Some(InstanceLock::acquire(options.config_dir.join("runtime.lock"))?)
    } else {
        None
    };

    let clock: Arc<dyn Clock> = options
        .clock
        .unwrap_or_else(|| Arc::new(SystemClock::new()));
    let started_mono_ms = clock.monotonic_ms();
    let now_ms = clock.wall_utc_ms();

    let db_path = options.config_dir.join("runtime.db");
    let store = SqliteStore::open(&db_path)?;
    let _ = store.recover_interrupted()?;

    let (config, _created) = RuntimeConfigStore::new(&options.config_dir).load_or_create()?;

    let instance_id = match store.get_instance_id()? {
        Some(existing) if !existing.is_empty() => existing,
        _ => {
            let fresh = generate_instance_id();
            store.set_instance_id(&fresh)?;
            fresh
        }
    };

    let (root_token, root_token_path) = ensure_root_token(&options.config_dir, &store, now_ms)?;
    let store = Arc::new(Mutex::new(store));

    // 先严格绑定 127.0.0.1:<port> 以确定实际 bound_port（支持 port=0）
    let bind_addr = SocketAddr::V4(SocketAddrV4::new(Ipv4Addr::LOCALHOST, options.port));
    let listener = TcpListener::bind(bind_addr).await?;
    let bound_port = listener.local_addr()?.port();
    let expected_host = format!("127.0.0.1:{bound_port}");
    let origin_allowlist = build_origin_allowlist(bound_port, &options.origin_allowlist);

    let audit = Arc::new(DualAuditSink::new(Arc::clone(&store)));
    let audit_dyn: Arc<dyn AuditSink> = audit.clone();
    let feed = Arc::new(EventFeed::new(Arc::clone(&clock)));
    let tickets = Arc::new(TicketIssuer::new());
    let activity = Arc::new(ClientActivityTracker::new());
    let hook_diagnostics = HookDiagnosticsStore::new(&options.config_dir);

    let store_for_active = Arc::clone(&store);
    let is_client_active: Arc<dyn Fn(&str) -> bool + Send + Sync> =
        Arc::new(move |client_id: &str| {
            store_for_active
                .lock()
                .ok()
                .and_then(|s| s.find_client(client_id).ok().flatten())
                .is_some_and(|r| r.is_active())
        });

    let store_for_scopes = Arc::clone(&store);
    let client_scopes: ClientScopesLookup = Arc::new(move |client_id: &str| {
            store_for_scopes
                .lock()
                .ok()
                .and_then(|s| s.find_client(client_id).ok().flatten())
                .filter(|r| r.is_active())
                .map(|r| r.scopes)
        });

    let store_for_dnd = Arc::clone(&store);
    let is_dnd: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
        store_for_dnd
            .lock()
            .ok()
            .and_then(|s| s.get_dnd().ok())
            .unwrap_or(false)
    });

    let expressions = Arc::new(ExpressionStateFeed::new(
        Arc::clone(&clock),
        Arc::clone(&feed),
        Arc::clone(&is_client_active),
    ));

    let observations = Arc::new(SessionObservations::new(
        Arc::clone(&clock),
        Arc::clone(&feed),
        Arc::clone(&expressions),
        Arc::clone(&audit_dyn),
        Arc::clone(&is_client_active),
        Arc::clone(&is_dnd),
    ));

    let notification_budget = Arc::new(Mutex::new(NotificationQuotaWindow::new(
        config.limits.max_notifications_per_hour as usize,
    )));
    let notifier: Arc<dyn SystemNotifier> = options
        .notifier
        .unwrap_or_else(|| Arc::new(NoopSystemNotifier));

    let scheduler = Arc::new(ReminderScheduler::new(
        Arc::clone(&store),
        notifier,
        Arc::clone(&notification_budget),
        Arc::clone(&clock),
        Arc::clone(&feed),
        Arc::clone(&audit_dyn),
        Arc::clone(&is_dnd),
    ));

    let assistant = Arc::new(AssistantService::new(
        Arc::clone(&store),
        Arc::clone(&clock),
        Arc::clone(&feed),
        Arc::clone(&observations),
        Arc::clone(&scheduler),
        options.default_time_zone,
    ));

    let ws = Arc::new(WsHub::new(
        Arc::clone(&tickets),
        Arc::clone(&feed),
        Arc::clone(&clock),
        Arc::clone(&client_scopes),
        options.ws_auth_timeout,
    ));

    let weather_fetcher: Arc<dyn WeatherFetcher> = match options.weather_fetcher {
        Some(f) => f,
        None => Arc::new(
            ReqwestWeatherFetcher::new()
                .map_err(|e| RuntimeError::Config(format!("weather client init failed: {}", e.code)))?,
        ),
    };

    let companion_holder: Arc<Mutex<Option<Arc<CompanionService>>>> = Arc::new(Mutex::new(None));
    let store_for_routine_cb = Arc::clone(&store);
    let feed_for_routine_cb = Arc::clone(&feed);
    let comp_for_routine_cb = Arc::clone(&companion_holder);
    let routine = Arc::new(DailyRoutineService::new(
        Arc::clone(&store),
        Arc::clone(&clock),
        weather_fetcher,
        Arc::new(move |frequency_changed| {
            if frequency_changed {
                if let Some(comp) = comp_for_routine_cb.lock().ok().and_then(|g| g.clone()) {
                    comp.policy_changed();
                }
            }
            let rev = store_for_routine_cb
                .lock()
                .ok()
                .and_then(|s| s.assistant_revision().ok())
                .unwrap_or(0);
            feed_for_routine_cb.publish(
                WS_EVENT_ASSISTANT_CHANGED,
                json!({ "revision": rev, "routine": true }),
            );
        }),
    ));

    // Assistant、Routine 与 WS 均能回调 Companion。反向引用不得延长服务及 SQLite 的生命周期。
    let assistant_for_comp = Arc::downgrade(&assistant);
    let store_for_comp = Arc::clone(&store);
    let routine_for_comp = Arc::downgrade(&routine);
    let companion = Arc::new(CompanionService::new(
        Arc::clone(&store),
        Arc::clone(&ws),
        Arc::clone(&feed),
        Arc::clone(&clock),
        Arc::new(move || {
            let (Some(assistant), Some(routine)) =
                (assistant_for_comp.upgrade(), routine_for_comp.upgrade())
            else {
                return Err(ApiError::service_unavailable("companion_state_unavailable"));
            };
            let s = store_for_comp.lock().expect("sqlite mutex poisoned");
            let settings = assistant.read_settings_from_store(&s)?;
            let history_epoch = s.assistant_epoch()?;
            Ok(CompanionSettingsSnapshot {
                version: settings.version,
                time_zone: settings.time_zone,
                frequency: routine.frequency(),
                history_epoch,
            })
        }),
        Arc::clone(&is_dnd),
        Arc::clone(&client_scopes),
    ));

    if let Ok(mut guard) = companion_holder.lock() {
        *guard = Some(Arc::clone(&companion));
    }
    assistant.attach_companion(Arc::clone(&companion));
    let comp_for_ws = Arc::downgrade(&companion);
    ws.set_on_connection_closed(Arc::new(move |conn_id| {
        if let Some(companion) = comp_for_ws.upgrade() {
            companion.connection_closed(conn_id);
        }
    }));

    let usage = Arc::new(UsageManager::new(
        &options.config_dir,
        Arc::clone(&clock),
        Arc::clone(&audit_dyn),
        options.usage_provider_overrides,
    ));

    let (shutdown_tx, shutdown_rx) = watch::channel(false);

    let inner = Arc::new(RuntimeInner {
        bound_port,
        expected_host,
        origin_allowlist,
        instance_id: instance_id.clone(),
        version: options.version,
        mode: options.mode,
        started_mono_ms,
        root_token: root_token.clone(),
        config,
        stopping: AtomicBool::new(false),
        store,
        clock,
        feed,
        tickets,
        ws,
        expressions,
        observations,
        assistant,
        companion,
        routine,
        scheduler,
        usage,
        audit,
        activity,
        hook_diagnostics,
        notification_budget,
        shutdown_tx,
    });

    let router = build_router(Arc::clone(&inner));
    let mut http_shutdown_rx = shutdown_rx.clone();
    let server_task = tokio::spawn(async move {
        let serve = axum::serve(listener, router).with_graceful_shutdown(async move {
            let _ = http_shutdown_rx.wait_for(|&v| v).await;
        });
        let _ = serve.await;
    });

    // 后台任务 1：提醒调度循环
    let bg_scheduler = tokio::spawn(run_reminder_scheduler_loop(
        Arc::clone(&inner.scheduler),
        shutdown_rx.clone(),
    ));

    // 后台任务 2：模板轻陪伴调度循环
    let bg_companion = tokio::spawn(run_companion_loop(
        Arc::clone(&inner.companion),
        shutdown_rx.clone(),
    ));

    // 后台任务 3：每秒检查观察与外部表达租约到期
    let obs_tick = Arc::clone(&inner.observations);
    let expr_tick = Arc::clone(&inner.expressions);
    let mut lease_shutdown_rx = shutdown_rx.clone();
    let bg_leases = tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_secs(1));
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = lease_shutdown_rx.changed() => {
                    if *lease_shutdown_rx.borrow() {
                        break;
                    }
                }
                _ = interval.tick() => {
                    obs_tick.tick();
                    expr_tick.tick();
                }
            }
        }
    });

    inner.audit.record_event(
        inner.clock.wall_utc_ms(),
        AuditCategory::System,
        AuditKind::RuntimeStarted,
        &instance_id,
        None,
        None,
        None,
        None,
        Some(&json!({ "port": bound_port, "mode": options.mode.as_str() })),
    );

    Ok(StartedRuntime {
        port: bound_port,
        instance_id,
        root_token,
        root_token_path,
        inner,
        lock,
        server_task: Some(server_task),
        bg_tasks: vec![bg_scheduler, bg_companion, bg_leases],
        stopped: false,
    })
}

/// 辅助解析 CLI 目录路径的便捷导出。
pub fn resolve_runtime_paths(
    exe_dir: Option<&Path>,
    portable: bool,
    trial: bool,
    override_config_dir: Option<&Path>,
) -> Result<maneki_storage::DataPaths, RuntimeError> {
    Ok(maneki_storage::DataPaths::resolve(
        exe_dir,
        portable,
        trial,
        override_config_dir,
    )?)
}
