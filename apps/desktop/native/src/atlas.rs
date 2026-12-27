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

const SIDE: u32 = 384;
const COLUMNS: u32 = 3;
const REPARSE: u32 = 0x400;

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
    INDEX.get_or_init(|| {
        serde_json::from_str(include_str!("../target/native-index.json"))
            .expect("构建期图集索引无效")
    })
}

fn read_verified(root: &Path, key: &Request, entry: &Entry) -> Option<Vec<u8>> {
    let path = root.join(format!("{}.{}.png", key.character, key.clip));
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
    let mut png = Vec::with_capacity(entry.bytes as usize);
    file.take(entry.bytes + 1).read_to_end(&mut png).ok()?;
    if png.len() as u64 != entry.bytes {
        return None;
    }
    let mut digest = [0u8; 32];
    // SAFETY: 系统 SHA-256 伪句柄，无密钥。输入和输出在同步调用期间有效。
    unsafe {
        BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, &png, &mut digest)
            .ok()
            .ok()?
    };
    let hex = digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    (hex == entry.sha256).then_some(png)
}

// 每个有内容的扫描行只存首尾之间的像素。洞仍保留，画面与鼠标命中共用同一份 alpha。
struct Span {
    start: u32,
    length: u16,
}

struct Frame {
    spans: Vec<Span>,
    pixels: Vec<u32>,
}

impl Frame {
    fn from_strip(strip: &[u32], column: usize, edge: usize, left: bool) -> Option<Self> {
        let mut spans = Vec::with_capacity(edge);
        let mut pixels = Vec::new();
        for (y, line) in strip.chunks_exact(edge * COLUMNS as usize).enumerate() {
            let line = &line[column * edge..(column + 1) * edge];
            let visible = |p: &u32| p >> 24 >= 16;
            let Some(first) = line.iter().position(visible) else {
                continue;
            };
            let end = line.iter().rposition(visible)? + 1;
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
        if pixels.is_empty() || pixels.len() == edge * edge {
            return None;
        }
        for pixel in &mut pixels {
            if *pixel >> 24 < 16 {
                *pixel = 0;
            }
        }
        pixels.shrink_to_fit();
        Some(Self { spans, pixels })
    }
}

pub struct Clip {
    frames: Vec<Frame>,
    area: usize,
}

impl Clip {
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    pub fn paint(&self, index: usize, dst: &mut [u32]) -> bool {
        if dst.len() != self.area {
            return false;
        }
        dst.fill(0);
        let frame = &self.frames[index % self.frames.len()];
        let mut src = frame.pixels.as_slice();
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
    let png = read_verified(root, key, entry)?;
    // SAFETY: 每个解码任务在自己的 MTA 线程上完成，所有 WIC 对象均先于字节和 COM 释放。
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let result = decode(&png, entry.frames, key);
        CoUninitialize();
        result
    }
}

unsafe fn decode(png: &[u8], frames: u32, key: &Request) -> Option<Clip> {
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
    let (edge, width) = (key.edge, COLUMNS * key.edge);
    scale
        .Initialize(&convert, width, rows * edge, WICBitmapInterpolationModeFant)
        .ok()?;
    let mut strip = vec![0u32; (width * edge) as usize];
    let mut result = Vec::with_capacity(frames as usize);
    for y in 0..rows {
        let area = WICRect {
            X: 0,
            Y: (y * edge) as i32,
            Width: width as i32,
            Height: edge as i32,
        };
        // SAFETY: strip 是有效、独占的 u32 缓冲，字节视图只用于此次写入。
        let bytes =
            std::slice::from_raw_parts_mut(strip.as_mut_ptr().cast::<u8>(), strip.len() * 4);
        scale.CopyPixels(&area, width * 4, bytes).ok()?;
        for column in 0..COLUMNS {
            result.push(Frame::from_strip(
                &strip,
                column as usize,
                edge as usize,
                key.left,
            )?);
        }
    }
    Some(Clip {
        frames: result,
        area: (edge * edge) as usize,
    })
}
