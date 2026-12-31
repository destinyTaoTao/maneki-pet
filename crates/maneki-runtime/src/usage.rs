//! 可扩展多平台订阅额度管理器（`UsageProvider` Trait + `UsageManager` 单飞合并/冷却/保鲜状态机）。
//!
//! 覆盖全部 7 个内置来源：
//! - 本机 CLI：`codex`（7s / 128 KiB）、`antigravity`（Windows 优先 `--no-server usage --json`，12s / 256 KiB）
//! - 推送缓存：`claude-code`（`POST /v1/usage/claude-code/report`，1024 B 上限，仅 `claude-code-usage` + `observe`）
//! - 官方 API 密钥平台：`kimi-code`、`glm`、`deepseek`、`openrouter`（仅 HTTPS、禁重定向、64 KiB、未配置零联网）

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::DateTime;
use maneki_core::{
    calculate_pace, clamp_used_percent, has_quota_ratio, normalize_and_dedupe_windows,
    sanitize_plain_text, AgentUsageReason, AgentUsageSnapshot, AgentUsageStatus, AgentUsageView,
    AgentUsageWindow, AuditCategory, AuditEvent, AuditKind, AuditSink, Clock, FreshnessState,
    PaceMetrics, ProviderReading, RawUsageWindowInput, UsageProviderConfigSummary, UsageProviderId,
    UsageProviderSpec, UsageRegion, API_USAGE_PROVIDERS, OPENROUTER_SPEND_LABEL,
    USAGE_STALE_AFTER_MS,
};
use maneki_storage::{StoredUsageProviderConfig, UsageProviderConfigPatch, UsageProvidersStore};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, watch};

use crate::error::ApiError;

const MAX_DATE_MS: i64 = 8_640_000_000_000_000;
const DEFAULT_DEEPSEEK_TARGET: f64 = 100.0;
const MIN_REFRESH_INTERVAL_MS: u64 = 30_000;
const API_HTTP_TIMEOUT_MS: u64 = 8_000;
const API_MAX_RESPONSE_BYTES: usize = 64 * 1024;
const CODEX_TIMEOUT_MS: u64 = 7_000;
const CODEX_STDOUT_CAP: usize = 128 * 1024;
const AGY_TIMEOUT_MS: u64 = 12_000;
const AGY_OUTPUT_CAP: usize = 256 * 1024;

/// 单个额度来源单次采集的结果载荷。
#[derive(Debug, Clone, Default)]
pub struct ProviderFetchResult {
    pub windows: Vec<AgentUsageWindow>,
    pub plan: Option<String>,
    pub source_tag: Option<String>,
    pub reason: Option<AgentUsageReason>,
}

/// 异步额度抓取 Future 类型别名（无需 `async-trait` 宏依赖）。
pub type UsageFetchFuture<'a> = Pin<Box<dyn Future<Output = ProviderFetchResult> + Send + 'a>>;

/// 可扩展订阅额度来源抽象（见 ADR-0009 与 `docs/architecture.md §10.3`）。
pub trait UsageProvider: Send + Sync {
    fn id(&self) -> UsageProviderId;

    fn spec(&self) -> UsageProviderSpec {
        self.id().spec()
    }

    fn fetch<'a>(
        &'a self,
        config: Option<&'a StoredUsageProviderConfig>,
        cancel: watch::Receiver<bool>,
    ) -> UsageFetchFuture<'a>;
}

/// `/v1/usage/:provider` 兼容 v2 + v3 保鲜响应（顶层完整保留 `status`/`reason`/`plan`/`sourceTag`/`snapshot`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UsageResponseView {
    #[serde(flatten)]
    pub view: AgentUsageView,
    pub freshness: FreshnessState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_success_at: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_attempt_at: Option<i64>,
}

struct ProviderState {
    reading: ProviderReading,
    generation: u64,
    next_refresh_mono: u64,
    cancel_tx: watch::Sender<bool>,
    inflight: Option<broadcast::Sender<UsageResponseView>>,
}

impl ProviderState {
    fn new(provider: UsageProviderId) -> Self {
        let (cancel_tx, _) = watch::channel(false);
        Self {
            reading: ProviderReading::idle(provider),
            generation: 0,
            next_refresh_mono: 0,
            cancel_tx,
            inflight: None,
        }
    }
}

struct ClaudePushCache {
    client_id: String,
    reading: ProviderReading,
}

struct Inner {
    config_store: UsageProvidersStore,
    states: HashMap<UsageProviderId, ProviderState>,
    claude_cache: Option<ClaudePushCache>,
    closed: bool,
}

/// 多平台订阅额度管理器：单飞合并、30 秒冷却、配置版本隔离、Last-Known-Good 保鲜。
pub struct UsageManager {
    inner: Mutex<Inner>,
    providers: HashMap<UsageProviderId, Arc<dyn UsageProvider>>,
    clock: Arc<dyn Clock>,
    audit: Arc<dyn AuditSink>,
}

impl UsageManager {
    /// 使用全部内置来源构造生产 `UsageManager`（可选按需覆盖任一来源用于测试注入）。
    pub fn new(
        config_dir: &Path,
        clock: Arc<dyn Clock>,
        audit: Arc<dyn AuditSink>,
        overrides: HashMap<UsageProviderId, Arc<dyn UsageProvider>>,
    ) -> Self {
        let http = Arc::new(build_official_api_client());
        let mut providers: HashMap<UsageProviderId, Arc<dyn UsageProvider>> = HashMap::new();
        providers.insert(UsageProviderId::Codex, Arc::new(CodexUsageProvider));
        providers.insert(
            UsageProviderId::Antigravity,
            Arc::new(AntigravityUsageProvider),
        );
        providers.insert(
            UsageProviderId::KimiCode,
            Arc::new(OfficialApiUsageProvider::new(
                UsageProviderId::KimiCode,
                Arc::clone(&http),
            )),
        );
        providers.insert(
            UsageProviderId::Glm,
            Arc::new(OfficialApiUsageProvider::new(
                UsageProviderId::Glm,
                Arc::clone(&http),
            )),
        );
        providers.insert(
            UsageProviderId::Deepseek,
            Arc::new(OfficialApiUsageProvider::new(
                UsageProviderId::Deepseek,
                Arc::clone(&http),
            )),
        );
        providers.insert(
            UsageProviderId::Openrouter,
            Arc::new(OfficialApiUsageProvider::new(
                UsageProviderId::Openrouter,
                http,
            )),
        );
        for (id, provider) in overrides {
            providers.insert(id, provider);
        }

        let mut states = HashMap::new();
        for &id in &[
            UsageProviderId::Codex,
            UsageProviderId::Antigravity,
            UsageProviderId::KimiCode,
            UsageProviderId::Glm,
            UsageProviderId::Deepseek,
            UsageProviderId::Openrouter,
        ] {
            states.insert(id, ProviderState::new(id));
        }

        Self {
            inner: Mutex::new(Inner {
                config_store: UsageProvidersStore::open(config_dir),
                states,
                claude_cache: None,
                closed: false,
            }),
            providers,
            clock,
            audit,
        }
    }

    /// 列出全部 4 个 API 平台的脱敏配置摘要（绝不含明文密钥）。
    pub fn list_configs(&self) -> Vec<UsageProviderConfigSummary> {
        self.inner
            .lock()
            .expect("usage mutex poisoned")
            .config_store
            .list_summaries()
    }

