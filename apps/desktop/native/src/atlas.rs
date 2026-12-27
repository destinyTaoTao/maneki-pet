//! 原生图集是构建产物。只从编译进当前二进制的白名单查找，绝不接受媒体路径。
use serde::Deserialize;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::os::windows::fs::MetadataExt;
use std::path::Path;
use std::sync::OnceLock;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
use windows::Win32::System::Com::*;

mod display;
#[cfg(feature = "vp9")]
mod vp9;
#[cfg(feature = "vp9")]
use vp9::decode;
#[cfg(feature = "vp9")]
const INDEX_RAW: &str = include_str!("../target/vp9-index.json");
#[cfg(not(feature = "vp9"))]
const INDEX_RAW: &str = include_str!("../target/native-index.json");
const EXTENSION: &str = if cfg!(feature = "vp9") { "vp9" } else { "png" };
#[cfg(test)]
const TEST_ROOT: &str = if cfg!(feature = "vp9") {
    "target/vp9"
} else {
    "target/atlas"
};
pub use display::Display;

const SIDE: u32 = 384;
const COLUMNS: u32 = 3;
const REPARSE: u32 = 0x400;
const HIT_ALPHA: u32 = 16;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub character: String,
    pub clip: String,
    pub edge: u32,
    pub left: bool,
}

impl Request {
    pub fn new(character: &str, clip: &str, edge: u32, left: bool) -> Self {
        Self {
            character: character.into(),
            clip: clip.into(),
            edge,
            left,
        }
    }
}

#[derive(Deserialize)]
struct Entry {
    frames: u32,
    bytes: u64,
    sha256: String,
}

type Index = BTreeMap<String, BTreeMap<String, Entry>>;

fn index() -> &'static Index {
    static INDEX: OnceLock<Index> = OnceLock::new();
    INDEX.get_or_init(|| serde_json::from_str(INDEX_RAW).expect("构建期图集索引无效"))
}

fn read_verified(root: &Path, key: &Request, entry: &Entry, extension: &str) -> Option<Vec<u8>> {
    let path = root.join(format!("{}.{}.{extension}", key.character, key.clip));
    if fs::symlink_metadata(root).ok()?.file_attributes() & REPARSE != 0
        || fs::symlink_metadata(&path).ok()?.file_attributes() & REPARSE != 0
    {
        return None;
    }
    let file = File::open(path).ok()?;
    let info = file.metadata().ok()?;
    if !info.is_file() || info.len() != entry.bytes || entry.bytes > 20 * 1024 * 1024 {
        return None;
    }
    let mut bytes = Vec::with_capacity(entry.bytes as usize);
    file.take(entry.bytes + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 != entry.bytes {
        return None;
    }
    let mut digest = [0u8; 32];
    // SAFETY: 系统 SHA-256 伪句柄，无密钥。输入和输出在同步调用期间有效。
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &bytes, &mut digest)
            .ok()
            .ok()?
    };
    let hex = digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    (hex == entry.sha256).then_some(bytes)
}

// 只存每行有内容的连续区间。长尾巴、星光与身体之间的透明区不占像素缓存。
struct Span {
    start: u32,
    length: u16,
}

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

pub struct Clip {
    frames: Vec<Frame>,
    pixels: Vec<u32>,
    area: usize,
    display_edge: u32,
}

#[test]
fn high_dpi_only_magnifies_the_presented_frame() {
    let request = Request::new("starlight-neko", "idle", 1120, false);
    let clip = load(Path::new(TEST_ROOT), &request).unwrap();
    assert!(clip.area <= (SIDE * SIDE) as usize);
    assert!(clip.pixels.len() * 4 < 20 * 1024 * 1024);
    let mut display = Display::new(request.edge).unwrap();
    let mut dst = vec![0; 1120 * 1120];
    display.draw(&clip, 0, &mut dst).unwrap();
    assert_eq!(dst[0], 0);
    assert!(dst[560 * 1120 + 560] >> 24 > 240);
    assert!(dst.iter().any(|&p| (HIT_ALPHA..=200).contains(&(p >> 24))));
    assert!(dst.iter().all(|&p| p == 0 || p >> 24 >= HIT_ALPHA));
    let first = dst.clone();
    display.draw(&clip, 27, &mut dst).unwrap();
    assert_ne!(dst, first);
    display.draw(&clip, 108, &mut dst).unwrap();
    assert_eq!(dst, first);
    assert!(Display::new(672)
        .unwrap()
        .draw(&clip, 0, &mut vec![0; 672 * 672])
        .is_err());
}

