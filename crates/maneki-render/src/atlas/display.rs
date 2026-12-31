//! 高 DPI 呈现放大器：仅为高于源分辨率（> 384 px）的桌宠画布维护一块可复用预乘缓冲。

use super::{Clip, HIT_ALPHA, SIDE};
use crate::{RenderError, RenderResult};

#[cfg(windows)]
mod native {
    use std::marker::PhantomData;
    use std::rc::Rc;

    use windows::Win32::Foundation::{RPC_E_CHANGED_MODE, S_FALSE, S_OK};
    use windows::Win32::Graphics::Imaging::*;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_APARTMENTTHREADED,
    };

    use super::{Clip, HIT_ALPHA, SIDE};
    use crate::{RenderError, RenderResult};

    struct ComScope {
        should_uninit: bool,
        _not_send: PhantomData<Rc<()>>,
    }

    impl ComScope {
        fn init_sta() -> RenderResult<Self> {
            // SAFETY: 同线程初始化 COM STA，精确核对返回码以配对反初始化。
            let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            if hr == S_OK || hr == S_FALSE {
                Ok(Self {
                    should_uninit: true,
                    _not_send: PhantomData,
                })
            } else if hr == RPC_E_CHANGED_MODE {
                Ok(Self {
                    should_uninit: false,
                    _not_send: PhantomData,
                })
            } else {
                Err(RenderError::WindowsApi {
                    context: "Display::CoInitializeEx",
                    detail: format!("HRESULT 0x{:08X}", hr.0 as u32),
                })
            }
        }
    }

    impl Drop for ComScope {
        fn drop(&mut self) {
            if self.should_uninit {
                // SAFETY: 与 `init_sta` 同线程成对释放。
                unsafe { CoUninitialize() };
            }
        }
    }

    pub(super) struct Magnifier {
        scaler: IWICBitmapScaler,
        bitmap: IWICBitmap,
        _com: ComScope,
    }

    impl Magnifier {
        pub(super) fn new(edge: u32) -> RenderResult<Self> {
            let com = ComScope::init_sta()?;
            // SAFETY: COM 已初始化，创建局部 WIC 缩放器并在当前对象 Drop 前释放。
            unsafe {
                let factory: IWICImagingFactory =
                    CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)
                        .map_err(|e| RenderError::from_win("Display::WICFactory", e))?;
                let bitmap = factory
                    .CreateBitmap(
                        SIDE,
                        SIDE,
                        &GUID_WICPixelFormat32bppPBGRA,
                        WICBitmapCacheOnLoad,
                    )
                    .map_err(|e| RenderError::from_win("Display::CreateBitmap", e))?;
                let scaler = factory
                    .CreateBitmapScaler()
                    .map_err(|e| RenderError::from_win("Display::CreateBitmapScaler", e))?;
                scaler
                    .Initialize(&bitmap, edge, edge, WICBitmapInterpolationModeLinear)
                    .map_err(|e| RenderError::from_win("Display::ScalerInit", e))?;
                Ok(Self {
                    scaler,
                    bitmap,
                    _com: com,
                })
            }
        }

        pub(super) fn draw(
            &mut self,
            edge: u32,
            clip: &Clip,
            index: usize,
            dst: &mut [u32],
        ) -> RenderResult<()> {
            // SAFETY: 写锁内严格核实行距、对齐与容量，释放写锁后再让 WIC 缩放器拷贝到不重叠输出缓冲。
            unsafe {
                let lock = self
                    .bitmap
                    .Lock(std::ptr::null(), WICBitmapLockWrite.0 as u32)
                    .map_err(|e| RenderError::from_win("Display::Lock", e))?;
                let mut data = std::ptr::null_mut();
                let mut len = 0;
                lock.GetDataPointer(&mut len, &mut data)
                    .map_err(|e| RenderError::from_win("Display::GetDataPointer", e))?;
                let stride = lock
                    .GetStride()
                    .map_err(|e| RenderError::from_win("Display::GetStride", e))?;
                if data.is_null()
                    || !data.cast::<u32>().is_aligned()
                    || len < SIDE * SIDE * 4
                    || stride != SIDE * 4
                {
                    return Err(RenderError::InvalidInput(
                        "unexpected WIC staging bitmap layout".into(),
                    ));
                }
                let pixels =
                    std::slice::from_raw_parts_mut(data.cast::<u32>(), (SIDE * SIDE) as usize);
                if !clip.paint(index, pixels) {
                    return Err(RenderError::InvalidInput(
                        "failed to paint clip frame into staging buffer".into(),
                    ));
                }
                drop(lock);
                let bytes = std::slice::from_raw_parts_mut(
                    dst.as_mut_ptr().cast::<u8>(),
                    std::mem::size_of_val(dst),
                );
                self.scaler
                    .CopyPixels(std::ptr::null(), edge * 4, bytes)
                    .map_err(|e| RenderError::from_win("Display::CopyPixels", e))?;
            }
            for pixel in dst {
                if *pixel >> 24 < HIT_ALPHA {
                    *pixel = 0;
                }
            }
            Ok(())
        }
    }
}

/// 桌宠高 DPI 帧呈现器（边长 > 384 px 时启用 WIC 实时放大，低/标准分辨率零额外内存）。
pub struct Display {
    edge: u32,
    #[cfg(windows)]
    magnifier: Option<native::Magnifier>,
}

impl Display {
    pub fn new(edge: u32) -> RenderResult<Self> {
        if !(112..=1120).contains(&edge) {
            return Err(RenderError::InvalidInput(format!(
                "display edge out of range 112..=1120: {edge}"
            )));
        }
        #[cfg(windows)]
        let magnifier = if edge > SIDE {
            Some(native::Magnifier::new(edge)?)
        } else {
            None
        };
        Ok(Self {
            edge,
            #[cfg(windows)]
            magnifier,
        })
    }

    pub const fn edge(&self) -> u32 {
        self.edge
    }

    /// 将第 `index` 帧预乘 BGRA 像素绘制到 `dst`（长度必须为 `edge * edge`）。
    pub fn draw(&mut self, clip: &Clip, index: usize, dst: &mut [u32]) -> RenderResult<()> {
        let edge = self.edge;
        if clip.display_edge() != edge || dst.len() != (edge * edge) as usize {
            return Err(RenderError::InvalidInput(
                "clip display edge or destination buffer length mismatch".into(),
            ));
        }
        #[cfg(windows)]
        if let Some(mag) = &mut self.magnifier {
            return mag.draw(edge, clip, index, dst);
        }
        clip.paint(index, dst)
            .then_some(())
            .ok_or_else(|| RenderError::InvalidInput("clip frame paint failed".into()))
    }
}
