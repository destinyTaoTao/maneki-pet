//! 纯 Win32 分层桌宠主窗（`WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW`）。
//!
//! - 精确透明轮廓命中（`WM_NCHITTEST`：`alpha >= HIT_ALPHA` 返回 `HTCLIENT`，其余透明区域返回 `HTTRANSPARENT` 穿透）；
//! - 优先从已校验 `vp9/`（启用 `feature = "vp9"`）或 `atlas/` 异步解码稀疏动作片段；
//! - 若开发环境未携带预编译动作包，自动降级为 WIC 预乘头像（`starlight.png` / `monkey.png` / `dragon.png`），保证零黑块、完整透明轮廓。

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use maneki_render::atlas::{
    load_with_preview, AtlasIndex, Clip, DecodedPortrait, Display, PortraitSet, Request,
    ACTIVE_ATLAS_EXTENSION, HIT_ALPHA,
};
use maneki_render::theme::CharacterThemeId;

use crate::motion_engine::{frame_at, PetPoint, TravelLeg};
use crate::{DesktopError, DesktopResult};

/// 桌宠基础循环与单次动作异步解码调度器（同一时刻最多 1 个后台解码线程）。
pub struct PetClipPlayer {
    atlas_root: Option<PathBuf>,
    atlas_index: Option<AtlasIndex>,
    // home 始终是最新的角色、尺寸和基础状态，换装期间的一次动作也以它为准。
    home: Request,
    base_pending: bool,
    base_clip: Option<Clip>,
    active: Option<ActiveClip>,
    pending_action: Option<PendingAction>,
    loading: Option<Loading>,
    since: Instant,
    painted_frame: Option<u64>,
    reduced_motion: bool,
}

struct Loading {
    key: Request,
    previews: mpsc::Receiver<Clip>,
    job: JoinHandle<Option<Clip>>,
}

struct ActiveClip {
    name: String,
    clip: Clip,
    leg: Option<TravelLeg>,
}

