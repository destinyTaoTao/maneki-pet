//! 已校验角色动作片段（VP9+Alpha / PNG 图集）、稀疏行程像素缓存与头像加载。
//!
//! 完整保留 `0.2.0-alpha.10` 验证过的紧凑内存架构：
//! - 仅缓存每行 `alpha >= HIT_ALPHA` 的非透明像素连续区间（`Span`），透明区域零内存占用；
//! - 文件读取前拒绝重解析点（`REPARSE = 0x400`），严格核验文件字节数与 SHA-256 哈希；
//! - 可选 Cargo 特性 `vp9` 链接静态 `libvpx 1.17.0` 完整解码既有 81 段 VP9+Alpha 片段；
//!   默认不开启 `vp9` 时以 WIC PNG 图集回退，保障默认 workspace 构建与测试零外部依赖。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use serde::{Deserialize, Serialize};

pub mod display;
pub mod portrait;
#[cfg(all(windows, feature = "vp9"))]
pub mod vp9;

pub use display::Display;
pub use portrait::{
    decode_portrait_png, load_portrait_file, DecodedPortrait, PortraitSet, MAX_PORTRAIT_EDGE_PX,
    MAX_PORTRAIT_FILE_BYTES,
};

/// 单帧源边长（像素，384×384）。
pub const SIDE: u32 = 384;
/// 每条带包含的帧列数（固定 3 帧/行）。
pub const COLUMNS: u32 = 3;
/// 透明穿透命中阈值（alpha >= 16 视为命中角色轮廓）。
pub const HIT_ALPHA: u32 = 16;
/// 单个动作片段最大允许字节数（20 MiB）。
pub const MAX_CLIP_BYTES: u64 = 20 * 1024 * 1024;
#[cfg(windows)]
const REPARSE: u32 = 0x400;

/// 动作片段加载请求。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Request {
    pub character: String,
    pub clip: String,
    pub edge: u32,
    pub left: bool,
}

impl Request {
    pub fn new(character: impl Into<String>, clip: impl Into<String>, edge: u32, left: bool) -> Self {
        Self {
            character: character.into(),
            clip: clip.into(),
            edge,
            left,
        }
    }
}

/// 单个动作片段的构建期校验元数据（对齐 `vp9-index.json` / `native-index.json`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtlasEntry {
    pub frames: u32,
    pub bytes: u64,
    pub sha256: String,
}

/// 全部角色与动作片段的白名单哈希索引。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AtlasIndex {
    #[serde(flatten)]
    pub characters: BTreeMap<String, BTreeMap<String, AtlasEntry>>,
}

impl AtlasIndex {
    /// 从 JSON 字符串解析构建期索引。
    pub fn from_json_str(raw: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(raw)
    }

    /// 从 JSON 文件读取构建期索引（限制最大 1 MiB）。
    pub fn from_file(path: &Path) -> Option<Self> {
        let file = File::open(path).ok()?;
        let mut raw = String::new();
        file.take(1024 * 1024).read_to_string(&mut raw).ok()?;
        Self::from_json_str(&raw).ok()
    }

    pub fn lookup(&self, character: &str, clip: &str) -> Option<&AtlasEntry> {
        self.characters.get(character)?.get(clip)
    }

    pub fn total_clips(&self) -> usize {
        self.characters.values().map(BTreeMap::len).sum()
    }
}

/// 当前编译配置期望的素材扩展名（启用 `vp9` 时为 `"vp9"`，否则 `"png"`）。
pub const ACTIVE_ATLAS_EXTENSION: &str = if cfg!(feature = "vp9") { "vp9" } else { "png" };

/// 只存每行有内容的连续区间，透明背景与空白边缘零像素存储开销。
#[derive(Debug, Clone, Copy)]
struct Span {
    start: u32,
    length: u16,
}

#[derive(Debug, Clone)]
struct Frame {
    spans: Vec<Span>,
    offset: usize,
}

