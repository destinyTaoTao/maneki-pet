//! 动作包 v1 模型与严格纯数据校验（完整对标 `packages/core/src/pet-pack.ts` 与 `validate-pet-pack.ts`）。

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::companion::CompanionCharacter;

/// 本机表达租约允许外部来源写入的 6 种状态。
pub const EXPRESSION_STATES: &[PetState] = &[
    PetState::Idle,
    PetState::Thinking,
    PetState::Working,
    PetState::WaitingInput,
    PetState::Celebrating,
    PetState::Error,
];

/// 全部 7 种桌宠状态。
pub const PET_STATES: &[PetState] = &[
    PetState::Idle,
    PetState::Thinking,
    PetState::Working,
    PetState::WaitingInput,
    PetState::Celebrating,
    PetState::Error,
    PetState::Sleeping,
];

/// 发行批准的三套角色动作包（顺序固定）。
pub const APPROVED_PACKS: &[&str] = &["starlight-neko", "momo-monkey", "taro-dragon"];

/// 默认角色动作包。
pub const DEFAULT_PACK_ID: &str = "starlight-neko";

/// 已退役的橘子猫动作包 ID（读取旧偏好时平滑回退到星夜小招）。
pub const RETIRED_PACK_ID: &str = "mikan-cat";

pub const MAX_PATH_LENGTH: usize = 240;
pub const MAX_FILES: usize = 128;
pub const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;
pub const MAX_TOTAL_BYTES: u64 = 256 * 1024 * 1024;

/// 桌宠全局状态枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PetState {
    Idle,
    Thinking,
    Working,
    WaitingInput,
    Celebrating,
    Error,
    Sleeping,
}

impl PetState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Thinking => "thinking",
            Self::Working => "working",
            Self::WaitingInput => "waiting_input",
            Self::Celebrating => "celebrating",
            Self::Error => "error",
            Self::Sleeping => "sleeping",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "idle" => Some(Self::Idle),
            "thinking" => Some(Self::Thinking),
            "working" => Some(Self::Working),
            "waiting_input" => Some(Self::WaitingInput),
            "celebrating" => Some(Self::Celebrating),
            "error" => Some(Self::Error),
            "sleeping" => Some(Self::Sleeping),
            _ => None,
        }
    }

    /// 是否允许通过外部 `POST /v1/expressions/state` 写入。
    pub const fn is_expression_state(self) -> bool {
        !matches!(self, Self::Sleeping)
    }
}

/// 透明视频源。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct VideoAlphaSource {
    pub path: String,
    pub mime_type: String,
}

/// 精灵图降级源。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SpritesheetSource {
    pub path: String,
    pub mime_type: String,
    pub frame_width: u32,
    pub frame_height: u32,
    pub frame_count: u32,
    pub frames_per_second: f64,
}

/// 动作片段素材源。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "renderer", rename_all = "kebab-case")]
pub enum ClipSource {
    VideoAlpha(VideoAlphaSource),
    Spritesheet(SpritesheetSource),
}

