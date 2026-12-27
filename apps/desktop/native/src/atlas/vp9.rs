use super::*;
use std::ffi::c_void;
use std::ptr::{self, NonNull};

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
        // SAFETY: 句柄仅由 open 成功返回，无共享或跨线程转移。
        unsafe { maneki_vp9_close(self.0.as_ptr()) };
    }
}

fn packet<'a>(data: &mut &'a [u8]) -> Option<(&'a [u8], &'a [u8])> {
    let header = data.get(..8)?;
    let color = u32::from_le_bytes(header[..4].try_into().ok()?) as usize;
    let mask = u32::from_le_bytes(header[4..].try_into().ok()?) as usize;
    if !(1..=1024 * 1024).contains(&color) || !(1..=1024 * 1024).contains(&mask) {
        return None;
    }
    let end = 8 + color + mask;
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
            // SAFETY: 解码器按 384 行、每行 384 个 u32 写入列内，跨行步长为 3*384。
            // 两个输入片段在调用期间有效，长度已限制，解码器不保留目标地址。
            if unsafe {
                maneki_vp9_write(
                    self.0.as_ptr(),
                    color.as_ptr(),
                    color.len() as u32,
                    mask.as_ptr(),
                    mask.len() as u32,
                    dst.as_mut_ptr(),
                    stride,
                )
            } != 1
            {
                return None;
            }
        }
        Some(())
    }
}

// SAFETY: 调用者已初始化 COM。每次只展开三帧，与图集回退使用同一种缩放和命中规则。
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
        .Initialize(
            &bitmap,
            COLUMNS * edge,
            edge,
            WICBitmapInterpolationModeFant,
        )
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

#[test]
fn truncated_empty_or_oversize_frame_is_rejected_before_ffi() {
    assert!(packet(&mut &[][..]).is_none());
    assert!(packet(&mut &[0u8; 8][..]).is_none());
    assert!(packet(&mut &[255u8; 8][..]).is_none());
    let data = [2, 0, 0, 0, 1, 0, 0, 0, 9, 8, 7, 6];
    assert!(packet(&mut &data[..10]).is_none());
    let mut slice = &data[..];
    assert_eq!(packet(&mut slice), Some((&[9, 8][..], &[7][..])));
    assert_eq!(slice, &[6]);
}
