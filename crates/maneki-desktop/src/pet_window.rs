//! 纯 Win32 分层桌宠主窗（`WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`）。
//!
//! - 精确透明轮廓命中（`WM_NCHITTEST`：`alpha >= HIT_ALPHA` 返回 `HTCLIENT`，其余透明区域返回 `HTTRANSPARENT` 穿透）；
//! - 优先从已校验 `vp9/`（启用 `feature = "vp9"`）或 `atlas/` 异步解码稀疏动作片段；
//! - 若开发环境未携带预编译动作包，自动降级为 WIC 预乘头像（`starlight.png` / `monkey.png` / `dragon.png`），保证零黑块、完整透明轮廓。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use maneki_render::atlas::{
    load_with_index, AtlasIndex, Clip, DecodedPortrait, Display, PortraitSet, Request,
    ACTIVE_ATLAS_EXTENSION, HIT_ALPHA,
};
use maneki_render::theme::CharacterThemeId;

use crate::motion_engine::{frame_at, PetPoint, TravelLeg};
use crate::{DesktopError, DesktopResult};

/// 桌宠基础循环与单次动作异步解码调度器（同一时刻最多 1 个后台解码线程）。
pub struct PetClipPlayer {
    atlas_root: Option<PathBuf>,
    atlas_index: Option<AtlasIndex>,
    home: Request,
    idle: Option<Clip>,
    active: Option<ActiveClip>,
    wanted: Option<WantedClip>,
    loading: Option<(Request, JoinHandle<Option<Clip>>)>,
    since: Instant,
    painted_frame: Option<u64>,
    reduced_motion: bool,
}

struct ActiveClip {
    clip: Clip,
    leg: Option<TravelLeg>,
}

struct WantedClip {
    base: bool,
    key: Request,
    leg: Option<TravelLeg>,
}

impl PetClipPlayer {
    pub fn new(
        atlas_root: Option<PathBuf>,
        character: &str,
        edge: u32,
        reduced_motion: bool,
    ) -> Self {
        let index_file = if ACTIVE_ATLAS_EXTENSION == "vp9" {
            "vp9-index.json"
        } else {
            "native-index.json"
        };
        let atlas_index = atlas_root
            .as_deref()
            .and_then(|dir| AtlasIndex::from_file(&dir.join(index_file)));
        let home = Request::new(character, "idle", edge.clamp(112, 1120), false);
        let wanted = atlas_index.as_ref().map(|_| WantedClip {
            base: true,
            key: home.clone(),
            leg: None,
        });
        Self {
            atlas_root,
            atlas_index,
            home,
            idle: None,
            active: None,
            wanted,
            loading: None,
            since: Instant::now(),
            painted_frame: None,
            reduced_motion,
        }
    }

    pub fn has_clip_ready(&self) -> bool {
        self.idle.is_some()
    }

    pub fn character(&self) -> &str {
        &self.home.character
    }

    pub fn edge(&self) -> u32 {
        self.home.edge
    }

    pub fn set_reduced_motion(&mut self, reduced: bool) {
        if self.reduced_motion != reduced {
            self.reduced_motion = reduced;
            self.painted_frame = None;
        }
    }

    pub fn set_expression(&mut self, character: &str, clip: &str, edge: u32) {
        let edge = edge.clamp(112, 1120);
        let next_key = Request::new(character, clip, edge, false);
        let already_matches = self
            .wanted
            .as_ref()
            .filter(|w| w.base)
            .map_or(&self.home, |w| &w.key)
            == &next_key;
        if already_matches {
            return;
        }
        if self.atlas_index.is_some() {
            self.wanted = Some(WantedClip {
                base: true,
                key: next_key,
                leg: None,
            });
        } else {
            self.home = next_key;
            self.painted_frame = None;
        }
    }

    pub fn play_action(&mut self, clip: &str, leg: Option<TravelLeg>) {
        if self.atlas_index.is_none() {
            return;
        }
        let key = Request::new(
            self.character(),
            clip,
            self.edge(),
            leg.as_ref().is_some_and(TravelLeg::facing_left),
        );
        self.wanted = Some(WantedClip {
            base: false,
            key,
            leg,
        });
    }

