//! WIC PNG 角色头像加载器与预乘 BGRA 缓存（用于「设置 → 形象」与「初次引导卡」）。
//!
//! 直接解码 `starlight.png` / `monkey.png` / `dragon.png` 为 `32bppPBGRA` 并用
//! `WICBitmapInterpolationModeFant` 缩放到目标物理像素边长（48/64 dip × DPI），
//! 避免运行时保留超大原图，并严格拒绝符号链接/重解析点与超限文件。

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::Path;

use crate::theme::{CharacterThemeId, ALL_CHARACTER_THEMES};
use crate::{RenderError, RenderResult};

/// 单个头像文件最大允许读取字节数（4 MiB）。
pub const MAX_PORTRAIT_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// 头像目标边长安全上限（像素）。
pub const MAX_PORTRAIT_EDGE_PX: u32 = 512;

/// 已解码且按目标物理尺寸缩放的预乘 BGRA 头像。
#[derive(Debug, Clone)]
pub struct DecodedPortrait {
    pub width: u32,
    pub height: u32,
    /// 紧致顶向下 32-bit `PBGRA` 像素字节（`stride == width * 4`）。
    pub pixels_pbgra: Vec<u8>,
}

impl DecodedPortrait {
    pub const fn stride(&self) -> u32 {
        self.width * 4
    }

    /// 上传至指定 Direct2D `ID2D1RenderTarget` 创建 `ID2D1Bitmap`。
    #[cfg(windows)]
    pub fn to_d2d_bitmap(
        &self,
        target: &windows::Win32::Graphics::Direct2D::ID2D1RenderTarget,
    ) -> RenderResult<windows::Win32::Graphics::Direct2D::ID2D1Bitmap> {
        use windows::Win32::Graphics::Direct2D::Common::{
            D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U,
        };
        use windows::Win32::Graphics::Direct2D::D2D1_BITMAP_PROPERTIES;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;

        let props = D2D1_BITMAP_PROPERTIES {
            pixelFormat: D2D1_PIXEL_FORMAT {
                format: DXGI_FORMAT_B8G8R8A8_UNORM,
                alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED,
            },
            dpiX: 96.0,
            dpiY: 96.0,
        };
        // SAFETY: `pixels_pbgra` 长度与 `(width, height, stride)` 严格匹配且在调用期间有效。
        unsafe {
            target
                .CreateBitmap(
                    D2D_SIZE_U {
                        width: self.width,
                        height: self.height,
                    },
                    Some(self.pixels_pbgra.as_ptr().cast()),
                    self.stride(),
                    &props,
                )
                .map_err(|e| RenderError::from_win("CreateBitmap(portrait)", e))
        }
    }
}

/// 从内存 PNG 字节经 WIC 解码并缩放为 `target_edge_px × target_edge_px` 预乘 BGRA。
pub fn decode_portrait_png(png_bytes: &[u8], target_edge_px: u32) -> RenderResult<DecodedPortrait> {
    if png_bytes.is_empty() || png_bytes.len() as u64 > MAX_PORTRAIT_FILE_BYTES {
        return Err(RenderError::InvalidInput(
            "portrait PNG byte length is empty or exceeds limit".into(),
        ));
    }
    if !(16..=MAX_PORTRAIT_EDGE_PX).contains(&target_edge_px) {
        return Err(RenderError::InvalidInput(format!(
            "portrait target edge out of range 16..={MAX_PORTRAIT_EDGE_PX}: {target_edge_px}"
        )));
    }
    #[cfg(windows)]
    {
        native::decode_png_wic(png_bytes, target_edge_px)
    }
    #[cfg(not(windows))]
    {
        let _ = (png_bytes, target_edge_px);
        Err(RenderError::UnsupportedPlatform)
    }
}

/// 从磁盘 PNG 文件安全加载并解码头像（拒绝重解析点与超限文件）。
pub fn load_portrait_file(path: &Path, target_edge_px: u32) -> RenderResult<DecodedPortrait> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        let meta = fs::symlink_metadata(path)
            .map_err(|e| RenderError::InvalidInput(format!("portrait unreadable: {e}")))?;
        if meta.file_attributes() & REPARSE_POINT != 0 || !meta.is_file() {
            return Err(RenderError::InvalidInput(
                "portrait path must be a regular non-reparse file".into(),
            ));
        }
        if meta.len() == 0 || meta.len() > MAX_PORTRAIT_FILE_BYTES {
            return Err(RenderError::InvalidInput(
                "portrait file size out of safe bounds".into(),
            ));
        }
    }
    let file = File::open(path)
        .map_err(|e| RenderError::InvalidInput(format!("failed to open portrait: {e}")))?;
    let mut bytes = Vec::new();
    file.take(MAX_PORTRAIT_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| RenderError::InvalidInput(format!("failed to read portrait: {e}")))?;
    decode_portrait_png(&bytes, target_edge_px)
}

