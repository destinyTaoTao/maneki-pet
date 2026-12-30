//! 纯 Rust 只读 Alpha.8 WebView2 LevelDB 本地偏好迁移器。
//!
//! 彻底取代旧版 `--read-web-settings` 隐藏 WebView2 进程：
//! - 严格只读扫描 `EBWebView/Default/Local Storage/leveldb` 内的 `.ldb` / `.sst` / `.log` 普通文件；
//! - 绝不打开 `LOCK`、绝不修改/重命名/删除任何 LevelDB 文件；
//! - 强制单文件与总扫描字节上限 ≤ 16 MiB（以及 Snappy 解压块上限），防止损坏或恶意大文件耗尽内存；
//! - 支持标准 LevelDB WAL（32 KiB 分块 + `WriteBatch`）与 SSTable（未压缩与 Snappy 压缩数据块）解析，
//!   按真实 LevelDB 序列号解决覆盖与删除语义；
//! - 仅提取经过 `maneki-core` 与白名单校验的 `maneki.*` 键（支持 Chromium UTF-8/Latin-1 `0x01` 与 UTF-16LE `0x00` 编码），
//!   自动忽略令牌、未知键与畸形值。

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use crate::error::StorageResult;
use crate::files::{is_whitelisted_preference_key, NativePreferences, MAX_PREFERENCE_VALUE_BYTES};

/// 单个 LevelDB 文件及目录总扫描字节硬上限（16 MiB）。
pub const MAX_LEVELDB_SCAN_BYTES: u64 = 16 * 1024 * 1024;

/// 最多扫描的 LevelDB 文件个数上限。
pub const MAX_LEVELDB_FILES: usize = 256;

/// 单个 SSTable 块 Snappy 解压硬上限（4 MiB）。
const MAX_SNAPPY_BLOCK_BYTES: usize = 4 * 1024 * 1024;

/// LevelDB WAL 固定物理块大小（32 KiB）。
const WAL_BLOCK_SIZE: usize = 32 * 1024;

/// LevelDB WAL 单条重组记录上限（4 MiB）。
const MAX_WAL_RECORD_BYTES: usize = 4 * 1024 * 1024;

/// LevelDB SSTable 48 字节页脚魔数。
const SSTABLE_MAGIC: u64 = 0xdb47_7524_8b80_fb57;

/// LevelDB SSTable 页脚固定长度。
const SSTABLE_FOOTER_SIZE: usize = 48;

/// Alpha.8 只读迁移扫描报告。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LegacyMigrationReport {
    pub preferences: NativePreferences,
    pub files_scanned: usize,
    pub bytes_scanned: u64,
    pub skipped_oversized: usize,
}

#[derive(Debug, Clone)]
enum EntryState {
    Value(String),
    Deleted,
}

#[derive(Debug, Clone)]
struct ResolvedEntry {
    seq: u64,
    origin_priority: u8,
    state: EntryState,
}

/// 便捷接口：若 `leveldb_dir` 存在且提取到至少一项有效白名单偏好，返回 `Ok(Some(prefs))`。
pub fn read_legacy_preferences(leveldb_dir: &Path) -> StorageResult<Option<NativePreferences>> {
    if !leveldb_dir.is_dir() {
        return Ok(None);
    }
    let report = migrate_legacy_webview_preferences(leveldb_dir)?;
    if report.preferences.is_empty() {
        Ok(None)
    } else {
        Ok(Some(report.preferences))
    }
}