impl Frame {
    fn from_strip(
        strip: &[u32],
        column: usize,
        edge: usize,
        left: bool,
        min_alpha: u32,
        pixels: &mut Vec<u32>,
    ) -> Option<Self> {
        let offset = pixels.len();
        let mut spans = Vec::with_capacity(edge);
        for (y, line) in strip.chunks_exact(edge * COLUMNS as usize).enumerate() {
            let line = &line[column * edge..(column + 1) * edge];
            let mut end = 0;
            while let Some(gap) = line[end..].iter().position(|p| p >> 24 >= min_alpha) {
                let first = end + gap;
                end = line[first..]
                    .iter()
                    .position(|p| p >> 24 < min_alpha)
                    .map_or(edge, |n| first + n);
                let x = if left { edge - end } else { first };
                spans.push(Span {
                    start: (y * edge + x) as u32,
                    length: (end - first) as u16,
                });
                let row = &line[first..end];
                if left {
                    pixels.extend(row.iter().rev().copied());
                } else {
                    pixels.extend_from_slice(row);
                }
            }
        }
        let len = pixels.len() - offset;
        if len == 0 || len == edge * edge {
            return None;
        }
        spans.shrink_to_fit();
        Some(Self { spans, offset })
    }
}

/// 已解码的稀疏预乘 BGRA 动作片段（内置精确透明命中测试）。
#[derive(Debug, Clone)]
pub struct Clip {
    frames: Vec<Frame>,
    pixels: Vec<u32>,
    edge: u32,
    area: usize,
    display_edge: u32,
}

impl Clip {
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub const fn stored_edge(&self) -> u32 {
        self.edge
    }

    pub const fn display_edge(&self) -> u32 {
        self.display_edge
    }

    /// 紧凑像素缓存实际占用字节数。
    pub fn pixel_storage_bytes(&self) -> usize {
        self.pixels.len() * std::mem::size_of::<u32>()
    }

    /// 将第 `index` 帧展开至顶向下预乘 BGRA 缓冲 `dst`。
    pub fn paint(&self, index: usize, dst: &mut [u32]) -> bool {
        if self.frames.is_empty() || dst.len() != self.area {
            return false;
        }
        dst.fill(0);
        let frame = &self.frames[index % self.frames.len()];
        let mut src = &self.pixels[frame.offset..];
        for span in &frame.spans {
            let (row, rest) = src.split_at(span.length as usize);
            let x = span.start as usize;
            dst[x..x + row.len()].copy_from_slice(row);
            src = rest;
        }
        true
    }

    /// 按显示坐标 `(x, y)` 精确测试该帧像素是否落在角色非透明轮廓内（`alpha >= HIT_ALPHA`）。
    pub fn hit_test(&self, index: usize, x: u32, y: u32) -> bool {
        if self.frames.is_empty() || x >= self.display_edge || y >= self.display_edge {
            return false;
        }
        let sx = if self.display_edge == self.edge {
            x
        } else {
            ((u64::from(x) * u64::from(self.edge)) / u64::from(self.display_edge)) as u32
        };
        let sy = if self.display_edge == self.edge {
            y
        } else {
            ((u64::from(y) * u64::from(self.edge)) / u64::from(self.display_edge)) as u32
        };
        let target = sy * self.edge + sx;
        let frame = &self.frames[index % self.frames.len()];
        let mut offset = frame.offset;
        for span in &frame.spans {
            let span_end = span.start + u32::from(span.length);
            if target >= span.start && target < span_end {
                let pixel = self.pixels[offset + (target - span.start) as usize];
                return (pixel >> 24) >= HIT_ALPHA;
            }
            offset += usize::from(span.length);
        }
        false
    }
}