    /// 原子更新指定 API 平台配置；若配置确实变化，取消旧在途刷新并重置缓存。
    pub fn update_config(
        &self,
        provider: UsageProviderId,
        patch: UsageProviderConfigPatch,
    ) -> Result<UsageProviderConfigSummary, ApiError> {
        if !provider.is_api_provider() {
            return Err(ApiError::not_found("not_found"));
        }
        let now_ms = self.clock.wall_utc_ms();
        let (summary, changed) = {
            let mut inner = self.inner.lock().expect("usage mutex poisoned");
            let prev_updated = inner.config_store.summary(provider).updated_at;
            let summary = inner.config_store.set_config(provider, patch, now_ms)?;
            let changed = prev_updated != summary.updated_at;
            if changed {
                reset_provider_state_locked(&mut inner, provider);
            }
            (summary, changed)
        };
        if changed {
            self.audit.record(AuditEvent::new_redacted(
                "",
                now_ms,
                AuditCategory::System,
                AuditKind::UsageConfigChanged,
                provider.as_str(),
                None,
                None,
                Some("updated"),
                None,
                Some(&json!({ "configured": summary.configured })),
            ));
        }
        Ok(summary)
    }

    /// 原子删除指定 API 平台配置，立即取消旧刷新并清除密钥与内存快照。
    pub fn delete_config(
        &self,
        provider: UsageProviderId,
    ) -> Result<UsageProviderConfigSummary, ApiError> {
        if !provider.is_api_provider() {
            return Err(ApiError::not_found("not_found"));
        }
        let now_ms = self.clock.wall_utc_ms();
        let summary = {
            let mut inner = self.inner.lock().expect("usage mutex poisoned");
            let summary = inner.config_store.delete_config(provider)?;
            reset_provider_state_locked(&mut inner, provider);
            summary
        };
        self.audit.record(AuditEvent::new_redacted(
            "",
            now_ms,
            AuditCategory::System,
            AuditKind::UsageConfigChanged,
            provider.as_str(),
            None,
            None,
            Some("deleted"),
            None,
            Some(&json!({ "configured": false })),
        ));
        Ok(summary)
    }

    /// `POST /v1/usage/claude-code/report`：保存来自 `claude-code-usage` 的推送快照。
    pub fn report_claude_usage(&self, client_id: &str, raw: &Value) -> Result<(), ApiError> {
        let windows = parse_claude_usage_report(raw)
            .ok_or_else(|| ApiError::bad_request("invalid_claude_usage_report"))?;
        let now_ms = self.clock.wall_utc_ms();
        let mut reading = ProviderReading::idle(UsageProviderId::ClaudeCode);
        reading.record_success(
            AgentUsageSnapshot {
                observed_at: now_ms,
                windows,
            },
            now_ms,
            None,
            None,
        );
        let mut inner = self.inner.lock().expect("usage mutex poisoned");
        inner.claude_cache = Some(ClaudePushCache {
            client_id: client_id.to_string(),
            reading,
        });
        Ok(())
    }

    /// 撤销客户端时，若其为当前 Claude Code 额度上报源，立即清空其留下的快照。
    pub fn revoke_client(&self, client_id: &str) {
        let mut inner = self.inner.lock().expect("usage mutex poisoned");
        if inner
            .claude_cache
            .as_ref()
            .is_some_and(|c| c.client_id == client_id)
        {
            inner.claude_cache = None;
        }
    }

    /// 读取指定来源的当前内存缓存视图（零网络调用）。
    pub fn current(&self, provider: UsageProviderId) -> UsageResponseView {
        let now_ms = self.clock.wall_utc_ms();
        let inner = self.inner.lock().expect("usage mutex poisoned");
        if provider == UsageProviderId::ClaudeCode {
            return match &inner.claude_cache {
                Some(cache) => reading_to_response(&cache.reading, now_ms),
                None => reading_to_response(&ProviderReading::idle(provider), now_ms),
            };
        }
        if provider.is_api_provider() && inner.config_store.get_secret(provider).is_none() {
            let mut r = ProviderReading::idle(provider);
            r.reason = Some(AgentUsageReason::NotConfigured);
            return reading_to_response(&r, now_ms);
        }
        match inner.states.get(&provider) {
            Some(st) => reading_to_response(&st.reading, now_ms),
            None => reading_to_response(&ProviderReading::idle(provider), now_ms),
        }
    }

    /// 计算某个窗口的确定性消耗速率（仅当上游真实提供周期与重置时刻且可比时返回 `Some`）。
    pub fn pace_for_window(
        &self,
        provider: UsageProviderId,
        balance_target_configured: Option<bool>,
        window: &AgentUsageWindow,
    ) -> Option<PaceMetrics> {
        let has_ratio = has_quota_ratio(provider, balance_target_configured, window);
        calculate_pace(window, self.clock.wall_utc_ms(), has_ratio)
    }

    /// 触发指定来源刷新（单飞合并 + 30 秒冷却 + 配置版本隔离 + Last-Known-Good 保留）。
    pub async fn refresh(&self, provider: UsageProviderId) -> Result<UsageResponseView, ApiError> {
        if provider == UsageProviderId::ClaudeCode {
            return Err(ApiError::not_found("not_found"));
        }
        let Some(impl_provider) = self.providers.get(&provider).cloned() else {
            return Err(ApiError::not_found("not_found"));
        };

        let now_ms = self.clock.wall_utc_ms();
        let mono_ms = self.clock.monotonic_ms();

        // 1. 校验配置 / 单飞合并 / 冷却窗口
        let (config, generation, cancel_rx, leader_tx, follower_rx) = {
            let mut inner = self.inner.lock().expect("usage mutex poisoned");
            if inner.closed {
                return Ok(reading_to_response(
                    &ProviderReading::idle(provider),
                    now_ms,
                ));
            }
            let config = if provider.is_api_provider() {
                let Some(cfg) = inner.config_store.get_secret(provider) else {
                    let mut r = ProviderReading::idle(provider);
                    r.reason = Some(AgentUsageReason::NotConfigured);
                    return Ok(reading_to_response(&r, now_ms));
                };
                Some(cfg)
            } else {
                None
            };

            let st = inner
                .states
                .entry(provider)
                .or_insert_with(|| ProviderState::new(provider));
            if let Some(ref tx) = st.inflight {
                (None, 0, None, None, Some(tx.subscribe()))
            } else if mono_ms < st.next_refresh_mono {
                return Ok(reading_to_response(&st.reading, now_ms));
            } else {
                let min_interval = impl_provider
                    .spec()
                    .min_refresh_interval_ms
                    .max(MIN_REFRESH_INTERVAL_MS);
                st.next_refresh_mono = mono_ms.saturating_add(min_interval);
                let (tx, _) = broadcast::channel(1);
                st.inflight = Some(tx.clone());
                let rx = st.cancel_tx.subscribe();
                (config, st.generation, Some(rx), Some(tx), None)
            }
        };

        if let Some(mut rx) = follower_rx {
            return Ok(rx
                .recv()
                .await
                .unwrap_or_else(|_| self.current(provider)));
        }

        let cancel_rx = cancel_rx.expect("cancel rx present for leader");
        let leader_tx = leader_tx.expect("leader tx present");

        // 2. 在锁外异步抓取
        let fetched = impl_provider.fetch(config.as_ref(), cancel_rx).await;
        let finish_now = self.clock.wall_utc_ms();

        // 3. 核对配置代数未变更后再写回 Last-Known-Good 状态机
        let response = {
            let mut inner = self.inner.lock().expect("usage mutex poisoned");
            let closed = inner.closed;
            let Some(st) = inner.states.get_mut(&provider) else {
                return Ok(reading_to_response(
                    &ProviderReading::idle(provider),
                    finish_now,
                ));
            };
            if closed || st.generation != generation {
                // 配置已变更或服务正在关闭，严禁迟到结果污染新状态
                reading_to_response(&ProviderReading::idle(provider), finish_now)
            } else {
                st.inflight = None;
                if fetched.windows.is_empty() {
                    if provider == UsageProviderId::Codex && fetched.plan.is_some() {
                        // Codex 仅回报套餐名时不能把历史窗口挂到可能不同的账号上
                        st.reading.status = AgentUsageStatus::Unavailable;
                        st.reading.freshness = FreshnessState::Error;
                        st.reading.plan = fetched.plan;
                        st.reading.snapshot = None;
                        st.reading.reason = fetched.reason;
                        st.reading.last_attempt_at = Some(finish_now);
                    } else {
                        let reason = fetched.reason.unwrap_or(AgentUsageReason::NetworkError);
                        st.reading.record_failure(reason, finish_now);
                        if fetched.plan.is_some() {
                            st.reading.plan = fetched.plan;
                        }
                        if fetched.source_tag.is_some() {
                            st.reading.source_tag = fetched.source_tag;
                        }
                    }
                } else {
                    st.reading.record_success(
                        AgentUsageSnapshot {
                            observed_at: finish_now,
                            windows: fetched.windows,
                        },
                        finish_now,
                        fetched.plan,
                        fetched.source_tag,
                    );
                    if let Some(ref cfg) = config {
                        st.reading.config_updated_at = Some(cfg.updated_at.clone());
                        if provider == UsageProviderId::Deepseek {
                            st.reading.balance_target_configured =
                                Some(cfg.target_balance.is_some());
                        }
                    }
                }
                reading_to_response(&st.reading, finish_now)
            }
        };

        let _ = leader_tx.send(response.clone());
        Ok(response)
    }

