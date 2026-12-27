use std::time::{Duration, Instant};
mod travel;
pub use travel::{Inertia, Mode, Slide};

pub fn frame_at(elapsed: Duration, hz: u64) -> u64 {
    (elapsed.as_nanos() * u128::from(hz) / 1_000_000_000) as u64
}

pub fn next_frame(elapsed: Duration, hz: u64) -> Duration {
    Duration::from_nanos(((frame_at(elapsed, hz) + 1) * 1_000_000_000).div_ceil(hz))
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Clone, Copy)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    edge: i32,
}

impl Area {
    pub fn new((left, top, right, bottom): (i32, i32, i32, i32), edge: i32) -> Self {
        // 旧壳的 30 px 脚底留白中有 12 px 在视频矩形之外。
        let bottom = bottom - edge + (18 * edge + 112) / 224;
        Self {
            left,
            top,
            right: (right - edge).max(left),
            bottom: bottom.max(top),
            edge,
        }
    }
    pub fn clamp(&self, p: Point) -> Point {
        Point {
            x: p.x.clamp(self.left, self.right),
            y: p.y.clamp(self.top, self.bottom),
        }
    }
    pub fn plan(&self, start: Point, run_next: bool, seed: u64) -> Option<Leg> {
        let from = self.clamp(start);
        let scale = f64::from(self.edge) / 224.0;
        let room = f64::from((from.x - self.left).max(self.right - from.x)) / scale;
        if room < 80. || self.top >= self.bottom {
            return None;
        }
        let run = run_next && room >= 300.;
        let dx = if run {
            360. + (seed % 401) as f64
        } else {
            145. + (seed % 181) as f64
        };
        let dx = (dx.min(room) * scale).round() as i32;
        let rise = if seed % 11 < 2 {
            0
        } else {
            dx * (22 + (seed / 11 % 43) as i32) / 100
        };
        let offset = |p: i32, lo: i32, hi: i32, distance: i32, negative: bool| {
            let d = distance.min((p - lo).max(hi - p));
            if hi - p < d || (negative && p - lo >= d) {
                p - d
            } else {
                p + d
            }
        };
        // Windows 系统时间以 100 ns 为粒度，不能拿最低两位作为方向。
        let to = Point {
            x: offset(from.x, self.left, self.right, dx, seed % 97 < 48),
            y: offset(from.y, self.top, self.bottom, rise, seed % 127 < 63),
        };
        let distance = f64::from(dx).hypot(f64::from(to.y - from.y)) / scale;
        let steps = (distance / if run { 86. } else { 62. }).round().max(1.);
        let duration = Duration::from_secs_f64(steps * if run { 0.8 / 3. } else { 0.4 });
        Some(Leg {
            from,
            to,
            run,
            duration,
        })
    }
}

pub struct Leg {
    from: Point,
    to: Point,
    run: bool,
    pub duration: Duration,
}

impl Leg {
    pub fn clip(&self) -> &'static str {
        if self.run {
            "run"
        } else {
            "walk"
        }
    }
    pub fn left(&self) -> bool {
        self.to.x < self.from.x
    }
    pub fn at(&self, elapsed: Duration) -> Point {
        if elapsed >= self.duration {
            return self.to;
        }
        let length = self.duration.as_secs_f64();
        let s = elapsed.as_secs_f64();
        let ramp = (length * 0.15).min(0.11);
        let distance = if s < ramp {
            s * s / (2. * ramp)
        } else if length - s < ramp {
            length - ramp - (length - s).powi(2) / (2. * ramp)
        } else {
            s - ramp / 2.
        };
        let t = distance / (length - ramp);
        Point {
            x: self.from.x + (f64::from(self.to.x - self.from.x) * t).round() as i32,
            y: self.from.y
                + (f64::from(self.to.y - self.from.y) * t * t * (3. - 2. * t)).round() as i32,
        }
    }
}

#[derive(Default)]
pub struct Approach(Option<(Point, Instant)>);

