//! 纯 Win32 透明浮层窗口（Tier 0 环境胶囊 / Tier 1 气泡 / Tier 2 星弧浮坞）与
//! Win11 DWM 浮出面板窗口（Tier 3 进度 / 用量 / 设置 / 引导，内嵌中文 IME 安全无边框 `EDIT`）。
//!
//! 关键内存纪律（见 `docs/architecture.md §10.7`）：
//! - 所有 `LayeredSurface` 与 `FlyoutSurface` 仅在窗口显示时懒创建；
//! - 窗口隐藏或关闭时**立即销毁 D2D 渲染目标与临时位图**，保证空闲显存与私有内存归零。

use maneki_render::widgets::{EditFrameRect, HitAction, PointDip};

/// 浮层与浮出面板向主循环上报的统一交互事件。
#[derive(Debug, Clone)]
pub enum SurfaceEvent {
    PointerMove(PointDip),
    PointerLeave,
    Click(PointDip),
    Wheel { delta_dip: f32 },
    KeyTab { shift: bool },
    KeyArrow { delta: i32 },
    KeyDigit(u8),
    KeyActivate,
    KeyEscape,
    EditChanged { edit_id: String, text: String },
    LightDismiss,
}

#[cfg(windows)]
pub use native::{FlyoutWindow, LayeredOverlayWindow};