    /// 优雅关闭：通知所有在途抓取取消。
    pub fn close(&self) {
        let mut inner = self.inner.lock().expect("usage mutex poisoned");
        inner.closed = true;
        for st in inner.states.values_mut() {
            st.generation = st.generation.saturating_add(1);
            let _ = st.cancel_tx.send(true);
            st.inflight = None;
        }
    }
}

fn reset_provider_state_locked(inner: &mut Inner, provider: UsageProviderId) {
    if let Some(old) = inner.states.get_mut(&provider) {
        old.generation = old.generation.saturating_add(1);
        let _ = old.cancel_tx.send(true);
        let (new_cancel_tx, _) = watch::channel(false);
        old.cancel_tx = new_cancel_tx;
        old.reading = ProviderReading::idle(provider);
        old.next_refresh_mono = 0;
        old.inflight = None;
    }
}

fn reading_to_response(reading: &ProviderReading, now_ms: i64) -> UsageResponseView {
    UsageResponseView {
        view: reading.to_compat_view(),
        freshness: reading.effective_freshness(now_ms, USAGE_STALE_AFTER_MS),
        last_success_at: reading.last_success_at,
        last_attempt_at: reading.last_attempt_at,
    }
}

// ---------------------------------------------------------------------------
// Claude Code Push Report Strict Parser (claude-usage.ts parity)
// ---------------------------------------------------------------------------

/// 严格校验 `POST /v1/usage/claude-code/report` 请求体：
/// 仅允许 `{"windows": [...]}`，1–2 个独立窗口，每个窗口精确 3 字段，时长仅 300 或 10080 分钟。
pub fn parse_claude_usage_report(body: &Value) -> Option<Vec<AgentUsageWindow>> {
    let obj = body.as_object()?;
    if obj.len() != 1 {
        return None;
    }
    let windows = obj.get("windows")?.as_array()?;
    if windows.is_empty() || windows.len() > 2 {
        return None;
    }
    let mut out = Vec::with_capacity(windows.len());
    for entry in windows {
        let w = entry.as_object()?;
        if w.len() != 3 {
            return None;
        }
        let duration = w.get("durationMinutes")?.as_u64()?;
        if duration != 300 && duration != 10_080 {
            return None;
        }
        if out.iter().any(|existing: &AgentUsageWindow| existing.duration_minutes == Some(duration)) {
            return None;
        }
        let used_percent = w.get("usedPercent")?.as_f64()?;
        if !used_percent.is_finite() || !(0.0..=100.0).contains(&used_percent) {
            return None;
        }
        let resets_at = match w.get("resetsAt")? {
            Value::Null => None,
            v => {
                let ts = v.as_i64()?;
                if ts <= 0 || ts > MAX_DATE_MS {
                    return None;
                }
                Some(ts)
            }
        };
        out.push(AgentUsageWindow {
            duration_minutes: Some(duration),
            used_percent,
            resets_at,
            label: None,
            value_text: None,
            detail: None,
        });
    }
    Some(out)
}

// ---------------------------------------------------------------------------
// Official API Key Providers (Kimi Code / GLM / DeepSeek / OpenRouter)
// ---------------------------------------------------------------------------

fn build_official_api_client() -> reqwest::Client {
    reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_millis(API_HTTP_TIMEOUT_MS))
        .build()
        .expect("rustls reqwest client builder")
}

struct OfficialApiUsageProvider {
    id: UsageProviderId,
    client: Arc<reqwest::Client>,
}

impl OfficialApiUsageProvider {
    fn new(id: UsageProviderId, client: Arc<reqwest::Client>) -> Self {
        Self { id, client }
    }
}

impl UsageProvider for OfficialApiUsageProvider {
    fn id(&self) -> UsageProviderId {
        self.id
    }

    fn fetch<'a>(
        &'a self,
        config: Option<&'a StoredUsageProviderConfig>,
        cancel: watch::Receiver<bool>,
    ) -> UsageFetchFuture<'a> {
        Box::pin(async move {
            let Some(cfg) = config else {
                return ProviderFetchResult {
                    reason: Some(AgentUsageReason::NotConfigured),
                    ..Default::default()
                };
            };
            let allowed_hosts = self.id.spec().allowed_hosts;
            let deadline = Instant::now() + Duration::from_millis(API_HTTP_TIMEOUT_MS);

            match self.id {
                UsageProviderId::KimiCode => {
                    fetch_region_api(
                        &self.client,
                        &allowed_hosts,
                        cfg.region.unwrap_or(UsageRegion::Auto),
                        ("https://api.kimi.com/coding/v1/usages", "kimi.com"),
                        ("https://api.kimi.ai/coding/v1/usages", "kimi.ai"),
                        &cfg.api_key,
                        deadline,
                        cancel,
                        parse_kimi_usage,
                    )
                    .await
                }
                UsageProviderId::Glm => {
                    fetch_region_api(
                        &self.client,
                        &allowed_hosts,
                        cfg.region.unwrap_or(UsageRegion::Auto),
                        (
                            "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
                            "bigmodel.cn",
                        ),
                        ("https://api.z.ai/api/monitor/usage/quota/limit", "z.ai"),
                        &cfg.api_key,
                        deadline,
                        cancel,
                        parse_glm_usage,
                    )
                    .await
                }
                UsageProviderId::Deepseek => {
                    match read_bounded_api_json(
                        &self.client,
                        &allowed_hosts,
                        "https://api.deepseek.com/user/balance",
                        &cfg.api_key,
                        deadline,
                        cancel,
                    )
                    .await
                    {
                        Ok(val) => parse_deepseek_usage(&val, cfg.target_balance),
                        Err(reason) => ProviderFetchResult {
                            reason: Some(reason),
                            ..Default::default()
                        },
                    }
                }
                UsageProviderId::Openrouter => {
                    match read_bounded_api_json(
                        &self.client,
                        &allowed_hosts,
                        "https://openrouter.ai/api/v1/key",
                        &cfg.api_key,
                        deadline,
                        cancel,
                    )
                    .await
                    {
                        Ok(val) => parse_openrouter_usage(&val),
                        Err(reason) => ProviderFetchResult {
                            reason: Some(reason),
                            ..Default::default()
                        },
                    }
                }
                _ => ProviderFetchResult {
                    reason: Some(AgentUsageReason::NetworkError),
                    ..Default::default()
                },
            }
        })
    }
}

