//! 只有主桌宠可以读自己的几何环境和移动自身。前台窗口只提供外框，不取标题或应用信息。
use serde::{Deserialize, Serialize};
use tauri::WebviewWindow;

const UNAVAILABLE: &str = "scene_unavailable";

#[derive(Clone, Copy, Serialize)]
struct Rect {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[cfg(any(windows, test))]
impl Rect {
    fn right(self) -> i32 {
        self.x.saturating_add(self.width)
    }
    fn bottom(self) -> i32 {
        self.y.saturating_add(self.height)
    }
    fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && self.right() > other.x
            && self.y < other.bottom()
            && self.bottom() > other.y
    }
    fn covered_by(self, other: Self) -> bool {
        other.x <= self.x
            && other.y <= self.y
            && other.right() >= self.right()
            && other.bottom() >= self.bottom()
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Scene {
    window: Rect,
    work_area: Rect,
    scale: f64,
    foreground: Option<Rect>,
    fullscreen: bool,
    idle_seconds: Option<u32>,
    left_edge: bool,
    right_edge: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum MoveMode {
    Travel,
    Peek,
    Recover,
}

#[cfg(any(windows, test))]
impl Scene {
    fn exclude_neighbor(&mut self, screen: Rect, other: Rect) {
        if screen.y < other.bottom() && screen.bottom() > other.y {
            // 留足半个窗口的空间，显示器有小缝隙时同样不能露到另一块屏幕上。
            let margin = self.window.width / 2;
            if other.right() <= screen.x && other.right() > screen.x.saturating_sub(margin) {
                self.left_edge = false;
            }
            if other.x >= screen.right() && other.x < screen.right().saturating_add(margin) {
                self.right_edge = false;
            }
        }
    }

    fn destination(&self, x: i32, y: i32, mode: MoveMode) -> (i32, i32) {
        let work = self.work_area;
        let size = self.window;
        let overhang = if mode == MoveMode::Peek && work.width >= size.width {
            (size.width / 2 - (6.0 * self.scale).ceil() as i32).max(0)
        } else {
            0
        };
        let left = work
            .x
            .saturating_sub(if self.left_edge { overhang } else { 0 });
        let right = work
            .right()
            .saturating_sub(size.width)
            .max(work.x)
            .saturating_add(if self.right_edge { overhang } else { 0 });
        // 300×360 透明主窗的脚底位于底边上方约 30 个逻辑像素。
        let bottom = work
            .bottom()
            .saturating_sub(size.height)
            .saturating_add((30.0 * self.scale).round() as i32)
            .max(work.y);
        (x.clamp(left, right), y.clamp(work.y, bottom))
    }
}

fn main_only(label: &str) -> Result<(), &'static str> {
    if label == "main" {
        Ok(())
    } else {
        Err(UNAVAILABLE)
    }
}

#[cfg(windows)]
pub(super) fn idle_seconds()->Option<u32>{native::idle_seconds()}

#[cfg(windows)]
mod native {
    use super::*;
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::System::SystemInformation::GetTickCount;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
    use windows::Win32::UI::WindowsAndMessaging::{
        GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowRect,
        GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetWindowPos, SWP_NOACTIVATE,
        SWP_NOOWNERZORDER, SWP_NOSIZE, SWP_NOZORDER,
    };

    fn bounds(handle: HWND) -> Option<Rect> {
        let mut rect = RECT::default();
        unsafe {
            GetWindowRect(handle, &mut rect).ok()?;
        }
        let width = rect.right.checked_sub(rect.left)?;
        let height = rect.bottom.checked_sub(rect.top)?;
        (width > 0 && height > 0).then_some(Rect {
            x: rect.left,
            y: rect.top,
            width,
            height,
        })
    }

    fn foreground() -> Option<Rect> {
        unsafe {
            let active = GetForegroundWindow();
            if active.is_invalid()
                || active == GetDesktopWindow()
                || active == GetShellWindow()
                || IsIconic(active).as_bool()
                || !IsWindowVisible(active).as_bool()
            {
                return None;
            }
            let mut id = 0;
            GetWindowThreadProcessId(active, Some(&mut id));
            if id == 0 || id == std::process::id() {
                return None;
            }
            bounds(active)
        }
    }

    pub(super) fn idle_seconds() -> Option<u32> {
        let mut info = LASTINPUTINFO {
            cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            GetLastInputInfo(&mut info)
                .as_bool()
                .then(|| GetTickCount().wrapping_sub(info.dwTime) / 1000)
        }
    }

    fn screen(m: &tauri::Monitor) -> Rect {
        Rect {
            x: m.position().x,
            y: m.position().y,
            width: m.size().width as i32,
            height: m.size().height as i32,
        }
    }

    pub(super) fn read(
        window: &WebviewWindow,
        read_idle: bool,
        edges: bool,
    ) -> Result<(Scene, HWND), &'static str> {
        let hwnd = window.hwnd().map_err(|_| UNAVAILABLE)?;
        if unsafe { IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() } {
            return Err(UNAVAILABLE);
        }
        let monitor = window.current_monitor().ok().flatten().ok_or(UNAVAILABLE)?;
        let scale = monitor.scale_factor();
        let window_rect = bounds(hwnd).ok_or(UNAVAILABLE)?;
        let full = screen(&monitor);
        let work = monitor.work_area();
        let work_area = Rect {
            x: work.position.x,
            y: work.position.y,
            width: work.size.width as i32,
            height: work.size.height as i32,
        };
        if !scale.is_finite() || scale <= 0.0 || work_area.width <= 0 || work_area.height <= 0 {
            return Err(UNAVAILABLE);
        }
        let active = foreground().filter(|r| full.intersects(*r));
        let mut result = Scene {
            window: window_rect,
            work_area,
            scale,
            foreground: active,
            fullscreen: active.is_some_and(|r| full.covered_by(r)),
            idle_seconds: if read_idle { idle_seconds() } else { None },
            left_edge: edges && work_area.x == full.x,
            right_edge: edges && work_area.right() == full.right(),
        };
        if edges {
            for other in window.available_monitors().map_err(|_| UNAVAILABLE)? {
                result.exclude_neighbor(full, screen(&other));
            }
        }
        Ok((result, hwnd))
    }

    pub(super) fn move_window(
        window: &WebviewWindow,
        x: i32,
        y: i32,
        mode: MoveMode,
    ) -> Result<bool, &'static str> {
        let (scene, hwnd) = read(window, false, mode == MoveMode::Peek)?;
        if (scene.fullscreen && mode != MoveMode::Recover)
            || f64::from(scene.window.width) > 302.0 * scene.scale
            || f64::from(scene.window.height) > 362.0 * scene.scale
        {
            return Ok(false);
        }
        let (x, y) = scene.destination(x, y, mode);
        if (x, y) != (scene.window.x, scene.window.y) {
            unsafe {
                SetWindowPos(
                    hwnd,
                    None,
                    x,
                    y,
                    0,
                    0,
                    SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOOWNERZORDER,
                )
                .map_err(|_| UNAVAILABLE)?;
            }
        }
        Ok(true)
    }
}

