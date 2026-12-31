//! 本机管理员会话与客户端凭证管理（对应 v2 `desktop-credential.ts`）。
//!
//! 全部经由零 Tokio 同步 [`SyncAdminClient`] 在单条回环连接上完成
//! `maneki-runtime-identity-v1` HMAC 证明，再执行配对、身份复核、撤销或优雅停服。

use std::fs;
use std::path::{Path, PathBuf};

use maneki_protocol::{
    format_loopback_base_url, is_valid_client_id, LoopbackTransportConfig, PairedClientCredential,
    PairRequest, ProtocolError, RevokeRequest, RevokeResponse, RootTokenFile, ShutdownResponse,
    SyncAdminClient, SyncAdminTransport, VerifiedHealth,
};
use maneki_storage::InstanceLock;
use thiserror::Error;

/// 本机管理凭证操作错误（错误码与 v2 `DesktopCredentialError` 保持一致）。
#[derive(Debug, Error)]
pub enum AdminCredentialError {
    #[error("runtime_unavailable")]
    RuntimeUnavailable,
    #[error("invalid_config")]
    InvalidConfig,
    #[error("pairing_busy")]
    PairingBusy,
    #[error("credential_rejected")]
    CredentialRejected,
    #[error("pairing_required")]
    PairingRequired,
    #[error("client_name_conflict")]
    ClientNameConflict,
    #[error("pairing_failed")]
    PairingFailed,
    #[error("revoke_failed")]
    RevokeFailed,
    #[error("shutdown_failed")]
    ShutdownFailed,
}

impl AdminCredentialError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::RuntimeUnavailable => "runtime_unavailable",
            Self::InvalidConfig => "invalid_config",
            Self::PairingBusy => "pairing_busy",
            Self::CredentialRejected => "credential_rejected",
            Self::PairingRequired => "pairing_required",
            Self::ClientNameConflict => "client_name_conflict",
            Self::PairingFailed => "pairing_failed",
            Self::RevokeFailed => "revoke_failed",
            Self::ShutdownFailed => "shutdown_failed",
        }
    }
}

/// 打开已校验 `root-token` 与回环地址的同步管理员客户端，并立即完成同连接 HMAC 健康证明。
pub fn open_verified_admin_client(
    config_dir: &Path,
    port: u16,
) -> Result<(SyncAdminClient, VerifiedHealth), AdminCredentialError> {
    let root_path = config_dir.join("root-token");
    let root_token = RootTokenFile::read(&root_path).map_err(|_| AdminCredentialError::InvalidConfig)?;
    let base_url =
        format_loopback_base_url(port).map_err(|_| AdminCredentialError::InvalidConfig)?;
    let transport = SyncAdminTransport::new(
        root_token,
        &base_url,
        None,
        LoopbackTransportConfig::default(),
    )
    .map_err(|_| AdminCredentialError::InvalidConfig)?;
    let client = SyncAdminClient::new(transport);
    let verified = client
        .verify_health()
        .map_err(|_| AdminCredentialError::RuntimeUnavailable)?;
    Ok((client, verified))
}

