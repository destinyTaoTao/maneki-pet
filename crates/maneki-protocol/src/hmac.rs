//! SHA-256 令牌摘要、恒定时间校验、v2 逐字节兼容 HMAC-SHA256 身份证明与 CSPRNG 生成器。
//!
//! 严格与 `packages/runtime/src/auth.ts`、`packages/sdk/src/transport.ts` 及
//! `packages/runtime/src/admin-session.ts` 保持逐字节一致。

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use hmac::{Hmac, Mac};
use rand::RngCore;
use sha2::{Digest, Sha256};

use crate::error::ProtocolError;

type HmacSha256 = Hmac<Sha256>;

/// v2 客户端同 socket 身份证明域分隔标签。
pub const CLIENT_PROOF_DOMAIN: &str = "maneki-client-proof-v2";

/// v2 管理会话（root token）同 socket 身份证明域分隔标签。
pub const RUNTIME_IDENTITY_DOMAIN: &str = "maneki-runtime-identity-v1";

/// 固定时间字节切片比较（固定时间 XOR 归约，避免提前短路泄漏时序）。
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= std::hint::black_box(x ^ y);
    }
    std::hint::black_box(diff) == 0
}

/// 计算令牌的 SHA-256 小写十六进制摘要（与 `auth.ts::hashToken` 逐字节一致）。
pub fn hash_token(token: &str) -> String {
    let digest = Sha256::digest(token.as_bytes());
    hex::encode(digest)
}

/// 以恒定时间校验明文令牌是否匹配预期 SHA-256 小写十六进制摘要。
pub fn verify_token_hash(token: &str, expected_hash_hex: &str) -> bool {
    if !is_valid_hex64(expected_hash_hex) {
        return false;
    }
    let Ok(expected_bytes) = hex::decode(expected_hash_hex) else {
        return false;
    };
    let actual_bytes = Sha256::digest(token.as_bytes());
    constant_time_eq(actual_bytes.as_slice(), &expected_bytes)
}

