use std::sync::Mutex;
use tauri::{Monitor, PhysicalPosition, PhysicalRect, PhysicalSize, WebviewWindow};

type Point = PhysicalPosition<i32>;
type Size = PhysicalSize<u32>;
type Bounds = PhysicalRect<i32, u32>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum View {
    Pet,
    Compact,
    Board,
}

impl View {
    fn requested(open: bool, compact: Option<bool>) -> Self {
        match (open, compact) {
            (false, _) => Self::Pet,
            (true, Some(true)) => Self::Compact,
            (true, _) => Self::Board,
        }
    }

    // 和 CSS 保持一致。紧凑模式按实际窗口百分比定位，另外两种模式从底部起算。
    fn center(self, size: Size, scale: f64) -> Point {
        let width = f64::from(size.width);
        let height = f64::from(size.height);
        let (x, y) = match self {
            Self::Pet => (width / 2.0, height - 124.0 * scale),
            Self::Compact => (width / 2.0, height * 0.56),
            Self::Board => (144.0 * scale, height - 124.0 * scale),
        };
        Point::new(x.round() as i32, y.round() as i32)
    }

    fn place(self, anchor: Point, scale: f64, work: Option<Bounds>) -> Placement {
        let (width, height) = match self {
            Self::Pet => (300.0, 360.0),
            Self::Compact => (480.0, 400.0),
            Self::Board => (760.0, 640.0),
        };
        let mut size = Size::new(
            (width * scale).round() as u32,
            (height * scale).round() as u32,
        );
        if let Some(area) = work {
            size.width = size.width.min(area.size.width);
            size.height = size.height.min(area.size.height);
        }
        let center = self.center(size, scale);
        let mut position = Point::new(
            anchor.x.saturating_sub(center.x),
            anchor.y.saturating_sub(center.y),
        );
        if let Some(area) = work {
            let min = area.position;
            let max_x = min.x.saturating_add_unsigned(area.size.width - size.width);
            let max_y = min
                .y
                .saturating_add_unsigned(area.size.height - size.height);
            position.x = position.x.clamp(min.x, max_x);
            position.y = position.y.clamp(min.y, max_y);
        }
        Placement {
            view: self,
            anchor,
            bounds: Bounds { position, size },
        }
    }
}

#[derive(Clone, Copy)]
struct Placement {
    view: View,
    anchor: Point,
    bounds: Bounds,
}

impl Placement {
    // 副窗靠边夹取后，按实际显示的中心摆放透明主窗。只夹取一次，否则两层控件会错位。
    // 保留最初的锚点，收起时还原。用户拖动后由 pet_anchor 改用实际位置。
    fn pet_behind(self, scale: f64) -> Self {
        let center = self.view.center(self.bounds.size, scale);
        let visible = Point::new(
            self.bounds.position.x.saturating_add(center.x),
            self.bounds.position.y.saturating_add(center.y),
        );
        Self {
            anchor: self.anchor,
            ..View::Pet.place(visible, scale, None)
        }
    }
}

// 让位时保存未夹取的宠物中心。窗口被拖动或系统改变尺寸后以实际位置为准。
fn pet_anchor(previous: Option<Placement>, actual: Bounds, scale: f64) -> Point {
    let view = match previous {
        Some(last)
            if last.bounds.position == actual.position && last.bounds.size == actual.size =>
        {
            return last.anchor;
        }
        Some(last) => last.view,
        None => View::Pet,
    };
    let offset = view.center(actual.size, scale);
    Point::new(
        actual.position.x.saturating_add(offset.x),
        actual.position.y.saturating_add(offset.y),
    )
}

fn contains(bounds: Bounds, point: Point) -> bool {
    let min = bounds.position;
    point.x >= min.x
        && point.x.abs_diff(min.x) < bounds.size.width
        && point.y >= min.y
        && point.y.abs_diff(min.y) < bounds.size.height
}

fn screen(monitor: &Monitor) -> Bounds {
    Bounds {
        position: *monitor.position(),
        size: *monitor.size(),
    }
}

fn work_area(monitor: &Monitor) -> Option<Bounds> {
    [*monitor.work_area(), screen(monitor)]
        .into_iter()
        .find(|rect| rect.size.width > 0 && rect.size.height > 0)
}

