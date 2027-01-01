//! 已校验角色动作片段（VP9+Alpha / PNG 图集）、稀疏行程像素缓存与头像加载。
//!
//! - 只缓存非透明区间。高 DPI 放大前保留全部非零 alpha，放大后再按命中阈值裁剪；
//! - 长循环中的相同像素直接共享，任意帧独立绘制，不回放前序帧；
//! - 文件读取前拒绝重解析点（`REPARSE = 0x400`），严格核验文件字节数与 SHA-256 哈希；
//! - 可选 Cargo 特性 `vp9` 链接静态 `libvpx 1.17.0` 完整解码既有 81 段 VP9+Alpha 片段；
//!   默认不开启 `vp9` 时以 WIC PNG 图集回退，保障默认 workspace 构建与测试零外部依赖。

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

mod block;
use block::WIDTH as BLOCK;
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
    source: u32,
    length: u16,
    bytes: u16,
}

#[derive(Debug, Clone)]
struct Frame {
    spans: Vec<Span>,
}

const INTRO_FRAMES: usize = 6;
// 首批帧马上开播，第二批将可播放时长补足至 600 ms，避免等整段解完。
const BUFFERED_FRAMES: usize = 18;
// 保留 300 ms，给插播结束后重建长循环留出余量。
const RESUME_FRAMES: usize = 9;

// 每页最多 1 MiB。单个大 Vec 扩容会同时持有新旧两份像素，数十帧时能多占十几 MiB。
// 同一个区间不会跨页。交付前封存当前页，已交付的片头与继续解码的工作线程共享只读数据。
const PAGE_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone, Default)]
struct Pixels {
    pages: Vec<Arc<Vec<u8>>>,
    writing: Vec<u8>,
}

impl Pixels {
    fn seal(&mut self) {
        if !self.writing.is_empty() {
            let mut page = std::mem::take(&mut self.writing);
            page.shrink_to_fit();
            self.pages.push(Arc::new(page));
        }
    }

    fn append(&mut self, bytes: &[u8]) -> u32 {
        if self.writing.len() + bytes.len() > PAGE_BYTES {
            self.seal();
        }
        if self.writing.is_empty() {
            self.writing.reserve_exact(PAGE_BYTES);
        }
        let offset = self.pages.len() * PAGE_BYTES + self.writing.len();
        self.writing.extend_from_slice(bytes);
        offset as u32
    }

    fn get(&self, offset: u32, length: usize) -> Option<&[u8]> {
        let index = offset as usize / PAGE_BYTES;
        let start = offset as usize % PAGE_BYTES;
        let page = if index == self.pages.len() {
            &self.writing
        } else {
            self.pages.get(index)?.as_ref()
        };
        page.get(start..start + length)
    }

    fn len(&self) -> usize {
        self.writing.len() + self.pages.iter().map(|p| p.len()).sum::<usize>()
    }
}

impl Frame {
    fn from_strip(
        strip: &[u32],
        column: usize,
        edge: usize,
        left: bool,
        min_alpha: u32,
        pixels: &mut Pixels,
        previous: &mut [u32],
    ) -> Option<Self> {
        let mut frame = Self { spans: Vec::with_capacity(edge) };
        let mut len = 0;
        let stride = strip.len().checked_div(edge)?;
        if edge > SIDE as usize || stride < (column + 1) * edge || stride * edge != strip.len() {
            return None;
        }
        let mut mirrored = [0u32; SIDE as usize];
        for (y, line) in strip.chunks_exact(stride).enumerate() {
            let line = &line[column * edge..(column + 1) * edge];
            let mut end = 0;
            while let Some(gap) = line[end..].iter().position(|p| p >> 24 >= min_alpha) {
                let first = end + gap;
                end = line[first..]
                    .iter()
                    .position(|p| p >> 24 < min_alpha)
                    .map_or(edge, |n| first + n);
                let x = if left { edge - end } else { first };
                let start = y * edge + x;
                let row = &line[first..end];
                len += row.len();
                if left {
                    let reversed = &mut mirrored[..row.len()];
                    reversed.copy_from_slice(row);
                    reversed.reverse();
                    frame.store_row(start, reversed, pixels, previous);
                } else {
                    frame.store_row(start, row, pixels, previous);
                }
            }
        }
        if len == 0 || len == edge * edge {
            return None;
        }
        frame.spans.shrink_to_fit();
        Some(frame)
    }