    pub fn stop_active(&mut self, now: Instant) {
        if !self.wanted.as_ref().is_some_and(|w| w.base) {
            self.wanted = None;
        }
        if self.active.take().is_some() {
            self.since = now;
            self.painted_frame = None;
        }
    }

    pub fn active_leg(&self) -> Option<&TravelLeg> {
        self.active.as_ref()?.leg.as_ref()
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.since)
    }

    /// 轮询后台解码并推进单次动作生命周期；返回 `true` 表示片段发生了切换。
    pub fn update(&mut self, now: Instant) -> bool {
        let mut changed = false;
        if self
            .loading
            .as_ref()
            .is_some_and(|(_, job)| job.is_finished())
        {
            let (key, job) = self.loading.take().unwrap();
            let decoded = job.join().ok().flatten();
            if self.wanted.as_ref().is_some_and(|w| w.key == key) {
                let wanted = self.wanted.take().unwrap();
                if let Some(clip) = decoded {
                    if wanted.base {
                        self.home = key;
                        self.idle = Some(clip);
                        self.active = None;
                    } else {
                        self.active = Some(ActiveClip {
                            clip,
                            leg: wanted.leg,
                        });
                    }
                    self.since = now;
                    self.painted_frame = None;
                    changed = true;
                }
            }
        }

        if let (None, Some(wanted), Some(index), Some(root)) = (
            &self.loading,
            &self.wanted,
            &self.atlas_index,
            &self.atlas_root,
        ) {
            let key = wanted.key.clone();
            let index_clone = index.clone();
            let root_clone = root.clone();
            if let Ok(job) = thread::Builder::new()
                .name("maneki-clip-decode".to_string())
                .spawn(move || load_with_index(&index_clone, &root_clone, &key))
            {
                self.loading = Some((wanted.key.clone(), job));
            } else {
                self.wanted = None;
            }
        }

        if let Some(active) = &self.active {
            let elapsed = self.elapsed(now);
            let done = match &active.leg {
                Some(leg) => elapsed >= leg.duration,
                None => frame_at(elapsed, 30) >= active.clip.frame_count() as u64,
            };
            if done {
                self.active = None;
                self.since = now;
                self.painted_frame = None;
                changed = true;
            }
        }

        changed
    }

    /// 获取当前需刷新的 `(Clip, frame_index)`（若本帧未变化返回 `None`）。
    pub fn next_frame_to_paint(&mut self, now: Instant) -> Option<(&Clip, usize)> {
        let idle = self.idle.as_ref()?;
        let idx = if self.reduced_motion && self.active.is_none() {
            0
        } else {
            frame_at(self.elapsed(now), 30)
        };
        if self.painted_frame == Some(idx) {
            return None;
        }
        self.painted_frame = Some(idx);
        let clip = self.active.as_ref().map_or(idle, |a| &a.clip);
        Some((clip, idx as usize))
    }

    /// 精确测试窗口客户区坐标 `(x, y)` 是否命中非透明角色轮廓。
    pub fn hit_test_clip(&self, x: u32, y: u32, now: Instant) -> Option<bool> {
        let clip = self
            .active
            .as_ref()
            .map(|a| &a.clip)
            .or(self.idle.as_ref())?;
        let idx = if self.reduced_motion && self.active.is_none() {
            0
        } else {
            frame_at(self.elapsed(now), 30) as usize
        };
        Some(clip.hit_test(idx, x, y))
    }
}

/// 拖拽速度采样器（平滑计算甩抛初速度 px/ms）。
#[derive(Debug, Clone)]
pub struct DragTracker {
    pub origin: PetPoint,
    pub pressed: PetPoint,
    pub moved: bool,
    samples: VecDeque<(PetPoint, Instant)>,
}

impl DragTracker {
    pub fn start(origin: PetPoint, cursor: PetPoint, now: Instant) -> Self {
        Self {
            origin,
            pressed: cursor,
            moved: false,
            samples: VecDeque::from([(cursor, now)]),
        }
    }