/// 纯只读扫描 Chromium/WebView2 LevelDB 目录并提取白名单 `maneki.*` 偏好。
pub fn migrate_legacy_webview_preferences(
    leveldb_dir: &Path,
) -> StorageResult<LegacyMigrationReport> {
    if !leveldb_dir.is_dir() {
        return Ok(LegacyMigrationReport {
            preferences: NativePreferences::default(),
            files_scanned: 0,
            bytes_scanned: 0,
            skipped_oversized: 0,
        });
    }

    let mut candidates: Vec<(PathBuf, u64, bool)> = Vec::new();
    let mut skipped_oversized = 0usize;

    for entry in fs::read_dir(leveldb_dir)? {
        let Ok(entry) = entry else {
            continue;
        };
        let path = entry.path();
        let Ok(meta) = fs::symlink_metadata(&path) else {
            continue;
        };
        // 严格只读普通文件，跳过符号链接/重解析点与子目录。
        if !meta.file_type().is_file() {
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let is_log = match ext.to_ascii_lowercase().as_str() {
            "log" => true,
            "ldb" | "sst" => false,
            _ => continue,
        };
        if meta.len() > MAX_LEVELDB_SCAN_BYTES {
            skipped_oversized += 1;
            continue;
        }
        candidates.push((path, meta.len(), is_log));
    }

    // 确定性顺序：先 SSTable（`.ldb`/`.sst`），再 WAL（`.log`），同类型按文件名排序。
    candidates.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));

    let mut resolved: HashMap<String, ResolvedEntry> = HashMap::new();
    let mut files_scanned = 0usize;
    let mut bytes_scanned = 0u64;

    for (path, file_len, is_log) in candidates.into_iter().take(MAX_LEVELDB_FILES) {
        if bytes_scanned.saturating_add(file_len) > MAX_LEVELDB_SCAN_BYTES {
            skipped_oversized += 1;
            continue;
        }
        let Ok(mut file) = File::open(&path) else {
            continue;
        };
        let mut buf = Vec::with_capacity(file_len as usize);
        let read_limit = MAX_LEVELDB_SCAN_BYTES.saturating_sub(bytes_scanned);
        if file.by_ref().take(read_limit + 1).read_to_end(&mut buf).is_err() {
            continue;
        }
        if buf.len() as u64 > read_limit {
            skipped_oversized += 1;
            continue;
        }

        files_scanned += 1;
        bytes_scanned = bytes_scanned.saturating_add(buf.len() as u64);

        if is_log {
            parse_wal_bytes(&buf, &mut resolved);
        } else {
            parse_sstable_bytes(&buf, &mut resolved);
        }
    }

    let mut prefs = NativePreferences::default();
    for (key, entry) in resolved {
        if let EntryState::Value(val) = entry.state {
            // 统一交由 NativePreferences + maneki-core 执行白名单校验与规范化。
            prefs.set(&key, &val);
        }
    }

    Ok(LegacyMigrationReport {
        preferences: prefs,
        files_scanned,
        bytes_scanned,
        skipped_oversized,
    })
}

// ---------------------------------------------------------------------------
// Chromium localStorage 键值解码与序列号合并
// ---------------------------------------------------------------------------

fn record_kv(
    resolved: &mut HashMap<String, ResolvedEntry>,
    raw_key: &[u8],
    seq: u64,
    raw_value: Option<&[u8]>,
) {
    let Some((origin_priority, key)) = decode_chromium_ls_key(raw_key) else {
        return;
    };
    if !is_whitelisted_preference_key(&key) {
        return;
    }

    let state = match raw_value {
        None => EntryState::Deleted,
        Some(bytes) => {
            let Some(val) = decode_chromium_ls_value(bytes) else {
                return;
            };
            if val.len() > MAX_PREFERENCE_VALUE_BYTES {
                return;
            }
            EntryState::Value(val)
        }
    };

    let replace = match resolved.get(&key) {
        None => true,
        Some(prev) => {
            seq > prev.seq || (seq == prev.seq && origin_priority >= prev.origin_priority)
        }
    };
    if replace {
        resolved.insert(
            key,
            ResolvedEntry {
                seq,
                origin_priority,
                state,
            },
        );
    }
}

/// 解析 Chromium DOMStorage LevelDB 键：`_<origin>\x00<0x00|0x01><key>`。
fn decode_chromium_ls_key(raw: &[u8]) -> Option<(u8, String)> {
    if raw.len() < 4 || raw[0] != b'_' {
        return None;
    }
    let sep = raw[1..].iter().position(|&b| b == 0)? + 1;
    let origin_bytes = &raw[1..sep];
    if origin_bytes.is_empty()
        || origin_bytes.len() > 256
        || !origin_bytes.iter().all(|&b| (0x21..=0x7e).contains(&b))
    {
        return None;
    }
    let origin = std::str::from_utf8(origin_bytes).ok()?;
    let encoded_key = raw.get(sep + 1..)?;
    let key = decode_chromium_string(encoded_key)?;

    // 优先采信 Tauri 正式来源 `tauri.localhost`。
    let priority = if origin.contains("tauri.localhost") {
        2
    } else if origin.contains("localhost") || origin.contains("127.0.0.1") {
        1
    } else {
        0
    };
    Some((priority, key))
}

fn decode_chromium_ls_value(raw: &[u8]) -> Option<String> {
    if raw.is_empty() {
        return Some(String::new());
    }
    decode_chromium_string(raw)
}