/// 确保指定客户端凭证存在且对当前 Runtime 有效（幂等复用既有凭证，缺失时按需配对并原子落盘）。
///
/// 完全对齐 `packages/runtime/src/desktop-credential.ts::clientCredential`：
/// - 获取 `<config_dir>/<file_id_sanitized>.lock` 防止并发重复配对；
/// - 若目标凭证文件已存在，校验 `instanceId` 匹配并通过 `/v1/identity` 复核活性与真实 `scopes`；
/// - 若不存在且 `allow_pair == true`，调用 `POST /v1/pair` 并原子落盘至 `<config_dir>/<file_id>.json`。
pub fn ensure_client_credential(
    config_dir: &Path,
    port: u16,
    file_id: &str,
    name: &str,
    scopes_csv: &str,
    allow_pair: bool,
    unique_name: bool,
) -> Result<(PairedClientCredential, PathBuf), AdminCredentialError> {
    let (admin, verified) = open_verified_admin_client(config_dir, port)?;
    let lock_name = format!("{}.lock", file_id.replace(['/', '\\'], "-"));
    let lock_path = config_dir.join(lock_name);
    let _lock = InstanceLock::acquire(&lock_path)
        .map_err(|_| AdminCredentialError::PairingBusy)?;

    let cred_path = resolve_credential_path(config_dir, file_id);
    let pending_path = PathBuf::from(format!("{}.pending", cred_path.display()));
    let base_url =
        format_loopback_base_url(port).map_err(|_| AdminCredentialError::InvalidConfig)?;

    if let Some(parent) = cred_path.parent() {
        fs::create_dir_all(parent).map_err(|_| AdminCredentialError::InvalidConfig)?;
    }

    let result = (|| -> Result<PairedClientCredential, AdminCredentialError> {
        if cred_path.exists() {
            let saved = PairedClientCredential::read_from_file(&cred_path)
                .map_err(|_| AdminCredentialError::InvalidConfig)?;
            if saved.instance_id != verified.health.instance_id {
                return Err(AdminCredentialError::InvalidConfig);
            }
            let identity = admin
                .probe_client_identity(&saved.token)
                .map_err(|_| AdminCredentialError::CredentialRejected)?;
            if identity.client_id != saved.client_id {
                return Err(AdminCredentialError::CredentialRejected);
            }
            let verified_scopes = if identity.scopes.is_empty() {
                parse_scopes_csv(scopes_csv)
            } else {
                identity.scopes
            };
            return Ok(PairedClientCredential {
                instance_id: verified.health.instance_id.clone(),
                client_id: saved.client_id,
                name: Some(if identity.name.is_empty() {
                    name.to_string()
                } else {
                    identity.name
                }),
                scopes: verified_scopes,
                token: saved.token,
                base_url: Some(base_url),
            });
        }

        if !allow_pair {
            return Err(AdminCredentialError::PairingRequired);
        }

        let pair_req = PairRequest {
            name: name.to_string(),
            scopes: scopes_csv.to_string(),
            unique_name: unique_name.then_some(true),
        };
        let paired = admin.pair(&pair_req).map_err(|err| match err {
            ProtocolError::ApiError { status: 409, code } if code == "client_name_conflict" => {
                AdminCredentialError::ClientNameConflict
            }
            _ => AdminCredentialError::PairingFailed,
        })?;

        let saved_scopes = if paired.scopes.is_empty() {
            parse_scopes_csv(scopes_csv)
        } else {
            paired.scopes
        };
        let saved = PairedClientCredential {
            instance_id: verified.health.instance_id.clone(),
            client_id: paired.client_id,
            name: Some(name.to_string()),
            scopes: saved_scopes,
            token: paired.token,
            base_url: Some(base_url),
        };
        saved
            .write_atomic(&cred_path)
            .map_err(|_| AdminCredentialError::PairingFailed)?;
        Ok(saved)
    })();

    // 清理可能由旧版留下的单个 `.pending` 文件（绝不递归删除目录）。
    if pending_path.is_file() {
        let _ = fs::remove_file(&pending_path);
    } else if pending_path.exists() {
        return Err(AdminCredentialError::InvalidConfig);
    }

    result.map(|cred| (cred, cred_path))
}

/// 按名称或 `clientId` 撤销已配对客户端。
pub fn revoke_named_client(
    config_dir: &Path,
    port: u16,
    name_or_id: &str,
) -> Result<RevokeResponse, AdminCredentialError> {
    let (admin, _) = open_verified_admin_client(config_dir, port)?;
    let req = if is_valid_client_id(name_or_id) {
        RevokeRequest::by_client_id(name_or_id)
    } else {
        RevokeRequest::by_name(name_or_id)
    };
    admin
        .revoke(&req)
        .map_err(|_| AdminCredentialError::RevokeFailed)
}

/// 经同连接管理员身份核验触发 Runtime 优雅关闭（`POST /v1/shutdown`）。
pub fn request_graceful_shutdown(
    config_dir: &Path,
    port: u16,
) -> Result<ShutdownResponse, AdminCredentialError> {
    let (admin, _) = open_verified_admin_client(config_dir, port)?;
    admin
        .shutdown()
        .map_err(|_| AdminCredentialError::ShutdownFailed)
}

fn resolve_credential_path(config_dir: &Path, file_id: &str) -> PathBuf {
    let mut path = config_dir.to_path_buf();
    let segments: Vec<&str> = file_id
        .split(['/', '\\'])
        .filter(|s| !s.is_empty())
        .collect();
    if let Some((last, parents)) = segments.split_last() {
        for p in parents {
            path.push(p);
        }
        path.push(format!("{last}.json"));
    } else {
        path.push(format!("{file_id}.json"));
    }
    path
}

fn parse_scopes_csv(csv: &str) -> Vec<String> {
    csv.split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}