    pub fn record(&mut self, cursor: PetPoint, now: Instant, edge: i32) {
        self.samples.push_back((cursor, now));
        while self.samples.len() > 32
            || self
                .samples
                .front()
                .is_some_and(|s| now.saturating_duration_since(s.1) > Duration::from_millis(90))
        {
            self.samples.pop_front();
        }
        let dx = (cursor.x - self.pressed.x).abs();
        let dy = (cursor.y - self.pressed.y).abs();
        if dx.max(dy) >= (edge / 56).max(3) {
            self.moved = true;
        }
    }

    pub fn velocity_px_per_ms(&self) -> (f64, f64) {
        let (Some((from, a)), Some((to, b))) = (self.samples.front(), self.samples.back()) else {
            return (0.0, 0.0);
        };
        let dt = b.saturating_duration_since(*a).as_secs_f64() * 1000.0;
        if dt < 5.0 {
            return (0.0, 0.0);
        }
        (f64::from(to.x - from.x) / dt, f64::from(to.y - from.y) / dt)
    }
}

/// 查找可用的动作片段目录（优先可执行文件同目录 `vp9/` / `atlas/`，其次开发目录）。
pub fn locate_atlas_dir(current_exe: &Path) -> Option<PathBuf> {
    let sub = if ACTIVE_ATLAS_EXTENSION == "vp9" {
        "vp9"
    } else {
        "atlas"
    };
    let idx = if ACTIVE_ATLAS_EXTENSION == "vp9" {
        "vp9-index.json"
    } else {
        "native-index.json"
    };
    let mut candidates = Vec::new();
    if let Some(dir) = current_exe.parent() {
        candidates.push(dir.join(sub));
        candidates.push(dir.join("resources").join(sub));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("target").join(sub));
        candidates.push(cwd.join("apps").join("desktop").join("native").join("target").join(sub));
    }
    candidates
        .into_iter()
        .find(|dir| dir.join(idx).is_file())
}

/// 查找角色头像 `variants/` 目录（支持安装目录与源码工作区）。
pub fn locate_variants_dir(current_exe: &Path) -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = current_exe.parent() {
        candidates.push(dir.join("variants"));
        candidates.push(dir.join("resources").join("variants"));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("apps").join("desktop").join("public").join("variants"));
        candidates.push(cwd.join("variants"));
    }
    let manifest_rel = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("..")
        .join("apps")
        .join("desktop")
        .join("public")
        .join("variants");
    candidates.push(manifest_rel);
    candidates
        .into_iter()
        .find(|dir| dir.join("starlight.png").is_file())
}

/// 桌宠窗口上报给主循环的原生交互事件。
#[derive(Debug, Clone)]
pub enum PetWindowEvent {
    LeftDown { screen_x: i32, screen_y: i32 },
    MouseMove { screen_x: i32, screen_y: i32 },
    LeftUp { screen_x: i32, screen_y: i32 },
    RightClick,
    ContextKey,
    CaptureLost,
    DpiChanged { dpi: u32 },
    ThemeOrMotionChanged { wparam: usize, lparam: isize },
    PowerBroadcast { wparam: usize },
    CloseRequested,
    BackendWake,
    IpcWake,
}

/// 纯 Win32 分层桌宠窗口与预乘 DIB 提交器。
#[cfg(windows)]
pub struct PetWindow {
    hwnd: windows::Win32::Foundation::HWND,
    class_name: windows::core::HSTRING,
    hinstance: windows::Win32::Foundation::HINSTANCE,
    events: std::sync::mpsc::Receiver<PetWindowEvent>,
    hit_mask: std::sync::Arc<std::sync::Mutex<AlphaHitMask>>,
    surface: Option<PetDibSurface>,
}

#[cfg(windows)]
struct AlphaHitMask {
    edge: u32,
    alpha: Vec<u8>,
}

#[cfg(windows)]
impl AlphaHitMask {
    fn empty(edge: u32) -> Self {
        Self {
            edge,
            alpha: Vec::new(),
        }
    }