struct PendingAction {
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
        let atlas_index = atlas_root
            .as_deref()
            .and_then(|dir| AtlasIndex::from_file(&atlas_index_path(dir)));
        let home = Request::new(character, "idle", edge.clamp(112, 1120), false);
        Self {
            atlas_root,
            base_pending: atlas_index.is_some(),
            atlas_index,
            home,
            base_clip: None,
            active: None,
            pending_action: None,
            loading: None,
            since: Instant::now(),
            painted_frame: None,
            reduced_motion,
        }
    }

    pub fn has_clip_ready(&self) -> bool {
        self.base_clip.is_some()
    }

    /// 在途解码完成后由主循环收取，期间以短间隔轮询，失败后恢复空闲等待。
    pub fn is_loading(&self) -> bool {
        self.loading.is_some()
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
            if reduced {
                self.stop_active(Instant::now());
            }
            self.painted_frame = None;
        }
    }

    pub fn set_expression(&mut self, character: &str, clip: &str, edge: u32) {
        let edge = edge.clamp(112, 1120);
        let next_key = Request::new(character, clip, edge, false);
        if self.home == next_key && (self.base_pending || self.base_clip.is_some()) {
            return;
        }
        self.stop_active(Instant::now());
        self.home = next_key;
        self.base_pending = self.atlas_index.is_some();
        // 同一角色切换状态时，现有窗口 DIB 和命中位图仍可显示到新首帧就绪。
        self.base_clip = None;
        self.painted_frame = None;
    }

    pub fn play_action(&mut self, clip: &str, leg: Option<TravelLeg>) {
        if (self.reduced_motion && leg.is_some())
            || (!self.base_pending && self.base_clip.is_none())
            || !self
                .atlas_index
                .as_ref()
                .is_some_and(|i| i.lookup(self.character(), clip).is_some())
        {
            return;
        }
        let key = Request::new(
            self.character(),
            clip,
            self.edge(),
            leg.as_ref().is_some_and(TravelLeg::facing_left),
        );
        self.pending_action = Some(PendingAction { key, leg });
    }

    pub fn stop_active(&mut self, now: Instant) {
        self.pending_action = None;
        if self.active.take().is_some() {
            self.since = now;
            self.painted_frame = None;
        }
    }

    /// 当前实际播放的一次动作，不含仍在排队或解码的片段。
    pub fn active_action(&self) -> Option<&str> {
        self.active.as_ref().map(|a| a.name.as_str())
    }

    pub(crate) fn action_decoded(&self) -> bool {
        self.active.as_ref().is_some_and(|a| a.clip.is_complete())
    }

    pub(crate) fn cancel_travel(&mut self, now: Instant) {
        if self.pending_action.as_ref().is_some_and(|a| a.leg.is_some()) {
            self.pending_action = None;
        }
        if self.active_leg().is_some() {
            self.active = None;
            self.since = now;
            self.painted_frame = None;
        }
    }

    /// 包含排队、解码和播放中的一次动作。取消后仍在退出的旧解码任务不计入。
    pub fn has_action(&self) -> bool {
        self.pending_action.is_some() || self.active.is_some()
    }

    pub fn active_leg(&self) -> Option<&TravelLeg> {
        self.active.as_ref()?.leg.as_ref()
    }

    pub fn elapsed(&self, now: Instant) -> Duration {
        now.saturating_duration_since(self.since)
    }

    /// 与 next_frame_to_paint 共享时间轴，静态头像和减少动态的基础帧无需定时刷新。
    #[cfg(windows)]
    pub(crate) fn next_frame_deadline(&self, now: Instant) -> Option<Instant> {
        (self.base_clip.is_some() && (!self.reduced_motion || self.active.is_some()))
            .then(|| self.since + crate::motion_engine::next_frame(self.elapsed(now), 30))
    }

    fn next_load(&self) -> Option<&Request> {
        if self.base_pending {
            Some(&self.home)
        } else if let Some(action) = &self.pending_action {
            Some(&action.key)
        } else if self.active.is_none() && self.base_clip.as_ref().is_some_and(|clip| !clip.is_complete()) {
            // 连续点播和小剧场只在最后一段结束后补齐一次基础循环。
            Some(&self.home)
        } else {
            None
        }
    }

    fn finish_load(&mut self, key: &Request, decoded: Option<Clip>, now: Instant) -> bool {
        // 只有一个在途任务。若首批帧仍在播放，原位换成完整缓存，不能重置时钟或重播片头。
        if let Some(active) = self.active.as_mut().filter(|a| !a.clip.is_complete() && a.name == key.clip) {
            if let Some(clip) = decoded {
                active.clip = clip;
            } else {
                // 保留解码期间新点播的动作。
                self.active = None;
                self.since = now;
                self.painted_frame = None;
            }
            return true;
        }
        if self.base_clip.as_ref().is_some_and(|c| !c.is_complete()) && key == &self.home {
            self.base_clip = decoded;
            if self.base_clip.is_none() {
                self.stop_active(now);
            }
            return true;
        }
        // 换装、状态更新、拖动或后续点播可能已使当前解码结果失效。
        if self.next_load() != Some(key) {
            return false;
        }
        if self.base_pending {
            self.base_pending = false;
            self.base_clip = decoded;
            if self.base_clip.is_none() {
                self.pending_action = None;
                return false;
            }
        } else if let (Some(action), Some(clip)) = (self.pending_action.take(), decoded) {
            if let Some(base) = &mut self.base_clip {
                base.retain_intro();
            }
            self.active = Some(ActiveClip {
                name: action.key.clip,
                clip,
                leg: action.leg,
            });
        } else {
            return false;
        }
        self.since = now;
        self.painted_frame = None;
        true
    }

    /// 轮询后台解码并推进单次动作生命周期；返回 `true` 表示片段发生了切换。
    pub fn update(&mut self, now: Instant) -> bool {
        let awaiting_base = self.base_pending;
        let mut changed = false;
        if let Some(load) = self.loading.take() {
            if load.job.is_finished() {
                let decoded = load.job.join().ok().flatten();
                changed = self.finish_load(&load.key, decoded, now);
            } else {
                if let Some(preview) = load.previews.try_iter().last() {
                    changed = self.finish_load(&load.key, Some(preview), now);
                }
                self.loading = Some(load);
            }
        }

        self.start_load(now);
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
        // 未能交付任何基础帧时，也通知主窗从上一帧原画切到安全头像。
        changed || (awaiting_base && !self.base_pending)
    }

    pub(crate) fn start_load(&mut self, now: Instant) {
        if let (None, Some(request), Some(index), Some(root)) = (
            &self.loading,
            self.next_load(),
            &self.atlas_index,
            &self.atlas_root,
        ) {
            let request = request.clone();
            let key = request.clone();
            let index_clone = index.clone();
            let root_clone = root.clone();
            // 插播结束后还有一段可用的基础循环，只接收比它更长的片头，不能倒退。
            let retained = self.base_clip.as_ref()
                .filter(|c| !c.is_complete() && request == self.home)
                .map_or(0, Clip::ready_frames);
            let (tx, previews) = mpsc::sync_channel(2);
            if let Ok(job) = thread::Builder::new()
                .name("maneki-clip-decode".to_string())
                .spawn(move || {
                    load_with_preview(&index_clone, &root_clone, &key, Some(&mut |clip| {
                        if clip.ready_frames() > retained {
                            let _ = tx.try_send(clip);
                        }
                    }))
                })
            {
                self.loading = Some(Loading { key: request, job, previews });
            } else {
                self.finish_load(&request, None, now);
            }
        }
    }

    /// 获取当前需刷新的 `(Clip, frame_index)`（若本帧未变化返回 `None`）。
    pub fn next_frame_to_paint(&mut self, now: Instant) -> Option<(&Clip, usize)> {
        let base = self.base_clip.as_ref()?;
        let idx = if self.reduced_motion && self.active.is_none() {
            0
        } else {
            frame_at(self.elapsed(now), 30)
        };
        if self.painted_frame == Some(idx) {
            return None;
        }
        self.painted_frame = Some(idx);
        let clip = self.active.as_ref().map_or(base, |a| &a.clip);
        Some((clip, idx as usize))
    }

    /// 精确测试窗口客户区坐标 `(x, y)` 是否命中非透明角色轮廓。
    pub fn hit_test_clip(&self, x: u32, y: u32, now: Instant) -> Option<bool> {
        let clip = self
            .active
            .as_ref()
            .map(|a| &a.clip)
            .or(self.base_clip.as_ref())?;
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

fn atlas_layout() -> (&'static str, &'static str) {
    if ACTIVE_ATLAS_EXTENSION == "vp9" {
        ("vp9", "vp9-index.json")
    } else {
        ("atlas", "native-index.json")
    }
}

fn workspace_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/maneki-desktop 位于工作区内")
}