#[allow(clippy::too_many_arguments)]
async fn fetch_region_api(
    client: &reqwest::Client,
    allowed_hosts: &[String],
    region: UsageRegion,
    cn: (&str, &str),
    global: (&str, &str),
    api_key: &str,
    deadline: Instant,
    cancel: watch::Receiver<bool>,
    parse: fn(&Value, &str) -> ProviderFetchResult,
) -> ProviderFetchResult {
    let targets: Vec<(&str, &str)> = match region {
        UsageRegion::Cn => vec![cn],
        UsageRegion::Global => vec![global],
        UsageRegion::Auto => vec![cn, global],
    };
    let mut last_reason = AgentUsageReason::NetworkError;
    for (url, tag) in targets {
        match read_bounded_api_json(client, allowed_hosts, url, api_key, deadline, cancel.clone())
            .await
        {
            Ok(body) => {
                let parsed = parse(&body, tag);
                if !parsed.windows.is_empty() {
                    return parsed;
                }
                last_reason = parsed.reason.unwrap_or(AgentUsageReason::NetworkError);
                if last_reason != AgentUsageReason::InvalidKey {
                    return parsed;
                }
            }
            Err(reason) => {
                last_reason = reason;
                if last_reason != AgentUsageReason::InvalidKey {
                    return ProviderFetchResult {
                        reason: Some(last_reason),
                        ..Default::default()
                    };
                }
            }
        }
    }
    ProviderFetchResult {
        reason: Some(last_reason),
        ..Default::default()
    }
}

async fn read_bounded_api_json(
    client: &reqwest::Client,
    allowed_hosts: &[String],
    url: &str,
    api_key: &str,
    deadline: Instant,
    mut cancel: watch::Receiver<bool>,
) -> Result<Value, AgentUsageReason> {
    if *cancel.borrow() {
        return Err(AgentUsageReason::NetworkError);
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| AgentUsageReason::NetworkError)?;
    if parsed.scheme() != "https" {
        return Err(AgentUsageReason::NetworkError);
    }
    let host = parsed.host_str().unwrap_or("");
    if !allowed_hosts.iter().any(|allowed| allowed == host) {
        return Err(AgentUsageReason::NetworkError);
    }
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(AgentUsageReason::NetworkError);
    }

    let req = client
        .get(parsed)
        .header(reqwest::header::AUTHORIZATION, format!("Bearer {api_key}"))
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(remaining)
        .send();

    let mut resp = tokio::select! {
        _ = cancel.changed() => return Err(AgentUsageReason::NetworkError),
        res = req => res.map_err(|_| AgentUsageReason::NetworkError)?,
    };

    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(match status {
            401 | 403 => AgentUsageReason::InvalidKey,
            429 => AgentUsageReason::RateLimited,
            _ => AgentUsageReason::NetworkError,
        });
    }
    if resp
        .content_length()
        .is_some_and(|len| len > API_MAX_RESPONSE_BYTES as u64)
    {
        return Err(AgentUsageReason::NetworkError);
    }

    let mut bytes = Vec::new();
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return Err(AgentUsageReason::NetworkError);
        }
        let next_chunk = tokio::select! {
            _ = cancel.changed() => return Err(AgentUsageReason::NetworkError),
            chunk = tokio::time::timeout(rem, resp.chunk()) => {
                match chunk {
                    Ok(Ok(c)) => c,
                    _ => return Err(AgentUsageReason::NetworkError),
                }
            }
        };
        let Some(chunk) = next_chunk else {
            break;
        };
        if bytes.len().saturating_add(chunk.len()) > API_MAX_RESPONSE_BYTES {
            return Err(AgentUsageReason::NetworkError);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| AgentUsageReason::NetworkError)
}

fn json_num(v: Option<&Value>) -> Option<f64> {
    let v = v?;
    if let Some(n) = v.as_f64() {
        return n.is_finite().then_some(n);
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if !t.is_empty() {
            return t.parse::<f64>().ok().filter(|n| n.is_finite());
        }
    }
    None
}

fn parse_timestamp_ms(v: Option<&Value>) -> Option<i64> {
    let v = v?;
    if let Some(n) = v.as_f64() {
        if !n.is_finite() || n <= 0.0 {
            return None;
        }
        let ms = if n < 1e12 {
            (n * 1000.0).round() as i64
        } else {
            n.round() as i64
        };
        return (ms > 0 && ms <= MAX_DATE_MS).then_some(ms);
    }
    if let Some(s) = v.as_str() {
        let t = s.trim();
        if t.is_empty() {
            return None;
        }
        let dt = DateTime::parse_from_rfc3339(t).ok()?;
        let ms = dt.timestamp_millis();
        return (ms > 0 && ms <= MAX_DATE_MS).then_some(ms);
    }
    None
}

fn format_money(currency: &str, amount: f64) -> String {
    match currency {
        "CNY" => format!("¥{amount:.2}"),
        "USD" => format!("${amount:.2}"),
        other => format!("{other} {amount:.2}"),
    }
}

pub fn parse_kimi_usage(payload: &Value, source_tag: &str) -> ProviderFetchResult {
    let Some(root) = payload.as_object() else {
        return ProviderFetchResult {
            reason: Some(AgentUsageReason::NetworkError),
            ..Default::default()
        };
    };
    let raw_level = root
        .get("user")
        .and_then(|u| u.get("membership"))
        .and_then(|m| m.get("level"))
        .and_then(Value::as_str);
    let plan = raw_level.map(|lvl| match lvl {
        "LEVEL_BASIC" => "Basic".to_string(),
        "LEVEL_STANDARD" => "Standard".to_string(),
        "LEVEL_ADVANCED" => "Advanced".to_string(),
        "LEVEL_PRO" => "Pro".to_string(),
        "LEVEL_MAX" => "Max".to_string(),
        other => other
            .strip_prefix("LEVEL_")
            .or_else(|| other.strip_prefix("level_"))
            .unwrap_or(other)
            .to_string(),
    });

    let mut windows = Vec::new();
    if let Some(limits) = root.get("limits").and_then(Value::as_array) {
        for entry in limits {
            let Some(detail) = entry.get("detail").and_then(Value::as_object) else {
                continue;
            };
            let Some(limit) = json_num(detail.get("limit")).filter(|&l| l > 0.0) else {
                continue;
            };
            let computed_used = json_num(detail.get("used"))
                .or_else(|| json_num(detail.get("remaining")).map(|rem| (limit - rem).max(0.0)));
            let Some(used) = computed_used else {
                continue;
            };
            let win = entry.get("window").and_then(Value::as_object);
            let duration_minutes = win.and_then(|w| {
                let d = json_num(w.get("duration")).filter(|&n| n > 0.0)?;
                let unit = w
                    .get("timeUnit")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_uppercase();
                let mins = if unit.contains("DAY") {
                    (d * 1440.0).round() as u64
                } else if unit.contains("HOUR") {
                    (d * 60.0).round() as u64
                } else {
                    d.round() as u64
                };
                (mins > 0).then_some(mins)
            });
            windows.push(AgentUsageWindow {
                duration_minutes,
                used_percent: ((used / limit) * 100.0).clamp(0.0, 100.0),
                resets_at: parse_timestamp_ms(detail.get("resetTime")),
                label: None,
                value_text: None,
                detail: None,
            });
        }
    }

    if let Some(cycle) = root.get("usage").and_then(Value::as_object) {
        if let Some(limit) = json_num(cycle.get("limit")).filter(|&l| l > 0.0) {
            let used = json_num(cycle.get("used"))
                .or_else(|| json_num(cycle.get("remaining")).map(|r| (limit - r).max(0.0)));
            if let Some(used) = used {
                windows.push(AgentUsageWindow {
                    duration_minutes: None,
                    used_percent: ((used / limit) * 100.0).clamp(0.0, 100.0),
                    resets_at: parse_timestamp_ms(cycle.get("resetTime")),
                    label: Some("周期总额度".to_string()),
                    value_text: None,
                    detail: None,
                });
            }
        }
    }

    let reason = windows.is_empty().then_some(AgentUsageReason::NetworkError);
    ProviderFetchResult {
        windows,
        plan,
        source_tag: Some(source_tag.to_string()),
        reason,
    }
}