#[tauri::command]
pub(super) fn desktop_scene(window: WebviewWindow, read_idle: bool) -> Result<Scene, &'static str> {
    main_only(window.label())?;
    #[cfg(windows)]
    {
        native::read(&window, read_idle, true).map(|(scene, _)| scene)
    }
    #[cfg(not(windows))]
    {
        let _ = read_idle;
        Err(UNAVAILABLE)
    }
}

#[tauri::command]
pub(super) fn move_pet(
    window: WebviewWindow,
    x: i32,
    y: i32,
    mode: MoveMode,
) -> Result<bool, &'static str> {
    main_only(window.label())?;
    #[cfg(windows)]
    {
        native::move_window(&window, x, y, mode)
    }
    #[cfg(not(windows))]
    {
        let _ = (x, y, mode);
        Err(UNAVAILABLE)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, width: i32, height: i32) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn only_the_pet_receives_scene_capabilities() {
        assert!(main_only("main").is_ok());
        for label in ["assistant-1", "main-2", "", "settings"] {
            assert!(main_only(label).is_err());
        }
        assert!(serde_json::from_str::<MoveMode>("\"arbitrary\"").is_err());
    }

    #[test]
    fn fullscreen_uses_the_screen_not_the_work_area_and_excludes_other_monitors() {
        let screen = rect(-1920, -40, 1920, 1080);
        assert!(screen.covered_by(rect(-1920, -40, 1920, 1080)));
        assert!(!screen.covered_by(rect(-1920, -40, 1920, 1032)));
        assert!(!screen.intersects(rect(0, -40, 1440, 900)));
        assert!(screen.intersects(rect(-400, 4, 900, 500)));
        assert!(!screen.intersects(rect(-1200, 1040, 100, 80)));
    }

    #[test]
    fn edge_peek_keeps_the_center_visible_and_never_straddles_another_monitor() {
        let screen = rect(-1920, 0, 1920, 1080);
        let work = rect(-1920, 0, 1920, 1032);
        let mut scene = Scene {
            window: rect(-800, 0, 450, 540),
            work_area: work,
            scale: 1.5,
            foreground: None,
            fullscreen: false,
            idle_seconds: None,
            left_edge: true,
            right_edge: true,
        };
        scene.exclude_neighbor(screen, rect(0, 0, 2560, 1600));
        scene.exclude_neighbor(screen, rect(-3840, 1100, 1920, 1080));
        assert!(scene.left_edge);
        assert!(!scene.right_edge);
        let (x, y) = scene.destination(i32::MIN, i32::MAX, MoveMode::Peek);
        assert!(x < work.x && x + 225 > work.x);
        assert_eq!(y, 1032 - 540 + 45);
        assert_eq!(
            scene.destination(i32::MAX, i32::MIN, MoveMode::Peek),
            (-450, 0)
        );
        assert_eq!(scene.destination(x, y, MoveMode::Recover), (-1920, y));
        assert_eq!(scene.destination(x, y, MoveMode::Travel), (-1920, y));
    }

    #[test]
    fn tiny_monitor_and_an_offset_taskbar_never_invert_the_permitted_range() {
        let mut scene = Scene {
            window: rect(0, 0, 600, 720),
            work_area: rect(48, 20, 400, 500),
            scale: 2.0,
            foreground: None,
            fullscreen: false,
            idle_seconds: None,
            left_edge: false,
            right_edge: false,
        };
        assert_eq!(scene.destination(0, 1000, MoveMode::Travel), (48, 20));
        scene.work_area.width = 1400;
        assert_eq!(scene.destination(3000, -8, MoveMode::Travel), (848, 20));
    }
}