    fn store_row(&mut self, start: usize, row: &[u32], pixels: &mut Pixels, previous: &mut [u32]) {
        // 与物理坐标对齐，轮廓边缘轻微变化不会使整行的比较错位。
        let mut x = start;
        let mut row = row;
        let mut encoded = [0; block::MAX_BYTES];
        while !row.is_empty() {
            let n = row.len().min(BLOCK - x % BLOCK);
            let (block, rest) = row.split_at(n);
            let data = block::encode(block, &mut encoded);
            let bytes = data.len() as u16;
            // 每个位置仅记一个候选偏移，命中前逐字节比较，无需保留前一整帧。
            // 0 表示该位置从未写过。像素池的偏移 0 本身是有效的候选。
            let source = if let Some(slot) = previous.get_mut(x / BLOCK) {
                if *slot == 0 || pixels.get(*slot - 1, data.len()) != Some(data) {
                    *slot = pixels.append(data) + 1;
                }
                *slot - 1
            } else {
                pixels.append(data)
            };
            // 同一页连续的读写共享区间描述符，绘制时无需分配。
            if let Some(last) = self.spans.last_mut().filter(|s| {
                x != start && s.source + u32::from(s.bytes) == source
                    && s.source as usize / PAGE_BYTES == source as usize / PAGE_BYTES
            }) {
                last.length += n as u16;
                last.bytes += bytes;
            } else {
                self.spans.push(Span { start: x as u32, source, length: n as u16, bytes });
            }
            x += n;
            row = rest;
        }
    }
}

/// 已解码的稀疏预乘 BGRA 动作片段（内置精确透明命中测试）。
#[derive(Debug, Clone)]
pub struct Clip {
    frames: Vec<Frame>,
    total_frames: usize,
    pixels: Pixels,
    edge: u32,
    area: usize,
    display_edge: u32,
}

impl Clip {
    /// 索引声明的完整时间轴长度，首批帧交付时也不缩短动作时长。
    pub fn frame_count(&self) -> usize {
        self.total_frames
    }

    /// 已解码的帧数。片头在播放期间可继续补齐。
    pub fn ready_frames(&self) -> usize {
        self.frames.len()
    }

    pub fn is_complete(&self) -> bool {
        self.frames.len() == self.total_frames
    }

    /// 指定的源帧已就绪，无需保持片头末帧。
    pub fn has_frame(&self, index: usize) -> bool {
        !self.frames.is_empty() && (self.is_complete() || index < self.frames.len())
    }

    /// 插播期间只保留基础循环的开头。每一帧只引用此前已写入的像素，可以安全释放尾页。
    pub fn retain_intro(&mut self) {
        if self.frames.len() <= RESUME_FRAMES || self.pixels.len() <= 2 * PAGE_BYTES {
            return;
        }
        self.frames.truncate(RESUME_FRAMES);
        let Some(end) = self.frames.iter().flat_map(|f| &f.spans)
            .map(|span| span.source as usize + span.bytes as usize).max() else { return };
        let last_page = (end - 1) / PAGE_BYTES;
        self.pixels.pages.truncate(last_page + 1);
        // 片头可能只跨入下一页几个字节，不能因此额外保留整整 1 MiB。
        let tail = Arc::make_mut(&mut self.pixels.pages[last_page]);
        tail.truncate(end - last_page * PAGE_BYTES);
        tail.shrink_to_fit();
    }

    fn frame(&self, index: usize) -> &Frame {
        // 极慢机器上若后续帧尚未就绪，暂时保持最后一张，绝不循环播放片头。
        let idx = if self.is_complete() {
            index % self.frames.len()
        } else {
            index.min(self.frames.len() - 1)
        };
        &self.frames[idx]
    }

    pub const fn stored_edge(&self) -> u32 {
        self.edge
    }

    pub const fn display_edge(&self) -> u32 {
        self.display_edge
    }

    /// 紧凑像素缓存实际占用字节数。
    pub fn pixel_storage_bytes(&self) -> usize {
        self.pixels.len()
    }

    fn decode_span(&self, span: &Span, mut dst: &mut [u32]) -> bool {
        let Some(mut data) = self.pixels.get(span.source, span.bytes as usize) else {
            return false;
        };
        let mut x = span.start as usize;
        while !dst.is_empty() {
            let n = dst.len().min(BLOCK - x % BLOCK);
            let (block, rest) = dst.split_at_mut(n);
            let Some(next) = block::decode(block, data) else { return false };
            data = next;
            dst = rest;
            x += n;
        }
        data.is_empty()
    }