    fn update_from_pbgra_u32(&mut self, edge: u32, pixels: &[u32]) {
        self.edge = edge;
        self.alpha.clear();
        self.alpha.reserve(pixels.len());
        for &px in pixels {
            self.alpha.push((px >> 24) as u8);
        }
    }

    fn is_opaque(&self, x: i32, y: i32) -> bool {
        if self.alpha.is_empty() {
            return true;
        }
        if x < 0 || y < 0 || x >= self.edge as i32 || y >= self.edge as i32 {
            return false;
        }
        let idx = (y as usize) * (self.edge as usize) + (x as usize);
        self.alpha
            .get(idx)
            .is_some_and(|&a| u32::from(a) >= HIT_ALPHA)
    }
}

#[cfg(windows)]
struct PetDibSurface {
    display: Display,
    dc: windows::Win32::Graphics::Gdi::HDC,
    bitmap: windows::Win32::Graphics::Gdi::HBITMAP,
    old: windows::Win32::Graphics::Gdi::HGDIOBJ,
    bits: *mut u32,
    edge: u32,
}

#[cfg(windows)]
impl PetDibSurface {
    fn new(edge: u32) -> DesktopResult<Self> {
        use windows::Win32::Graphics::Gdi::{
            CreateCompatibleDC, CreateDIBSection, DeleteDC, SelectObject, BITMAPINFO,
            BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        };
        let display = Display::new(edge)?;
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: edge as i32,
                biHeight: -(edge as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let dc = CreateCompatibleDC(None);
            if dc.is_invalid() {
                return Err(DesktopError::Platform("CreateCompatibleDC failed".into()));
            }
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0)
                .map_err(|e| {
                    let _ = DeleteDC(dc);
                    DesktopError::Platform(format!("CreateDIBSection: {e}"))
                })?;
            let old = SelectObject(dc, bitmap.into());
            if old.is_invalid() || bits.is_null() {
                let _ = DeleteDC(dc);
                return Err(DesktopError::Platform("SelectObject(DIB) failed".into()));
            }
            Ok(Self {
                display,
                dc,
                bitmap,
                old,
                bits: bits.cast(),
                edge,
            })
        }
    }

    fn present_clip(
        &mut self,
        hwnd: windows::Win32::Foundation::HWND,
        pos: PetPoint,
        clip: &Clip,
        frame: usize,
        mask: &mut AlphaHitMask,
    ) -> DesktopResult<()> {
        let count = (self.edge * self.edge) as usize;
        // SAFETY: 顶向下 32bpp DIB 仅在 UI 线程写入并提交。
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, count) };
        self.display.draw(clip, frame, dst)?;
        mask.update_from_pbgra_u32(self.edge, dst);
        self.commit_layered(hwnd, pos)
    }

    fn present_portrait(
        &mut self,
        hwnd: windows::Win32::Foundation::HWND,
        pos: PetPoint,
        portrait: &DecodedPortrait,
        mask: &mut AlphaHitMask,
    ) -> DesktopResult<()> {
        let count = (self.edge * self.edge) as usize;
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, count) };
        dst.fill(0);
        // 将已解码头像居中绘制到画布（自动适配不同边长）
        let src_w = portrait.width;
        let src_h = portrait.height;
        let dst_edge = self.edge;
        if src_w == dst_edge && src_h == dst_edge {
            for (dst_px, src_chunk) in dst.iter_mut().zip(portrait.pixels_pbgra.chunks_exact(4)) {
                *dst_px = u32::from_le_bytes([
                    src_chunk[0],
                    src_chunk[1],
                    src_chunk[2],
                    src_chunk[3],
                ]);
            }
        } else if src_w > 0 && src_h > 0 {
            for y in 0..dst_edge {
                let sy = ((u64::from(y) * u64::from(src_h)) / u64::from(dst_edge)) as usize;
                for x in 0..dst_edge {
                    let sx = ((u64::from(x) * u64::from(src_w)) / u64::from(dst_edge)) as usize;
                    let off = (sy * src_w as usize + sx) * 4;
                    if off + 4 <= portrait.pixels_pbgra.len() {
                        dst[(y * dst_edge + x) as usize] = u32::from_le_bytes([
                            portrait.pixels_pbgra[off],
                            portrait.pixels_pbgra[off + 1],
                            portrait.pixels_pbgra[off + 2],
                            portrait.pixels_pbgra[off + 3],
                        ]);
                    }
                }
            }
        }
        mask.update_from_pbgra_u32(self.edge, dst);
        self.commit_layered(hwnd, pos)
    }

    fn present_placeholder(
        &mut self,
        hwnd: windows::Win32::Foundation::HWND,
        pos: PetPoint,
        accent_bgra: u32,
        mask: &mut AlphaHitMask,
    ) -> DesktopResult<()> {
        let edge = self.edge as i32;
        let cx = edge / 2;
        let cy = edge / 2;
        let r2 = (edge * 3 / 8).pow(2);
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, (edge * edge) as usize) };
        for y in 0..edge {
            for x in 0..edge {
                let dx = x - cx;
                let dy = y - cy;
                dst[(y * edge + x) as usize] = if dx * dx + dy * dy <= r2 {
                    accent_bgra
                } else {
                    0
                };
            }
        }
        mask.update_from_pbgra_u32(self.edge, dst);
        self.commit_layered(hwnd, pos)
    }

    fn commit_layered(
        &self,
        hwnd: windows::Win32::Foundation::HWND,
        pos: PetPoint,
    ) -> DesktopResult<()> {
        use windows::Win32::Foundation::{COLORREF, POINT, SIZE};
        use windows::Win32::Graphics::Gdi::{AC_SRC_ALPHA, AC_SRC_OVER, BLENDFUNCTION};
        use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

        let at = POINT { x: pos.x, y: pos.y };
        let size = SIZE {
            cx: self.edge as i32,
            cy: self.edge as i32,
        };
        let src_pt = POINT::default();
        let blend = BLENDFUNCTION {
            BlendOp: AC_SRC_OVER as u8,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: AC_SRC_ALPHA as u8,
        };
        unsafe {
            UpdateLayeredWindow(
                hwnd,
                None,
                Some(&at),
                Some(&size),
                Some(self.dc),
                Some(&src_pt),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            )
            .map_err(|e| DesktopError::Platform(format!("UpdateLayeredWindow(pet): {e}")))
        }
    }
}

