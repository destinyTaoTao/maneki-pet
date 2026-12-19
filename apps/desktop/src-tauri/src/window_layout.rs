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

pub(super) const ASSISTANT_WIDTH: f64 = 520.0;
pub(super) const ASSISTANT_HEIGHT: f64 = 648.0;
const ASSISTANT_GAP: f64 = 12.0;

fn place_assistant_rect(pet: Bounds, scale: f64, work: Option<Bounds>, border: Size) -> Bounds {
    let mut size = Size::new(
        ((ASSISTANT_WIDTH * scale).round() as u32).saturating_add(border.width),
        ((ASSISTANT_HEIGHT * scale).round() as u32).saturating_add(border.height),
    );
    if let Some(area) = work {
        size.width = size.width.min(area.size.width);
        size.height = size.height.min(area.size.height);
    }
    let gap = (ASSISTANT_GAP * scale).round() as i32;
    let right_x = pet
        .position
        .x
        .saturating_add_unsigned(pet.size.width)
        .saturating_add(gap);
    let left_x = pet
        .position
        .x
        .saturating_sub(gap)
        .saturating_sub_unsigned(size.width);
    let bottom_y = pet
        .position
        .y
        .saturating_add_unsigned(pet.size.height)
        .saturating_sub_unsigned(size.height);

    let mut position = Point::new(right_x, bottom_y);
    if let Some(area) = work {
        let min = area.position;
        let max_x = min.x.saturating_add_unsigned(area.size.width - size.width);
        let max_y = min
            .y
            .saturating_add_unsigned(area.size.height - size.height);
        // 优先摆在桌宠右侧；右侧放不下时翻到左侧，最后再夹回工作区。
        let candidate_x = if right_x <= max_x {
            right_x
        } else if left_x >= min.x {
            left_x
        } else {
            right_x
        };
        position.x = candidate_x.clamp(min.x, max_x);
        position.y = bottom_y.clamp(min.y, max_y);
    }
    Bounds { position, size }
}

fn assistant_work_area(pet_window: &WebviewWindow) -> Option<(Bounds, f64, Option<Bounds>)> {
    let pet = Bounds {
        position: pet_window.outer_position().ok()?,
        size: pet_window.outer_size().ok()?,
    };
    let scale = pet_window
        .scale_factor()
        .ok()
        .filter(|v| v.is_finite() && *v > 0.0)?;
    let center = Point::new(
        pet.position.x.saturating_add_unsigned(pet.size.width / 2),
        pet.position.y.saturating_add_unsigned(pet.size.height / 2),
    );
    let monitor = pet_window
        .available_monitors()
        .ok()
        .and_then(|monitors| monitors.into_iter().find(|m| contains(screen(m), center)))
        .or_else(|| pet_window.current_monitor().ok().flatten())
        .or_else(|| pet_window.primary_monitor().ok().flatten());
    let target_scale = monitor
        .as_ref()
        .map(Monitor::scale_factor)
        .filter(|value| value.is_finite() && *value > 0.0)
        .unwrap_or(scale);
    let work = monitor.as_ref().and_then(work_area);
    Some((pet, target_scale, work))
}

// 窗口边框和标题栏也占工作区。按副窗原始缩放换算至目标屏幕，不调整桌宠位置或大小。
pub(super) fn place_assistant(main: &WebviewWindow, panel: &WebviewWindow) -> Result<(), String> {
    let Some((pet, scale, work)) = assistant_work_area(main) else {
        return panel.center().map_err(|e| e.to_string());
    };
    let outer = panel.outer_size().map_err(|e| e.to_string())?;
    let inner = panel.inner_size().map_err(|e| e.to_string())?;
    let ratio = scale
        / panel
            .scale_factor()
            .ok()
            .filter(|s| s.is_finite() && *s > 0.0)
            .unwrap_or(scale);
    let border = Size::new(
        (f64::from(outer.width.saturating_sub(inner.width)) * ratio).round() as u32,
        (f64::from(outer.height.saturating_sub(inner.height)) * ratio).round() as u32,
    );
    let target = place_assistant_rect(pet, scale, work, border);
    let client = Size::new(
        target.size.width.saturating_sub(border.width).max(1),
        target.size.height.saturating_sub(border.height).max(1),
    );
    panel
        .set_position(target.position)
        .map_err(|e| e.to_string())?;
    panel
        .set_min_size(Some(Size::new(
            client.width.min((420.0 * scale).round() as u32),
            client.height.min((480.0 * scale).round() as u32),
        )))
        .map_err(|e| e.to_string())?;
    panel.set_size(client).map_err(|e| e.to_string())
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
        let view = View::requested(open, compact);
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
    fn assistant_window_prefers_right_side_and_flips_left_near_screen_edge() {
        let work = Some(rect(0, 0, 1920, 1040));
        let pet_left = rect(100, 600, 300, 360);
        let right = place_assistant_rect(pet_left, 1.0, work, Size::new(0, 0));
        assert_eq!(right.size, Size::new(520, 648));
        assert_eq!(right.position, Point::new(412, 312));

        let pet_right = rect(1580, 600, 300, 360);
        let flipped = place_assistant_rect(pet_right, 1.0, work, Size::new(0, 0));
        assert_eq!(flipped.size, Size::new(520, 648));
        assert_eq!(flipped.position, Point::new(1048, 312));
    }

    #[test]
    fn assistant_window_clamps_to_small_work_area_and_scales_with_dpi() {
        let work = Some(rect(40, 20, 900, 700));
        let pet = rect(200, 300, 450, 540);
        let placed = place_assistant_rect(pet, 1.5, work, Size::new(0, 0));
        assert_eq!(placed.size, Size::new(780, 700));
        assert_eq!(placed.position, Point::new(160, 20));
    }

    #[test]
    fn framed_panel_keeps_the_pet_stationary_and_respects_negative_monitor_origins() {
        for scale in [1.0, 1.25, 1.5, 2.0] {
            let work = rect(-1920, -270, 1920, 1040);
            let initial = View::Pet.place(Point::new(-340, 100), scale, Some(work));
            let anchor = pet_anchor(None, initial.bounds, scale);
            let panel = place_assistant_rect(initial.bounds, scale, Some(work), Size::new(16, 43));
            assert!(panel.position.x >= -1920 && panel.position.y >= -270);
            assert!(panel.position.x + panel.size.width as i32 <= initial.bounds.position.x);
            assert!(panel.position.y + panel.size.height as i32 <= 770);
            assert_eq!(
                panel.size.height,
                ((648.0 * scale).round() as u32 + 43).min(1040)
            );
            let restored = View::Pet.place(anchor, scale, Some(work)).bounds;
            assert_eq!(restored.position, initial.bounds.position);
            assert_eq!(restored.size, initial.bounds.size);
            let mut dragged = initial.bounds;
            dragged.position.x -= 50;
            assert_eq!(pet_anchor(Some(initial), dragged, scale).x, anchor.x - 50);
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