#[derive(Default)]
pub(super) struct WindowLayout(Mutex<Option<Placement>>);

impl WindowLayout {
    pub(super) fn apply(
        &self,
        window: &WebviewWindow,
        open: bool,
        compact: Option<bool>,
    ) -> Result<(), String> {
        self.place_windows(window, None, View::requested(open, compact))
    }

    pub(super) fn show_panel(
        &self,
        main: &WebviewWindow,
        panel: &WebviewWindow,
        compact: bool,
    ) -> Result<(), String> {
        self.place_windows(main, Some(panel), View::requested(true, Some(compact)))
    }

    fn place_windows(
        &self,
        window: &WebviewWindow,
        panel: Option<&WebviewWindow>,
        view: View,
    ) -> Result<(), String> {
        let mut previous = self.0.lock().map_err(|_| "window layout unavailable")?;
        let actual = Bounds {
            position: window.outer_position().map_err(|e| e.to_string())?,
            size: window.inner_size().map_err(|e| e.to_string())?,
        };
        let scale = window.scale_factor().map_err(|e| e.to_string())?;
        if !scale.is_finite() || scale <= 0.0 {
            return Err("invalid window scale".into());
        }
        let anchor = pet_anchor(*previous, actual, scale);
        // 宠物和窗口中心可能处在不同屏幕。全程使用物理坐标，避免混合 DPI 时换算两次。
        let monitor = window
            .available_monitors()
            .ok()
            .and_then(|monitors| monitors.into_iter().find(|m| contains(screen(m), anchor)))
            .or_else(|| window.current_monitor().ok().flatten())
            .or_else(|| window.primary_monitor().ok().flatten());
        let target_scale = monitor
            .as_ref()
            .map(Monitor::scale_factor)
            .filter(|value| value.is_finite() && *value > 0.0)
            .unwrap_or(scale);
        let work = monitor.as_ref().and_then(work_area);
        let mut next = view.place(anchor, target_scale, work);
        if work.is_none() {
            // 屏幕信息暂不可用时只调整大小，避免把关闭按钮移到屏幕上方。
            next.bounds.position = actual.position;
        }
        if let Some(panel) = panel {
            panel
                .set_position(next.bounds.position)
                .map_err(|e| e.to_string())?;
            panel
                .set_size(next.bounds.size)
                .map_err(|e| e.to_string())?;
            next = next.pet_behind(target_scale);
        }
        if next.bounds.position != actual.position {
            window
                .set_position(next.bounds.position)
                .map_err(|e| e.to_string())?;
        }
        if next.bounds.size != actual.size || scale != target_scale {
            if let Err(error) = window.set_size(next.bounds.size) {
                if next.bounds.position != actual.position {
                    let _ = window.set_position(actual.position);
                }
                return Err(error.to_string());
            }
        }
        *previous = (view != View::Pet).then_some(next);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: i32, y: i32, w: u32, h: u32) -> Bounds {
        Bounds {
            position: Point::new(x, y),
            size: Size::new(w, h),
        }
    }