pub fn parse_glm_usage(payload: &Value, source_tag: &str) -> ProviderFetchResult {
    let Some(root) = payload.as_object() else {
        return ProviderFetchResult {
            reason: Some(AgentUsageReason::NetworkError),
            ..Default::default()
        };
    };
    if let Some(code) = root.get("code").and_then(Value::as_i64) {
        if code != 200 && code != 0 {
            let reason = if code == 401 || code == 403 {
                AgentUsageReason::InvalidKey
            } else {
                AgentUsageReason::NetworkError
            };
            return ProviderFetchResult {
                reason: Some(reason),
                ..Default::default()
            };
        }
    }
    let data = root.get("data").and_then(Value::as_object).unwrap_or(root);
    let plan = data
        .get("level")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| {
            let mut chars = s.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        });

    let mut windows = Vec::new();
    if let Some(limits) = data.get("limits").and_then(Value::as_array) {
        for entry in limits {
            let Some(item) = entry.as_object() else {
                continue;
            };
            let Some(pct) = json_num(item.get("percentage")).filter(|&p| (0.0..=100.0).contains(&p))
            else {
                continue;
            };
            let typ = item.get("type").and_then(Value::as_str).unwrap_or("");
            let unit = json_num(item.get("unit")).map(|n| n.round() as i64);
            let (duration_minutes, label) = if typ == "TOKENS_LIMIT" {
                match unit {
                    Some(3) => (Some(300), Some("5 小时 Token 额度".to_string())),
                    Some(6) => (Some(10_080), Some("每周 Token 额度".to_string())),
                    _ => (None, Some("Token 额度".to_string())),
                }
            } else if typ == "TIME_LIMIT" {
                (None, Some("工具调用额度".to_string()))
            } else {
                (None, None)
            };
            let detail = match (json_num(item.get("currentValue")), json_num(item.get("usage"))) {
                (Some(u), Some(tot)) if tot > 0.0 => Some(format!("已用 {u} / {tot}")),
                _ => None,
            };
            windows.push(AgentUsageWindow {
                duration_minutes,
                used_percent: pct.clamp(0.0, 100.0),
                resets_at: parse_timestamp_ms(item.get("nextResetTime")),
                label,
                value_text: None,
                detail,
            });
        }
    }

    let reason = windows.is_empty().then_some(AgentUsageReason::NetworkError);
    ProviderFetchResult {
        windows,
        plan,
        source_tag: Some(source_tag.to_string()),
        reason,
    }
}

pub fn parse_deepseek_usage(payload: &Value, target_balance: Option<f64>) -> ProviderFetchResult {
    let Some(root) = payload.as_object() else {
        return ProviderFetchResult {
            reason: Some(AgentUsageReason::NetworkError),
            ..Default::default()
        };
    };
    let available = root
        .get("is_available")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let target = target_balance
        .filter(|&t| t > 0.0)
        .unwrap_or(DEFAULT_DEEPSEEK_TARGET);
    let infos = root
        .get("balance_infos")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut windows = Vec::new();
    for entry in &infos {
        let Some(info) = entry.as_object() else {
            continue;
        };
        let Some(total) = json_num(info.get("total_balance")) else {
            continue;
        };
        let currency = info
            .get("currency")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_ascii_uppercase())
            .unwrap_or_else(|| "CNY".to_string());
        let granted = json_num(info.get("granted_balance")).unwrap_or(0.0);
        let topped = json_num(info.get("topped_up_balance")).unwrap_or(0.0);
        let remaining_ratio = if available && total > 0.0 {
            (total / target).min(1.0)
        } else {
            0.0
        };
        let used_percent = (100.0 - remaining_ratio * 100.0).clamp(0.0, 100.0);
        let mut parts = Vec::new();
        if topped > 0.0 {
            parts.push(format!("充值 {}", format_money(&currency, topped)));
        }
        if granted > 0.0 {
            parts.push(format!("赠金 {}", format_money(&currency, granted)));
        }
        if !available {
            parts.push("余额不足".to_string());
        }
        windows.push(AgentUsageWindow {
            duration_minutes: None,
            used_percent,
            resets_at: None,
            label: Some(if infos.len() > 1 {
                format!("账户余额（{currency}）")
            } else {
                "账户余额".to_string()
            }),
            value_text: Some(format_money(&currency, total)),
            detail: (!parts.is_empty()).then(|| parts.join(" · ")),
        });
    }

    let reason = windows.is_empty().then_some(AgentUsageReason::NetworkError);
    ProviderFetchResult {
        windows,
        plan: None,
        source_tag: Some("api.deepseek.com".to_string()),
        reason,
    }
}

pub fn parse_openrouter_usage(payload: &Value) -> ProviderFetchResult {
    let Some(root) = payload.as_object() else {
        return ProviderFetchResult {
            reason: Some(AgentUsageReason::NetworkError),
            ..Default::default()
        };
    };
    let data = root.get("data").and_then(Value::as_object).unwrap_or(root);
    let usage = json_num(data.get("usage")).unwrap_or(0.0);
    let limit = json_num(data.get("limit"));
    let remaining = json_num(data.get("limit_remaining"));
    let daily = json_num(data.get("usage_daily"));
    let monthly = json_num(data.get("usage_monthly"));

    let mut details = Vec::new();
    if let Some(d) = daily {
        details.push(format!("今日 {}", format_money("USD", d)));
    }
    if let Some(m) = monthly {
        details.push(format!("本月 {}", format_money("USD", m)));
    }
    let detail = (!details.is_empty()).then(|| details.join(" · "));

    let duration_minutes = match data
        .get("limit_reset")
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("daily") => Some(1_440),
        Some("weekly") => Some(10_080),
        Some("monthly") => Some(43_200),
        _ => None,
    };
    let source_tag = data
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| sanitize_plain_text(s, 32))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "openrouter.ai".to_string());

    if let Some(lim) = limit.filter(|&l| l > 0.0) {
        let left = remaining
            .map(|r| r.max(0.0))
            .unwrap_or_else(|| (lim - usage).max(0.0));
        let used_percent = (100.0 - (left / lim) * 100.0).clamp(0.0, 100.0);
        return ProviderFetchResult {
            windows: vec![AgentUsageWindow {
                duration_minutes,
                used_percent,
                resets_at: None,
                label: Some("密钥剩余额度".to_string()),
                value_text: Some(format!(
                    "{} / {}",
                    format_money("USD", left),
                    format_money("USD", lim)
                )),
                detail,
            }],
            plan: None,
            source_tag: Some(source_tag),
            reason: None,
        };
    }

    ProviderFetchResult {
        windows: vec![AgentUsageWindow {
            duration_minutes: None,
            used_percent: 0.0,
            resets_at: None,
            label: Some(OPENROUTER_SPEND_LABEL.to_string()),
            value_text: Some(format_money("USD", usage)),
            detail,
        }],
        plan: None,
        source_tag: Some(source_tag),
        reason: None,
    }
}

// ---------------------------------------------------------------------------
// Local CLI Provider: Codex (7s timeout, 128 KiB stdout cap)
// ---------------------------------------------------------------------------

struct CodexUsageProvider;

impl UsageProvider for CodexUsageProvider {
    fn id(&self) -> UsageProviderId {
        UsageProviderId::Codex
    }

    fn fetch<'a>(
        &'a self,
        _config: Option<&'a StoredUsageProviderConfig>,
        cancel: watch::Receiver<bool>,
    ) -> UsageFetchFuture<'a> {
        Box::pin(async move {
            let Some(binary) = resolve_codex_binary() else {
                return ProviderFetchResult {
                    reason: Some(AgentUsageReason::NotInstalled),
                    ..Default::default()
                };
            };
            read_codex_usage_from_process(&binary, cancel).await
        })
    }
}

