//! 鉴权、一次性短期 WS 票据、Origin 白名单与安装根令牌初始化。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use maneki_core::ClientScope;
use maneki_protocol::{
    generate_ws_ticket, hash_token, RootToken, RootTokenFile, WsTicketResponse,
};
use maneki_storage::{ClientRecord, SqliteStore};

use crate::clock::format_utc_millis;
use crate::error::RuntimeError;

/// 一次性 WS 票据有效期（30 秒，与 v2 `auth.ts` 保持一致）。
pub const WS_TICKET_TTL_MS: i64 = 30_000;

/// 按客户端 ID 查询当前有效 scope 列表的回调类型别名。
pub type ClientScopesLookup = std::sync::Arc<dyn Fn(&str) -> Option<Vec<String>> + Send + Sync>;

/// 每次 HTTP 请求经 Bearer SHA-256 校验通过后的客户端身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthedClient {
    pub client_id: String,
    pub name: String,
    pub scopes: Vec<String>,
}

impl AuthedClient {
    pub fn from_record(record: &ClientRecord) -> Self {
        Self {
            client_id: record.client_id.clone(),
            name: record.name.clone(),
            scopes: record.scopes.clone(),
        }
    }

    pub fn has_scope(&self, scope: ClientScope) -> bool {
        let needle = scope.as_str();
        self.scopes.iter().any(|s| s == needle)
    }

    pub fn has_any_scope(&self, allowed: &[ClientScope]) -> bool {
        allowed.iter().any(|&s| self.has_scope(s))
    }

    pub fn has_assistant_access(&self) -> bool {
        self.has_any_scope(&[
            ClientScope::Assistant,
            ClientScope::Desktop,
            ClientScope::Admin,
        ])
    }

    pub fn has_settings_access(&self) -> bool {
        self.has_any_scope(&[
            ClientScope::Settings,
            ClientScope::Desktop,
            ClientScope::Admin,
        ])
    }
}

/// 一次性 WS 票据绑定的客户端与 Origin 身份。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TicketIdentity {
    pub client_id: String,
    pub origin: Option<String>,
    pub scopes: Vec<String>,
}

struct StoredTicket {
    identity: TicketIdentity,
    expires_at_ms: i64,
}

/// 一次性短期 WS 票据签发与核销器：用后即焚、过期失效、绑定 Origin、支持撤销清理。
#[derive(Default)]
pub struct TicketIssuer {
    outstanding: Mutex<HashMap<String, StoredTicket>>,
}

impl TicketIssuer {
    pub fn new() -> Self {
        Self::default()
    }

    /// 签发一次性短期 WS 票据（30 秒有效）。
    pub fn issue(&self, identity: TicketIdentity, now_ms: i64) -> WsTicketResponse {
        let mut guard = self.outstanding.lock().expect("ticket mutex poisoned");
        prune_locked(&mut guard, now_ms);
        let ticket = generate_ws_ticket();
        let expires_at_ms = now_ms.saturating_add(WS_TICKET_TTL_MS);
        guard.insert(
            ticket.clone(),
            StoredTicket {
                identity,
                expires_at_ms,
            },
        );
        WsTicketResponse {
            ticket,
            expires_at_ms,
        }
    }

    /// 核销一次性票据（无论是否过期或 Origin 失配，核销后立即焚毁防重放）。
    pub fn redeem(
        &self,
        ticket: &str,
        origin: Option<&str>,
        now_ms: i64,
    ) -> Option<TicketIdentity> {
        let mut guard = self.outstanding.lock().expect("ticket mutex poisoned");
        let entry = guard.remove(ticket)?;
        if now_ms >= entry.expires_at_ms {
            return None;
        }
        if entry.identity.origin.as_deref() != origin {
            return None;
        }
        Some(entry.identity)
    }

    /// 客户端被撤销时，立即销毁其名下所有未核销票据。
    pub fn revoke_client(&self, client_id: &str) {
        let mut guard = self.outstanding.lock().expect("ticket mutex poisoned");
        guard.retain(|_, v| v.identity.client_id != client_id);
    }

    pub fn outstanding_count(&self) -> usize {
        self.outstanding
            .lock()
            .expect("ticket mutex poisoned")
            .len()
    }
}

fn prune_locked(map: &mut HashMap<String, StoredTicket>, now_ms: i64) {
    map.retain(|_, v| now_ms < v.expires_at_ms);
}

/// 构造默认 + 扩展 Origin 白名单（始终包含 `http://127.0.0.1:<port>`、`tauri://localhost`、`http://tauri.localhost`）。
pub fn build_origin_allowlist(bound_port: u16, extra: &[String]) -> Vec<String> {
    let mut allowlist = vec![
        format!("http://127.0.0.1:{bound_port}"),
        "tauri://localhost".to_string(),
        "http://tauri.localhost".to_string(),
    ];
    for origin in extra {
        let trimmed = origin.trim();
        if !trimmed.is_empty() && !allowlist.iter().any(|existing| existing == trimmed) {
            allowlist.push(trimmed.to_string());
        }
    }
    allowlist
}

/// 确保配置目录存在有效 `root-token` 文件且在 SQLite `clients` 表中已登记为受保护 `root` 客户端。
pub fn ensure_root_token(
    config_dir: &Path,
    store: &SqliteStore,
    now_ms: i64,
) -> Result<(RootToken, PathBuf), RuntimeError> {
    let path = config_dir.join("root-token");
    if path.exists() {
        if let Ok(token) = RootTokenFile::read(&path) {
            let token_hash = hash_token(token.as_str());
            if let Some(record) = store.find_client_by_token_hash(&token_hash)? {
                if record.is_active() && record.is_root() {
                    return Ok((token, path));
                }
            }
        }
    }

    let token = RootToken::generate();
    RootTokenFile::write_atomic(&path, &token)?;
    let root_record = ClientRecord {
        client_id: "root".to_string(),
        name: "installation-root".to_string(),
        token_hash: hash_token(token.as_str()),
        scopes: vec![
            "admin".to_string(),
            "desktop".to_string(),
            "settings".to_string(),
            "notify".to_string(),
            "observe".to_string(),
            "express".to_string(),
            "briefing".to_string(),
            "remind".to_string(),
        ],
        created_at: format_utc_millis(now_ms),
        revoked_at: None,
    };
    store.upsert_client(&root_record)?;
    Ok((token, path))
}