impl ClipSource {
    pub fn path(&self) -> &str {
        match self {
            Self::VideoAlpha(s) => &s.path,
            Self::Spritesheet(s) => &s.path,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PetClip {
    pub sources: Vec<ClipSource>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct StateAnimation {
    pub clips: Vec<String>,
    pub weights: Vec<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PetAction {
    pub id: String,
    pub clips: Vec<String>,
    pub priority: u32,
    pub interruptible: bool,
}

/// 动作包 v1 清单对象。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PetPack {
    pub schema_version: u32,
    pub id: String,
    pub name: String,
    pub version: String,
    pub permissions: Vec<String>,
    pub clips: BTreeMap<String, PetClip>,
    pub states: BTreeMap<PetState, StateAnimation>,
    pub actions: Vec<PetAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssetManifestEntry {
    pub path: String,
    pub sha256: String,
    pub bytes: u64,
}

/// 素材哈希清单 v1。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssetManifest {
    pub schema_version: u32,
    pub algorithm: String,
    pub files: Vec<AssetManifestEntry>,
}

/// 校验通过的动作包与素材清单组合。
#[derive(Debug, Clone, PartialEq)]
pub struct ValidatedPetPack {
    pub pack: PetPack,
    pub manifest: AssetManifest,
}

/// 结构或语义校验问题项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ValidationIssue {
    pub path: String,
    pub message: String,
}

/// 将保存的 `maneki.selectedPack` 规范化为合法内置角色 ID。
/// 首次使用、已退役的 `mikan-cat` 或未知 ID 均回退到 `starlight-neko`。
pub fn resolve_pack_id(saved: Option<&str>) -> &'static str {
    match saved {
        Some(id) if id == RETIRED_PACK_ID => DEFAULT_PACK_ID,
        Some(id) => APPROVED_PACKS
            .iter()
            .copied()
            .find(|&approved| approved == id)
            .unwrap_or(DEFAULT_PACK_ID),
        None => DEFAULT_PACK_ID,
    }
}

/// 按用户偏好返回内置角色加载顺序（不改变固定展示位置）。
pub fn preferred_pack_order(saved: Option<&str>) -> Vec<&'static str> {
    let resolved = resolve_pack_id(saved);
    let mut order = Vec::with_capacity(APPROVED_PACKS.len());
    order.push(resolved);
    for &id in APPROVED_PACKS {
        if id != resolved {
            order.push(id);
        }
    }
    order
}

/// 将动作包 ID 映射为对应的轻陪伴角色模板身份。
pub fn pet_variant_for_pack(pack_id: &str) -> Option<CompanionCharacter> {
    match pack_id {
        "starlight-neko" => Some(CompanionCharacter::Starlight),
        "momo-monkey" => Some(CompanionCharacter::Monkey),
        "taro-dragon" => Some(CompanionCharacter::Dragon),
        _ => None,
    }
}

/// 校验素材相对路径安全性（防路径遍历、绝对路径、驱动器号、反斜杠、控制字符与保留清单名）。
pub fn is_safe_asset_path(path: &str) -> bool {
    if path.is_empty()
        || path.encode_utf16().count() > MAX_PATH_LENGTH
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path.bytes().any(|b| b <= 0x1f || b == 0x7f)
        || path == "pet-pack.json"
        || path == "assets.manifest.json"
    {
        return false;
    }
    path.split('/')
        .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

fn is_valid_pack_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_valid_clip_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn is_valid_semver(version: &str) -> bool {
    let mut parts = version.split('.');
    let Some(major) = parts.next() else {
        return false;
    };
    let Some(minor) = parts.next() else {
        return false;
    };
    let Some(patch) = parts.next() else {
        return false;
    };
    if parts.next().is_some() {
        return false;
    }
    [major, minor, patch].iter().all(|part| {
        if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        part.len() == 1 || !part.starts_with('0')
    })
}

/// 校验小写 64 位十六进制 SHA-256 摘要格式。
pub fn is_valid_sha256_hex(hex: &str) -> bool {
    hex.len() == 64
        && hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn push(issues: &mut Vec<ValidationIssue>, path: impl Into<String>, message: impl Into<String>) {
    issues.push(ValidationIssue {
        path: path.into(),
        message: message.into(),
    });
}

fn check_unknown_keys(
    obj: &Map<String, Value>,
    allowed: &[&str],
    base: &str,
    issues: &mut Vec<ValidationIssue>,
) {
    for key in obj.keys() {
        if !allowed.contains(&key.as_str()) {
            push(
                issues,
                format!("{base}/{key}"),
                "must NOT have additional properties",
            );
        }
    }
}

fn json_u64_exact(value: &Value) -> Option<u64> {
    if let Some(u) = value.as_u64() {
        return Some(u);
    }
    if let Some(f) = value.as_f64() {
        if f.is_finite() && f >= 0.0 && f.fract() == 0.0 && f <= (u64::MAX as f64) {
            return Some(f as u64);
        }
    }
    None
}

fn validate_pack_json_structure(pack: &Value) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    let base = "pack";
    let Some(obj) = pack.as_object() else {
        push(&mut issues, base, "must be object");
        return issues;
    };
    let required = [
        "schemaVersion",
        "id",
        "name",
        "version",
        "permissions",
        "clips",
        "states",
        "actions",
    ];
    for key in required {
        if !obj.contains_key(key) {
            push(
                &mut issues,
                format!("{base}/{key}"),
                format!("must have required property '{key}'"),
            );
        }
    }
    check_unknown_keys(obj, &required, base, &mut issues);

    if obj.get("schemaVersion").and_then(json_u64_exact) != Some(1) {
        push(
            &mut issues,
            format!("{base}/schemaVersion"),
            "must be equal to constant 1",
        );
    }
    match obj.get("id").and_then(Value::as_str) {
        Some(id) if is_valid_pack_id(id) => {}
        _ => push(
            &mut issues,
            format!("{base}/id"),
            "must match pattern ^[a-z0-9][a-z0-9-]{0,63}$",
        ),
    }
    match obj.get("name").and_then(Value::as_str) {
        Some(name) if !name.is_empty() && name.encode_utf16().count() <= 80 => {}
        _ => push(
            &mut issues,
            format!("{base}/name"),
            "must be a string of 1-80 characters",
        ),
    }
    match obj.get("version").and_then(Value::as_str) {
        Some(ver) if is_valid_semver(ver) => {}
        _ => push(
            &mut issues,
            format!("{base}/version"),
            "must match semver X.Y.Z",
        ),
    }
    match obj.get("permissions").and_then(Value::as_array) {
        Some(perms) if perms.is_empty() => {}
        _ => push(
            &mut issues,
            format!("{base}/permissions"),
            "must be an empty array",
        ),
    }
    validate_clips_json(obj.get("clips"), &mut issues);
    validate_states_json(obj.get("states"), &mut issues);
    validate_actions_json(obj.get("actions"), &mut issues);
    issues
}

fn validate_clips_json(clips: Option<&Value>, issues: &mut Vec<ValidationIssue>) {
    let base = "pack/clips";
    let Some(obj) = clips.and_then(Value::as_object) else {
        push(issues, base, "must be object");
        return;
    };
    if obj.is_empty() {
        push(issues, base, "must have at least 1 property");
    }
    for (key, value) in obj {
        if !is_valid_clip_id(key) {
            push(
                issues,
                format!("{base}/{key}"),
                "property name must match pattern ^[a-z][a-z0-9-]{0,63}$",
            );
        }
        let clip_base = format!("{base}/{key}");
        let Some(clip_obj) = value.as_object() else {
            push(issues, &clip_base, "must be object");
            continue;
        };
        check_unknown_keys(clip_obj, &["sources"], &clip_base, issues);
        let sources_base = format!("{clip_base}/sources");
        let Some(sources) = clip_obj.get("sources").and_then(Value::as_array) else {
            push(issues, &sources_base, "must be an array with at least 1 item");
            continue;
        };
        if sources.is_empty() {
            push(issues, &sources_base, "must be an array with at least 1 item");
            continue;
        }
        for (idx, source) in sources.iter().enumerate() {
            validate_source_json(source, &format!("{sources_base}/{idx}"), issues);
        }
    }
}

fn validate_source_json(source: &Value, base: &str, issues: &mut Vec<ValidationIssue>) {
    let Some(obj) = source.as_object() else {
        push(issues, base, "must be object");
        return;
    };
    let Some(renderer) = obj.get("renderer").and_then(Value::as_str) else {
        push(
            issues,
            format!("{base}/renderer"),
            "must match exactly one schema in oneOf",
        );
        return;
    };
    let (allowed, mime_types, spritesheet): (&[&str], &[&str], bool) = match renderer {
        "video-alpha" => (
            &["renderer", "path", "mimeType"],
            &["video/webm", "video/quicktime"],
            false,
        ),
        "spritesheet" => (
            &[
                "renderer",
                "path",
                "mimeType",
                "frameWidth",
                "frameHeight",
                "frameCount",
                "framesPerSecond",
            ],
            &["image/png", "image/webp"],
            true,
        ),
        _ => {
            push(
                issues,
                format!("{base}/renderer"),
                "must match exactly one schema in oneOf",
            );
            return;
        }
    };
    check_unknown_keys(obj, allowed, base, issues);
    match obj.get("path").and_then(Value::as_str) {
        Some(p) if !p.is_empty() && p.encode_utf16().count() <= MAX_PATH_LENGTH => {}
        _ => push(
            issues,
            format!("{base}/path"),
            format!("must be a string of 1-{MAX_PATH_LENGTH} characters"),
        ),
    }
    match obj.get("mimeType").and_then(Value::as_str) {
        Some(m) if mime_types.contains(&m) => {}
        _ => push(
            issues,
            format!("{base}/mimeType"),
            format!("must be one of {}", mime_types.join(", ")),
        ),
    }
    if spritesheet {
        for key in ["frameWidth", "frameHeight", "frameCount"] {
            let ok = obj
                .get(key)
                .and_then(json_u64_exact)
                .is_some_and(|n| n >= 1 && n <= u64::from(u32::MAX));
            if !ok {
                push(
                    issues,
                    format!("{base}/{key}"),
                    "must be an integer of at least 1",
                );
            }
        }
        let fps_ok = obj
            .get("framesPerSecond")
            .and_then(Value::as_f64)
            .is_some_and(|v| v.is_finite() && v > 0.0);
        if !fps_ok {
            push(
                issues,
                format!("{base}/framesPerSecond"),
                "must be a finite number greater than 0",
            );
        }
    }
}

fn validate_states_json(states: Option<&Value>, issues: &mut Vec<ValidationIssue>) {
    let base = "pack/states";
    let Some(obj) = states.and_then(Value::as_object) else {
        push(issues, base, "must be object");
        return;
    };
    let allowed: Vec<&str> = PET_STATES.iter().map(|s| s.as_str()).collect();
    check_unknown_keys(obj, &allowed, base, issues);
    if !obj.contains_key("idle") {
        push(issues, base, "must have required property 'idle'");
    }
    for &state_name in &allowed {
        if let Some(anim) = obj.get(state_name) {
            validate_state_animation_json(anim, &format!("{base}/{state_name}"), issues);
        }
    }
}

fn validate_state_animation_json(anim: &Value, base: &str, issues: &mut Vec<ValidationIssue>) {
    let Some(obj) = anim.as_object() else {
        push(issues, base, "must be object");
        return;
    };
    check_unknown_keys(obj, &["clips", "weights"], base, issues);
    match obj.get("clips").and_then(Value::as_array) {
        Some(clips) if !clips.is_empty() && clips.iter().all(Value::is_string) => {
            for (idx, item) in clips.iter().enumerate() {
                if let Some(id) = item.as_str() {
                    if !is_valid_clip_id(id) {
                        push(
                            issues,
                            format!("{base}/clips/{idx}"),
                            "must match pattern ^[a-z][a-z0-9-]{0,63}$",
                        );
                    }
                }
            }
        }
        _ => push(
            issues,
            format!("{base}/clips"),
            "must be an array of clip ids with at least 1 item",
        ),
    }
    match obj.get("weights").and_then(Value::as_array) {
        Some(weights) if !weights.is_empty() => {
            for (idx, w) in weights.iter().enumerate() {
                if !w.as_f64().is_some_and(|v| v.is_finite() && v >= 0.0) {
                    push(
                        issues,
                        format!("{base}/weights/{idx}"),
                        "must be a finite non-negative number",
                    );
                }
            }
        }
        _ => push(
            issues,
            format!("{base}/weights"),
            "must be an array with at least 1 item",
        ),
    }
}

fn validate_actions_json(actions: Option<&Value>, issues: &mut Vec<ValidationIssue>) {
    let base = "pack/actions";
    let Some(arr) = actions.and_then(Value::as_array) else {
        push(issues, base, "must be array");
        return;
    };
    for (idx, action) in arr.iter().enumerate() {
        let action_base = format!("{base}/{idx}");
        let Some(obj) = action.as_object() else {
            push(issues, &action_base, "must be object");
            continue;
        };
        check_unknown_keys(
            obj,
            &["id", "clips", "priority", "interruptible"],
            &action_base,
            issues,
        );
        match obj.get("id").and_then(Value::as_str) {
            Some(id) if is_valid_clip_id(id) => {}
            _ => push(
                issues,
                format!("{action_base}/id"),
                "must match pattern ^[a-z][a-z0-9-]{0,63}$",
            ),
        }
        match obj.get("clips").and_then(Value::as_array) {
            Some(clips) if !clips.is_empty() && clips.iter().all(Value::is_string) => {}
            _ => push(
                issues,
                format!("{action_base}/clips"),
                "must be an array of clip ids with at least 1 item",
            ),
        }
        if !obj
            .get("priority")
            .and_then(json_u64_exact)
            .is_some_and(|p| p <= u64::from(u32::MAX))
        {
            push(
                issues,
                format!("{action_base}/priority"),
                "must be a non-negative integer",
            );
        }
        if !obj.get("interruptible").is_some_and(Value::is_boolean) {
            push(
                issues,
                format!("{action_base}/interruptible"),
                "must be boolean",
            );
        }
    }
}

fn validate_manifest_json_structure(manifest: &Value) -> Vec<ValidationIssue> {
    let mut issues = Vec::new();
    let base = "manifest";
    let Some(obj) = manifest.as_object() else {
        push(&mut issues, base, "must be object");
        return issues;
    };
    let required = ["schemaVersion", "algorithm", "files"];
    for key in required {
        if !obj.contains_key(key) {
            push(
                &mut issues,
                format!("{base}/{key}"),
                format!("must have required property '{key}'"),
            );
        }
    }
    check_unknown_keys(obj, &required, base, &mut issues);
    if obj.get("schemaVersion").and_then(json_u64_exact) != Some(1) {
        push(
            &mut issues,
            format!("{base}/schemaVersion"),
            "must be equal to constant 1",
        );
    }
    if obj.get("algorithm").and_then(Value::as_str) != Some("sha256") {
        push(
            &mut issues,
            format!("{base}/algorithm"),
            "must be equal to constant 'sha256'",
        );
    }
    let Some(files) = obj.get("files").and_then(Value::as_array) else {
        push(&mut issues, format!("{base}/files"), "must be array");
        return issues;
    };
    if files.len() > MAX_FILES {
        push(
            &mut issues,
            format!("{base}/files"),
            format!("must NOT have more than {MAX_FILES} items"),
        );
    }
    for (idx, entry) in files.iter().enumerate() {
        let entry_base = format!("{base}/files/{idx}");
        let Some(entry_obj) = entry.as_object() else {
            push(&mut issues, &entry_base, "must be object");
            continue;
        };
        check_unknown_keys(entry_obj, &["path", "sha256", "bytes"], &entry_base, &mut issues);
        match entry_obj.get("path").and_then(Value::as_str) {
            Some(p) if !p.is_empty() && p.encode_utf16().count() <= MAX_PATH_LENGTH => {}
            _ => push(
                &mut issues,
                format!("{entry_base}/path"),
                format!("must be a string of 1-{MAX_PATH_LENGTH} characters"),
            ),
        }
        match entry_obj.get("sha256").and_then(Value::as_str) {
            Some(h) if is_valid_sha256_hex(h) => {}
            _ => push(
                &mut issues,
                format!("{entry_base}/sha256"),
                "must match pattern ^[0-9a-f]{64}$",
            ),
        }
        if !entry_obj
            .get("bytes")
            .and_then(json_u64_exact)
            .is_some_and(|b| b <= MAX_FILE_BYTES)
        {
            push(
                &mut issues,
                format!("{entry_base}/bytes"),
                format!("must be an integer between 0 and {MAX_FILE_BYTES}"),
            );
        }
    }
    issues
}

/// 从原始 JSON 值严格校验动作包与素材清单（拒绝一切未知字段与不合法类型）。
pub fn validate_pet_pack_json(
    pack: &Value,
    manifest: &Value,
) -> Result<ValidatedPetPack, Vec<ValidationIssue>> {
    let mut issues = validate_pack_json_structure(pack);
    issues.extend(validate_manifest_json_structure(manifest));
    if !issues.is_empty() {
        return Err(issues);
    }

    let typed_pack: PetPack = serde_json::from_value(pack.clone()).map_err(|err| {
        vec![ValidationIssue {
            path: "pack".to_string(),
            message: err.to_string(),
        }]
    })?;
    let typed_manifest: AssetManifest =
        serde_json::from_value(manifest.clone()).map_err(|err| {
            vec![ValidationIssue {
                path: "manifest".to_string(),
                message: err.to_string(),
            }]
        })?;

    validate_pet_pack(&typed_pack, &typed_manifest)?;
    Ok(ValidatedPetPack {
        pack: typed_pack,
        manifest: typed_manifest,
    })
}

/// 校验强类型动作包与素材清单的全部结构边界与语义约束。
pub fn validate_pet_pack(
    pack: &PetPack,
    manifest: &AssetManifest,
) -> Result<(), Vec<ValidationIssue>> {
    let mut issues = Vec::new();

    // 基础结构复核（防止调用方直接构造非法 Rust 结构体）
    if pack.schema_version != 1 {
        push(&mut issues, "pack/schemaVersion", "must be equal to constant 1");
    }
    if !is_valid_pack_id(&pack.id) {
        push(&mut issues, "pack/id", "must match pattern ^[a-z0-9][a-z0-9-]{0,63}$");
    }
    if pack.name.is_empty() || pack.name.encode_utf16().count() > 80 {
        push(&mut issues, "pack/name", "must be a string of 1-80 characters");
    }
    if !is_valid_semver(&pack.version) {
        push(&mut issues, "pack/version", "must match semver X.Y.Z");
    }
    if !pack.permissions.is_empty() {
        push(&mut issues, "pack/permissions", "must be an empty array");
    }
    if pack.clips.is_empty() {
        push(&mut issues, "pack/clips", "must have at least 1 property");
    }
    if !pack.states.contains_key(&PetState::Idle) {
        push(&mut issues, "pack/states", "must have required property 'idle'");
    }
    if manifest.schema_version != 1 {
        push(&mut issues, "manifest/schemaVersion", "must be equal to constant 1");
    }
    if manifest.algorithm != "sha256" {
        push(&mut issues, "manifest/algorithm", "must be equal to constant 'sha256'");
    }
    if manifest.files.len() > MAX_FILES {
        push(
            &mut issues,
            "manifest/files",
            format!("must NOT have more than {MAX_FILES} items"),
        );
    }

    // 状态语义
    for (state, animation) in &pack.states {
        let state_name = state.as_str();
        let mut state_clip_ids = HashSet::new();
        if animation.clips.is_empty() {
            push(
                &mut issues,
                format!("pack/states/{state_name}/clips"),
                "must be an array of clip ids with at least 1 item",
            );
        }
        for (idx, clip_id) in animation.clips.iter().enumerate() {
            if !pack.clips.contains_key(clip_id) {
                push(
                    &mut issues,
                    format!("pack/states/{state_name}/clips/{idx}"),
                    "Referenced clip does not exist",
                );
            }
            if !state_clip_ids.insert(clip_id.as_str()) {
                push(
                    &mut issues,
                    format!("pack/states/{state_name}/clips/{idx}"),
                    "Clip references must be unique",
                );
            }
        }
        if animation.clips.len() != animation.weights.len() {
            push(
                &mut issues,
                format!("pack/states/{state_name}/weights"),
                "Weights must match the clip count",
            );
        }
        let mut weight_sum = 0.0_f64;
        for (idx, &w) in animation.weights.iter().enumerate() {
            if !w.is_finite() || w < 0.0 {
                push(
                    &mut issues,
                    format!("pack/states/{state_name}/weights/{idx}"),
                    "must be a finite non-negative number",
                );
            } else {
                weight_sum += w;
            }
        }
        if weight_sum <= 0.0 {
            push(
                &mut issues,
                format!("pack/states/{state_name}/weights"),
                "Weights must have a positive sum",
            );
        }
    }

    // 片段与路径安全语义
    let mut source_paths = HashSet::new();
    for (clip_id, clip) in &pack.clips {
        if !is_valid_clip_id(clip_id) {
            push(
                &mut issues,
                format!("pack/clips/{clip_id}"),
                "property name must match pattern ^[a-z][a-z0-9-]{0,63}$",
            );
        }
        if clip.sources.is_empty() {
            push(
                &mut issues,
                format!("pack/clips/{clip_id}/sources"),
                "must be an array with at least 1 item",
            );
        }
        for (idx, source) in clip.sources.iter().enumerate() {
            if !is_safe_asset_path(source.path()) {
                push(
                    &mut issues,
                    format!("pack/clips/{clip_id}/sources/{idx}/path"),
                    "Asset path must be a safe relative path",
                );
            }
            match source {
                ClipSource::VideoAlpha(v) => {
                    if v.mime_type != "video/webm" && v.mime_type != "video/quicktime" {
                        push(
                            &mut issues,
                            format!("pack/clips/{clip_id}/sources/{idx}/mimeType"),
                            "must be one of video/webm, video/quicktime",
                        );
                    }
                }
                ClipSource::Spritesheet(s) => {
                    if s.mime_type != "image/png" && s.mime_type != "image/webp" {
                        push(
                            &mut issues,
                            format!("pack/clips/{clip_id}/sources/{idx}/mimeType"),
                            "must be one of image/png, image/webp",
                        );
                    }
                    if s.frame_width == 0 || s.frame_height == 0 || s.frame_count == 0 {
                        push(
                            &mut issues,
                            format!("pack/clips/{clip_id}/sources/{idx}"),
                            "frame dimensions and count must be at least 1",
                        );
                    }
                    if !s.frames_per_second.is_finite() || s.frames_per_second <= 0.0 {
                        push(
                            &mut issues,
                            format!("pack/clips/{clip_id}/sources/{idx}/framesPerSecond"),
                            "must be a finite number greater than 0",
                        );
                    }
                }
            }
            source_paths.insert(source.path().to_string());
        }
    }

    // 动作语义
    let mut action_ids = HashSet::new();
    for (action_idx, action) in pack.actions.iter().enumerate() {
        if !is_valid_clip_id(&action.id) {
            push(
                &mut issues,
                format!("pack/actions/{action_idx}/id"),
                "must match pattern ^[a-z][a-z0-9-]{0,63}$",
            );
        }
        if !action_ids.insert(action.id.as_str()) {
            push(
                &mut issues,
                format!("pack/actions/{action_idx}/id"),
                "Action IDs must be unique",
            );
        }
        if action.clips.is_empty() {
            push(
                &mut issues,
                format!("pack/actions/{action_idx}/clips"),
                "must be an array of clip ids with at least 1 item",
            );
        }
        let mut action_clip_ids = HashSet::new();
        for (clip_idx, clip_id) in action.clips.iter().enumerate() {
            if !pack.clips.contains_key(clip_id) {
                push(
                    &mut issues,
                    format!("pack/actions/{action_idx}/clips/{clip_idx}"),
                    "Referenced clip does not exist",
                );
            }
            if !action_clip_ids.insert(clip_id.as_str()) {
                push(
                    &mut issues,
                    format!("pack/actions/{action_idx}/clips/{clip_idx}"),
                    "Clip references must be unique",
                );
            }
        }
    }

    // 清单语义：路径唯一、安全、双向精确覆盖、单文件与总字节预算
    let mut entry_paths = HashSet::new();
    let mut total_bytes: u64 = 0;
    for (idx, entry) in manifest.files.iter().enumerate() {
        if !entry_paths.insert(entry.path.as_str()) {
            push(
                &mut issues,
                format!("manifest/files/{idx}/path"),
                "Asset paths must be unique",
            );
        }
        if !is_safe_asset_path(&entry.path) {
            push(
                &mut issues,
                format!("manifest/files/{idx}/path"),
                "Asset path must be a safe relative path",
            );
        }
        if !is_valid_sha256_hex(&entry.sha256) {
            push(
                &mut issues,
                format!("manifest/files/{idx}/sha256"),
                "must match pattern ^[0-9a-f]{64}$",
            );
        }
        if entry.bytes > MAX_FILE_BYTES {
            push(
                &mut issues,
                format!("manifest/files/{idx}/bytes"),
                format!("must be an integer between 0 and {MAX_FILE_BYTES}"),
            );
        }
        if !source_paths.contains(&entry.path) {
            push(
                &mut issues,
                format!("manifest/files/{idx}/path"),
                "Manifest entry is not referenced by a clip",
            );
        }
        total_bytes = total_bytes.saturating_add(entry.bytes);
    }
    for path in &source_paths {
        if !entry_paths.contains(path.as_str()) {
            push(
                &mut issues,
                "manifest/files",
                format!("Missing manifest entry for {path}"),
            );
        }
    }
    if total_bytes > MAX_TOTAL_BYTES {
        push(
            &mut issues,
            "manifest/files",
            "Asset manifest exceeds the 256 MiB total size limit",
        );
    }

    if issues.is_empty() {
        Ok(())
    } else {
        Err(issues)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sample_pack_json() -> Value {
        json!({
            "schemaVersion": 1,
            "id": "starlight-neko",
            "name": "小招 · 星夜小招",
            "version": "1.1.0",
            "permissions": [],
            "clips": {
                "breathe": {
                    "sources": [
                        {
                            "renderer": "spritesheet",
                            "path": "assets/breathe.png",
                            "mimeType": "image/png",
                            "frameWidth": 192,
                            "frameHeight": 192,
                            "frameCount": 2,
                            "framesPerSecond": 2
                        }
                    ]
                }
            },
            "states": {
                "idle": { "clips": ["breathe"], "weights": [1] }
            },
            "actions": []
        })
    }

    fn sample_manifest_json() -> Value {
        json!({
            "schemaVersion": 1,
            "algorithm": "sha256",
            "files": [
                {
                    "path": "assets/breathe.png",
                    "sha256": "a".repeat(64),
                    "bytes": 128
                }
            ]
        })
    }

    #[test]
    fn validates_good_pack_and_rejects_unknown_keys() {
        let pack = sample_pack_json();
        let manifest = sample_manifest_json();
        assert!(validate_pet_pack_json(&pack, &manifest).is_ok());

        let mut with_extra = pack.clone();
        with_extra["unexpected"] = json!(true);
        assert!(validate_pet_pack_json(&with_extra, &manifest).is_err());

        let mut with_perm = pack.clone();
        with_perm["permissions"] = json!(["network"]);
        assert!(validate_pet_pack_json(&with_perm, &manifest).is_err());

        let mut bad_sha = manifest.clone();
        bad_sha["files"][0]["sha256"] = json!("A".repeat(64));
        assert!(validate_pet_pack_json(&pack, &bad_sha).is_err());
    }

    #[test]
    fn rejects_all_unsafe_asset_paths() {
        let unsafe_paths = [
            "../escape.png",
            "/absolute.png",
            "C:/escape.png",
            "assets\\escape.png",
            "assets//breathe.png",
            "assets/./breathe.png",
            "assets/../breathe.png",
            "https://example.com/breathe.png",
            "pet-pack.json",
            "assets.manifest.json",
            "assets/bad\0name.png",
        ];
        for path in unsafe_paths {
            assert!(!is_safe_asset_path(path), "expected unsafe: {path}");
            let mut pack = sample_pack_json();
            pack["clips"]["breathe"]["sources"][0]["path"] = json!(path);
            let mut manifest = sample_manifest_json();
            manifest["files"][0]["path"] = json!(path);
            assert!(validate_pet_pack_json(&pack, &manifest).is_err());
        }
    }

    #[test]
    fn enforces_file_count_and_size_limits() {
        // 5 * 64 MiB = 320 MiB > 256 MiB total limit
        let mut pack = sample_pack_json();
        let mut sources = Vec::new();
        let mut files = Vec::new();
        for i in 0..5 {
            let p = format!("assets/{i}.png");
            sources.push(json!({
                "renderer": "spritesheet",
                "path": p,
                "mimeType": "image/png",
                "frameWidth": 128,
                "frameHeight": 128,
                "frameCount": 1,
                "framesPerSecond": 2
            }));
            files.push(json!({
                "path": format!("assets/{i}.png"),
                "sha256": "b".repeat(64),
                "bytes": MAX_FILE_BYTES
            }));
        }
        pack["clips"]["breathe"]["sources"] = Value::Array(sources);
        let manifest = json!({
            "schemaVersion": 1,
            "algorithm": "sha256",
            "files": files
        });
        assert!(validate_pet_pack_json(&pack, &manifest).is_err());

        // > 128 files rejected
        let mut too_many = Vec::new();
        for i in 0..=MAX_FILES {
            too_many.push(json!({
                "path": format!("assets/{i}.png"),
                "sha256": "c".repeat(64),
                "bytes": 10
            }));
        }
        let big_manifest = json!({
            "schemaVersion": 1,
            "algorithm": "sha256",
            "files": too_many
        });
        assert!(validate_pet_pack_json(&sample_pack_json(), &big_manifest).is_err());
    }

    #[test]
    fn resolves_approved_and_retired_packs() {
        assert_eq!(resolve_pack_id(None), "starlight-neko");
        assert_eq!(resolve_pack_id(Some("mikan-cat")), "starlight-neko");
        assert_eq!(resolve_pack_id(Some("unknown-pet")), "starlight-neko");
        assert_eq!(resolve_pack_id(Some("momo-monkey")), "momo-monkey");
        assert_eq!(resolve_pack_id(Some("taro-dragon")), "taro-dragon");
        assert_eq!(
            preferred_pack_order(Some("taro-dragon")),
            vec!["taro-dragon", "starlight-neko", "momo-monkey"]
        );
        assert_eq!(
            pet_variant_for_pack("starlight-neko"),
            Some(CompanionCharacter::Starlight)
        );
    }
}