fn atlas_index_path(dir: &Path) -> PathBuf {
    let (sub, index) = atlas_layout();
    let local = dir.join(index);
    // 只有本仓库的离线构建目录把索引和素材目录并排存放。安装包只读目录内的索引。
    if dir == workspace_root().join("apps/desktop/native/target").join(sub) && !local.exists() {
        return dir.with_file_name(index);
    }
    local
}

/// 查找可用的动作片段目录（优先可执行文件同目录 `vp9/` / `atlas/`，其次开发目录）。
pub fn locate_atlas_dir(current_exe: &Path) -> Option<PathBuf> {
    let (sub, _) = atlas_layout();
    let mut candidates = Vec::new();
    if let Some(dir) = current_exe.parent() {
        candidates.push(dir.join(sub));
        candidates.push(dir.join("resources").join(sub));
    }
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("target").join(sub));
        candidates.push(cwd.join("apps/desktop/native/target").join(sub));
    }
    if current_exe.starts_with(workspace_root().join("target")) {
        candidates.push(workspace_root().join("apps/desktop/native/target").join(sub));
    }
    candidates
        .into_iter()
        .find(|dir| dir.is_dir() && atlas_index_path(dir).is_file())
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
    ThemeOrMotionChanged,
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
    trial_scene: usize,
}