    /// 将第 `index` 帧展开至顶向下预乘 BGRA 缓冲 `dst`。
    pub fn paint(&self, index: usize, dst: &mut [u32]) -> bool {
        if self.frames.is_empty() || dst.len() != self.area {
            return false;
        }
        dst.fill(0);
        let frame = self.frame(index);
        for span in &frame.spans {
            let x = span.start as usize;
            if !self.decode_span(span, &mut dst[x..x + span.length as usize]) {
                return false;
            }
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
        let frame = self.frame(index);
        for span in &frame.spans {
            let span_end = span.start + u32::from(span.length);
            if target >= span.start && target < span_end {
                let mut row = [0; SIDE as usize];
                return self.decode_span(span, &mut row[..span.length as usize])
                    && row[(target - span.start) as usize] >> 24 >= HIT_ALPHA;
            }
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
    load_with_preview(index, root, key, None)
}

/// 同一轮后台解码在第 6、18 帧交付逐步延长的片头，再返回完整片段。整个文件先验长度和 SHA-256。
/// 最终结果仍可能因后续帧无效而失败，调用方须撤下不完整片段。
pub fn load_with_preview(
    index: &AtlasIndex,
    root: &Path,
    key: &Request,
    preview: Option<&mut dyn FnMut(Clip)>,
) -> Option<Clip> {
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
            let result = vp9::decode(&data, entry.frames, key, preview);
            #[cfg(not(feature = "vp9"))]
            let result = decode_png(&data, entry.frames, key, preview);
            if should_uninit {
                CoUninitialize();
            }
            result
        }
    }
    #[cfg(not(windows))]
    {
        let _ = (data, preview);
        None
    }
}

#[cfg(all(windows, not(feature = "vp9")))]
unsafe fn decode_png(
    png: &[u8], frames: u32, key: &Request, preview: Option<&mut dyn FnMut(Clip)>,
) -> Option<Clip> {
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
    collect_frames(frames, key, COLUMNS, preview, |y, strip| {
        let area = WICRect {
            X: 0,
            Y: (y * edge) as i32,
            Width: width as i32,
            Height: edge as i32,
        };
        scale.CopyPixels(&area, width * 4, as_bytes_mut(strip)).ok()
    })
}

#[cfg(windows)]
fn as_bytes_mut(pixels: &mut [u32]) -> &mut [u8] {
    // SAFETY: 所有位模式都是有效 u32。独占借用只用于同一缓冲的 WIC 写入。
    unsafe { std::slice::from_raw_parts_mut(pixels.as_mut_ptr().cast(), std::mem::size_of_val(pixels)) }
}

#[cfg(windows)]
pub(super) fn collect_frames(
    frames: u32,
    key: &Request,
    columns: u32,
    mut preview: Option<&mut dyn FnMut(Clip)>,
    mut read: impl FnMut(u32, &mut [u32]) -> Option<()>,
) -> Option<Clip> {
    let edge = key.edge.min(SIDE);
    let min_alpha = if key.edge > SIDE { 1 } else { HIT_ALPHA };
    let mut strip = vec![0u32; (columns * edge * edge) as usize];
    let area = (edge * edge) as usize;
    let mut previous = vec![0; area.div_ceil(BLOCK)];
    let mut clip = Clip {
        frames: Vec::with_capacity(frames as usize),
        total_frames: frames as usize,
        pixels: Pixels::default(),
        edge,
        area,
        display_edge: key.edge,
    };
    for y in 0..frames / columns {
        read(y, &mut strip)?;
        for column in 0..columns {
            clip.frames.push(Frame::from_strip(
                &strip,
                column as usize,
                edge as usize,
                key.left,
                min_alpha,
                &mut clip.pixels,
                &mut previous,
            )?);
        }
        if matches!(clip.frames.len(), INTRO_FRAMES | BUFFERED_FRAMES) && !clip.is_complete() {
            if let Some(send) = &mut preview {
                clip.pixels.seal();
                send(clip.clone());
            }
        }
    }
    clip.pixels.seal();
    Some(clip)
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
            let mut pixels = Pixels::default();
            let frame = Frame::from_strip(&strip, 1, edge, left, HIT_ALPHA, &mut pixels, &mut []).unwrap();
            assert_eq!(frame.spans.iter().map(|s| s.length).sum::<u16>(), 2);
            let clip = Clip {
                frames: vec![frame],
                total_frames: 1,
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
    fn repeated_and_shifted_rows_share_pixels_without_changing_random_access_or_alpha() {
        let edge = 53usize; // 行边界和像素块错开
        let area = edge * edge;
        let mut previous = vec![0; area.div_ceil(BLOCK)];
        let mut frames = Vec::new();
        let mut pixels = Pixels::default();
        let mut expected = Vec::new();
        let mut strip = vec![0u32; COLUMNS as usize * area];
        for i in 0..9 {
            let mut original = vec![0; area];
            for y in 1..edge - 1 {
                let lo = if i == 3 { 6 } else { 3 };
                for x in lo..edge - 2 {
                    let p = match (i, x) {
                        (4, 17..=20) => 0,
                        (5, 7) => 0x0f00_0000,
                        (6, 29) => 0x1001_0101,
                        _ => 0xfe00_0000 | ((y * edge + x) as u32),
                    };
                    original[y * edge + x] = if p >> 24 < HIT_ALPHA { 0 } else { p };
                }
                let src = y * edge;
                let dst = (y * COLUMNS as usize + i % COLUMNS as usize) * edge;
                strip[dst..dst + edge].copy_from_slice(&original[src..src + edge]);
            }
            let frame = Frame::from_strip(
                &strip, i % COLUMNS as usize, edge, false, HIT_ALPHA, &mut pixels, &mut previous,
            ).unwrap();
            expected.push(original);
            frames.push(frame);
        }
        let clip = Clip { total_frames: frames.len(), frames, pixels, edge: edge as u32, area, display_edge: edge as u32 };
        let original_bytes = expected.iter().flatten().filter(|p| **p != 0).count() * size_of::<u32>();
        assert!(clip.pixel_storage_bytes() < original_bytes / 2);
        let mut dst = vec![u32::MAX; area];
        for i in [8, 3, 1, 4, 2, 5, 6, 7, 0, 9, 16] {
            assert!(clip.paint(i, &mut dst));
            assert_eq!(dst, expected[i % expected.len()]);
            for (pos, &p) in dst.iter().enumerate() {
                assert_eq!(
                    clip.hit_test(i, (pos % edge) as u32, (pos / edge) as u32),
                    p >> 24 >= HIT_ALPHA,
                );
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn progressive_delivery_covers_slow_decode_without_changing_any_source_frame() {
        for columns in [1, COLUMNS] {
            let key = Request::new("starlight-neko", "idle", 112, false);
            let mut previews = Vec::new();
            let full = collect_frames(30, &key, columns, Some(&mut |clip| previews.push(clip)), |row, strip| {
                strip.fill(0);
                for col in 0..columns {
                    let x = (col * 112) as usize;
                    strip[x..x + 32].fill(0xff11_2233);
                    strip[x + 10] = 0xff00_0000 + row * columns + col;
                }
                Some(())
            }).unwrap();
            assert_eq!(previews.len(), 2);
            let mut line = vec![0; 112 * 112];
            for (partial, count) in previews.iter().zip([6, 18]) {
                assert!(Arc::ptr_eq(&partial.pixels.pages[0], &full.pixels.pages[0]));
                assert_eq!(partial.frame_count(), 30);
                assert!(!partial.has_frame(count));
                for frame in 0..=count {
                    assert!(partial.paint(frame, &mut line));
                    assert_eq!(line[10], 0xff00_0000 + frame.min(count - 1) as u32);
                }
            }
            for frame in 0..60 {
                assert!(full.paint(frame, &mut line));
                assert_eq!(line[10], 0xff00_0000 + (frame % 30) as u32);
            }
        }
    }

    #[test]
    fn consecutive_offsets_across_a_page_boundary_are_not_merged() {
        let mut pixels = Pixels::default();
        let mut frame = Frame { spans: Vec::new() };
        let row = [0xff12_3456; 2 * BLOCK];
        let block_bytes = block::encode(&row[..BLOCK], &mut [0; block::MAX_BYTES]).len();
        pixels.writing = vec![0; PAGE_BYTES - block_bytes];
        frame.store_row(0, &row, &mut pixels, &mut [0; 2]);
        assert_eq!(frame.spans.len(), 2);
        assert_eq!(frame.spans[0].source as usize, PAGE_BYTES - block_bytes);
        assert_eq!(frame.spans[1].source as usize, PAGE_BYTES);
        for span in frame.spans {
            let saved = pixels.get(span.source, span.bytes as usize).unwrap();
            let mut dst = [0; BLOCK];
            assert_eq!(block::decode(&mut dst, saved), Some(&[][..]));
            assert_eq!(dst, row[..BLOCK]);
        }
    }

    #[test]
    fn duplicate_frame_is_valid_but_transparent_and_full_frames_still_fail() {
        let edge = 32;
        let mut strip = vec![0u32; COLUMNS as usize * edge * edge];
        let mut previous = vec![0; (edge * edge).div_ceil(BLOCK)];
        let mut pixels = Pixels::default();
        strip[4..12].fill(0x0100_0000);
        for _ in 0..2 {
            let f = Frame::from_strip(&strip, 0, edge, false, 1, &mut pixels, &mut previous).unwrap();
            assert_eq!(f.spans.len(), 1);
            // 两个四像素短块各占 2 字节标志、4 字节原色及 3 个单字节差值。
            assert_eq!(pixels.len(), 18);
        }
        for color in [0, 0xffff_ffff] {
            strip.fill(color);
            assert!(Frame::from_strip(&strip, 0, edge, false, 1, &mut pixels, &mut previous).is_none());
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