/// 校验字符串是否为 64 位小写十六进制（SHA-256 / HMAC-SHA256 摘要格式）。
pub fn is_valid_hex64(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 校验 Runtime 实例 ID：`^rt-[A-Za-z0-9_-]{12}$`。
pub fn is_valid_instance_id(value: &str) -> bool {
    let Some(suffix) = value.strip_prefix("rt-") else {
        return false;
    };
    suffix.len() == 12 && suffix.bytes().all(is_base64url_byte)
}

/// 校验客户端 ID：`^client-[0-9a-f]{12}$`。
pub fn is_valid_client_id(value: &str) -> bool {
    let Some(suffix) = value.strip_prefix("client-") else {
        return false;
    };
    suffix.len() == 12
        && suffix
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// 校验 Bearer / Root 令牌格式：`^[A-Za-z0-9_-]{32,256}$`。
pub fn is_valid_token(value: &str) -> bool {
    (32..=256).contains(&value.len()) && value.bytes().all(is_base64url_byte)
}

/// 校验健康检查随机 challenge 格式：`^[A-Za-z0-9_-]{32,128}$`（与 `http-api.ts` 一致）。
pub fn is_valid_challenge(value: &str) -> bool {
    (32..=128).contains(&value.len()) && value.bytes().all(is_base64url_byte)
}

const fn is_base64url_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

/// 计算 v2 客户端同 socket 身份证明（逐字节对齐 `auth.ts::clientIdentityProof`）：
///
/// `HMAC-SHA256(hex_decode(token_hash), JSON(["maneki-client-proof-v2", client_id, challenge, instance_id, bound_port]))`
/// 输出为 64 位小写十六进制字符串。
pub fn client_identity_proof(
    token_hash_hex: &str,
    client_id: &str,
    challenge: &str,
    instance_id: &str,
    bound_port: u16,
) -> Result<String, ProtocolError> {
    if !is_valid_hex64(token_hash_hex) {
        return Err(ProtocolError::InvalidCryptoInput(
            "token_hash must be 64 lowercase hex characters".to_string(),
        ));
    }
    let key = hex::decode(token_hash_hex).map_err(|_| {
        ProtocolError::InvalidCryptoInput("token_hash hex decode failed".to_string())
    })?;
    Ok(compute_client_proof_with_key(
        &key,
        client_id,
        challenge,
        instance_id,
        bound_port,
    ))
}

/// 从明文客户端令牌直接计算 v2 客户端身份证明（内部先取 SHA-256 原始 32 字节作为 HMAC 密钥）。
pub fn client_identity_proof_from_token(
    token: &str,
    client_id: &str,
    challenge: &str,
    instance_id: &str,
    bound_port: u16,
) -> String {
    let key = Sha256::digest(token.as_bytes());
    compute_client_proof_with_key(key.as_slice(), client_id, challenge, instance_id, bound_port)
}

fn compute_client_proof_with_key(
    key: &[u8],
    client_id: &str,
    challenge: &str,
    instance_id: &str,
    bound_port: u16,
) -> String {
    let payload = serde_json::to_string(&(
        CLIENT_PROOF_DOMAIN,
        client_id,
        challenge,
        instance_id,
        bound_port,
    ))
    .expect("tuple of strings and u16 always serializes to JSON");
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts any key length");
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// 以恒定时间校验 Runtime 返回的 v2 客户端身份证明。
pub fn verify_client_identity_proof(
    token_hash_hex: &str,
    client_id: &str,
    challenge: &str,
    instance_id: &str,
    bound_port: u16,
    proof_hex: &str,
) -> bool {
    if !is_valid_hex64(token_hash_hex) || !is_valid_hex64(proof_hex) {
        return false;
    }
    let (Ok(key), Ok(proof_bytes)) = (hex::decode(token_hash_hex), hex::decode(proof_hex)) else {
        return false;
    };
    verify_client_proof_with_key(
        &key,
        client_id,
        challenge,
        instance_id,
        bound_port,
        &proof_bytes,
    )
}

/// 使用客户端明文令牌以恒定时间校验 Runtime 返回的 v2 客户端身份证明。
pub fn verify_client_identity_proof_with_token(
    token: &str,
    client_id: &str,
    challenge: &str,
    instance_id: &str,
    bound_port: u16,
    proof_hex: &str,
) -> bool {
    if !is_valid_hex64(proof_hex) {
        return false;
    }
    let Ok(proof_bytes) = hex::decode(proof_hex) else {
        return false;
    };
    let key = Sha256::digest(token.as_bytes());
    verify_client_proof_with_key(
        key.as_slice(),
        client_id,
        challenge,
        instance_id,
        bound_port,
        &proof_bytes,
    )
}

fn verify_client_proof_with_key(
    key: &[u8],
    client_id: &str,
    challenge: &str,
    instance_id: &str,
    bound_port: u16,
    proof_bytes: &[u8],
) -> bool {
    let payload = serde_json::to_string(&(
        CLIENT_PROOF_DOMAIN,
        client_id,
        challenge,
        instance_id,
        bound_port,
    ))
    .expect("tuple of strings and u16 always serializes to JSON");
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts any key length");
    mac.update(payload.as_bytes());
    mac.verify_slice(proof_bytes).is_ok()
}

/// 计算 v2 管理会话（root token）同 socket 身份证明（逐字节对齐 `auth.ts::runtimeIdentityProof`）：
///
/// `HMAC-SHA256(utf8(root_token), JSON(["maneki-runtime-identity-v1", challenge, protocol_version, instance_id, bound_port]))`
/// 输出为 64 位小写十六进制字符串。
pub fn runtime_identity_proof(
    root_token: &str,
    challenge: &str,
    protocol_version: u32,
    instance_id: &str,
    bound_port: u16,
) -> String {
    let payload = serde_json::to_string(&(
        RUNTIME_IDENTITY_DOMAIN,
        challenge,
        protocol_version,
        instance_id,
        bound_port,
    ))
    .expect("tuple of strings and integers always serializes to JSON");
    let mut mac =
        HmacSha256::new_from_slice(root_token.as_bytes()).expect("HMAC-SHA256 accepts any key");
    mac.update(payload.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

/// 以恒定时间校验 Runtime 返回的 v2 管理身份证明。
pub fn verify_runtime_identity_proof(
    root_token: &str,
    challenge: &str,
    protocol_version: u32,
    instance_id: &str,
    bound_port: u16,
    proof_hex: &str,
) -> bool {
    if root_token.is_empty() || !is_valid_hex64(proof_hex) {
        return false;
    }
    let Ok(proof_bytes) = hex::decode(proof_hex) else {
        return false;
    };
    let payload = serde_json::to_string(&(
        RUNTIME_IDENTITY_DOMAIN,
        challenge,
        protocol_version,
        instance_id,
        bound_port,
    ))
    .expect("tuple of strings and integers always serializes to JSON");
    let mut mac =
        HmacSha256::new_from_slice(root_token.as_bytes()).expect("HMAC-SHA256 accepts any key");
    mac.update(payload.as_bytes());
    mac.verify_slice(&proof_bytes).is_ok()
}

/// 生成 32 字节密码学安全随机 base64url（无填充，43 字符）令牌。
pub fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// 生成 32 字节密码学安全随机 base64url 健康检查 challenge（43 字符）。
pub fn generate_challenge() -> String {
    generate_token()
}

/// 生成 32 字节密码学安全随机 base64url 一次性 WS 票据。
pub fn generate_ws_ticket() -> String {
    generate_token()
}

/// 生成 Runtime 实例 ID：`rt-<12位 base64url>`（与 `runtime.ts` 一致）。
pub fn generate_instance_id() -> String {
    let raw = generate_token();
    format!("rt-{}", &raw[..12])
}

/// 生成客户端 ID：`client-<12位小写十六进制>`（与 `http-api.ts` 一致）。
pub fn generate_client_id() -> String {
    let mut bytes = [0u8; 6];
    rand::rng().fill_bytes(&mut bytes);
    format!("client-{}", hex::encode(bytes))
}

/// 解析 `Authorization: Bearer <token>` 请求头（与 `auth.ts::parseBearer` 一致）。
pub fn parse_bearer_header(header_value: Option<&str>) -> Result<&str, &'static str> {
    let Some(raw) = header_value else {
        return Err("missing Authorization header");
    };
    let Some(token) = raw.strip_prefix("Bearer ") else {
        return Err("malformed Authorization header");
    };
    if token.is_empty() || !token.bytes().all(is_base64url_byte) {
        return Err("malformed Authorization header");
    }
    Ok(token)
}

/// 校验 `Host` 请求头严格等于绑定地址，防 DNS rebinding（与 `auth.ts::checkHost` 一致）。
pub fn check_host_header(host_header: Option<&str>, expected_host: &str) -> Result<(), String> {
    let Some(host) = host_header else {
        return Err("missing Host header".to_string());
    };
    if host != expected_host {
        return Err(format!("host \"{host}\" is not the bound {expected_host}"));
    }
    Ok(())
}

/// 校验可选 `Origin` 请求头是否在白名单中（无 Origin 的本机进程放行；与 `auth.ts::checkOrigin` 一致）。
pub fn check_origin_header(
    origin_header: Option<&str>,
    allowlist: &[String],
) -> Result<(), String> {
    let Some(origin) = origin_header else {
        return Ok(());
    };
    if !allowlist.iter().any(|allowed| allowed == origin) {
        return Err(format!(
            "origin \"{origin}\" is not in the configured allowlist"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 由 Node.js `packages/runtime/src/auth.ts` 精确生成的黄金测试向量。
    const GOLDEN_TOKEN: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    const GOLDEN_TOKEN_HASH: &str =
        "0f007385b6f9d4b7eeb2748605afe1a984a0a3bfa3f014d09e2a784ce9e5cd1a";
    const GOLDEN_CLIENT_ID: &str = "client-0123456789ab";
    const GOLDEN_CHALLENGE: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
    const GOLDEN_INSTANCE_ID: &str = "rt-AbCdEf012345";
    const GOLDEN_PORT: u16 = 18100;
    const GOLDEN_CLIENT_PROOF: &str =
        "975233ddb7708b8fcfbbdc1035b86e5eb965adfe41fbc2b80a7fc077e57592da";
    const GOLDEN_ROOT_TOKEN: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC";
    const GOLDEN_ADMIN_PROOF: &str =
        "da674734824bebd964d45b75593cfb4e4bb3ef8cbe7e086f48a315755c6d3b11";

    #[test]
    fn matches_v2_node_golden_vectors_byte_for_byte() {
        assert_eq!(hash_token(GOLDEN_TOKEN), GOLDEN_TOKEN_HASH);
        assert!(verify_token_hash(GOLDEN_TOKEN, GOLDEN_TOKEN_HASH));
        assert!(!verify_token_hash("wrong-token", GOLDEN_TOKEN_HASH));
        assert!(!verify_token_hash(
            GOLDEN_TOKEN,
            &GOLDEN_TOKEN_HASH.to_ascii_uppercase()
        ));

        let computed_client = client_identity_proof(
            GOLDEN_TOKEN_HASH,
            GOLDEN_CLIENT_ID,
            GOLDEN_CHALLENGE,
            GOLDEN_INSTANCE_ID,
            GOLDEN_PORT,
        )
        .unwrap();
        assert_eq!(computed_client, GOLDEN_CLIENT_PROOF);
        assert_eq!(
            client_identity_proof_from_token(
                GOLDEN_TOKEN,
                GOLDEN_CLIENT_ID,
                GOLDEN_CHALLENGE,
                GOLDEN_INSTANCE_ID,
                GOLDEN_PORT,
            ),
            GOLDEN_CLIENT_PROOF
        );
        assert!(verify_client_identity_proof(
            GOLDEN_TOKEN_HASH,
            GOLDEN_CLIENT_ID,
            GOLDEN_CHALLENGE,
            GOLDEN_INSTANCE_ID,
            GOLDEN_PORT,
            GOLDEN_CLIENT_PROOF
        ));
        assert!(verify_client_identity_proof_with_token(
            GOLDEN_TOKEN,
            GOLDEN_CLIENT_ID,
            GOLDEN_CHALLENGE,
            GOLDEN_INSTANCE_ID,
            GOLDEN_PORT,
            GOLDEN_CLIENT_PROOF
        ));

        let computed_admin = runtime_identity_proof(
            GOLDEN_ROOT_TOKEN,
            GOLDEN_CHALLENGE,
            2,
            GOLDEN_INSTANCE_ID,
            GOLDEN_PORT,
        );
        assert_eq!(computed_admin, GOLDEN_ADMIN_PROOF);
        assert!(verify_runtime_identity_proof(
            GOLDEN_ROOT_TOKEN,
            GOLDEN_CHALLENGE,
            2,
            GOLDEN_INSTANCE_ID,
            GOLDEN_PORT,
            GOLDEN_ADMIN_PROOF
        ));
    }

    #[test]
    fn rejects_forged_proofs_wrong_instance_wrong_port_and_uppercase_hex() {
        // 篡改单字节
        let mut forged = GOLDEN_CLIENT_PROOF.as_bytes().to_vec();
        forged[0] = if forged[0] == b'0' { b'1' } else { b'0' };
        let forged_str = String::from_utf8(forged).unwrap();
        assert!(!verify_client_identity_proof(
            GOLDEN_TOKEN_HASH,
            GOLDEN_CLIENT_ID,
            GOLDEN_CHALLENGE,
            GOLDEN_INSTANCE_ID,
            GOLDEN_PORT,
            &forged_str
        ));

        // 错误 instanceId
        assert!(!verify_client_identity_proof(
            GOLDEN_TOKEN_HASH,
            GOLDEN_CLIENT_ID,
            GOLDEN_CHALLENGE,
            "rt-WrongInst000",
            GOLDEN_PORT,
            GOLDEN_CLIENT_PROOF
        ));

        // 错误端口
        assert!(!verify_client_identity_proof(
            GOLDEN_TOKEN_HASH,
            GOLDEN_CLIENT_ID,
            GOLDEN_CHALLENGE,
            GOLDEN_INSTANCE_ID,
            18110,
            GOLDEN_CLIENT_PROOF
        ));

        // 大写十六进制拒绝（严格与 v2 /^[0-9a-f]{64}$/ 一致）
        assert!(!verify_client_identity_proof(
            GOLDEN_TOKEN_HASH,
            GOLDEN_CLIENT_ID,
            GOLDEN_CHALLENGE,
            GOLDEN_INSTANCE_ID,
            GOLDEN_PORT,
            &GOLDEN_CLIENT_PROOF.to_ascii_uppercase()
        ));

        // 管理员证明篡改协议版本 / 实例 ID / 端口
        assert!(!verify_runtime_identity_proof(
            GOLDEN_ROOT_TOKEN,
            GOLDEN_CHALLENGE,
            1,
            GOLDEN_INSTANCE_ID,
            GOLDEN_PORT,
            GOLDEN_ADMIN_PROOF
        ));
        assert!(!verify_runtime_identity_proof(
            GOLDEN_ROOT_TOKEN,
            GOLDEN_CHALLENGE,
            2,
            "rt-OtherInst123",
            GOLDEN_PORT,
            GOLDEN_ADMIN_PROOF
        ));
        assert!(!verify_runtime_identity_proof(
            GOLDEN_ROOT_TOKEN,
            GOLDEN_CHALLENGE,
            2,
            GOLDEN_INSTANCE_ID,
            18101,
            GOLDEN_ADMIN_PROOF
        ));
    }

    #[test]
    fn generators_produce_valid_unique_formats() {
        let tok1 = generate_token();
        let tok2 = generate_token();
        assert_eq!(tok1.len(), 43);
        assert!(is_valid_token(&tok1));
        assert!(is_valid_challenge(&generate_challenge()));
        assert_ne!(tok1, tok2);

        let inst = generate_instance_id();
        assert!(is_valid_instance_id(&inst), "bad instance_id: {inst}");

        let cid = generate_client_id();
        assert!(is_valid_client_id(&cid), "bad client_id: {cid}");
    }

    #[test]
    fn constant_time_and_header_helpers_work() {
        assert!(constant_time_eq(b"hello", b"hello"));
        assert!(!constant_time_eq(b"hello", b"hellp"));
        assert!(!constant_time_eq(b"hello", b"hell"));

        assert_eq!(
            parse_bearer_header(Some("Bearer abc_123-XYZ")),
            Ok("abc_123-XYZ")
        );
        assert!(parse_bearer_header(None).is_err());
        assert!(parse_bearer_header(Some("Basic foo")).is_err());
        assert!(parse_bearer_header(Some("Bearer bad space")).is_err());

        assert!(check_host_header(Some("127.0.0.1:18100"), "127.0.0.1:18100").is_ok());
        assert!(check_host_header(Some("localhost:18100"), "127.0.0.1:18100").is_err());
        assert!(check_host_header(None, "127.0.0.1:18100").is_err());

        let allow = vec!["http://127.0.0.1:1420".to_string()];
        assert!(check_origin_header(None, &allow).is_ok());
        assert!(check_origin_header(Some("http://127.0.0.1:1420"), &allow).is_ok());
        assert!(check_origin_header(Some("https://evil.example"), &allow).is_err());
    }
}