/// 解码 Chromium 带编码前缀的字符串：`0x01` = 8-bit Latin-1/UTF-8，`0x00` = UTF-16LE。
fn decode_chromium_string(raw: &[u8]) -> Option<String> {
    let (&tag, payload) = raw.split_first()?;
    match tag {
        0x01 => decode_utf8_or_latin1(payload),
        0x00 => decode_utf16le(payload),
        _ => std::str::from_utf8(raw).ok().map(ToString::to_string),
    }
}

fn decode_utf8_or_latin1(bytes: &[u8]) -> Option<String> {
    if bytes.len() > MAX_PREFERENCE_VALUE_BYTES * 2 {
        return None;
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return Some(s.to_string());
    }
    Some(bytes.iter().map(|&b| b as char).collect())
}

fn decode_utf16le(bytes: &[u8]) -> Option<String> {
    if bytes.len() % 2 != 0 || bytes.len() > MAX_PREFERENCE_VALUE_BYTES * 4 {
        return None;
    }
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();
    String::from_utf16(&units).ok()
}

// ---------------------------------------------------------------------------
// LevelDB WAL (`.log`) 解析器
// ---------------------------------------------------------------------------

fn parse_wal_bytes(data: &[u8], resolved: &mut HashMap<String, ResolvedEntry>) {
    let mut fragmented = Vec::new();
    let mut in_fragment = false;
    let mut block_start = 0usize;

    while block_start < data.len() {
        let block_end = (block_start + WAL_BLOCK_SIZE).min(data.len());
        let mut pos = block_start;

        while pos + 7 <= block_end {
            let length = u16::from_le_bytes([data[pos + 4], data[pos + 5]]) as usize;
            let rec_type = data[pos + 6];
            pos += 7;

            if rec_type == 0 {
                // 块尾零填充，跳至下一个 32 KiB 物理块。
                break;
            }
            if pos + length > block_end {
                // 损坏或截断的尾部记录：放弃当前块并保留之前已解析记录。
                in_fragment = false;
                fragmented.clear();
                break;
            }
            let payload = &data[pos..pos + length];
            pos += length;

            match rec_type {
                // kFullType
                1 => {
                    in_fragment = false;
                    fragmented.clear();
                    parse_write_batch(payload, resolved);
                }
                // kFirstType
                2 => {
                    fragmented.clear();
                    if payload.len() <= MAX_WAL_RECORD_BYTES {
                        fragmented.extend_from_slice(payload);
                        in_fragment = true;
                    } else {
                        in_fragment = false;
                    }
                }
                // kMiddleType
                3 => {
                    if in_fragment && fragmented.len() + payload.len() <= MAX_WAL_RECORD_BYTES {
                        fragmented.extend_from_slice(payload);
                    } else {
                        in_fragment = false;
                        fragmented.clear();
                    }
                }
                // kLastType
                4 => {
                    if in_fragment && fragmented.len() + payload.len() <= MAX_WAL_RECORD_BYTES {
                        fragmented.extend_from_slice(payload);
                        parse_write_batch(&fragmented, resolved);
                    }
                    in_fragment = false;
                    fragmented.clear();
                }
                _ => {
                    in_fragment = false;
                    fragmented.clear();
                    break;
                }
            }
        }
        block_start += WAL_BLOCK_SIZE;
    }
}

fn parse_write_batch(batch: &[u8], resolved: &mut HashMap<String, ResolvedEntry>) {
    if batch.len() < 12 {
        return;
    }
    let start_seq = u64::from_le_bytes(batch[0..8].try_into().unwrap_or([0; 8]));
    let count = u32::from_le_bytes(batch[8..12].try_into().unwrap_or([0; 4]));
    let mut pos = 12usize;

    for i in 0..count {
        let Some(&tag) = batch.get(pos) else {
            break;
        };
        pos += 1;
        let Some((key_len, next)) = read_varint64(batch, pos) else {
            break;
        };
        let Ok(key_len) = usize::try_from(key_len) else {
            break;
        };
        let Some(key_end) = next.checked_add(key_len) else {
            break;
        };
        let Some(key) = batch.get(next..key_end) else {
            break;
        };
        pos = key_end;

        let seq = start_seq.saturating_add(u64::from(i));
        match tag {
            // kTypeValue
            1 => {
                let Some((val_len, vnext)) = read_varint64(batch, pos) else {
                    break;
                };
                let Ok(val_len) = usize::try_from(val_len) else {
                    break;
                };
                let Some(val_end) = vnext.checked_add(val_len) else {
                    break;
                };
                let Some(val) = batch.get(vnext..val_end) else {
                    break;
                };
                pos = val_end;
                record_kv(resolved, key, seq, Some(val));
            }
            // kTypeDeletion
            0 => {
                record_kv(resolved, key, seq, None);
            }
            _ => break,
        }
    }
}