fn resolve_codex_binary() -> Option<PathBuf> {
    let mut dirs = path_directories();
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA") {
        let p = PathBuf::from(appdata);
        if p.is_absolute() {
            dirs.push(p.join("npm"));
        }
    }

    let bin_name = if cfg!(windows) { "codex.exe" } else { "codex" };
    for dir in dirs {
        let candidate = dir.join(bin_name);
        if candidate.is_file() {
            return Some(candidate);
        }
        #[cfg(windows)]
        {
            let arch = if cfg!(target_arch = "x86_64") {
                Some(("x86_64", "x64"))
            } else if cfg!(target_arch = "aarch64") {
                Some(("aarch64", "arm64"))
            } else {
                None
            };
            if let Some((vendor_arch, node_arch)) = arch {
                let modules = dir.join("node_modules");
                let codex_pkg = modules.join("@openai").join("codex");
                let plat_pkg = format!("codex-win32-{node_arch}");
                for root in [
                    codex_pkg.join("node_modules").join("@openai").join(&plat_pkg),
                    modules.join("@openai").join(&plat_pkg),
                    codex_pkg,
                ] {
                    let vendor = root
                        .join("vendor")
                        .join(format!("{vendor_arch}-pc-windows-msvc"))
                        .join("bin")
                        .join("codex.exe");
                    if vendor.is_file() {
                        return Some(vendor);
                    }
                }
            }
        }
    }
    None
}

async fn read_codex_usage_from_process(
    binary: &Path,
    mut cancel: watch::Receiver<bool>,
) -> ProviderFetchResult {
    if *cancel.borrow() {
        return ProviderFetchResult::default();
    }
    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(["app-server", "--listen", "stdio://"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    if let Some(home) = user_home_dir() {
        cmd.current_dir(home);
    }
    #[cfg(windows)]
    cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW

    let Ok(mut child) = cmd.spawn() else {
        return ProviderFetchResult::default();
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return ProviderFetchResult::default();
    };

    let init_msg = json!({
        "method": "initialize",
        "id": 1,
        "params": {
            "clientInfo": {
                "name": "maneki",
                "title": "Maneki",
                "version": env!("CARGO_PKG_VERSION"),
            }
        }
    });
    if stdin
        .write_all(format!("{init_msg}\n").as_bytes())
        .await
        .is_err()
    {
        return ProviderFetchResult::default();
    }
    let _ = stdin.flush().await;

    let mut reader = BufReader::new(stdout);
    let mut total_bytes = 0usize;
    let mut initialized = false;
    let deadline = Instant::now() + Duration::from_millis(CODEX_TIMEOUT_MS);

    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            return ProviderFetchResult::default();
        }
        let mut line = String::new();
        let read_res = tokio::select! {
            _ = cancel.changed() => return ProviderFetchResult::default(),
            res = tokio::time::timeout(rem, reader.read_line(&mut line)) => res,
        };
        let Ok(Ok(n)) = read_res else {
            return ProviderFetchResult::default();
        };
        if n == 0 {
            return ProviderFetchResult::default();
        }
        total_bytes = total_bytes.saturating_add(n);
        if total_bytes > CODEX_STDOUT_CAP {
            return ProviderFetchResult::default();
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            return ProviderFetchResult::default();
        };
        let Some(obj) = msg.as_object() else {
            return ProviderFetchResult::default();
        };
        if obj.contains_key("method") {
            continue;
        }
        if obj.get("id").and_then(Value::as_i64) == Some(1) && !initialized {
            if !obj.get("result").is_some_and(Value::is_object) {
                return ProviderFetchResult::default();
            }
            initialized = true;
            let follow = format!(
                "{}\n{}\n",
                json!({ "method": "initialized", "params": {} }),
                json!({ "method": "account/rateLimits/read", "id": 2 })
            );
            if stdin.write_all(follow.as_bytes()).await.is_err() {
                return ProviderFetchResult::default();
            }
            let _ = stdin.flush().await;
        } else if obj.get("id").and_then(Value::as_i64) == Some(2) && initialized {
            return parse_codex_usage(obj.get("result").unwrap_or(&Value::Null));
        }
    }
}

pub fn parse_codex_usage(value: &Value) -> ProviderFetchResult {
    let Some(resp) = value.as_object() else {
        return ProviderFetchResult::default();
    };
    let legacy = resp.get("rateLimits").and_then(Value::as_object);
    let bucket = resp
        .get("rateLimitsByLimitId")
        .and_then(|v| v.get("codex"))
        .and_then(Value::as_object)
        .or_else(|| {
            legacy.filter(|l| {
                l.get("limitId")
                    .map_or(true, |id| id.is_null() || id.as_str() == Some("codex"))
            })
        });
    let Some(bucket) = bucket else {
        return ProviderFetchResult::default();
    };

    let mut windows = Vec::new();
    for key in ["primary", "secondary"] {
        let Some(src) = bucket.get(key).and_then(Value::as_object) else {
            continue;
        };
        let Some(pct) = src
            .get("usedPercent")
            .and_then(Value::as_f64)
            .filter(|&p| p.is_finite() && (0.0..=100.0).contains(&p))
        else {
            continue;
        };
        let duration_minutes = src
            .get("windowDurationMins")
            .and_then(Value::as_u64)
            .filter(|&m| m > 0);
        let resets_at = src
            .get("resetsAt")
            .and_then(Value::as_i64)
            .filter(|&s| s > 0 && s <= 8_640_000_000_000)
            .map(|s| s * 1000);
        windows.push(AgentUsageWindow {
            duration_minutes,
            used_percent: pct,
            resets_at,
            label: None,
            value_text: None,
            detail: None,
        });
    }

    let plan = bucket
        .get("planType")
        .and_then(Value::as_str)
        .and_then(map_codex_plan)
        .map(str::to_string);
    ProviderFetchResult {
        windows,
        plan,
        source_tag: None,
        reason: None,
    }
}

fn map_codex_plan(raw: &str) -> Option<&'static str> {
    Some(match raw {
        "free" => "Free",
        "go" => "Go",
        "plus" => "Plus",
        "pro" => "Pro",
        "prolite" => "Pro Lite",
        "promax" => "Pro Max",
        "team" => "Team",
        "business" | "self_serve_business_usage_based" => "Business",
        "enterprise" | "enterprise_cbp_automation" | "enterprise_cbp_usage_based" => "Enterprise",
        "edu" => "Edu",
        "edu_plus" => "Edu Plus",
        "edu_pro" => "Edu Pro",
        "sci" => "Sci",
        "sci_plus" => "Sci Plus",
        "self_serve_business_prolite" => "Business Pro Lite",
        "ent26" => "Ent26",
        "hc_consumption" => "HC Consumption",
        "law" => "Law",
        "finserv" => "FinServ",
        _ => return None,
    })
}

// ---------------------------------------------------------------------------
// Local CLI Provider: Antigravity (`agy`, 12s timeout, Windows `--no-server`)
// ---------------------------------------------------------------------------

struct AntigravityUsageProvider;

impl UsageProvider for AntigravityUsageProvider {
    fn id(&self) -> UsageProviderId {
        UsageProviderId::Antigravity
    }

    fn fetch<'a>(
        &'a self,
        _config: Option<&'a StoredUsageProviderConfig>,
        cancel: watch::Receiver<bool>,
    ) -> UsageFetchFuture<'a> {
        Box::pin(async move {
            let Some(binary) = resolve_agy_binary() else {
                return ProviderFetchResult {
                    reason: Some(AgentUsageReason::NotInstalled),
                    ..Default::default()
                };
            };
            read_antigravity_usage(&binary, cancel).await
        })
    }
}

