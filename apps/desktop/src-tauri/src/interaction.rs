use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

const GRID: usize = 128;
const MASK_BYTES: usize = GRID * GRID / 8;
const MAX_CONTROLS: usize = 20;
const LEASE: Duration = Duration::from_secs(2);

#[derive(Clone, Deserialize)]
pub struct Rect {
    left: f64,
    top: f64,
    width: f64,
    height: f64,
    #[serde(default)]
    radius: f64,
}

impl Rect {
    fn valid(&self) -> bool {
        [self.left, self.top, self.width, self.height, self.radius]
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0 && *v <= 4096.0)
    }

    fn contains(&self, x: f64, y: f64) -> bool {
        if x < self.left
            || y < self.top
            || x >= self.left + self.width
            || y >= self.top + self.height
        {
            return false;
        }
        let radius = self.radius.min(self.width / 2.0).min(self.height / 2.0);
        let cx = x.clamp(self.left + radius, self.left + self.width - radius);
        let cy = y.clamp(self.top + radius, self.top + self.height - radius);
        (x - cx).powi(2) + (y - cy).powi(2) <= radius.powi(2)
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HitMap {
    pet: Rect,
    mask: Vec<u8>,
    controls: Vec<Rect>,
    pressed: bool,
}

impl HitMap {
    fn valid(&self) -> bool {
        self.mask.len() == MASK_BYTES
            && self.controls.len() <= MAX_CONTROLS
            && self.pet.valid()
            && self.controls.iter().all(Rect::valid)
    }

    fn pet_contains(&self, x: f64, y: f64) -> bool {
        if !self.pet.contains(x, y) || self.pet.width <= 0.0 || self.pet.height <= 0.0 {
            return false;
        }
        let column = ((x - self.pet.left) / self.pet.width * GRID as f64) as usize;
        let row = ((y - self.pet.top) / self.pet.height * GRID as f64) as usize;
        let index = row.min(GRID - 1) * GRID + column.min(GRID - 1);
        self.mask[index / 8] & (1 << (index % 8)) != 0
    }
}

#[derive(Default)]
pub struct InteractionState {
    snapshot: Mutex<Snapshot>,
    cursor_dirty: AtomicBool,
}

impl InteractionState {
    pub(super) fn invalidate_cursor(&self) {
        self.cursor_dirty.store(true, Ordering::Release);
    }

    fn sync_cursor(&self, applied: &mut bool, next: bool, set: impl FnOnce(bool) -> bool) -> bool {
        // 在调用窗口 API 前取走标记，避免覆盖调用期间另一次面板切换的失效请求。
        if !self.cursor_dirty.swap(false, Ordering::AcqRel) && *applied == next {
            return true;
        }
        if set(next) {
            *applied = next;
            true
        } else {
            self.invalidate_cursor();
            false
        }
    }
}

#[derive(Default)]
struct Snapshot {
    map: Option<HitMap>,
    updated: Option<Instant>,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Hover {
    over_pet: bool,
    over_controls: bool,
    unavailable: bool,
}

impl Snapshot {
    fn hit_test(&self, x: f64, y: f64, manual: bool, now: Instant) -> (bool, Hover) {
        let fresh = self
            .updated
            .is_some_and(|at| now.duration_since(at) < LEASE);
        let map = self.map.as_ref().filter(|_| fresh && !manual);
        let over_pet = map.is_some_and(|map| map.pet_contains(x, y));
        let over_controls =
            map.is_some_and(|map| map.controls.iter().any(|rect| rect.contains(x, y)));
        let pressed = map.is_some_and(|map| map.pressed);
        (
            manual || !(over_pet || over_controls || pressed),
            Hover {
                over_pet,
                over_controls,
                unavailable: self.updated.is_some() && !fresh,
            },
        )
    }
}

#[tauri::command]
pub fn update_hit_map(app: AppHandle, map: HitMap) -> Result<(), String> {
    if !map.valid() {
        return Err("invalid pet interaction map".into());
    }
    let state = app.state::<InteractionState>();
    let mut snapshot = state
        .snapshot
        .lock()
        .map_err(|_| "pet interaction unavailable")?;
    snapshot.map = Some(map);
    snapshot.updated = Some(Instant::now());
    Ok(())
}

/// 原生读取光标，不依赖已穿透窗口继续收到 pointermove；不记录或广播桌面坐标。
pub fn start(app: AppHandle) {
    std::thread::spawn(move || {
        let mut ignored = false;
        let mut last_hover = None;
        let mut last_emit = Instant::now();
        loop {
            std::thread::sleep(Duration::from_millis(16));
            let Some(window) = app.get_webview_window("main") else {
                break;
            };
            let geometry = (
                window.cursor_position(),
                window.inner_position(),
                window.scale_factor(),
            );
            let unavailable = (
                true,
                Hover {
                    over_pet: false,
                    over_controls: false,
                    unavailable: true,
                },
            );
            let state = app.state::<InteractionState>();
            let (next_ignored, mut hover) = match geometry {
                (Ok(cursor), Ok(origin), Ok(scale)) if scale.is_finite() && scale > 0.0 => {
                    let x = (cursor.x - origin.x as f64) / scale;
                    let y = (cursor.y - origin.y as f64) / scale;
                    let manual = crate::with_settings(&app, |settings| settings.click_through);
                    state
                        .snapshot
                        .lock()
                        .map(|snapshot| snapshot.hit_test(x, y, manual, Instant::now()))
                        .unwrap_or(unavailable)
                }
                _ => unavailable,
            };
            if !state.sync_cursor(&mut ignored, next_ignored, |value| {
                window.set_ignore_cursor_events(value).is_ok()
            }) {
                hover.unavailable = true;
            }
            // 重载后的 WebView 也需拿到当前悬停状态，即使光标没有移动。
            if last_hover != Some(hover) || last_emit.elapsed() >= Duration::from_secs(1) {
                if window.emit("maneki://pointer-region", hover).is_ok() {
                    last_hover = Some(hover);
                    last_emit = Instant::now();
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_controls_are_bounded_and_validated_individually() {
        let rect = Rect {
            left: 20.0,
            top: 8.0,
            width: 42.0,
            height: 42.0,
            radius: 21.0,
        };
        let mut map = HitMap {
            pet: rect.clone(),
            mask: vec![0; MASK_BYTES],
            controls: vec![rect.clone(); 20],
            pressed: false,
        };
        assert!(map.valid());
        map.controls.push(rect);
        assert!(!map.valid());
        map.controls.pop();
        map.controls[19].width = -1.0;
        assert!(!map.valid());
        map.controls.clear();
        map.mask.pop();
        assert!(!map.valid());
    }

    #[test]
    fn opening_panel_outside_window_restores_pass_through_without_cursor_motion() {
        let state = InteractionState::default();
        let mut ignored = true;
        let mut actual = false; // assistant_view 已直接恢复点击，光标仍在空白处。
        state.invalidate_cursor();
        assert!(state.sync_cursor(&mut ignored, true, |value| {
            actual = value;
            true
        }));
        assert!(actual);
        assert!(state.sync_cursor(&mut ignored, true, |_| panic!("redundant window call")));
        assert!(state.sync_cursor(&mut ignored, false, |value| !value));
        assert!(!ignored);
    }

    #[test]
    fn failed_or_overlapping_cursor_changes_are_retried() {
        let state = InteractionState::default();
        let mut ignored = true;
        state.invalidate_cursor();
        assert!(!state.sync_cursor(&mut ignored, true, |_| false));
        let mut calls = 0;
        for attempt in 0..2 {
            assert!(state.sync_cursor(&mut ignored, true, |_| {
                calls += 1;
                if attempt == 0 {
                    state.invalidate_cursor();
                }
                true
            }));
        }
        assert_eq!(calls, 2);
    }

    #[test]
    fn transparent_pixels_and_letterbox_are_not_interactive() {
        let mut map = HitMap {
            pet: Rect {
                left: 10.0,
                top: 20.0,
                width: 128.0,
                height: 128.0,
                radius: 0.0,
            },
            mask: vec![0; MASK_BYTES],
            controls: vec![],
            pressed: false,
        };
        let index = 64 * GRID + 64;
        map.mask[index / 8] |= 1 << (index % 8);
        assert!(map.pet_contains(74.5, 84.5));
        assert!(!map.pet_contains(11.0, 21.0));
        assert!(!map.pet_contains(138.0, 148.0));
        assert!(!map.pet_contains(-10.0, -20.0));
    }

    #[test]
    fn rounded_control_corners_pass_through() {
        let rect = Rect {
            left: 10.0,
            top: 20.0,
            width: 100.0,
            height: 40.0,
            radius: 20.0,
        };
        assert!(rect.contains(60.0, 40.0));
        assert!(!rect.contains(10.1, 20.1));
        assert!(!rect.contains(110.0, 40.0));
        assert!(!Rect {
            width: f64::NAN,
            ..rect
        }
        .valid());
    }

    #[test]
    fn dragging_holds_interaction_but_expired_maps_and_manual_mode_pass_through() {
        let now = Instant::now();
        let snapshot = Snapshot {
            map: Some(HitMap {
                pet: Rect {
                    left: 0.0,
                    top: 0.0,
                    width: 128.0,
                    height: 128.0,
                    radius: 0.0,
                },
                mask: vec![0; MASK_BYTES],
                controls: vec![Rect {
                    left: 0.0,
                    top: 130.0,
                    width: 100.0,
                    height: 40.0,
                    radius: 20.0,
                }],
                pressed: true,
            }),
            updated: Some(now),
        };
        assert!(!snapshot.hit_test(200.0, 200.0, false, now).0);
        assert!(snapshot.hit_test(50.0, 150.0, false, now).1.over_controls);
        assert!(snapshot.hit_test(50.0, 150.0, true, now).0);
        let (ignored, hover) = snapshot.hit_test(50.0, 150.0, false, now + LEASE);
        assert!(ignored);
        assert!(hover.unavailable);
        assert!(!hover.over_controls);
    }
}
