use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, PhysicalPosition, WindowEvent};

const GRID: usize = 128;
const MASK_BYTES: usize = GRID * GRID / 8;
const MAX_CONTROLS: usize = 20;
// 预读留出一次原生命中检查和 WebView 回传轮廓的时间，不扩大可点击区域。
const PRELOAD_MARGIN: f64 = 192.0;
const LEASE: Duration = Duration::from_secs(2);
// Windows 的 16 ms 等待可能跨过两个系统时钟周期。只调整本线程，不修改系统定时器。
const CURSOR_POLL: Duration = Duration::from_millis(if cfg!(windows) { 12 } else { 16 });

#[derive(Clone, Default, Deserialize)]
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

    fn nearby(&self, x: f64, y: f64) -> bool {
        x >= self.left - PRELOAD_MARGIN
            && x <= self.left + self.width + PRELOAD_MARGIN
            && y >= self.top - PRELOAD_MARGIN
            && y <= self.top + self.height + PRELOAD_MARGIN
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

#[derive(Clone, Default)]
pub struct InteractionState {
    snapshot: Arc<Mutex<Snapshot>>,
    cursor_dirty: Arc<AtomicBool>,
    tracker: Arc<OnceLock<std::thread::Thread>>,
}

impl InteractionState {
    fn update(&self, map: HitMap) -> Result<(), String> {
        if !map.valid() {
            return Err("invalid pet interaction map".into());
        }
        let mut snapshot = self
            .snapshot
            .lock()
            .map_err(|_| "pet interaction unavailable")?;
        snapshot.map = Some(map);
        snapshot.updated = Some(Instant::now());
        drop(snapshot);
        // 光标跳过预读区时，拿到首张新轮廓就复核命中，不再等完整的轮询间隔。
        if let Some(tracker) = self.tracker.get() {
            tracker.unpark();
        }
        Ok(())
    }

    #[cfg(test)]
    fn update_controls(&self, controls: Vec<Rect>, pressed: bool) -> Result<(), String> {
        self.update(HitMap {
            pet: Rect::default(),
            mask: vec![0; MASK_BYTES],
            controls,
            pressed,
        })
    }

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
    #[serde(skip_serializing_if = "Option::is_none")]
    near_pet: Option<bool>,
    stationary: bool,
    over_pet: bool,
    over_controls: bool,
    unavailable: bool,
}

impl Snapshot {
    fn hit_test(&self, x: f64, y: f64, manual: bool, now: Instant) -> (bool, Hover) {
        let fresh = self
            .updated
            .is_some_and(|at| now.duration_since(at) < LEASE);
        let valid = self.map.as_ref().filter(|_| fresh);
        let near_pet = valid
            .filter(|m| m.pet.width > 0.0 && m.pet.height > 0.0)
            .map(|m| m.pet.nearby(x, y));
        let map = valid.filter(|_| !manual);
        let over_pet = map.is_some_and(|map| map.pet_contains(x, y));
        let over_controls =
            map.is_some_and(|map| map.controls.iter().any(|rect| rect.contains(x, y)));
        let pressed = map.is_some_and(|map| map.pressed);
        (
            manual || !(over_pet || over_controls || pressed),
            Hover {
                stationary: false,
                near_pet,
                over_pet,
                over_controls,
                unavailable: self.updated.is_some() && !fresh,
            },
        )
    }
}

#[tauri::command]
pub fn update_hit_map(window: tauri::WebviewWindow, map: HitMap) -> Result<(), String> {
    if window.label() != "main" {
        return Err("not the pet window".into());
    }
    window.state::<InteractionState>().update(map)
}

#[derive(Clone, Copy)]
struct Geometry {
    origin: PhysicalPosition<i32>,
    scale: f64,
    checked: Instant,
}

/// 光标仍逐帧读取。窗口位置和 DPI 只在变化时重取，兜底复核避免漏掉系统事件。
fn geometry(
    saved: &mut Option<Geometry>,
    dirty: &AtomicBool,
    now: Instant,
    read: impl FnOnce() -> Option<(PhysicalPosition<i32>, f64)>,
) -> Option<Geometry> {
    if !dirty.swap(false, Ordering::AcqRel)
        && saved.is_some_and(|g| now.duration_since(g.checked) < Duration::from_millis(250))
    {
        return *saved;
    }
    *saved = read().and_then(|(origin, scale)| {
        (scale.is_finite() && scale > 0.0).then_some(Geometry {
            origin,
            scale,
            checked: now,
        })
    });
    *saved
}

#[cfg(windows)]
fn cursor_position(_window: &tauri::WebviewWindow) -> Option<PhysicalPosition<f64>> {
    use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetCursorPos};

    // 与 tao 的 Windows 实现使用相同的屏幕坐标，避免每帧往返 Tauri 主线程。
    let mut point = POINT::default();
    // SAFETY: 系统只在调用期间写入此线程栈上的 POINT，读取失败时沿用穿透降级。
    unsafe { GetCursorPos(&mut point) }.ok()?;
    Some(PhysicalPosition::new(
        f64::from(point.x),
        f64::from(point.y),
    ))
}

