//! 离屏 Direct2D + DirectWrite + WIC PNG 视觉快照导出工具。
//!
//! 无需创建 HWND 即可将任意 Tier 0 / 1 / 2 / 3 [`UiScene`] 在任意 DPI（如 100% / 150% / 200%）下
//! 渲染为预乘 BGRA WIC 位图，并直接经由 WIC `GUID_ContainerFormatPng` 编码为真实 PNG 文件，
//! 用于自动化回归测试与视觉评审。

use std::path::Path;

use crate::atlas::PortraitSet;
use crate::theme::Color;
use crate::widgets::{UiRenderOutput, UiScene};
use crate::{RenderError, RenderResult};

/// 将任意 [`UiScene`] 离屏渲染为 PNG 文件（透明背景或可选画布衬底色），并返回完整命中输出。
pub fn render_scene_to_png(
    scene: &UiScene,
    dpi: u32,
    portraits: Option<&PortraitSet>,
    backdrop_fill: Option<Color>,
    output_path: &Path,
) -> RenderResult<UiRenderOutput> {
    let (bytes, output) = render_scene_to_png_bytes(scene, dpi, portraits, backdrop_fill)?;
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| RenderError::InvalidInput(format!("failed to create snapshot dir: {e}")))?;
    }
    std::fs::write(output_path, &bytes)
        .map_err(|e| RenderError::InvalidInput(format!("failed to write PNG snapshot: {e}")))?;
    Ok(output)
}

/// 将任意 [`UiScene`] 离屏渲染为内存中的 PNG 字节流。
pub fn render_scene_to_png_bytes(
    scene: &UiScene,
    dpi: u32,
    portraits: Option<&PortraitSet>,
    backdrop_fill: Option<Color>,
) -> RenderResult<(Vec<u8>, UiRenderOutput)> {
    #[cfg(windows)]
    {
        native::render_scene_to_png_bytes(scene, dpi, portraits, backdrop_fill)
    }
    #[cfg(not(windows))]
    {
        let _ = (scene, dpi, portraits, backdrop_fill);
        Err(RenderError::UnsupportedPlatform)
    }
}

#[cfg(windows)]
mod native {
    use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
    use windows::Win32::Graphics::Imaging::{
        GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA, IWICBitmap, IWICImagingFactory,
        WICBitmapEncoderNoCache,
    };
    use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
    use windows::Win32::System::Com::{IStream, STATFLAG_NONAME, STATSTG, STREAM_SEEK_SET};

    use crate::atlas::PortraitSet;
    use crate::d2d::RenderContext;
    use crate::theme::Color;
    use crate::widgets::{render_scene, UiRenderOutput, UiScene};
    use crate::{RenderError, RenderResult};

    pub(super) fn render_scene_to_png_bytes(
        scene: &UiScene,
        dpi: u32,
        portraits: Option<&PortraitSet>,
        backdrop_fill: Option<Color>,
    ) -> RenderResult<(Vec<u8>, UiRenderOutput)> {
        let ctx = RenderContext::new()?;
        let (w_dip, h_dip) = scene.logical_size();
        let surface = ctx.create_layered_surface(w_dip, h_dip, dpi, scene.theme.polarity)?;
        let target = surface.target();

        let clear = backdrop_fill.map_or(
            D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            },
            Color::to_d2d,
        );

        let output = unsafe {
            target.BeginDraw();
            target.Clear(Some(&clear));
            let res = render_scene(&ctx, target, scene, dpi, portraits);
            let end_res = target.EndDraw(None, None);
            let output = res?;
            end_res.map_err(|e| RenderError::from_win("EndDraw(snapshot)", e))?;
            output
        };

        let bytes = encode_wic_bitmap_as_png(&ctx.wic_factory, surface.wic_bitmap())?;
        Ok((bytes, output))
    }

    fn encode_wic_bitmap_as_png(
        factory: &IWICImagingFactory,
        bitmap: &IWICBitmap,
    ) -> RenderResult<Vec<u8>> {
        // SAFETY: 使用 COM 内存流 + WIC PNG 编码器写出合法 PNG 字节，结束后全部 COM 对象由 Rust Drop 释放。
        unsafe {
            let stream: IStream = CreateStreamOnHGlobal(Default::default(), true)
                .map_err(|e| RenderError::from_win("CreateStreamOnHGlobal", e))?;
            let encoder = factory
                .CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())
                .map_err(|e| RenderError::from_win("CreateEncoder(PNG)", e))?;
            encoder
                .Initialize(&stream, WICBitmapEncoderNoCache)
                .map_err(|e| RenderError::from_win("Encoder::Initialize", e))?;

            let mut frame = None;
            encoder
                .CreateNewFrame(&mut frame, std::ptr::null_mut())
                .map_err(|e| RenderError::from_win("Encoder::CreateNewFrame", e))?;
            let frame = frame.ok_or_else(|| RenderError::WindowsApi {
                context: "Encoder::CreateNewFrame",
                detail: "returned null frame".into(),
            })?;
            frame
                .Initialize(None)
                .map_err(|e| RenderError::from_win("Frame::Initialize", e))?;

            let (mut w, mut h) = (0u32, 0u32);
            bitmap
                .GetSize(&mut w, &mut h)
                .map_err(|e| RenderError::from_win("Bitmap::GetSize", e))?;
            frame
                .SetSize(w, h)
                .map_err(|e| RenderError::from_win("Frame::SetSize", e))?;
            let mut fmt = GUID_WICPixelFormat32bppBGRA;
            frame
                .SetPixelFormat(&mut fmt)
                .map_err(|e| RenderError::from_win("Frame::SetPixelFormat", e))?;
            frame
                .WriteSource(bitmap, std::ptr::null())
                .map_err(|e| RenderError::from_win("Frame::WriteSource", e))?;
            frame
                .Commit()
                .map_err(|e| RenderError::from_win("Frame::Commit", e))?;
            encoder
                .Commit()
                .map_err(|e| RenderError::from_win("Encoder::Commit", e))?;

            let mut stat = STATSTG::default();
            stream
                .Stat(&mut stat, STATFLAG_NONAME)
                .map_err(|e| RenderError::from_win("IStream::Stat", e))?;
            let len = usize::try_from(stat.cbSize).map_err(|_| {
                RenderError::InvalidInput("encoded PNG size exceeds addressable memory".into())
            })?;
            stream
                .Seek(0, STREAM_SEEK_SET, None)
                .map_err(|e| RenderError::from_win("IStream::Seek", e))?;

            let mut bytes = vec![0u8; len];
            let mut total_read = 0usize;
            while total_read < len {
                let mut read_now = 0u32;
                let chunk = (len - total_read).min(u32::MAX as usize) as u32;
                stream
                    .Read(
                        bytes[total_read..].as_mut_ptr().cast(),
                        chunk,
                        Some(&mut read_now),
                    )
                    .ok()
                    .map_err(|e| RenderError::from_win("IStream::Read", e))?;
                if read_now == 0 {
                    break;
                }
                total_read += read_now as usize;
            }
            bytes.truncate(total_read);
            Ok(bytes)
        }
    }
}