fn resolve_agy_binary() -> Option<PathBuf> {
    let mut dirs = path_directories();
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(local);
        if p.is_absolute() {
            dirs.push(p.join("agy").join("bin"));
        }
    }
    if let Some(home) = user_home_dir() {
        dirs.push(home.join(".local").join("bin"));
        #[cfg(windows)]
        dirs.push(home.join("AppData").join("Local").join("agy").join("bin"));
    }
    let name = if cfg!(windows) { "agy.exe" } else { "agy" };
    for dir in dirs {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

struct AgyRunOutput {
    stdout: String,
    stderr: String,
    exit_code: Option<i32>,
    auth_required: bool,
    timed_out: bool,
}

async fn run_agy_command(
    binary: &Path,
    args: &[&str],
    deadline: Instant,
    mut cancel: watch::Receiver<bool>,
) -> AgyRunOutput {
    let rem = deadline.saturating_duration_since(Instant::now());
    if *cancel.borrow() || rem.is_zero() {
        return AgyRunOutput {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            auth_required: false,
            timed_out: true,
        };
    }

    let mut cmd = tokio::process::Command::new(binary);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    if let Some(home) = user_home_dir() {
        cmd.current_dir(home);
    }
    // 保留用户已设置的环境变量，仅缺省时注入更新检查与内存上限调优
    if std::env::var_os("AGY_CLI_DISABLE_AUTO_UPDATE").is_none() {
        cmd.env("AGY_CLI_DISABLE_AUTO_UPDATE", "true");
    }
    #[cfg(windows)]
    {
        if std::env::var_os("GOMEMLIMIT").is_none() {
            cmd.env("GOMEMLIMIT", "96MiB");
        }
        if std::env::var_os("GOMAXPROCS").is_none() {
            cmd.env("GOMAXPROCS", "2");
        }
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }

    let Ok(mut child) = cmd.spawn() else {
        return AgyRunOutput {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            auth_required: false,
            timed_out: false,
        };
    };

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let read_all = async {
        let mut out_buf = Vec::new();
        let mut err_buf = Vec::new();
        if let Some(ref mut s) = stdout_pipe {
            let _ = s
                .take((AGY_OUTPUT_CAP + 1) as u64)
                .read_to_end(&mut out_buf)
                .await;
        }
        if let Some(ref mut s) = stderr_pipe {
            let _ = s
                .take((AGY_OUTPUT_CAP + 1) as u64)
                .read_to_end(&mut err_buf)
                .await;
        }
        let status = child.wait().await.ok().and_then(|s| s.code());
        (out_buf, err_buf, status)
    };

    let completed = tokio::select! {
        _ = cancel.changed() => None,
        res = tokio::time::timeout(rem, read_all) => res.ok(),
    };

    let Some((out_buf, err_buf, exit_code)) = completed else {
        let _ = child.kill().await;
        return AgyRunOutput {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            auth_required: false,
            timed_out: true,
        };
    };

    if out_buf.len().saturating_add(err_buf.len()) > AGY_OUTPUT_CAP {
        return AgyRunOutput {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: None,
            auth_required: false,
            timed_out: false,
        };
    }

    let stdout = String::from_utf8_lossy(&out_buf).into_owned();
    let stderr = String::from_utf8_lossy(&err_buf).into_owned();
    let auth_required = is_agy_auth_required(&stdout) || is_agy_auth_required(&stderr);
    AgyRunOutput {
        stdout,
        stderr,
        exit_code,
        auth_required,
        timed_out: false,
    }
}

async fn read_antigravity_usage(
    binary: &Path,
    cancel: watch::Receiver<bool>,
) -> ProviderFetchResult {
    let deadline = Instant::now() + Duration::from_millis(AGY_TIMEOUT_MS);

    let primary = if cfg!(windows) {
        let res = run_agy_command(
            binary,
            &["--no-server", "usage", "--json"],
            deadline,
            cancel.clone(),
        )
        .await;
        let combined = format!("{}\n{}", res.stderr, res.stdout).to_ascii_lowercase();
        let unknown_no_server = res.exit_code.is_some_and(|c| c != 0)
            && !res.timed_out
            && !res.auth_required
            && combined.contains("no-server")
            && (combined.contains("unknown")
                || combined.contains("unrecognized")
                || combined.contains("not defined")
                || combined.contains("unsupported"));
        if unknown_no_server {
            run_agy_command(binary, &["usage", "--json"], deadline, cancel.clone()).await
        } else {
            res
        }
    } else {
        run_agy_command(binary, &["usage", "--json"], deadline, cancel.clone()).await
    };

    if primary.timed_out || *cancel.borrow() {
        return ProviderFetchResult {
            reason: Some(AgentUsageReason::NetworkError),
            ..Default::default()
        };
    }
    if primary.auth_required {
        return ProviderFetchResult {
            reason: Some(AgentUsageReason::AuthRequired),
            ..Default::default()
        };
    }
    let parsed = parse_antigravity_text(&primary.stdout);
    if !parsed.windows.is_empty() {
        return parsed;
    }

    let combined = format!("{}\n{}", primary.stderr, primary.stdout).to_ascii_lowercase();
    let unknown_cmd = primary.exit_code.is_some_and(|c| c != 0)
        && (combined.contains("unknown")
            || combined.contains("unrecognized")
            || combined.contains("flag provided but not defined")
            || combined.contains("usage of agy"));
    if !unknown_cmd {
        return ProviderFetchResult {
            reason: Some(if is_agy_auth_required(&combined) {
                AgentUsageReason::AuthRequired
            } else {
                AgentUsageReason::NetworkError
            }),
            ..Default::default()
        };
    }

    let fallback = run_agy_command(
        binary,
        &["-p", "/usage", "--output-format", "json"],
        deadline,
        cancel,
    )
    .await;
    if fallback.auth_required {
        return ProviderFetchResult {
            reason: Some(AgentUsageReason::AuthRequired),
            ..Default::default()
        };
    }
    let parsed_fb = parse_antigravity_text(&fallback.stdout);
    if !parsed_fb.windows.is_empty() {
        return parsed_fb;
    }
    ProviderFetchResult {
        reason: Some(AgentUsageReason::NetworkError),
        ..Default::default()
    }
}

fn is_agy_auth_required(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("authentication required")
        || lower.contains("accounts.google.com/o/oauth2")
        || lower.contains("please visit the url to log in")
        || lower.contains("run agy login")
        || lower.contains("run `agy login`")
}

pub fn parse_antigravity_text(text: &str) -> ProviderFetchResult {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return ProviderFetchResult::default();
    }
    if let Ok(val) = serde_json::from_str::<Value>(trimmed) {
        return parse_antigravity_payload(&val);
    }
    for line in trimmed.lines().rev() {
        let cand = line.trim();
        if cand.starts_with('{') && cand.ends_with('}') {
            if let Ok(val) = serde_json::from_str::<Value>(cand) {
                let parsed = parse_antigravity_payload(&val);
                if !parsed.windows.is_empty() || parsed.plan.is_some() {
                    return parsed;
                }
            }
        }
    }
    ProviderFetchResult::default()
}

pub fn parse_antigravity_payload(value: &Value) -> ProviderFetchResult {
    let Some(root) = value.as_object() else {
        return ProviderFetchResult::default();
    };
    let data = root
        .get("command")
        .and_then(|c| c.get("data"))
        .and_then(Value::as_object)
        .or_else(|| root.get("data").and_then(Value::as_object))
        .or_else(|| root.get("result").and_then(Value::as_object))
        .unwrap_or(root);

    let plan = ["plan", "plan_name", "planName", "tier", "subscription_tier"]
        .iter()
        .find_map(|k| data.get(*k).and_then(Value::as_str))
        .or_else(|| root.get("plan").and_then(Value::as_str))
        .map(|s| sanitize_plain_text(s, 40))
        .filter(|s| !s.is_empty());

    let mut raw_inputs: Vec<RawUsageWindowInput> = Vec::new();
    let groups = data
        .get("groups")
        .and_then(Value::as_array)
        .or_else(|| root.get("groups").and_then(Value::as_array));
    if let Some(groups) = groups {
        for entry in groups {
            let Some(group) = entry.as_object() else {
                continue;
            };
            let gid = first_str(group, &["id", "name", "title", "label"]);
            let gname = first_str(group, &["name", "title", "label", "id"]);
            if let Some(buckets) = group.get("buckets").and_then(Value::as_array) {
                for b in buckets {
                    if let Some(item) = extract_agy_bucket(b, gid.clone(), gname.clone()) {
                        raw_inputs.push(item);
                    }
                }
            } else if let Some(item) = extract_agy_bucket(entry, gid, gname) {
                raw_inputs.push(item);
            }
        }
    }
    if raw_inputs.is_empty() {
        for cand in [
            data.get("buckets"),
            data.get("quotas"),
            data.get("models"),
            root.get("buckets"),
            root.get("quotas"),
        ] {
            if let Some(arr) = cand.and_then(Value::as_array) {
                for b in arr {
                    if let Some(item) = extract_agy_bucket(b, None, None) {
                        raw_inputs.push(item);
                    }
                }
                if !raw_inputs.is_empty() {
                    break;
                }
            }
        }
    }

    let windows = normalize_and_dedupe_windows(&raw_inputs);
    let source_tag = (!windows.is_empty()).then(|| "agy CLI".to_string());
    ProviderFetchResult {
        windows,
        plan,
        source_tag,
        reason: None,
    }
}