#[cfg(windows)]
impl Drop for PetDibSurface {
    fn drop(&mut self) {
        use windows::Win32::Graphics::Gdi::{DeleteDC, DeleteObject, SelectObject};
        unsafe {
            if !self.old.is_invalid() {
                let _ = SelectObject(self.dc, self.old);
            }
            let _ = DeleteObject(self.bitmap.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

#[cfg(windows)]
pub const WM_APP_BACKEND: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 0x20;
#[cfg(windows)]
pub const WM_APP_IPC: u32 = windows::Win32::UI::WindowsAndMessaging::WM_APP + 0x21;

#[cfg(windows)]
impl PetWindow {
    pub fn create(always_on_top: bool) -> DesktopResult<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::{mpsc, Arc, Mutex};
        use windows::core::{w, HSTRING, PCWSTR};
        use windows::Win32::Foundation::HINSTANCE;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, LoadCursorW, RegisterClassExW, SetWindowLongPtrW, UnregisterClassW,
            GWLP_USERDATA, IDC_HAND, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_POPUP,
        };

        static SEQ: AtomicU64 = AtomicU64::new(1);
        let (tx, rx) = mpsc::channel();
        let hit_mask = Arc::new(Mutex::new(AlphaHitMask::empty(224)));

        unsafe {
            let hmod = GetModuleHandleW(None)
                .map_err(|e| DesktopError::Platform(format!("GetModuleHandleW: {e}")))?;
            let hinstance = HINSTANCE(hmod.0);
            let class_name = HSTRING::from(format!(
                "ManekiV3PetWindow_{}_{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: Some(pet_wnd_proc),
                hInstance: hinstance,
                hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                lpszClassName: PCWSTR::from_raw(class_name.as_ptr()),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err(DesktopError::Platform("RegisterClassExW(pet) failed".into()));
            }
            let ex_style = if always_on_top {
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
            } else {
                WS_EX_LAYERED | WS_EX_TOOLWINDOW
            };
            let hwnd = match CreateWindowExW(
                ex_style,
                PCWSTR::from_raw(class_name.as_ptr()),
                w!("小招 · Maneki"),
                WS_POPUP,
                0,
                0,
                224,
                224,
                None,
                None,
                Some(hinstance),
                None,
            ) {
                Ok(h) => h,
                Err(e) => {
                    let _ = UnregisterClassW(PCWSTR::from_raw(class_name.as_ptr()), Some(hinstance));
                    return Err(DesktopError::Platform(format!("CreateWindowExW(pet): {e}")));
                }
            };
            let state = Box::new(PetWndState {
                tx,
                hit_mask: Arc::clone(&hit_mask),
            });
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

            Ok(Self {
                hwnd,
                class_name,
                hinstance,
                events: rx,
                hit_mask,
                surface: None,
            })
        }
    }

    pub fn raw_hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    pub fn try_recv_event(&self) -> Option<PetWindowEvent> {
        self.events.try_recv().ok()
    }

    pub fn show_no_activate(&self) {
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::ShowWindow(
                self.hwnd,
                windows::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
            );
        }
    }

    pub fn set_always_on_top(&self, topmost: bool) {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE,
            SWP_NOOWNERZORDER, SWP_NOSIZE,
        };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST }),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOOWNERZORDER,
            );
        }
    }

    pub fn move_to(&self, pos: PetPoint) {
        use windows::Win32::UI::WindowsAndMessaging::{
            SetWindowPos, SWP_NOACTIVATE, SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
        };
        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                None,
                pos.x,
                pos.y,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_NOSIZE | SWP_NOZORDER,
            );
        }
    }

    pub fn set_capture(&self, enable: bool) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
        unsafe {
            if enable {
                let _ = SetCapture(self.hwnd);
            } else if GetCapture() == self.hwnd {
                let _ = ReleaseCapture();
            }
        }
    }

    pub fn present_clip(
        &mut self,
        pos: PetPoint,
        edge: u32,
        clip: &Clip,
        frame: usize,
    ) -> DesktopResult<()> {
        self.ensure_surface(edge)?;
        let mut mask = self.hit_mask.lock().expect("hit_mask poisoned");
        self.surface
            .as_mut()
            .unwrap()
            .present_clip(self.hwnd, pos, clip, frame, &mut mask)
    }

    pub fn present_portrait_fallback(
        &mut self,
        pos: PetPoint,
        edge: u32,
        character: CharacterThemeId,
        portraits: &PortraitSet,
    ) -> DesktopResult<()> {
        self.ensure_surface(edge)?;
        let mut mask = self.hit_mask.lock().expect("hit_mask poisoned");
        if let Some(decoded) = portraits.get(character, edge.min(256)) {
            self.surface
                .as_mut()
                .unwrap()
                .present_portrait(self.hwnd, pos, decoded, &mut mask)
        } else {
            // 安全圆形色块兜底
            let accent = match character {
                CharacterThemeId::StarlightNeko => 0xEEB8_604A,
                CharacterThemeId::MomoMonkey => 0xEE43_3EBA,
                CharacterThemeId::TaroDragon => 0xEE6A_7411,
            };
            self.surface
                .as_mut()
                .unwrap()
                .present_placeholder(self.hwnd, pos, accent, &mut mask)
        }
    }

    fn ensure_surface(&mut self, edge: u32) -> DesktopResult<()> {
        let edge = edge.clamp(112, 1120);
        if self.surface.as_ref().map_or(true, |s| s.edge != edge) {
            self.surface = Some(PetDibSurface::new(edge)?);
        }
        Ok(())
    }
}