// ---------------------------------------------------------------------------
// LevelDB SSTable (`.ldb` / `.sst`) 解析器（支持原始块与 Snappy 压缩块）
// ---------------------------------------------------------------------------

fn parse_sstable_bytes(data: &[u8], resolved: &mut HashMap<String, ResolvedEntry>) {
    if data.len() < SSTABLE_FOOTER_SIZE {
        return;
    }
    let footer = &data[data.len() - SSTABLE_FOOTER_SIZE..];
    let magic = u64::from_le_bytes(footer[40..48].try_into().unwrap_or([0; 8]));
    if magic != SSTABLE_MAGIC {
        return;
    }

    // 页脚前 40 字节包含 metaindex_handle 与 index_handle 两个 BlockHandle。
    let Some((_meta_handle, pos)) = read_block_handle(&footer[0..40], 0) else {
        return;
    };
    let Some((index_handle, _)) = read_block_handle(&footer[0..40], pos) else {
        return;
    };
    let Some(index_block) = read_sstable_block(data, index_handle) else {
        return;
    };

    let index_entries = parse_sstable_block_entries(&index_block);
    for (_, handle_bytes) in index_entries {
        let Some((data_handle, _)) = read_block_handle(&handle_bytes, 0) else {
            continue;
        };
        let Some(data_block) = read_sstable_block(data, data_handle) else {
            continue;
        };
        for (internal_key, value) in parse_sstable_block_entries(&data_block) {
            if internal_key.len() < 8 {
                continue;
            }
            let split = internal_key.len() - 8;
            let user_key = &internal_key[..split];
            let trailer = u64::from_le_bytes(internal_key[split..].try_into().unwrap_or([0; 8]));
            let val_type = (trailer & 0xff) as u8;
            let seq = trailer >> 8;
            match val_type {
                1 => record_kv(resolved, user_key, seq, Some(&value)),
                0 => record_kv(resolved, user_key, seq, None),
                _ => {}
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct BlockHandle {
    offset: usize,
    size: usize,
}

fn read_block_handle(buf: &[u8], pos: usize) -> Option<(BlockHandle, usize)> {
    let (offset, pos) = read_varint64(buf, pos)?;
    let (size, pos) = read_varint64(buf, pos)?;
    Some((
        BlockHandle {
            offset: usize::try_from(offset).ok()?,
            size: usize::try_from(size).ok()?,
        },
        pos,
    ))
}

fn read_sstable_block(data: &[u8], handle: BlockHandle) -> Option<Vec<u8>> {
    let end = handle.offset.checked_add(handle.size)?;
    // 紧随数据块之后为 1 字节压缩类型 + 4 字节 CRC。
    let trailer_end = end.checked_add(5)?;
    if trailer_end > data.len() {
        return None;
    }
    let raw = &data[handle.offset..end];
    let compression = data[end];
    match compression {
        // kNoCompression
        0 => (raw.len() <= MAX_SNAPPY_BLOCK_BYTES).then(|| raw.to_vec()),
        // kSnappyCompression
        1 => snappy_decompress(raw, MAX_SNAPPY_BLOCK_BYTES),
        _ => None,
    }
}

fn parse_sstable_block_entries(block: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    if block.len() < 4 {
        return Vec::new();
    }
    let num_restarts =
        u32::from_le_bytes(block[block.len() - 4..].try_into().unwrap_or([0; 4])) as usize;
    let Some(restarts_bytes) = num_restarts.checked_mul(4) else {
        return Vec::new();
    };
    let Some(restarts_offset) = block.len().checked_sub(4 + restarts_bytes) else {
        return Vec::new();
    };

    let mut entries = Vec::new();
    let mut prev_key: Vec<u8> = Vec::new();
    let mut pos = 0usize;

    while pos < restarts_offset {
        let Some((shared, p1)) = read_varint64(block, pos) else {
            break;
        };
        let Some((non_shared, p2)) = read_varint64(block, p1) else {
            break;
        };
        let Some((value_len, p3)) = read_varint64(block, p2) else {
            break;
        };
        let (Ok(shared), Ok(non_shared), Ok(value_len)) = (
            usize::try_from(shared),
            usize::try_from(non_shared),
            usize::try_from(value_len),
        ) else {
            break;
        };
        if shared > prev_key.len() {
            break;
        }
        let Some(key_end) = p3.checked_add(non_shared) else {
            break;
        };
        let Some(val_end) = key_end.checked_add(value_len) else {
            break;
        };
        if val_end > restarts_offset {
            break;
        }

        let mut full_key = Vec::with_capacity(shared + non_shared);
        full_key.extend_from_slice(&prev_key[..shared]);
        full_key.extend_from_slice(&block[p3..key_end]);
        let value = block[key_end..val_end].to_vec();

        prev_key = full_key.clone();
        entries.push((full_key, value));
        pos = val_end;
    }

    entries
}

// ---------------------------------------------------------------------------
// 有界纯 Rust Snappy 块解压器 & Varint64 解码器
// ---------------------------------------------------------------------------

fn read_varint64(buf: &[u8], mut pos: usize) -> Option<(u64, usize)> {
    let mut result = 0u64;
    let mut shift = 0u32;
    while shift < 64 {
        let &byte = buf.get(pos)?;
        pos += 1;
        result |= u64::from(byte & 0x7f) << shift;
        if (byte & 0x80) == 0 {
            return Some((result, pos));
        }
        shift += 7;
    }
    None
}

/// 纯 Rust 安全有界 Snappy 块解压（拒绝超限解压与非法回指偏移）。
pub(crate) fn snappy_decompress(input: &[u8], max_output_bytes: usize) -> Option<Vec<u8>> {
    let (uncompressed_u64, mut pos) = read_varint64(input, 0)?;
    let uncompressed_len = usize::try_from(uncompressed_u64).ok()?;
    if uncompressed_len > max_output_bytes {
        return None;
    }

    let mut out = Vec::with_capacity(uncompressed_len.min(64 * 1024));
    while pos < input.len() {
        let tag = input[pos];
        pos += 1;

        match tag & 0x03 {
            // Literal
            0 => {
                let len_code = (tag >> 2) as usize;
                let literal_len = if len_code < 60 {
                    len_code + 1
                } else {
                    let extra_bytes = len_code - 59;
                    if pos + extra_bytes > input.len() {
                        return None;
                    }
                    let mut n = 0usize;
                    for i in 0..extra_bytes {
                        n |= (input[pos + i] as usize) << (i * 8);
                    }
                    pos += extra_bytes;
                    n.checked_add(1)?
                };
                let end = pos.checked_add(literal_len)?;
                if end > input.len() || out.len().checked_add(literal_len)? > uncompressed_len {
                    return None;
                }
                out.extend_from_slice(&input[pos..end]);
                pos = end;
            }
            // Copy with 1-byte offset
            1 => {
                let length = (((tag >> 2) & 0x07) as usize) + 4;
                let next_byte = *input.get(pos)? as usize;
                pos += 1;
                let offset = (((tag >> 5) as usize) << 8) | next_byte;
                snappy_copy_from_output(&mut out, offset, length, uncompressed_len)?;
            }
            // Copy with 2-byte offset
            2 => {
                let length = ((tag >> 2) as usize) + 1;
                if pos + 2 > input.len() {
                    return None;
                }
                let offset = u16::from_le_bytes([input[pos], input[pos + 1]]) as usize;
                pos += 2;
                snappy_copy_from_output(&mut out, offset, length, uncompressed_len)?;
            }
            // Copy with 4-byte offset
            _ => {
                let length = ((tag >> 2) as usize) + 1;
                if pos + 4 > input.len() {
                    return None;
                }
                let offset =
                    u32::from_le_bytes([input[pos], input[pos + 1], input[pos + 2], input[pos + 3]])
                        as usize;
                pos += 4;
                snappy_copy_from_output(&mut out, offset, length, uncompressed_len)?;
            }
        }
    }

    (out.len() == uncompressed_len).then_some(out)
}

fn snappy_copy_from_output(
    out: &mut Vec<u8>,
    offset: usize,
    length: usize,
    max_len: usize,
) -> Option<()> {
    if offset == 0 || offset > out.len() || out.len().checked_add(length)? > max_len {
        return None;
    }
    let start = out.len() - offset;
    for i in 0..length {
        let byte = out[start + i];
        out.push(byte);
    }
    Some(())
}