impl Approach {
    pub fn blocks(&mut self, near: Option<Point>, now: Instant) -> bool {
        let Some(p) = near else {
            self.0 = None;
            return false;
        };
        if let Some((last, when)) = self.0 {
            if p == last {
                return now.duration_since(when) < Duration::from_secs(8);
            }
        }
        self.0 = Some((p, now));
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_motion_respects_dpi_edges_neighbors_and_visible_feet() {
        let area = Area::new((-1920, -90, 0, 990), 336);
        let from = Point { x: -1680, y: 30 };
        assert_eq!(area.bottom, 681);
        assert_eq!(area.peek(from, false, false), from);
        assert_eq!(area.peek(from, false, true).x, area.right + 159);
        assert_eq!(area.peek(from, true, true).x, area.left - 159);
        assert_eq!(area.perch(from, Some((-1700, 410, -900))).y, 101);
        assert_eq!(area.perch(from, Some((-1700, -60, -900))).y, area.bottom);
        let edge = Point {
            x: area.right,
            y: area.bottom,
        };
        let leg = area.patrol(edge, true).unwrap();
        assert!(leg.left());
        assert_eq!(leg.at(leg.duration).y, area.bottom);
    }

    #[test]
    fn flick_and_bounce_settle_without_crossing_the_screen_or_catching_up_after_sleep() {
        let field = Area::new((0, 0, 1360, 780), 224);
        for bounce in [true, false] {
            let mut motion = Inertia::new(Point { x: 600, y: 400 }, (12., -4.), field, bounce);
            let (mut position, _) = motion.step(Duration::from_secs(3600));
            assert!((position.x - 600).abs() < 145);
            let mut done = false;
            for _ in 0..360 {
                (position, done) = motion.step(Duration::from_millis(16));
                assert_eq!(field.clamp(position), position);
                if done {
                    break;
                }
            }
            assert!(done);
            if bounce {
                assert_eq!(position.y, field.bottom);
            }
        }
    }

    #[test]
    fn a_hundred_nanosecond_clock_can_choose_all_four_directions() {
        let room = Area::new((0, 0, 3840, 2160), 336);
        let start = Point { x: 1600, y: 920 };
        let mut choices = std::collections::HashSet::new();
        for tick in 1..400 {
            let leg = room.plan(start, false, tick * 100).unwrap();
            let end = leg.at(leg.duration);
            if end.y != start.y {
                choices.insert((end.x < start.x, end.y < start.y));
            }
        }
        assert_eq!(choices.len(), 4);
    }

    #[test]
    fn time_selects_source_frame_without_rounding_drift_or_a_catch_up_burst() {
        assert_eq!(frame_at(Duration::from_millis(33), 30), 0);
        assert_eq!(frame_at(Duration::from_millis(34), 30), 1);
        assert_eq!(frame_at(Duration::from_millis(3600), 30), 108);
        assert_eq!(frame_at(Duration::from_secs(86400), 30), 2592000);
        let now = Duration::from_millis(557);
        assert_eq!(frame_at(now, 60), 33);
        assert!(next_frame(now, 60) > now);
        assert_eq!(frame_at(next_frame(now, 60), 60), 34);
    }

    #[test]
    fn roam_changes_direction_preserves_the_foot_boundary_and_stops_for_tiny_screens() {
        let area = Area::new((-2400, -400, 0, 800), 336);
        let start = area.clamp(Point { x: 50, y: 900 });
        assert_eq!(start, Point { x: -336, y: 491 });
        let first = area.plan(start, false, 105).unwrap();
        assert!(first.left());
        assert_eq!(first.clip(), "walk");
        let end = first.at(Duration::from_secs(30));
        assert!(end.y < start.y && end.x < start.x);
        assert_eq!(area.clamp(end), end);
        let second = area.plan(end, true, 717).unwrap();
        assert_eq!(second.clip(), "run");
        assert_eq!(second.at(Duration::ZERO), end);
        let tiny = Area::new((200, 400, 300, 500), 224);
        assert!(tiny.plan(Point::default(), true, 4).is_none());
    }

    #[test]
    fn pointer_approach_pauses_roaming_but_a_parked_pointer_does_not_block_it() {
        let mut pointer = Approach::default();
        let start = Instant::now();
        let at = Point { x: 94, y: 182 };
        assert!(pointer.blocks(Some(at), start));
        assert!(pointer.blocks(Some(at), start + Duration::from_secs(7)));
        assert!(!pointer.blocks(Some(at), start + Duration::from_secs(8)));
        assert!(pointer.blocks(Some(Point { x: 95, ..at }), start + Duration::from_secs(9)));
        assert!(!pointer.blocks(None, start + Duration::from_secs(10)));
    }
}
