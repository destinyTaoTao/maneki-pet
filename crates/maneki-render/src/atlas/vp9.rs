//! 静态 `libvpx 1.17.0` 双流 VP9+Alpha 解码 FFI 封装（仅 `feature = "vp9"` 启用）。

use std::ffi::c_void;
use std::ptr::{self, NonNull};

use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

use super::{collect_frames, Clip, Request, COLUMNS, SIDE};

extern "C" {
    fn maneki_vp9_open() -> *mut c_void;
    fn maneki_vp9_close(handle: *mut c_void);
    fn maneki_vp9_write(
        handle: *mut c_void,
        color: *const u8,
        color_len: u32,
        mask: *const u8,
        mask_len: u32,
        dst: *mut u32,
        stride: u32,
    ) -> i32;
}

struct Decoder(NonNull<c_void>);

impl Drop for Decoder {
    fn drop(&mut self) {
        // SAFETY: 句柄仅由 `maneki_vp9_open` 成功返回，单线程独占且仅释放一次。
        unsafe { maneki_vp9_close(self.0.as_ptr()) };
    }
}

/// 解析单个 VP9 彩色+透明双包载荷，严格校验长度上限（1 B ..= 1 MiB）防止越界进入 FFI。
pub(crate) fn packet<'a>(data: &mut &'a [u8]) -> Option<(&'a [u8], &'a [u8])> {
    let header = data.get(..8)?;
    let color = u32::from_le_bytes(header[..4].try_into().ok()?) as usize;
    let mask = u32::from_le_bytes(header[4..].try_into().ok()?) as usize;
    if !(1..=1024 * 1024).contains(&color) || !(1..=1024 * 1024).contains(&mask) {
        return None;
    }
    let end = 8usize.checked_add(color)?.checked_add(mask)?;
    let pair = (data.get(8..8 + color)?, data.get(8 + color..end)?);
    *data = &data[end..];
    Some(pair)
}

impl Decoder {
    fn strip(&self, data: &mut &[u8], pixels: &mut [u32]) -> Option<()> {
        let stride = SIDE * COLUMNS;
        if pixels.len() != (stride * SIDE) as usize {
            return None;
        }
        for column in 0..COLUMNS {
            let (color, mask) = packet(data)?;
            let dst = &mut pixels[(column * SIDE) as usize..];
            // SAFETY: 解码器按 384 行、每行 384 个 u32 写入列内，跨行步长为 3*384；
            // 两段输入均在调用期有效且长度已做上限检验，C 侧不保留指针。
            let ok = unsafe {
                maneki_vp9_write(
                    self.0.as_ptr(),
                    color.as_ptr(),
                    color.len() as u32,
                    mask.as_ptr(),
                    mask.len() as u32,
                    dst.as_mut_ptr(),
                    stride,
                )
            };
            if ok != 1 {
                return None;
            }
        }
        Some(())
    }
}

/// 解码完整 VP9 动作片段，每次仅展开 3 帧带并通过 WIC Fant 缩放至目标尺寸。
///
/// # Safety
/// 调用方必须在当前线程已初始化 COM。
pub(super) unsafe fn decode(mut data: &[u8], count: u32, key: &Request) -> Option<Clip> {
    let decoder = Decoder(NonNull::new(maneki_vp9_open())?);
    let factory: IWICImagingFactory =
        CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER).ok()?;
    let edge = key.edge.min(SIDE);
    let stride = SIDE * COLUMNS;
    let bitmap = factory
        .CreateBitmap(
            stride,
            SIDE,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapCacheOnLoad,
        )
        .ok()?;
    let scale = factory.CreateBitmapScaler().ok()?;
    scale
        .Initialize(&bitmap, COLUMNS * edge, edge, WICBitmapInterpolationModeFant)
        .ok()?;
    let output = collect_frames(count, key, |_, dst| {
        let lock = bitmap.Lock(ptr::null(), WICBitmapLockWrite.0 as u32).ok()?;
        let mut buffer = ptr::null_mut();
        let mut size = 0;
        lock.GetDataPointer(&mut size, &mut buffer).ok()?;
        if buffer.is_null()
            || !buffer.cast::<u32>().is_aligned()
            || lock.GetStride().ok()? != stride * 4
            || size < stride * SIDE * 4
        {
            return None;
        }
        let pixels = std::slice::from_raw_parts_mut(buffer.cast::<u32>(), (SIDE * stride) as usize);
        decoder.strip(&mut data, pixels)?;
        drop(lock);
        scale.CopyPixels(ptr::null(), COLUMNS * edge * 4, dst).ok()
    })?;
    data.is_empty().then_some(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_empty_or_oversize_packet_rejected_before_ffi() {
        assert!(packet(&mut &[][..]).is_none());
        assert!(packet(&mut &[0u8; 8][..]).is_none());
        assert!(packet(&mut &[255u8; 8][..]).is_none());
        let data = [2, 0, 0, 0, 1, 0, 0, 0, 9, 8, 7, 6];
        assert!(packet(&mut &data[..10]).is_none());
        let mut slice = &data[..];
        assert_eq!(packet(&mut slice), Some((&[9, 8][..], &[7][..])));
        assert_eq!(slice, &[6]);
    }
}