#[cfg(windows)]
mod native {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender};

    use maneki_platform_win::{window_dpi, PixelPoint};
    use maneki_render::atlas::PortraitSet;
    use maneki_render::d2d::{
        apply_flyout_dwm_attributes, dip_to_px, dpi_scale, FlyoutBackdrop, FlyoutSurface,
        LayeredSurface, RenderContext,
    };
    use maneki_render::widgets::{render_scene, EditFrameRect, PointDip, UiRenderOutput, UiScene};
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F;
    use windows::Win32::Graphics::Gdi::{
        CreateFontW, DeleteObject, GetStockObject, InvalidateRect, ValidateRect, CLEARTYPE_QUALITY,
        CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, FF_SWISS, FW_NORMAL, HFONT,
        NULL_BRUSH, OUT_DEFAULT_PRECIS,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::EM_SETPASSWORDCHAR;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetKeyState, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT, VK_DOWN, VK_ESCAPE,
        VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, GetWindowTextLengthW,
        GetWindowTextW, LoadCursorW, RegisterClassExW, SendMessageW, SetWindowLongPtrW,
        SetWindowPos, SetWindowTextW, ShowWindow, UnregisterClassW, EN_CHANGE, ES_AUTOHSCROLL,
        ES_PASSWORD, GWLP_USERDATA, HWND_TOPMOST, IDC_ARROW, SWP_NOACTIVATE, SWP_NOOWNERZORDER,
        SWP_NOZORDER, SW_HIDE, SW_SHOW, SW_SHOWNOACTIVATE, WA_INACTIVE, WINDOW_EX_STYLE,
        WINDOW_STYLE, WM_ACTIVATE, WM_COMMAND, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN,
        WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY, WM_PAINT, WM_SETFONT, WNDCLASSEXW,
        WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
        WS_VISIBLE,
    };

    use super::SurfaceEvent;
    use crate::{DesktopError, DesktopResult};

    static OVERLAY_SEQ: AtomicU64 = AtomicU64::new(1);
    const WM_MOUSELEAVE: u32 = 0x02A3;

    // -----------------------------------------------------------------------
    // Tier 0 / Tier 1 / Tier 2: LayeredOverlayWindow (`WS_EX_LAYERED`)
    // -----------------------------------------------------------------------

    struct OverlayWndState {
        tx: Sender<SurfaceEvent>,
        dpi: u32,
        tracking_leave: bool,
    }

    pub struct LayeredOverlayWindow {
        hwnd: HWND,
        class_name: HSTRING,
        hinstance: HINSTANCE,
        events: Receiver<SurfaceEvent>,
        surface: Option<LayeredSurface>,
        last_output: UiRenderOutput,
        visible: bool,
        allow_activate: bool,
    }

    impl LayeredOverlayWindow {
        pub fn create(allow_activate: bool) -> DesktopResult<Self> {
            let (tx, rx) = mpsc::channel();
            unsafe {
                let hmod = GetModuleHandleW(None)
                    .map_err(|e| DesktopError::Platform(format!("GetModuleHandleW: {e}")))?;
                let hinstance = HINSTANCE(hmod.0);
                let class_name = HSTRING::from(format!(
                    "ManekiV3Layered_{}_{}",
                    std::process::id(),
                    OVERLAY_SEQ.fetch_add(1, Ordering::Relaxed)
                ));
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(overlay_wnd_proc),
                    hInstance: hinstance,
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                    ..Default::default()
                };
                if RegisterClassExW(&wc) == 0 {
                    return Err(DesktopError::Platform("RegisterClassExW(overlay)".into()));
                }
                let mut ex = WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST;
                if !allow_activate {
                    ex |= WS_EX_NOACTIVATE;
                }
                let hwnd = match CreateWindowExW(
                    ex,
                    PCWSTR::from_raw(class_name.as_ptr()),
                    w!("ManekiOverlay"),
                    WS_POPUP,
                    0,
                    0,
                    1,
                    1,
                    None,
                    None,
                    Some(hinstance),
                    None,
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = UnregisterClassW(
                            PCWSTR::from_raw(class_name.as_ptr()),
                            Some(hinstance),
                        );
                        return Err(DesktopError::Platform(format!("CreateWindowExW(overlay): {e}")));
                    }
                };
                let state = Box::new(OverlayWndState {
                    tx,
                    dpi: window_dpi(hwnd.0 as isize),
                    tracking_leave: false,
                });
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

                Ok(Self {
                    hwnd,
                    class_name,
                    hinstance,
                    events: rx,
                    surface: None,
                    last_output: UiRenderOutput::default(),
                    visible: false,
                    allow_activate,
                })
            }
        }

        pub fn raw_hwnd(&self) -> isize {
            self.hwnd.0 as isize
        }

        pub fn is_visible(&self) -> bool {
            self.visible
        }

        pub fn last_output(&self) -> &UiRenderOutput {
            &self.last_output
        }

        pub fn try_recv(&self) -> Option<SurfaceEvent> {
            self.events.try_recv().ok()
        }

        /// 懒创建分层 D2D 表面、绘制场景并提交至屏幕指定物理坐标。
        pub fn render_and_show(
            &mut self,
            ctx: &RenderContext,
            scene: &UiScene,
            screen_pos: PixelPoint,
            dpi: u32,
            portraits: Option<&PortraitSet>,
        ) -> DesktopResult<()> {
            let (w_dip, h_dip) = scene.logical_size();
            let need_new = self.surface.as_ref().map_or(true, |s| {
                (s.width_dip() - w_dip).abs() > 0.5
                    || (s.height_dip() - h_dip).abs() > 0.5
                    || s.dpi() != dpi.max(96)
            });
            if need_new {
                self.surface =
                    Some(ctx.create_layered_surface(w_dip, h_dip, dpi, scene.theme.polarity)?);
            }
            let surface = self.surface.as_ref().unwrap();
            let target = surface.target();
            let clear = D2D1_COLOR_F {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            };
            let output = unsafe {
                target.BeginDraw();
                target.Clear(Some(&clear));
                let res = render_scene(ctx, target, scene, dpi, portraits);
                let end = target.EndDraw(None, None);
                let output = res?;
                end.map_err(|e| DesktopError::Render(format!("EndDraw(overlay): {e}")))?;
                output
            };
            surface.present_to_layered_window(self.hwnd.0 as isize, screen_pos.x, screen_pos.y)?;

            // 更新窗口 DPI 供鼠标坐标换算
            unsafe {
                let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut OverlayWndState;
                if !ptr.is_null() {
                    (*ptr).dpi = dpi.max(96);
                }
                if !self.visible {
                    let _ = ShowWindow(
                        self.hwnd,
                        if self.allow_activate {
                            SW_SHOW
                        } else {
                            SW_SHOWNOACTIVATE
                        },
                    );
                }
            }
            self.last_output = output;
            self.visible = true;
            Ok(())
        }

        /// 隐藏浮层并**立即释放 D2D 渲染表面与 WIC 位图**。
        pub fn hide_and_release(&mut self) {
            if self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.visible = false;
            }
            self.surface = None;
            self.last_output = UiRenderOutput::default();
        }
    }

    impl Drop for LayeredOverlayWindow {
        fn drop(&mut self) {
            self.surface = None;
            unsafe {
                let _ = DestroyWindow(self.hwnd);
                let _ = UnregisterClassW(
                    PCWSTR::from_raw(self.class_name.as_ptr()),
                    Some(self.hinstance),
                );
            }
        }
    }

    unsafe extern "system" fn overlay_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut OverlayWndState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &mut *ptr;
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_MOUSEMOVE => {
                if !state.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    state.tracking_leave = true;
                }
                let pt = lparam_to_dip(lparam, state.dpi);
                let _ = state.tx.send(SurfaceEvent::PointerMove(pt));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                state.tracking_leave = false;
                let _ = state.tx.send(SurfaceEvent::PointerLeave);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let pt = lparam_to_dip(lparam, state.dpi);
                let _ = state.tx.send(SurfaceEvent::Click(pt));
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if dispatch_common_key(&state.tx, wparam.0 as u16) {
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_ACTIVATE => {
                if (wparam.0 & 0xFFFF) as u32 == WA_INACTIVE {
                    let _ = state.tx.send(SurfaceEvent::LightDismiss);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    // -----------------------------------------------------------------------
    // Tier 3: FlyoutWindow (`WS_POPUP | WS_EX_TOOLWINDOW` + DWM + IME EDIT)
    // -----------------------------------------------------------------------

    struct FlyoutWndState {
        tx: Sender<SurfaceEvent>,
        dpi: u32,
        edit_hwnd: HWND,
        active_edit_id: Option<String>,
        suppress_edit_change: bool,
        tracking_leave: bool,
    }

    pub struct FlyoutWindow {
        hwnd: HWND,
        class_name: HSTRING,
        hinstance: HINSTANCE,
        events: Receiver<SurfaceEvent>,
        surface: Option<FlyoutSurface>,
        edit_hwnd: HWND,
        edit_font: HFONT,
        last_output: UiRenderOutput,
        visible: bool,
        current_width_px: u32,
        current_height_px: u32,
    }

    impl FlyoutWindow {
        pub fn create() -> DesktopResult<Self> {
            let (tx, rx) = mpsc::channel();
            unsafe {
                let hmod = GetModuleHandleW(None)
                    .map_err(|e| DesktopError::Platform(format!("GetModuleHandleW: {e}")))?;
                let hinstance = HINSTANCE(hmod.0);
                let class_name = HSTRING::from(format!(
                    "ManekiV3Flyout_{}_{}",
                    std::process::id(),
                    OVERLAY_SEQ.fetch_add(1, Ordering::Relaxed)
                ));
                let wc = WNDCLASSEXW {
                    cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    lpfnWndProc: Some(flyout_wnd_proc),
                    hInstance: hinstance,
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(
                        GetStockObject(NULL_BRUSH).0,
                    ),
                    lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                    ..Default::default()
                };
                if RegisterClassExW(&wc) == 0 {
                    return Err(DesktopError::Platform("RegisterClassExW(flyout)".into()));
                }
                let hwnd = match CreateWindowExW(
                    WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
                    PCWSTR::from_raw(class_name.as_ptr()),
                    w!("小招面板"),
                    WS_POPUP,
                    0,
                    0,
                    348,
                    400,
                    None,
                    None,
                    Some(hinstance),
                    None,
                ) {
                    Ok(h) => h,
                    Err(e) => {
                        let _ = UnregisterClassW(
                            PCWSTR::from_raw(class_name.as_ptr()),
                            Some(hinstance),
                        );
                        return Err(DesktopError::Platform(format!("CreateWindowExW(flyout): {e}")));
                    }
                };

                // 单一无边框原生 Win32 EDIT 子控件（完整支持中文 IME 与剪贴板）
                let edit_hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("EDIT"),
                    w!(""),
                    WS_CHILD | WINDOW_STYLE(ES_AUTOHSCROLL as u32),
                    0,
                    0,
                    1,
                    1,
                    Some(hwnd),
                    None,
                    Some(hinstance),
                    None,
                )
                .unwrap_or(HWND(std::ptr::null_mut()));

                let edit_font = CreateFontW(
                    -15,
                    0,
                    0,
                    0,
                    FW_NORMAL.0 as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET,
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    (DEFAULT_PITCH.0 | FF_SWISS.0) as u32,
                    w!("Microsoft YaHei UI"),
                );
                if !edit_hwnd.is_invalid() && !edit_font.is_invalid() {
                    let _ = SendMessageW(
                        edit_hwnd,
                        WM_SETFONT,
                        Some(WPARAM(edit_font.0 as usize)),
                        Some(LPARAM(1)),
                    );
                }

                let state = Box::new(FlyoutWndState {
                    tx,
                    dpi: window_dpi(hwnd.0 as isize),
                    edit_hwnd,
                    active_edit_id: None,
                    suppress_edit_change: false,
                    tracking_leave: false,
                });
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

                Ok(Self {
                    hwnd,
                    class_name,
                    hinstance,
                    events: rx,
                    surface: None,
                    edit_hwnd,
                    edit_font,
                    last_output: UiRenderOutput::default(),
                    visible: false,
                    current_width_px: 348,
                    current_height_px: 400,
                })
            }
        }

        pub fn raw_hwnd(&self) -> isize {
            self.hwnd.0 as isize
        }

        pub fn is_visible(&self) -> bool {
            self.visible
        }

        pub fn last_output(&self) -> &UiRenderOutput {
            &self.last_output
        }

        pub fn try_recv(&self) -> Option<SurfaceEvent> {
            self.events.try_recv().ok()
        }

        /// 懒创建 HWND Direct2D 表面、应用 Win11 DWM 圆角/边框/Acrylic 并渲染当前浮出面板。
        pub fn render_and_show(
            &mut self,
            ctx: &RenderContext,
            scene: &UiScene,
            screen_pos: PixelPoint,
            dpi: u32,
            portraits: Option<&PortraitSet>,
            edit_text: Option<(&str, &str, bool)>,
        ) -> DesktopResult<()> {
            let effective_dpi = dpi.max(96);
            let (w_dip, h_dip) = scene.logical_size();
            let w_px = dip_to_px(w_dip, effective_dpi);
            let h_px = dip_to_px(h_dip, effective_dpi);

            let _ = apply_flyout_dwm_attributes(
                self.hwnd.0 as isize,
                &scene.theme,
                FlyoutBackdrop::TransientAcrylic,
            );

            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    screen_pos.x,
                    screen_pos.y,
                    w_px as i32,
                    h_px as i32,
                    SWP_NOOWNERZORDER | if self.visible { SWP_NOACTIVATE } else { windows::Win32::UI::WindowsAndMessaging::SET_WINDOW_POS_FLAGS(0) },
                );
                let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut FlyoutWndState;
                if !ptr.is_null() {
                    (*ptr).dpi = effective_dpi;
                }
            }

            if self.surface.is_none() {
                self.surface = Some(ctx.create_flyout_surface(
                    self.hwnd.0 as isize,
                    w_px,
                    h_px,
                    effective_dpi,
                    scene.theme.polarity,
                )?);
            } else if w_px != self.current_width_px
                || h_px != self.current_height_px
                || self.surface.as_ref().is_some_and(|s| s.dpi() != effective_dpi)
            {
                if let Some(surface) = self.surface.as_mut() {
                    surface.resize(ctx, w_px, h_px, effective_dpi, scene.theme.polarity)?;
                }
            }
            self.current_width_px = w_px;
            self.current_height_px = h_px;

            let surface = self.surface.as_ref().unwrap();
            let target = surface.target();
            let clear = scene.theme.palette.surface_flyout_opaque.to_d2d();

            let output = unsafe {
                target.BeginDraw();
                target.Clear(Some(&clear));
                let res = render_scene(ctx, target, scene, effective_dpi, portraits);
                let end = target.EndDraw(None, None);
                let output = res?;
                if end.is_err() {
                    // 设备丢失时自动释放表面以便下一帧无损重建
                    self.surface = None;
                }
                let _ = ValidateRect(Some(self.hwnd), None);
                output
            };

            self.sync_edit_child(output.edit_frames.first(), effective_dpi, edit_text);

            if !self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_SHOW);
                    let _ = InvalidateRect(Some(self.hwnd), None, false);
                }
                self.visible = true;
            }
            self.last_output = output;
            Ok(())
        }

        /// 关闭浮出面板并**立即销毁 D2D 渲染目标**（保障空闲显存与私有内存归零），同步清空原生 `EDIT`。
        pub fn close_and_release(&mut self) {
            if !self.edit_hwnd.is_invalid() {
                unsafe {
                    let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut FlyoutWndState;
                    if !ptr.is_null() {
                        (*ptr).suppress_edit_change = true;
                        (*ptr).active_edit_id = None;
                    }
                    let _ = SetWindowTextW(self.edit_hwnd, w!(""));
                    let _ = ShowWindow(self.edit_hwnd, SW_HIDE);
                    if !ptr.is_null() {
                        (*ptr).suppress_edit_change = false;
                    }
                }
            }
            if self.visible {
                unsafe {
                    let _ = ShowWindow(self.hwnd, SW_HIDE);
                }
                self.visible = false;
            }
            // 核心内存纪律：立即释放 ID2D1HwndRenderTarget
            self.surface = None;
            self.last_output = UiRenderOutput::default();
        }

        fn sync_edit_child(
            &self,
            frame: Option<&EditFrameRect>,
            dpi: u32,
            edit_text: Option<(&str, &str, bool)>,
        ) {
            if self.edit_hwnd.is_invalid() {
                return;
            }
            unsafe {
                let ptr = GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) as *mut FlyoutWndState;
                let Some(frame) = frame else {
                    if !ptr.is_null() {
                        (*ptr).active_edit_id = None;
                    }
                    let _ = ShowWindow(self.edit_hwnd, SW_HIDE);
                    return;
                };
                let scale = dpi_scale(dpi);
                let r = frame.inner_edit_rect;
                let x = (r.x * scale).round() as i32;
                let y = (r.y * scale).round() as i32;
                let w = (r.width * scale).round().max(16.0) as i32;
                let h = (r.height * scale).round().max(16.0) as i32;

                let switched_id = !ptr.is_null()
                    && (*ptr).active_edit_id.as_deref() != Some(frame.id.as_str());
                if !ptr.is_null() {
                    (*ptr).active_edit_id = Some(frame.id.clone());
                }

                // 根据眼睛开关切换密码圆点遮罩
                let show_plain = edit_text
                    .filter(|(id, _, _)| *id == frame.id)
                    .map_or(!frame.is_password, |(_, _, plain)| plain);
                let pw_char: usize = if frame.is_password && !show_plain {
                    0x2022 // '•'
                } else {
                    0
                };
                let _ = SendMessageW(
                    self.edit_hwnd,
                    EM_SETPASSWORDCHAR,
                    Some(WPARAM(pw_char)),
                    Some(LPARAM(0)),
                );

                if switched_id {
                    if let Some((_, text, _)) = edit_text.filter(|(id, _, _)| *id == frame.id) {
                        if !ptr.is_null() {
                            (*ptr).suppress_edit_change = true;
                        }
                        let wide = HSTRING::from(text);
                        let _ = SetWindowTextW(self.edit_hwnd, &wide);
                        if !ptr.is_null() {
                            (*ptr).suppress_edit_change = false;
                        }
                    }
                }

                let _ = SetWindowPos(
                    self.edit_hwnd,
                    None,
                    x,
                    y,
                    w,
                    h,
                    SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                );
                let _ = ShowWindow(self.edit_hwnd, SW_SHOW);
                if frame.focused && switched_id {
                    let _ = SetFocus(Some(self.edit_hwnd));
                }
            }
        }
    }

    impl Drop for FlyoutWindow {
        fn drop(&mut self) {
            self.surface = None;
            unsafe {
                if !self.edit_hwnd.is_invalid() {
                    let _ = DestroyWindow(self.edit_hwnd);
                }
                if !self.edit_font.is_invalid() {
                    let _ = DeleteObject(self.edit_font.into());
                }
                let _ = DestroyWindow(self.hwnd);
                let _ = UnregisterClassW(
                    PCWSTR::from_raw(self.class_name.as_ptr()),
                    Some(self.hinstance),
                );
            }
        }
    }

    unsafe extern "system" fn flyout_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut FlyoutWndState;
        if ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        if msg == WM_NCDESTROY {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr));
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let state = &mut *ptr;
        match msg {
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => {
                let _ = ValidateRect(Some(hwnd), None);
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                if !state.tracking_leave {
                    let mut tme = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let _ = TrackMouseEvent(&mut tme);
                    state.tracking_leave = true;
                }
                let pt = lparam_to_dip(lparam, state.dpi);
                let _ = state.tx.send(SurfaceEvent::PointerMove(pt));
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                state.tracking_leave = false;
                let _ = state.tx.send(SurfaceEvent::PointerLeave);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let pt = lparam_to_dip(lparam, state.dpi);
                let _ = state.tx.send(SurfaceEvent::Click(pt));
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let raw = ((wparam.0 >> 16) & 0xFFFF) as i16;
                let delta_dip = -(f32::from(raw) / 120.0) * 42.0;
                let _ = state.tx.send(SurfaceEvent::Wheel { delta_dip });
                LRESULT(0)
            }
            WM_KEYDOWN => {
                if dispatch_common_key(&state.tx, wparam.0 as u16) {
                    return LRESULT(0);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            }
            WM_COMMAND => {
                let code = ((wparam.0 >> 16) & 0xFFFF) as u32;
                let child = HWND(lparam.0 as *mut c_void);
                if code == EN_CHANGE && child == state.edit_hwnd && !state.suppress_edit_change {
                    if let Some(edit_id) = state.active_edit_id.clone() {
                        let text = read_hwnd_text(state.edit_hwnd);
                        let _ = state.tx.send(SurfaceEvent::EditChanged { edit_id, text });
                    }
                }
                LRESULT(0)
            }
            WM_ACTIVATE => {
                let active_state = (wparam.0 & 0xFFFF) as u32;
                let other_hwnd = HWND(lparam.0 as *mut c_void);
                // 焦点转到内嵌 EDIT 子控件时不触发轻关闭！
                if active_state == WA_INACTIVE && other_hwnd != state.edit_hwnd {
                    let _ = state.tx.send(SurfaceEvent::LightDismiss);
                }
                LRESULT(0)
            }
            WM_DPICHANGED => {
                state.dpi = ((wparam.0 & 0xFFFF) as u32).max(96);
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    fn lparam_to_dip(lparam: LPARAM, dpi: u32) -> PointDip {
        let px_x = (lparam.0 & 0xFFFF) as i16 as f32;
        let px_y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        let scale = dpi_scale(dpi);
        PointDip {
            x: px_x / scale,
            y: px_y / scale,
        }
    }

    unsafe fn dispatch_common_key(tx: &Sender<SurfaceEvent>, vk: u16) -> bool {
        if vk == VK_ESCAPE.0 {
            let _ = tx.send(SurfaceEvent::KeyEscape);
            return true;
        }
        if vk == VK_TAB.0 {
            let shift = GetKeyState(VK_SHIFT.0 as i32) < 0;
            let _ = tx.send(SurfaceEvent::KeyTab { shift });
            return true;
        }
        if vk == VK_LEFT.0 || vk == VK_UP.0 {
            let _ = tx.send(SurfaceEvent::KeyArrow { delta: -1 });
            return true;
        }
        if vk == VK_RIGHT.0 || vk == VK_DOWN.0 {
            let _ = tx.send(SurfaceEvent::KeyArrow { delta: 1 });
            return true;
        }
        if vk == VK_RETURN.0 || vk == VK_SPACE.0 {
            let _ = tx.send(SurfaceEvent::KeyActivate);
            return true;
        }
        if (b'1' as u16..=b'5' as u16).contains(&vk) {
            let _ = tx.send(SurfaceEvent::KeyDigit((vk - b'0' as u16) as u8));
            return true;
        }
        false
    }

    unsafe fn read_hwnd_text(hwnd: HWND) -> String {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; (len as usize) + 1];
        let written = GetWindowTextW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..written as usize])
    }

    #[allow(dead_code)]
    fn _ensure_colorref_used() {
        let _ = COLORREF(0);
        let _ = ES_PASSWORD;
        let _ = WS_VISIBLE;
    }
}

/// 供主循环根据 `HitAction` 在无窗口环境下也保持类型引用干净。
pub fn describe_edit_frame(frame: &EditFrameRect) -> (&str, bool) {
    (&frame.id, frame.is_password)
}

pub fn is_close_action(action: &HitAction) -> bool {
    matches!(action, HitAction::Close)
}