/// 读取并校验片段文件（拒绝重解析点、校验长度与 SHA-256 哈希）。
pub fn read_verified_clip_bytes(
    root: &Path,
    key: &Request,
    entry: &AtlasEntry,
    extension: &str,
) -> Option<Vec<u8>> {
    if !is_safe_segment(&key.character) || !is_safe_segment(&key.clip) {
        return None;
    }
    let path = root.join(format!("{}.{}.{extension}", key.character, key.clip));
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if fs::symlink_metadata(root).ok()?.file_attributes() & REPARSE != 0
            || fs::symlink_metadata(&path).ok()?.file_attributes() & REPARSE != 0
        {
            return None;
        }
    }
    let file = File::open(path).ok()?;
    let info = file.metadata().ok()?;
    if !info.is_file() || info.len() != entry.bytes || entry.bytes > MAX_CLIP_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(entry.bytes as usize);
    file.take(entry.bytes + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != entry.bytes {
        return None;
    }
    let hex = sha256_hex(&bytes)?;
    hex.eq_ignore_ascii_case(&entry.sha256).then_some(bytes)
}

fn is_safe_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment.len() <= 64
        && segment
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(windows)]
fn sha256_hex(bytes: &[u8]) -> Option<String> {
    use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    let mut digest = [0u8; 32];
    // SAFETY: 系统内置无密钥 SHA-256 伪句柄，输入与输出切片在同步调用期有效。
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut digest)
            .ok()
            .ok()?;
    }
    let mut out = String::with_capacity(64);
    for b in digest {
        use std::fmt::Write;
        let _ = write!(&mut out, "{b:02x}");
    }
    Some(out)
}

#[cfg(not(windows))]
fn sha256_hex(_bytes: &[u8]) -> Option<String> {
    None
}

/// 按白名单索引校验并加载动作片段（开启 `vp9` 时走静态 `libvpx`，否则走 WIC PNG）。
pub fn load_with_index(index: &AtlasIndex, root: &Path, key: &Request) -> Option<Clip> {
    let entry = index.lookup(&key.character, &key.clip)?;
    if !(112..=1120).contains(&key.edge)
        || !(3..=120).contains(&entry.frames)
        || entry.frames % COLUMNS != 0
    {
        return None;
    }
    let data = read_verified_clip_bytes(root, key, entry, ACTIVE_ATLAS_EXTENSION)?;
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
        use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
        // SAFETY: 按当前线程套间规则确保 COM 已初始化，所有 WIC 对象先于反初始化释放。
        unsafe {
            let hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let should_uninit = if hr == S_OK || hr == S_FALSE {
                true
            } else if hr == RPC_E_CHANGED_MODE {
                false
            } else {
                return None;
            };
            #[cfg(feature = "vp9")]
            let result = vp9::decode(&data, entry.frames, key);
            #[cfg(not(feature = "vp9"))]
            let result = decode_png(&data, entry.frames, key);
            if should_uninit {
                CoUninitialize();
            }
            result
        }
    }
    #[cfg(not(windows))]
    {
        let _ = data;
        None
    }
}

#[cfg(all(windows, not(feature = "vp9")))]
unsafe fn decode_png(png: &[u8], frames: u32, key: &Request) -> Option<Clip> {
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

    let factory: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
    let stream = factory.CreateStream().ok()?;
    stream.InitializeFromMemory(png).ok()?;
    let decoder = factory
        .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
        .ok()?;
    let source = decoder.GetFrame(0).ok()?;
    let (mut w, mut h) = (0, 0);
    source.GetSize(&mut w, &mut h).ok()?;
    let rows = frames / COLUMNS;
    if (w, h) != (COLUMNS * SIDE, rows * SIDE) {
        return None;
    }

    let convert = factory.CreateFormatConverter().ok()?;
    convert
        .Initialize(
            &source,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None,
            0.0,
            WICBitmapPaletteTypeCustom,
        )
        .ok()?;
    let scale = factory.CreateBitmapScaler().ok()?;
    let edge = key.edge.min(SIDE);
    let width = COLUMNS * edge;
    scale
        .Initialize(&convert, width, rows * edge, WICBitmapInterpolationModeFant)
        .ok()?;
    collect_frames(frames, key, |y, bytes| {
        let area = WICRect {
            X: 0,
            Y: (y * edge) as i32,
            Width: width as i32,
            Height: edge as i32,
        };
        scale.CopyPixels(&area, width * 4, bytes).ok()
    })
}