fn extract_agy_bucket(
    val: &Value,
    group_id: Option<String>,
    group_name: Option<String>,
) -> Option<RawUsageWindowInput> {
    let raw = val.as_object()?;
    let used_percent = if let Some(rf) = raw
        .get("remaining_fraction")
        .or_else(|| raw.get("remainingFraction"))
        .and_then(Value::as_f64)
        .filter(|&v| v.is_finite() && (0.0..=1.0).contains(&v))
    {
        clamp_used_percent((1.0 - rf) * 100.0)
    } else if let Some(uf) = raw
        .get("used_fraction")
        .or_else(|| raw.get("usedFraction"))
        .and_then(Value::as_f64)
        .filter(|&v| v.is_finite() && (0.0..=1.0).contains(&v))
    {
        clamp_used_percent(uf * 100.0)
    } else if let Some(up) = raw
        .get("used_percent")
        .or_else(|| raw.get("usedPercent"))
        .or_else(|| raw.get("percentage"))
        .and_then(Value::as_f64)
        .filter(|&v| v.is_finite() && (0.0..=100.0).contains(&v))
    {
        clamp_used_percent(up)
    } else {
        let rp = raw
            .get("remaining_percent")
            .or_else(|| raw.get("remainingPercent"))
            .and_then(Value::as_f64)
            .filter(|&v| v.is_finite() && (0.0..=100.0).contains(&v))?;
        clamp_used_percent(100.0 - rp)
    };

    let duration_minutes = [
        "durationMinutes",
        "duration_minutes",
        "windowDurationMins",
        "window_duration_mins",
    ]
    .iter()
    .find_map(|k| raw.get(*k).and_then(Value::as_u64))
    .filter(|&m| m > 0);

    let resets_at = ["reset_time", "resetTime", "resets_at", "resetsAt"]
        .iter()
        .find_map(|k| parse_timestamp_ms(raw.get(*k)));

    Some(RawUsageWindowInput {
        group_id,
        group_name,
        bucket_id: first_str(raw, &["id", "name", "title", "label"]),
        raw_period: raw
            .get("period")
            .and_then(Value::as_str)
            .map(str::to_string),
        raw_window: raw
            .get("window")
            .and_then(Value::as_str)
            .map(str::to_string),
        duration_minutes,
        used_percent,
        resets_at,
        label: raw.get("label").and_then(Value::as_str).map(str::to_string),
        value_text: None,
        detail: None,
    })
}

fn first_str(obj: &serde_json::Map<String, Value>, keys: &[&str]) -> Option<String> {
    for k in keys {
        if let Some(s) = obj.get(*k).and_then(Value::as_str) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn path_directories() -> Vec<PathBuf> {
    let Some(path_var) = std::env::var_os("PATH") else {
        return Vec::new();
    };
    std::env::split_paths(&path_var)
        .filter(|p| p.is_absolute())
        .collect()
}

fn user_home_dir() -> Option<PathBuf> {
    #[cfg(windows)]
    {
        std::env::var_os("USERPROFILE").map(PathBuf::from)
    }
    #[cfg(not(windows))]
    {
        std::env::var_os("HOME").map(PathBuf::from)
    }
}

/// 导出 4 个官方 API 平台枚举校验辅助。
pub fn is_supported_api_provider(provider: UsageProviderId) -> bool {
    API_USAGE_PROVIDERS.contains(&provider)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_usage_provider_payloads_faithfully() {
        let codex = parse_codex_usage(&json!({
            "rateLimitsByLimitId": {
                "codex": {
                    "planType": "plus",
                    "primary": { "windowDurationMins": 300, "usedPercent": 42.5, "resetsAt": 1798621200 },
                    "secondary": { "windowDurationMins": 10080, "usedPercent": 12.0, "resetsAt": 1799222400 }
                }
            }
        }));
        assert_eq!(codex.plan.as_deref(), Some("Plus"));
        assert_eq!(codex.windows.len(), 2);
        assert_eq!(codex.windows[0].duration_minutes, Some(300));
        assert_eq!(codex.windows[0].resets_at, Some(1_798_621_200_000));

        let agy = parse_antigravity_text(
            r#"warming up...
{"data":{"plan":"Pro","groups":[{"id":"g1","name":"Gemini Pro","buckets":[{"id":"b1","period":"5h","remainingFraction":0.25,"resetTime":1798621200}]}]}}"#,
        );
        assert_eq!(agy.plan.as_deref(), Some("Pro"));
        assert_eq!(agy.source_tag.as_deref(), Some("agy CLI"));
        assert_eq!(agy.windows.len(), 1);
        assert_eq!(agy.windows[0].used_percent, 75.0);
        assert_eq!(agy.windows[0].duration_minutes, Some(300));

        let kimi = parse_kimi_usage(
            &json!({
                "user": { "membership": { "level": "LEVEL_PRO" } },
                "limits": [{
                    "window": { "duration": 5, "timeUnit": "HOUR" },
                    "detail": { "limit": 100, "used": 30, "resetTime": 1798621200 }
                }]
            }),
            "kimi.com",
        );
        assert_eq!(kimi.plan.as_deref(), Some("Pro"));
        assert_eq!(kimi.windows.len(), 1);
        assert_eq!(kimi.windows[0].duration_minutes, Some(300));
        assert_eq!(kimi.windows[0].used_percent, 30.0);

        let glm = parse_glm_usage(
            &json!({
                "code": 200,
                "data": {
                    "level": "max",
                    "limits": [{ "type": "TOKENS_LIMIT", "unit": 3, "percentage": 55, "currentValue": 550, "usage": 1000 }]
                }
            }),
            "bigmodel.cn",
        );
        assert_eq!(glm.plan.as_deref(), Some("Max"));
        assert_eq!(glm.windows[0].duration_minutes, Some(300));

        let ds = parse_deepseek_usage(
            &json!({
                "is_available": true,
                "balance_infos": [{ "currency": "CNY", "total_balance": "40.00", "topped_up_balance": "40.00", "granted_balance": "0" }]
            }),
            Some(80.0),
        );
        assert_eq!(ds.windows[0].value_text.as_deref(), Some("¥40.00"));
        assert_eq!(ds.windows[0].used_percent, 50.0);

        let or_unlimited = parse_openrouter_usage(&json!({
            "data": { "usage": 12.5, "limit": null, "usage_daily": 1.25 }
        }));
        assert_eq!(
            or_unlimited.windows[0].label.as_deref(),
            Some(OPENROUTER_SPEND_LABEL)
        );
        assert_eq!(or_unlimited.windows[0].value_text.as_deref(), Some("$12.50"));

        // Claude Code strict parser checks
        assert!(parse_claude_usage_report(&json!({
            "windows": [{ "durationMinutes": 300, "usedPercent": 10, "resetsAt": null }]
        }))
        .is_some());
        assert!(parse_claude_usage_report(&json!({
            "windows": [{ "durationMinutes": 60, "usedPercent": 10, "resetsAt": null }]
        }))
        .is_none());
        assert!(parse_claude_usage_report(&json!({
            "windows": [
                { "durationMinutes": 300, "usedPercent": 10, "resetsAt": null },
                { "durationMinutes": 300, "usedPercent": 20, "resetsAt": null }
            ]
        }))
        .is_none());
    }
}
