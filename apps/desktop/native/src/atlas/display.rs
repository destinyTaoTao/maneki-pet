//! 显示端只为高于源分辨率的窗口维护一块可复用的预乘透明缓冲区。
use super::{Clip, HIT_ALPHA, SIDE};
use windows::core::Result;
use windows::Win32::Foundation::E_INVALIDARG;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::*;

// 让持有此标记的窗口资源不能跨线程移动或共享。
struct Apartment(std::marker::PhantomData<std::rc::Rc<()>>);

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: 与下方同线程的 CoInitializeEx 成对调用，先释放 WIC 对象。
        unsafe { CoUninitialize() };
    }
}

struct Magnifier {
    scaler: IWICBitmapScaler,
    bitmap: IWICBitmap,
    _apartment: Apartment,
}

pub struct Display {
    edge: u32,
    magnifier: Option<Magnifier>,
}

impl Display {
    pub fn new(edge: u32) -> Result<Self> {
        if !(112..=1120).contains(&edge) {
            return Err(E_INVALIDARG.into());
        }
        let magnifier = if edge > SIDE {
            // SAFETY: 仅在拥有窗口的线程创建和使用。窗口换屏和关闭时由同一线程析构。
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
                let apartment = Apartment(std::marker::PhantomData);
                let factory: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
                let bitmap = factory.CreateBitmap(
                    SIDE,
                    SIDE,
                    &GUID_WICPixelFormat32bppPBGRA,
                    WICBitmapCacheOnLoad,
                )?;
                let scaler = factory.CreateBitmapScaler()?;
                scaler.Initialize(&bitmap, edge, edge, WICBitmapInterpolationModeLinear)?;
                Some(Magnifier {
                    scaler,
                    bitmap,
                    _apartment: apartment,
                })
            }
        } else {
            None
        };
        Ok(Self { edge, magnifier })
    }

    pub fn draw(&mut self, clip: &Clip, index: usize, dst: &mut [u32]) -> Result<()> {
        let edge = self.edge;
        if clip.display_edge != edge || dst.len() != (edge * edge) as usize {
            return Err(E_INVALIDARG.into());
        }
        let Some(scale) = &mut self.magnifier else {
            return clip
                .paint(index, dst)
                .then_some(())
                .ok_or(E_INVALIDARG.into());
        };
        // SAFETY: 只在 STA 持有写锁时借用位图。先核实行距、地址和容量，
        // 释放写锁后才让缩放器读取。输出是与输入不重叠的顶向下 32 位 DIB。
        unsafe {
            let lock = scale
                .bitmap
                .Lock(std::ptr::null(), WICBitmapLockWrite.0 as u32)?;
            let mut data = std::ptr::null_mut();
            let mut len = 0;
            lock.GetDataPointer(&mut len, &mut data)?;
            if data.is_null()
                || !data.cast::<u32>().is_aligned()
                || len < SIDE * SIDE * 4
                || lock.GetStride()? != SIDE * 4
            {
                return Err(E_INVALIDARG.into());
            }
            let pixels = std::slice::from_raw_parts_mut(data.cast::<u32>(), (SIDE * SIDE) as usize);
            if !clip.paint(index, pixels) {
                return Err(E_INVALIDARG.into());
            }
            drop(lock);
            let bytes = std::slice::from_raw_parts_mut(
                dst.as_mut_ptr().cast::<u8>(),
                std::mem::size_of_val(dst),
            );
            scale.scaler.CopyPixels(std::ptr::null(), edge * 4, bytes)?;
        }
        for pixel in dst {
            if *pixel >> 24 < HIT_ALPHA {
                *pixel = 0;
            }
        }
        Ok(())
    }
}