#[cfg(windows)]
struct AlphaHitMask {
    edge: u32,
    bits: Vec<u8>,
}

#[cfg(windows)]
impl AlphaHitMask {
    fn empty(edge: u32) -> Self {
        Self {
            edge,
            bits: Vec::new(),
        }
    }

    fn update_from_pbgra_u32(&mut self, edge: u32, pixels: &[u32]) {
        self.edge = edge;
        // 命中只依赖阈值，完整色阶仍保留在 DIB 中。
        self.bits.resize(pixels.len().div_ceil(8), 0);
        for (byte, group) in self.bits.iter_mut().zip(pixels.chunks(8)) {
            *byte = group.iter().enumerate().fold(0, |bits, (i, &px)| {
                bits | (u8::from(px >> 24 >= HIT_ALPHA) << i)
            });
        }
    }

    fn is_opaque(&self, x: i32, y: i32) -> bool {
        if self.bits.is_empty() {
            return true;
        }
        if x < 0 || y < 0 || x >= self.edge as i32 || y >= self.edge as i32 {
            return false;
        }
        let idx = (y as usize) * (self.edge as usize) + (x as usize);
        self.bits.get(idx / 8).is_some_and(|&byte| byte & (1 << (idx % 8)) != 0)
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
        mask: &std::sync::Mutex<AlphaHitMask>,
    ) -> DesktopResult<()> {
        let count = (self.edge * self.edge) as usize;
        // SAFETY: 顶向下 32bpp DIB 仅在 UI 线程写入并提交。
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, count) };
        self.display.draw(clip, frame, dst)?;
        // UpdateLayeredWindow 可能重入消息处理，提交时不能持有 WM_NCHITTEST 使用的锁。
        mask.lock().expect("hit_mask poisoned").update_from_pbgra_u32(self.edge, dst);
        self.commit_layered(hwnd, pos)
    }

    fn present_portrait(
        &mut self,
        hwnd: windows::Win32::Foundation::HWND,
        pos: PetPoint,
        portrait: &DecodedPortrait,
        mask: &std::sync::Mutex<AlphaHitMask>,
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
        mask.lock().expect("hit_mask poisoned").update_from_pbgra_u32(self.edge, dst);
        self.commit_layered(hwnd, pos)
    }

    fn present_placeholder(
        &mut self,
        hwnd: windows::Win32::Foundation::HWND,
        pos: PetPoint,
        accent_bgra: u32,
        mask: &std::sync::Mutex<AlphaHitMask>,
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
        mask.lock().expect("hit_mask poisoned").update_from_pbgra_u32(self.edge, dst);
        self.commit_layered(hwnd, pos)
    }

    fn commit_layered(
        &self,
        hwnd: windows::Win32::Foundation::HWND,
        pos: PetPoint,
    ) -> DesktopResult<()> {
        self.commit_with_alpha(hwnd, pos, 255)
    }

    fn commit_with_alpha(
        &self,
        hwnd: windows::Win32::Foundation::HWND,
        pos: PetPoint,
        opacity: u8,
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
            SourceConstantAlpha: opacity,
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
        Self::create_window(always_on_top, false)
    }

    pub(crate) fn create_shadow(always_on_top: bool) -> DesktopResult<Self> {
        Self::create_window(always_on_top, true)
    }

    fn create_window(always_on_top: bool, shadow: bool) -> DesktopResult<Self> {
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::sync::{mpsc, Arc, Mutex};
        use windows::core::{w, HSTRING, PCWSTR};
        use windows::Win32::Foundation::HINSTANCE;
        use windows::Win32::System::LibraryLoader::GetModuleHandleW;
        use windows::Win32::UI::WindowsAndMessaging::{
            CreateWindowExW, LoadCursorW, RegisterClassExW, SetWindowLongPtrW, UnregisterClassW,
            GWLP_USERDATA, IDC_HAND, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
            WS_EX_NOACTIVATE, WS_EX_TRANSPARENT, WS_POPUP,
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
            let mut ex_style = if always_on_top {
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
            } else {
                WS_EX_LAYERED | WS_EX_TOOLWINDOW
            };
            if shadow {
                ex_style |= WS_EX_TRANSPARENT | WS_EX_NOACTIVATE;
            }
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
                shadow,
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
                trial_scene: 0,
            })
        }
    }

    pub fn raw_hwnd(&self) -> isize {
        self.hwnd.0 as isize
    }

    pub(crate) fn is_visible(&self) -> bool {
        // SAFETY: 宿主窗口在 UI 循环结束之后才释放。
        unsafe { windows::Win32::UI::WindowsAndMessaging::IsWindowVisible(self.hwnd).as_bool() }
    }

    /// 仅供隔离试用采样。低 18 位为场景，上方 12 位是成功提交的源帧计数。
    pub(crate) fn mark_trial_scene(
        &mut self,
        character: CharacterThemeId,
        edge: u32,
        phase: TrialPhase,
        presented: bool,
    ) {
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::UI::WindowsAndMessaging::SetPropW;
        let role = match character {
            CharacterThemeId::StarlightNeko => 1,
            CharacterThemeId::MomoMonkey => 2,
            CharacterThemeId::TaroDragon => 3,
        };
        let sequence = ((self.trial_scene >> 18) + usize::from(presented)) & 0xfff;
        let value = (sequence << 18) | (role << 16) | ((edge as usize) << 4) | phase as usize;
        if value == self.trial_scene {
            return;
        }
        // SAFETY: 使用本进程拥有的 HWND，非零整数作为属性值，接收方不解引用。
        let value_handle = HANDLE(value as *mut _);
        if unsafe { SetPropW(self.hwnd, windows::core::w!("ManekiV3.TrialScene"), Some(value_handle)) }.is_ok() {
            self.trial_scene = value;
        }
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
        self.surface
            .as_mut()
            .unwrap()
            .present_clip(self.hwnd, pos, clip, frame, &self.hit_mask)
    }

    pub(crate) fn present_shadow(
        &mut self,
        pos: PetPoint,
        clip: &Clip,
        frame: usize,
        opacity: u8,
        mirror: bool,
    ) -> DesktopResult<()> {
        let first = self.surface.is_none();
        self.ensure_surface(clip.display_edge())?;
        let surface = self.surface.as_mut().unwrap();
        let edge = surface.edge as usize;
        // SAFETY: 本窗口独占 32bpp DIB，缓冲区大小由 ensure_surface 校验。
        let pixels = unsafe { std::slice::from_raw_parts_mut(surface.bits, edge * edge) };
        surface.display.draw(clip, frame, pixels)?;
        if mirror {
            for row in pixels.chunks_exact_mut(edge) {
                row.reverse();
            }
        }
        surface.commit_with_alpha(self.hwnd, pos, opacity)?;
        if first {
            self.show_no_activate();
        }
        Ok(())
    }

    pub fn present_portrait_fallback(
        &mut self,
        pos: PetPoint,
        edge: u32,
        character: CharacterThemeId,
        portraits: &PortraitSet,
    ) -> DesktopResult<()> {
        self.ensure_surface(edge)?;
        if let Some(decoded) = portraits.get(character, edge.min(256)) {
            self.surface
                .as_mut()
                .unwrap()
                .present_portrait(self.hwnd, pos, decoded, &self.hit_mask)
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
                .present_placeholder(self.hwnd, pos, accent, &self.hit_mask)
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
pub(crate) enum TrialPhase {
    Idle = 1,
    Action = 2,
    Overlay = 3,
    Other = 4,
    Fallback = 5,
}

#[cfg(windows)]
impl Drop for PetWindow {
    fn drop(&mut self) {
        self.surface = None;
        unsafe {
            if self.trial_scene != 0 {
                let _ = windows::Win32::UI::WindowsAndMessaging::RemovePropW(
                    self.hwnd, windows::core::w!("ManekiV3.TrialScene"),
                );
            }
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
    shadow: bool,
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
        WM_NCHITTEST if state.shadow => LRESULT(HTTRANSPARENT as isize),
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
            // lParam 的字符串仅在消息回调期间有效，出队时直接重读系统设置。
            let _ = state.tx.send(PetWindowEvent::ThemeOrMotionChanged);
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

#[cfg(test)]
mod player_tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn hit_mask_matches_every_alpha_across_odd_rows_and_resizes() {
        let mut mask = AlphaHitMask::empty(17);
        for edge in [17u32, 112, 9, 396] {
            let pixels: Vec<_> = (0..edge * edge).map(|i| (i % 256) << 24).collect();
            mask.update_from_pbgra_u32(edge, &pixels);
            assert_eq!(mask.bits.len(), pixels.len().div_ceil(8));
            for (i, &px) in pixels.iter().enumerate() {
                let x = (i as u32 % edge) as i32;
                let y = (i as u32 / edge) as i32;
                assert_eq!(mask.is_opaque(x, y), px >> 24 >= HIT_ALPHA);
            }
            assert!(!mask.is_opaque(-1, 2));
            assert!(!mask.is_opaque(edge as i32, 2));
        }
    }

    fn switching_player() -> PetClipPlayer {
        let mut player = PetClipPlayer::new(None, "starlight-neko", 224, false);
        player.atlas_index = Some(
            AtlasIndex::from_json_str(
                r#"{"momo-monkey":{
                    "idle":{"frames":3,"bytes":1,"sha256":""},
                    "wave":{"frames":3,"bytes":1,"sha256":""},
                    "walk":{"frames":3,"bytes":1,"sha256":""}
                }}"#,
            )
            .unwrap(),
        );
        player.set_expression("momo-monkey", "idle", 264);
        player.play_action("wave", None);
        player
    }

    #[test]
    fn switching_character_then_waving_uses_the_new_pack_and_size() {
        let mut player = switching_player();
        assert_eq!(player.character(), "momo-monkey");
        assert_eq!(player.edge(), 264);
        assert_eq!(player.active_action(), None);
        assert!(player.has_action());
        let base = Request::new("momo-monkey", "idle", 264, false);
        assert_eq!(player.next_load(), Some(&base));
        let wave = Request::new("momo-monkey", "wave", 264, false);
        assert_eq!(player.pending_action.as_ref().unwrap().key, wave);
        player.set_expression("momo-monkey", "idle", 264);
        assert!(player.has_action());
        player.stop_active(Instant::now());
        assert!(!player.has_action());
        assert_eq!(player.next_load(), Some(&base));
    }

    #[test]
    fn stale_results_are_discarded_when_the_pack_changes() {
        let mut player = switching_player();
        let stale = player.home.clone();
        player.set_expression("taro-dragon", "working", 224);
        assert!(!player.has_action());
        assert!(!player.finish_load(&stale, None, Instant::now()));
        assert_eq!(player.next_load(), Some(&player.home));
    }

    #[test]
    fn failed_base_drops_the_pending_action_and_allows_an_explicit_retry() {
        let mut player = switching_player();
        let base = player.home.clone();
        assert!(!player.finish_load(&base, None, Instant::now()));
        assert!(!player.has_clip_ready());
        assert!(!player.has_action());
        assert!(!player.is_loading());
        assert!(player.next_load().is_none());
        player.set_expression("momo-monkey", "idle", 264);
        assert_eq!(player.next_load(), Some(&base));
    }

    #[test]
    fn reduced_motion_stops_pending_motion_but_allows_new_manual_actions() {
        let mut player = switching_player();
        player.set_reduced_motion(true);
        assert!(!player.has_action());
        let leg = TravelLeg {
            from: PetPoint::default(),
            to: PetPoint { x: 120, y: 0 },
            duration: Duration::from_secs(1),
            run: false,
        };
        player.play_action("walk", Some(leg));
        player.play_action("unknown", None);
        assert!(!player.has_action());
        player.play_action("wave", None);
        assert!(player.has_action());
    }

    #[test]
    fn installed_atlas_never_uses_a_parent_index() {
        let (sub, index) = atlas_layout();
        let installed = workspace_root().join("install").join(sub);
        assert_eq!(atlas_index_path(&installed), installed.join(index));
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要离线动作包验证首批画面与完整片段交接"]
    fn real_preview_keeps_the_timeline_and_never_revives_cancelled_actions() {
        let root = locate_atlas_dir(&workspace_root().join("target/debug/maneki-desktop.exe"))
            .expect("离线动作包");
        let index = AtlasIndex::from_file(&atlas_index_path(&root)).unwrap();
        let mut player = PetClipPlayer::new(Some(root.clone()), "taro-dragon", 112, false);
        let load = |key: &Request| {
            let mut previews = Vec::new();
            let full = load_with_preview(&index, &root, key, Some(&mut |clip| {
                previews.push(clip);
            })).unwrap();
            let [first, next]: [Clip; 2] = previews.try_into().unwrap();
            assert_eq!([first.ready_frames(), next.ready_frames()], [6, 18]);
            assert!(full.is_complete());
            let mut a = vec![0; 112 * 112];
            let mut b = a.clone();
            for partial in [&first, &next] {
                assert!(!partial.is_complete());
                assert_eq!(partial.frame_count(), full.frame_count());
                for i in 0..=partial.ready_frames() {
                    assert_eq!(partial.has_frame(i), i < partial.ready_frames());
                    assert!(full.has_frame(i));
                    assert!(partial.paint(i, &mut a));
                    assert!(full.paint(i.min(partial.ready_frames() - 1), &mut b));
                    assert_eq!(a, b);
                }
            }
            (first, next, full)
        };
        let start = Instant::now();
        let later = start + Duration::from_millis(110);
        let base = player.home.clone();
        let (first, next, full) = load(&base);
        assert!(player.finish_load(&base, Some(first), start));
        assert_eq!(player.next_frame_to_paint(start).unwrap().1, 0);
        assert!(player.finish_load(&base, Some(next), later));
        assert_eq!(player.next_frame_to_paint(later).unwrap().1, 3);
        let late = start + Duration::from_millis(405);
        let (clip, frame) = player.next_frame_to_paint(late).unwrap();
        assert_eq!(frame, 12);
        assert!(clip.has_frame(frame));
        assert!(player.finish_load(&base, Some(full), late));
        assert!(player.next_frame_to_paint(late).is_none());
        player.play_action("dance", None);
        let dance = player.next_load().unwrap().clone();
        let (first, next, full) = load(&dance);
        assert!(player.finish_load(&dance, Some(first.clone()), start));
        assert!(player.finish_load(&dance, Some(next), later));
        assert!(!player.action_decoded());
        player.stop_active(later);
        assert!(!player.finish_load(&dance, Some(full), later));
        assert!(!player.has_action());
        player.play_action("dance", None);
        assert!(player.finish_load(&dance, Some(first), start));
        player.play_action("bow", None);
        assert!(player.finish_load(&dance, None, later));
        assert!(player.has_clip_ready());
        assert_eq!(player.next_load().unwrap().clip, "bow");
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要离线动作包验证大尺寸循环恢复"]
    fn large_loop_restores_full_frames_on_the_same_clock_after_a_short_action() {
        let root = locate_atlas_dir(&workspace_root().join("target/debug/maneki-desktop.exe"))
            .expect("离线动作包");
        let index = AtlasIndex::from_file(&atlas_index_path(&root)).unwrap();
        let mut player = PetClipPlayer::new(Some(root.clone()), "starlight-neko", 396, false);
        let start = Instant::now();
        let base = player.home.clone();
        let original = load_with_preview(&index, &root, &base, None).unwrap();
        let mut expected = vec![0; original.stored_edge().pow(2) as usize];
        let mut actual = expected.clone();
        assert!(player.finish_load(&base, Some(original.clone()), start));
        player.play_action("wave", None);
        let wave = player.next_load().unwrap().clone();
        let action = load_with_preview(&index, &root, &wave, None).unwrap();
        assert!(player.finish_load(&wave, Some(action), start));
        let retained = player.base_clip.as_ref().unwrap();
        assert!(!retained.is_complete());
        assert!(retained.pixel_storage_bytes() < original.pixel_storage_bytes() / 2);
        assert!(player.next_load().is_none());
        let end = start + Duration::from_secs(6);
        assert!(player.update(end));
        assert!(!player.has_action());
        assert_eq!(player.next_load(), Some(&base));
        player.start_load(end);
        for frame in 0u64..9 {
            let now = end + Duration::from_millis((frame * 1_000).div_ceil(30));
            let (clip, idx) = player.next_frame_to_paint(now).unwrap();
            assert_eq!(idx, frame as usize);
            assert!(original.paint(idx, &mut expected) && clip.paint(idx, &mut actual));
            assert_eq!(actual, expected);
        }
        let resumed = end + Duration::from_millis(450);
        while player.is_loading() {
            assert!(start.elapsed() < Duration::from_secs(15));
            thread::sleep(Duration::from_millis(5));
            player.update(resumed);
        }
        let (clip, idx) = player.next_frame_to_paint(resumed).unwrap();
        assert!(clip.is_complete());
        assert_eq!(idx, 13);
        assert!(original.paint(idx, &mut expected) && clip.paint(idx, &mut actual));
        assert_eq!(actual, expected);
    }

    #[cfg(windows)]
    #[test]
    #[ignore = "需要 apps/desktop/native/target 下的离线 PNG 或 VP9 动作包"]
    fn real_atlas_switch_plays_wave_once_then_returns_to_static_base() {
        let exe = workspace_root().join("target/debug/maneki-desktop.exe");
        let root = locate_atlas_dir(&exe).expect("离线动作包");
        let mut player = PetClipPlayer::new(Some(root), "starlight-neko", 112, false);
        let start = Instant::now();
        player.update(start);
        assert!(player.is_loading());
        player.set_expression("momo-monkey", "working", 128);
        player.play_action("wave", None);
        while player.active_action().is_none() || player.is_loading() {
            assert!(start.elapsed() < Duration::from_secs(10), "动作解码超时");
            assert!(player.has_action(), "动作未播放");
            thread::sleep(Duration::from_millis(5));
            player.update(start);
        }
        assert_eq!(player.character(), "momo-monkey");
        assert_eq!(player.active_action(), Some("wave"));
        assert!(!player.is_loading());
        let (wave, frame) = player.next_frame_to_paint(start).unwrap();
        assert_eq!(wave.display_edge(), 128);
        assert_eq!(frame, 0);
        let end = start + Duration::from_secs(5);
        assert!(player.update(end));
        assert!(!player.has_action());
        assert_eq!(player.home.clip, "working");
        // 一次动作解码失败也不能丢失正在使用的基础状态。
        player.play_action("wave", None);
        let failed = player.next_load().unwrap().clone();
        assert!(!player.finish_load(&failed, None, end));
        assert!(!player.has_action());
        assert!(player.has_clip_ready());
        player.set_reduced_motion(true);
        assert_eq!(player.next_frame_to_paint(end).unwrap().1, 0);
        assert!(player.next_frame_deadline(end).is_none());
        assert!(player
            .next_frame_to_paint(end + Duration::from_secs(1))
            .is_none());
        player.set_reduced_motion(false);
        assert_eq!(player.next_frame_deadline(end), Some(end + Duration::from_nanos(33_333_334)));
    }
}