    #[test]
    fn panel_keeps_the_pet_small_aligned_and_restores_its_original_position() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let work = Some(rect(-1920, -270, 1920, 1040));
            let initial = View::Pet.place(Point::new(-340, 100), scale, work);
            let anchor = pet_anchor(None, initial.bounds, scale);
            for view in [View::Board, View::Compact] {
                let panel = view.place(anchor, scale, work);
                let main = panel.pet_behind(scale);
                assert_eq!(main.bounds.size, initial.bounds.size);
                let offset = view.center(panel.bounds.size, scale);
                let actual = pet_anchor(None, main.bounds, scale);
                assert_eq!(actual.x, panel.bounds.position.x + offset.x);
                assert_eq!(actual.y, panel.bounds.position.y + offset.y);
                let original = pet_anchor(Some(main), main.bounds, scale);
                assert_eq!(original, anchor);
                let restored = View::Pet.place(original, scale, work);
                assert_eq!(restored.bounds.position, initial.bounds.position);
                let mut dragged = main.bounds;
                dragged.position.x -= 50;
                assert_eq!(pet_anchor(Some(main), dragged, scale).x, actual.x - 50);
            }
        }
    }

    #[test]
    fn default_and_compact_modes_keep_the_same_screen_anchor() {
        assert_eq!(View::requested(true, None), View::Board);
        assert_eq!(View::requested(true, Some(false)), View::Board);
        assert_eq!(View::requested(true, Some(true)), View::Compact);
        assert_eq!(View::requested(false, Some(true)), View::Pet);
        let original = rect(450, 364, 300, 360);
        let anchor = pet_anchor(None, original, 1.0);
        assert_eq!(anchor, Point::new(600, 600));
        let compact = View::Compact.place(anchor, 1.0, None);
        assert_eq!(compact.bounds.position, Point::new(360, 376));
        assert_eq!(compact.bounds.size, Size::new(480, 400));
        let board = View::Board.place(anchor, 1.0, None);
        assert_eq!(board.bounds.position, Point::new(456, 84));
        assert_eq!(board.bounds.size, Size::new(760, 640));
        assert_eq!(
            View::Pet.place(anchor, 1.0, None).bounds.position,
            original.position
        );
    }

    #[test]
    fn work_area_avoids_taskbar_and_repeated_open_does_not_lose_the_anchor() {
        let work = Some(rect(40, 30, 1880, 1010));
        let original = rect(1620, 30, 300, 360);
        let anchor = pet_anchor(None, original, 1.0);
        let compact = View::Compact.place(anchor, 1.0, work);
        assert_eq!(compact.bounds.position, Point::new(1440, 42));
        let mut prev = compact;
        for view in [View::Compact, View::Board, View::Board, View::Compact] {
            let current = pet_anchor(Some(prev), prev.bounds, 1.0);
            assert_eq!(current, anchor);
            prev = view.place(current, 1.0, work);
            if view == View::Board {
                assert_eq!(prev.bounds.position, Point::new(1160, 30));
            }
        }
        assert_eq!(prev.bounds.position, compact.bounds.position);
        let restored = View::Pet.place(pet_anchor(Some(prev), prev.bounds, 1.0), 1.0, work);
        assert_eq!(restored.bounds.position, original.position);
    }

    #[test]
    fn dragging_between_monitors_uses_new_position_and_dpi() {
        let compact = View::Compact.place(Point::new(150, 236), 1.0, Some(rect(0, 0, 1920, 1040)));
        let moved = rect(-1600, -500, 720, 600);
        let anchor = pet_anchor(Some(compact), moved, 1.5);
        assert_eq!(anchor, Point::new(-1240, -164));
        let left = rect(-1920, -720, 1920, 1040);
        assert!(contains(left, anchor));
        assert!(!contains(left, Point::new(0, 0)));
        let pet = View::Pet.place(anchor, 1.5, Some(left));
        assert_eq!(pet.bounds.position, Point::new(-1465, -518));
        assert_eq!(pet.bounds.size, Size::new(450, 540));
        assert_eq!(pet_anchor(None, pet.bounds, 1.5), anchor);
    }

    #[test]
    fn same_screen_drag_overrides_the_saved_anchor_at_fractional_scale() {
        let work = Some(rect(0, 0, 1920, 1040));
        let original = rect(1545, 0, 375, 450);
        let initial = pet_anchor(None, original, 1.25);
        let board = View::Board.place(initial, 1.25, work);
        assert_eq!(board.bounds.position, Point::new(970, 0));
        let moved = rect(400, 120, 950, 800);
        let anchor = pet_anchor(Some(board), moved, 1.25);
        assert_eq!(anchor, Point::new(580, 765));
        let pet = View::Pet.place(anchor, 1.25, work);
        assert_eq!(pet.bounds.position, Point::new(392, 470));
        assert_eq!(pet_anchor(None, pet.bounds, 1.25), anchor);
    }

    #[test]
    fn tiny_work_area_uses_its_actual_size_and_percentage_center() {
        let work = rect(-500, 35, 496, 420);
        let compact = View::Compact.place(Point::new(0, 0), 1.25, Some(work));
        assert_eq!(compact.bounds.size, work.size);
        assert_eq!(compact.bounds.position, work.position);
        assert_eq!(View::Compact.center(work.size, 1.25), Point::new(248, 235));
        let board = View::Board.place(Point::new(-480, 50), 1.25, Some(work));
        assert_eq!(board.bounds.size, work.size);
        assert_eq!(board.bounds.position, work.position);
    }
}