#[cfg(windows)]
impl Drop for PetWindow {
    fn drop(&mut self) {
        self.surface = None;
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::DestroyWindow(self.hwnd);
            let _ = windows::Win32::UI::WindowsAndMessaging::UnregisterClassW(
                windows::core::PCWSTR::from_raw(self.class_name.as_ptr()),
                Some(self.hinstance),
            );
        }
    }
}

#[cfg(windows)]
struct PetWndState {
    tx: std::sync::mpsc::Sender<PetWindowEvent>,
    hit_mask: std::sync::Arc<std::sync::Mutex<AlphaHitMask>>,
}

#[cfg(windows)]
unsafe extern "system" fn pet_wnd_proc(
    hwnd: windows::Win32::Foundation::HWND,
    msg: u32,
    wparam: windows::Win32::Foundation::WPARAM,
    lparam: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    use windows::Win32::Foundation::{LRESULT, POINT, RECT};
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, VK_APPS, VK_F10, VK_SHIFT};
    use windows::Win32::UI::WindowsAndMessaging::{
        DefWindowProcW, GetCursorPos, GetWindowLongPtrW, GetWindowRect, SetWindowLongPtrW,
        GWLP_USERDATA, HTCLIENT, HTTRANSPARENT, WM_CAPTURECHANGED, WM_CLOSE, WM_DPICHANGED,
        WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCDESTROY,
        WM_NCHITTEST, WM_POWERBROADCAST, WM_RBUTTONUP, WM_SETTINGCHANGE, WM_SYSKEYDOWN,
    };

    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PetWndState;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    if msg == WM_NCDESTROY {
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        drop(Box::from_raw(ptr));
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &*ptr;

    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => {
            let sx = (lparam.0 & 0xFFFF) as i16 as i32;
            let sy = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let mut rc = RECT::default();
            if GetWindowRect(hwnd, &mut rc).is_ok() {
                let lx = sx - rc.left;
                let ly = sy - rc.top;
                let hit = state
                    .hit_mask
                    .lock()
                    .map(|m| m.is_opaque(lx, ly))
                    .unwrap_or(true);
                return LRESULT(if hit { HTCLIENT as isize } else { HTTRANSPARENT as isize });
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_LBUTTONDOWN => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = state.tx.send(PetWindowEvent::LeftDown {
                screen_x: pt.x,
                screen_y: pt.y,
            });
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = state.tx.send(PetWindowEvent::MouseMove {
                screen_x: pt.x,
                screen_y: pt.y,
            });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let mut pt = POINT::default();
            let _ = GetCursorPos(&mut pt);
            let _ = state.tx.send(PetWindowEvent::LeftUp {
                screen_x: pt.x,
                screen_y: pt.y,
            });
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let _ = state.tx.send(PetWindowEvent::RightClick);
            LRESULT(0)
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wparam.0 as u16;
            if vk == VK_APPS.0 || (vk == VK_F10.0 && GetKeyState(VK_SHIFT.0 as i32) < 0) {
                let _ = state.tx.send(PetWindowEvent::ContextKey);
                return LRESULT(0);
            }
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_CAPTURECHANGED => {
            let _ = state.tx.send(PetWindowEvent::CaptureLost);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as u32;
            let _ = state.tx.send(PetWindowEvent::DpiChanged { dpi: dpi.max(96) });
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            let _ = state.tx.send(PetWindowEvent::ThemeOrMotionChanged {
                wparam: wparam.0,
                lparam: lparam.0,
            });
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            let _ = state.tx.send(PetWindowEvent::PowerBroadcast { wparam: wparam.0 });
            LRESULT(1)
        }
        WM_CLOSE => {
            let _ = state.tx.send(PetWindowEvent::CloseRequested);
            LRESULT(0)
        }
        m if m == WM_APP_BACKEND => {
            let _ = state.tx.send(PetWindowEvent::BackendWake);
            LRESULT(0)
        }
        m if m == WM_APP_IPC => {
            let _ = state.tx.send(PetWindowEvent::IpcWake);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