#[test]
fn large_transparent_gaps_are_not_backed_by_pixel_storage() {
    let edge = 64;
    let mut strip = vec![0; edge * edge * COLUMNS as usize];
    let base = 3 * edge * COLUMNS as usize + edge;
    strip[base + 5] = 0xff000012;
    strip[base + 33] = 0x0f010101; // 低于命中阈值
    strip[base + 59] = 0x10101010;
    for left in [false, true] {
        let mut pixels = vec![];
        let frame = Frame::from_strip(&strip, 1, edge, left, HIT_ALPHA, &mut pixels).unwrap();
        assert_eq!(frame.spans.iter().map(|s| s.length).sum::<u16>(), 2);
        let clip = Clip {
            frames: vec![frame],
            area: edge * edge,
            display_edge: edge as u32,
            pixels,
        };
        let mut dst = vec![u32::MAX; edge * edge];
        assert!(clip.paint(0, &mut dst));
        let at = |x| 3 * edge + if left { edge - 1 - x } else { x };
        assert_eq!(dst[at(5)], 0xff000012);
        assert_eq!(dst[at(59)], 0x10101010);
        assert_eq!(dst.iter().filter(|&&v| v != 0).count(), 2);
    }
}

impl Clip {
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// 展开缓存中的图像。超过原始分辨率时，显示端通过 Display::draw 放大当前帧。
    pub fn paint(&self, index: usize, dst: &mut [u32]) -> bool {
        if dst.len() != self.area {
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
}

pub fn load(root: &Path, key: &Request) -> Option<Clip> {
    let entry = index().get(&key.character)?.get(&key.clip)?;
    if !(112..=1120).contains(&key.edge)
        || !(3..=120).contains(&entry.frames)
        || entry.frames % COLUMNS != 0
    {
        return None;
    }
    let data = read_verified(root, key, entry, EXTENSION)?;
    // SAFETY: 每个解码任务在自己的 MTA 线程上完成，所有 WIC 对象均先于字节和 COM 释放。
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let result = decode(&data, entry.frames, key);
        CoUninitialize();
        result
    }
}

#[cfg(not(feature = "vp9"))]
use self::decode_png as decode;

#[cfg(any(test, not(feature = "vp9")))]
unsafe fn decode_png(png: &[u8], frames: u32, key: &Request) -> Option<Clip> {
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
    // 放大时保留半透明边缘参与插值，在最终显示尺寸上判定穿透。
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

fn collect_frames(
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
        // SAFETY: strip 是有效、独占的 u32 缓冲，字节视图仅用于本次写入。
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
        area: (edge * edge) as usize,
        display_edge: key.edge,
    })
}

#[cfg(all(test, feature = "vp9"))]
#[test]
fn all_frames_match_the_lossless_reference() {
    let reference: Index = serde_json::from_slice(
        &fs::read("target/native-index.json").expect("请先运行 prepare-native.mjs 生成无损对照组"),
    )
    .unwrap();
    let mut expected = vec![0; (SIDE * SIDE) as usize];
    let mut actual = expected.clone();
    let mut total = 0;
    let mut worst = 0.0_f64;
    let mut max_alpha = 0;
    assert_eq!(reference.len(), index().len());
    for (name, clips) in index() {
        assert_eq!(reference[name].len(), clips.len());
        for (id, entry) in clips {
            let key = Request::new(name, id, SIDE, false);
            let original = &reference[name][id];
            assert_eq!(original.frames, entry.frames);
            let png = read_verified(Path::new("target/atlas"), &key, original, "png").unwrap();
            // SAFETY: 对照组使用与生产加载器相同的线程内 WIC 生命周期。
            let baseline = unsafe {
                CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                let clip = decode_png(&png, original.frames, &key);
                CoUninitialize();
                clip.unwrap()
            };
            let candidate = load(Path::new(TEST_ROOT), &key).unwrap();
            for frame in 0..entry.frames as usize {
                total += 1;
                assert!(baseline.paint(frame, &mut expected));
                assert!(candidate.paint(frame, &mut actual));
                let (mut count, mut difference, mut hits) = (0, 0_u64, 0);
                for (&p, &q) in expected.iter().zip(&actual) {
                    if p | q == 0 {
                        continue;
                    }
                    count += 1;
                    hits += u32::from((p == 0) != (q == 0));
                    max_alpha = max_alpha.max((p >> 24).abs_diff(q >> 24));
                    for shift in [0, 8, 16] {
                        difference += ((p >> shift) as u8).abs_diff((q >> shift) as u8) as u64;
                    }
                }
                let mean = difference as f64 / (3. * count as f64);
                worst = worst.max(mean);
                assert!(hits == 0 && max_alpha <= 1 && mean < 2.0,
                    "{name}.{id} frame {frame}: hit diff {hits}, max alpha diff {max_alpha}, mean RGB diff {mean}");
            }
        }
    }
    println!(
        "{total} frames, worst visible RGB MAE {worst:.5}, maximum alpha difference {max_alpha}"
    );
}