/// 内存头像缓存（按角色与目标物理尺寸索引，供设置与引导页零重复解码复用）。
#[derive(Debug, Default, Clone)]
pub struct PortraitSet {
    entries: HashMap<(CharacterThemeId, u32), DecodedPortrait>,
}

impl PortraitSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// 从 `variants` 目录批量加载全部 3 位角色的头像（存在即加载，缺失不阻塞其余角色）。
    pub fn load_from_variants_dir(variants_dir: &Path, target_edge_px: u32) -> Self {
        let mut set = Self::new();
        for &character in ALL_CHARACTER_THEMES {
            let path = variants_dir.join(character.portrait_filename());
            if let Ok(decoded) = load_portrait_file(&path, target_edge_px) {
                set.insert(character, decoded);
            }
        }
        set
    }

    pub fn insert(&mut self, character: CharacterThemeId, portrait: DecodedPortrait) {
        self.entries
            .insert((character, portrait.width), portrait);
    }

    /// 获取最匹配目标物理尺寸的角色头像（优先精确尺寸，回退任意已缓存尺寸）。
    pub fn get(&self, character: CharacterThemeId, preferred_edge_px: u32) -> Option<&DecodedPortrait> {
        if let Some(exact) = self.entries.get(&(character, preferred_edge_px)) {
            return Some(exact);
        }
        self.entries
            .iter()
            .find(|((c, _), _)| *c == character)
            .map(|(_, p)| p)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

#[cfg(windows)]
mod native {
    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };

    use super::DecodedPortrait;
    use crate::{RenderError, RenderResult};

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                // SAFETY: 与 `CoInitializeEx` 成对反初始化。
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(super) fn decode_png_wic(
        png_bytes: &[u8],
        target_edge_px: u32,
    ) -> RenderResult<DecodedPortrait> {
        // SAFETY: 同线程安全初始化 COM，所有 WIC COM 对象在 `_com` 释放前析构。
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let should_uninit = if hr == S_OK || hr == S_FALSE {
            true
        } else if hr == RPC_E_CHANGED_MODE {
            false
        } else {
            return Err(RenderError::WindowsApi {
                context: "portrait::CoInitializeEx",
                detail: format!("HRESULT 0x{:08X}", hr.0 as u32),
            });
        };
        let _com = ComGuard(should_uninit);

        unsafe {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                    .map_err(|e| RenderError::from_win("portrait::WICFactory", e))?;
            let stream = factory
                .CreateStream()
                .map_err(|e| RenderError::from_win("portrait::CreateStream", e))?;
            stream
                .InitializeFromMemory(png_bytes)
                .map_err(|e| RenderError::from_win("portrait::InitializeFromMemory", e))?;
            let decoder = factory
                .CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)
                .map_err(|e| RenderError::from_win("portrait::CreateDecoderFromStream", e))?;
            let frame = decoder
                .GetFrame(0)
                .map_err(|e| RenderError::from_win("portrait::GetFrame", e))?;
            let converter = factory
                .CreateFormatConverter()
                .map_err(|e| RenderError::from_win("portrait::CreateFormatConverter", e))?;
            converter
                .Initialize(
                    &frame,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapDitherTypeNone,
                    None,
                    0.0,
                    WICBitmapPaletteTypeCustom,
                )
                .map_err(|e| RenderError::from_win("portrait::ConverterInit", e))?;
            let scaler = factory
                .CreateBitmapScaler()
                .map_err(|e| RenderError::from_win("portrait::CreateBitmapScaler", e))?;
            scaler
                .Initialize(
                    &converter,
                    target_edge_px,
                    target_edge_px,
                    WICBitmapInterpolationModeFant,
                )
                .map_err(|e| RenderError::from_win("portrait::ScalerInit", e))?;

            let stride = target_edge_px * 4;
            let mut pixels_pbgra = vec![0u8; (stride * target_edge_px) as usize];
            scaler
                .CopyPixels(std::ptr::null(), stride, &mut pixels_pbgra)
                .map_err(|e| RenderError::from_win("portrait::CopyPixels", e))?;

            Ok(DecodedPortrait {
                width: target_edge_px,
                height: target_edge_px,
                pixels_pbgra,
            })
        }
    }
}