#[cfg(not(windows))]
fn cursor_position(window: &tauri::WebviewWindow) -> Option<PhysicalPosition<f64>> {
    window.cursor_position().ok()
}

// 仅比较预读范围内的相邻采样。离开后立即丢弃位置，不将坐标传出命中线程。
fn cursor_stationary(
    movement: &mut Option<(PhysicalPosition<f64>, Instant)>,
    cursor: Option<PhysicalPosition<f64>>,
    now: Instant,
) -> bool {
    let Some(position) = cursor else {
        *movement = None;
        return false;
    };
    if let Some((last, changed)) = *movement {
        if last == position {
            return now.duration_since(changed) >= Duration::from_secs(8);
        }
    }
    *movement = Some((position, now));
    false
}

/// 原生读取光标，不依赖已穿透窗口继续收到 pointermove；不记录或广播桌面坐标。
pub fn start(app: AppHandle) {
    let Some(main) = app.get_webview_window("main") else {
        return;
    };
    track_window(&main, app.state::<InteractionState>().inner().clone());
}

fn track_window(window: &tauri::WebviewWindow, state: InteractionState) {
    let app = window.app_handle().clone();
    let label = window.label().to_string();
    let dirty = Arc::new(AtomicBool::new(true));
    let changed = dirty.clone();
    window.on_window_event(move |event| {
        if matches!(
            event,
            WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. }
        ) {
            changed.store(true, Ordering::Release);
        }
    });
    std::thread::spawn(move || {
        let _ = state.tracker.set(std::thread::current());
        let mut saved = None;
        let mut ignored = false;
        let mut last_hover = None;
        let mut movement = None;
        let mut last_emit = Instant::now();
        loop {
            std::thread::park_timeout(CURSOR_POLL);
            let Some(window) = app.get_webview_window(&label) else {
                break;
            };
            let placement = geometry(&mut saved, &dirty, Instant::now(), || {
                Some((window.inner_position().ok()?, window.scale_factor().ok()?))
            });
            let unavailable = (
                true,
                Hover {
                    near_pet: None,
                    stationary: false,
                    over_pet: false,
                    over_controls: false,
                    unavailable: true,
                },
            );
            let cursor = cursor_position(&window);
            let (next_ignored, mut hover) = match (cursor, placement) {
                (Some(cursor), Some(Geometry { origin, scale, .. })) => {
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
                hover.near_pet = None;
                hover.unavailable = true;
            }
            hover.stationary = cursor_stationary(
                &mut movement,
                cursor.filter(|_| hover.near_pet == Some(true) && !hover.unavailable),
                Instant::now(),
            );
            // 重载后的 WebView 也需拿到当前悬停状态，即使光标没有移动。
            if label == "main"
                && (last_hover != Some(hover) || last_emit.elapsed() >= Duration::from_secs(1))
            {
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
    fn panel_regions_are_independent_and_never_claim_the_pet() {
        let panel = InteractionState::default();
        let pet = InteractionState::default();
        let control = Rect {
            left: 10.0,
            top: 12.0,
            width: 60.0,
            height: 60.0,
            radius: 30.0,
        };
        panel.update_controls(vec![control.clone()], false).unwrap();
        assert!(panel
            .update_controls(vec![control; MAX_CONTROLS + 1], false)
            .is_err());
        let now = Instant::now();
        let snapshot = panel.snapshot.lock().unwrap();
        let (ignore, hover) = snapshot.hit_test(40.0, 42.0, false, now);
        assert!(!ignore && hover.over_controls && !hover.over_pet);
        assert!(snapshot.hit_test(10.0, 12.0, false, now).0);
        assert!(snapshot.hit_test(40.0, 42.0, true, now).0);
        assert!(snapshot.hit_test(40.0, 42.0, false, now + LEASE).0);
        assert!(
            pet.snapshot
                .lock()
                .unwrap()
                .hit_test(40.0, 42.0, false, now)
                .0
        );
    }

    #[test]
    fn placement_rechecks_changes_during_reads_and_never_reuses_a_failed_position() {
        let mut saved = None;
        let dirty = AtomicBool::new(false);
        let now = Instant::now();
        let pos = PhysicalPosition::new(120, -40);
        geometry(&mut saved, &dirty, now, || Some((pos, 1.0))).unwrap();
        let cached = geometry(&mut saved, &dirty, now, || panic!("repeated read")).unwrap();
        assert_eq!(cached.origin, pos);
        dirty.store(true, Ordering::Release);
        let changed = geometry(&mut saved, &dirty, now, || {
            dirty.store(true, Ordering::Release);
            Some((PhysicalPosition::new(20, 15), 1.5))
        })
        .unwrap();
        assert_eq!(changed.scale, 1.5);
        assert!(geometry(&mut saved, &dirty, now, || None).is_none());
        assert!(geometry(&mut saved, &dirty, now, || Some((pos, f64::NAN))).is_none());
        geometry(&mut saved, &dirty, now, || Some((pos, 1.0))).unwrap();
        let later = now + Duration::from_millis(250);
        assert!(geometry(&mut saved, &dirty, later, || None).is_none());
    }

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
        let mut actual = false; // 托盘已直接恢复点击，光标仍在空白处。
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
    fn parked_cursor_needs_eight_continuous_seconds_in_range() {
        let start = Instant::now();
        let mut movement = None;
        let old = Some(PhysicalPosition::new(-140.0, 220.0));
        let new = Some(PhysicalPosition::new(-139.0, 220.0));
        let mut check =
            |p, ms| cursor_stationary(&mut movement, p, start + Duration::from_millis(ms));
        assert!(!check(old, 0));
        assert!(!check(old, 7_999));
        assert!(check(old, 8_000));
        assert!(!check(new, 8_100));
        assert!(!check(new, 16_099));
        assert!(check(new, 16_100));
        assert!(!check(None, 16_200));
        assert!(!check(new, 30_000));
        assert!(!check(None, 31_000));
        assert!(movement.is_none());
    }

    #[test]
    fn proximity_only_requests_pixels_and_never_claims_clicks() {
        let now = Instant::now();
        let mut snapshot = Snapshot::default();
        let (_, unknown) = snapshot.hit_test(-800.0, 20.0, false, now);
        assert_eq!(unknown.near_pet, None);
        assert!(!unknown.unavailable);
        snapshot.updated = Some(now);
        snapshot.map = Some(HitMap {
            pet: Rect::default(),
            mask: vec![0; MASK_BYTES],
            controls: vec![],
            pressed: false,
        });
        assert_eq!(snapshot.hit_test(5.0, 10.0, false, now).1.near_pet, None);
        snapshot.map = Some(HitMap {
            pet: Rect {
                left: 38.0,
                top: 124.0,
                width: 224.0,
                height: 224.0,
                radius: 0.0,
            },
            mask: vec![0; MASK_BYTES],
            controls: vec![],
            pressed: false,
        });
        snapshot.updated = Some(now);
        for (x, y) in [(-154.0, -68.0), (454.0, 540.0), (150.0, 236.0)] {
            let (pass_through, hover) = snapshot.hit_test(x, y, false, now);
            assert!(pass_through && !hover.over_pet && !hover.over_controls);
            assert_eq!(hover.near_pet, Some(true));
        }
        for (x, y) in [
            (-154.1, 200.0),
            (455.0, 200.0),
            (38.0, -69.0),
            (38.0, 541.0),
        ] {
            let (pass_through, hover) = snapshot.hit_test(x, y, false, now);
            assert!(pass_through);
            assert_eq!(hover.near_pet, Some(false));
            let (expired, hover) = snapshot.hit_test(x, y, false, now + LEASE);
            assert!(expired && hover.unavailable);
            assert_eq!(hover.near_pet, None);
        }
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