#[cfg(windows)]
pub(super) fn collect_frames(
    frames: u32,
    key: &Request,
    mut read: impl FnMut(u32, &mut [u8]) -> Option<()>,
) -> Option<Clip> {
    let edge = key.edge.min(SIDE);
    let min_alpha = if key.edge > SIDE { 1 } else { HIT_ALPHA };
    let mut strip = vec![0u32; (COLUMNS * edge * edge) as usize];
    let mut result = Vec::with_capacity(frames as usize);
    let mut pixels = Vec::with_capacity((edge * edge * frames / 4) as usize);
    for y in 0..frames / COLUMNS {
        // SAFETY: `strip` 为独占可写 `u32` 缓冲，字节视图仅用于本次 WIC/VP9 拷贝。
        let bytes = unsafe {
            std::slice::from_raw_parts_mut(strip.as_mut_ptr().cast::<u8>(), strip.len() * 4)
        };
        read(y, bytes)?;
        for column in 0..COLUMNS {
            result.push(Frame::from_strip(
                &strip,
                column as usize,
                edge as usize,
                key.left,
                min_alpha,
                &mut pixels,
            )?);
        }
    }
    pixels.shrink_to_fit();
    Some(Clip {
        frames: result,
        pixels,
        edge,
        area: (edge * edge) as usize,
        display_edge: key.edge,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_span_storage_omits_transparent_pixels_and_supports_hit_test() {
        let edge = 64usize;
        let mut strip = vec![0u32; edge * edge * COLUMNS as usize];
        let base = 3 * edge * COLUMNS as usize + edge;
        strip[base + 5] = 0xff00_0012;
        strip[base + 33] = 0x0f01_0101; // 低于 HIT_ALPHA=16
        strip[base + 59] = 0x1010_1010;
        for left in [false, true] {
            let mut pixels = Vec::new();
            let frame = Frame::from_strip(&strip, 1, edge, left, HIT_ALPHA, &mut pixels).unwrap();
            assert_eq!(frame.spans.iter().map(|s| s.length).sum::<u16>(), 2);
            let clip = Clip {
                frames: vec![frame],
                edge: edge as u32,
                area: edge * edge,
                display_edge: edge as u32,
                pixels,
            };
            assert_eq!(clip.pixel_storage_bytes(), 8);
            let mut dst = vec![u32::MAX; edge * edge];
            assert!(clip.paint(0, &mut dst));
            let at = |x: usize| 3 * edge + if left { edge - 1 - x } else { x };
            assert_eq!(dst[at(5)], 0xff00_0012);
            assert_eq!(dst[at(59)], 0x1010_1010);
            assert_eq!(dst.iter().filter(|&&v| v != 0).count(), 2);

            let hit_x = if left { (edge - 1 - 5) as u32 } else { 5 };
            assert!(clip.hit_test(0, hit_x, 3));
            assert!(!clip.hit_test(0, 0, 0));
            let below_x = if left { (edge - 1 - 33) as u32 } else { 33 };
            assert!(!clip.hit_test(0, below_x, 3));
        }
    }

    #[test]
    fn rejects_path_traversal_segments() {
        assert!(is_safe_segment("starlight-neko"));
        assert!(!is_safe_segment("../escape"));
        assert!(!is_safe_segment("Starlight"));
        assert!(!is_safe_segment(""));
    }

    #[cfg(windows)]
    #[test]
    fn loads_real_variant_portraits_via_wic() {
        let variants_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("apps")
            .join("desktop")
            .join("public")
            .join("variants");
        let portraits = PortraitSet::load_from_variants_dir(&variants_dir, 96);
        assert_eq!(portraits.len(), 3);
        for &character in crate::theme::ALL_CHARACTER_THEMES {
            let decoded = portraits.get(character, 96).expect("portrait decoded");
            assert_eq!(decoded.width, 96);
            assert_eq!(decoded.height, 96);
            assert_eq!(decoded.pixels_pbgra.len(), 96 * 96 * 4);
            // 中心像素应为非透明角色内容
            let center_alpha = decoded.pixels_pbgra[(48 * 96 + 48) * 4 + 3];
            assert!(center_alpha > 180, "{character:?} center alpha too low: {center_alpha}");
        }
    }
}
