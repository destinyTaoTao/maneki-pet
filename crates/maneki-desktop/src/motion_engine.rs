//! 纯 Rust 桌宠物理游走、三角色空闲节律、悬停问候、SMTC 音乐起舞门控与减少动态护栏。
//!
//! 100% 与 Win32 句柄解耦，可毫秒级完成确定性单元测试。

use std::time::{Duration, Instant};

use maneki_core::routine::DesktopMotionMode;

/// 物理像素坐标点。
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct PetPoint {
    pub x: i32,
    pub y: i32,
}

/// 帧率时间步进：根据已过时间与帧率计算当前源帧序号（无累积漂移）。
pub fn frame_at(elapsed: Duration, hz: u64) -> u64 {
    (elapsed.as_nanos() * u128::from(hz) / 1_000_000_000) as u64
}

/// 下一源帧在播放时间轴上的起始时刻，向上取整，避免提前唤醒仍落在同一帧。
pub fn next_frame(elapsed: Duration, hz: u64) -> Duration {
    Duration::from_nanos(((frame_at(elapsed, hz) + 1) * 1_000_000_000).div_ceil(hz))
}

/// 当前显示器工作区内桌宠可活动边界（计入脚底可视基准与 DPI 边长）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MotionArea {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub edge: i32,
}

impl MotionArea {
    pub fn new((left, top, right, bottom): (i32, i32, i32, i32), edge: i32) -> Self {
        let edge = edge.max(112);
        let bottom = bottom - edge + (18 * edge + 112) / 224;
        Self {
            left,
            top,
            right: (right - edge).max(left),
            bottom: bottom.max(top),
            edge,
        }
    }

    fn scale(&self) -> f64 {
        f64::from(self.edge) / 224.0
    }

    fn feet(&self) -> i32 {
        self.edge - (18 * self.edge + 112) / 224
    }

    pub fn clamp(&self, p: PetPoint) -> PetPoint {
        PetPoint {
            x: p.x.clamp(self.left, self.right),
            y: p.y.clamp(self.top, self.bottom),
        }
    }

    /// 规划一段自由漫游路径（交替散步/小跑，兼顾水平与纵向，小屏幕自动保持静止）。
    pub fn plan_roam(&self, start: PetPoint, run_next: bool, seed: u64) -> Option<TravelLeg> {
        let from = self.clamp(start);
        let scale = self.scale();
        let room = f64::from((from.x - self.left).max(self.right - from.x)) / scale;
        if room < 80.0 || self.top >= self.bottom {
            return None;
        }
        let run = run_next && room >= 300.0;
        let dx = if run {
            360.0 + (seed % 401) as f64
        } else {
            145.0 + (seed % 181) as f64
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
        let to = PetPoint {
            x: offset(from.x, self.left, self.right, dx, seed % 97 < 48),
            y: offset(from.y, self.top, self.bottom, rise, seed % 127 < 63),
        };
        let distance = f64::from(dx).hypot(f64::from(to.y - from.y)) / scale;
        let steps = (distance / if run { 86.0 } else { 62.0 }).round().max(1.0);
        let duration = Duration::from_secs_f64(steps * if run { 0.8 / 3.0 } else { 0.4 });
        Some(TravelLeg {
            from,
            to,
            run,
            duration,
        })
    }

    /// 沿当前屏幕工作区下缘水平往返巡逻。
    pub fn plan_patrol(&self, from: PetPoint, right: bool) -> Option<TravelLeg> {
        if self.right <= self.left {
            return None;
        }
        let room = if right {
            self.right - from.x
        } else {
            from.x - self.left
        };
        let forward =
            right ^ (room < ((64.0 * self.scale()) as i32).min((self.right - self.left + 1) / 2));
        let dx = (248.0 * self.scale()).round() as i32 * if forward { 1 } else { -1 };
        let to = self.clamp(PetPoint {
            x: from.x + dx,
            y: self.bottom,
        });
        let steps = (f64::from((from.x - to.x).abs()) / self.scale() / 62.0)
            .round()
            .max(1.0);
        Some(TravelLeg {
            from,
            to,
            run: false,
            duration: Duration::from_secs_f64(steps * 0.4),
        })
    }

    /// 靠屏幕左右外缘探头（避开相邻屏幕内边）。
    pub fn plan_peek(&self, from: PetPoint, left_outer: bool, right_outer: bool) -> PetPoint {
        let mut p = self.clamp(from);
        if (left_outer || right_outer) && self.left < self.right {
            let inset = self.edge / 2 - (6.0 * self.scale()).ceil() as i32;
            p.x = if left_outer && (!right_outer || p.x - self.left <= self.right - p.x) {
                self.left - inset
            } else {
                self.right + inset
            };
        }
        p
    }

    /// 栖息在同屏前台窗口上缘（无合适窗口时回落工作区下缘）。
    pub fn plan_perch(&self, from: PetPoint, foreground: Option<(i32, i32, i32)>) -> PetPoint {
        let p = self.clamp(from);
        if let Some((left, y, right)) = foreground {
            let margin = ((72.0 * self.scale()) as i32).min((right - left) / 2);
            let low = self.left.max(left + margin - self.edge / 2);
            let high = self.right.min(right - margin - self.edge / 2);
            let target = y - self.feet();
            if f64::from(right - left) >= 100.0 * self.scale()
                && low <= high
                && (self.top..=self.bottom).contains(&target)
            {
                return PetPoint {
                    x: p.x.clamp(low, high),
                    y: target,
                };
            }
        }
        PetPoint {
            y: self.bottom,
            ..p
        }
    }
}

/// 一段带步态循环（`walk` / `run`）与缓入缓出的移动路径。
#[derive(Debug, Clone)]
pub struct TravelLeg {
    pub from: PetPoint,
    pub to: PetPoint,
    pub run: bool,
    pub duration: Duration,
}

impl TravelLeg {
    pub const fn clip(&self) -> &'static str {
        if self.run { "run" } else { "walk" }
    }

    pub const fn facing_left(&self) -> bool {
        self.to.x < self.from.x
    }

    pub fn at(&self, elapsed: Duration) -> PetPoint {
        if elapsed >= self.duration {
            return self.to;
        }
        let length = self.duration.as_secs_f64();
        let s = elapsed.as_secs_f64();
        let ramp = (length * 0.15).min(0.11);
        let distance = if s < ramp {
            s * s / (2.0 * ramp)
        } else if length - s < ramp {
            length - ramp - (length - s).powi(2) / (2.0 * ramp)
        } else {
            s - ramp / 2.0
        };
        let t = distance / (length - ramp);
        PetPoint {
            x: self.from.x + (f64::from(self.to.x - self.from.x) * t).round() as i32,
            y: self.from.y
                + (f64::from(self.to.y - self.from.y) * t * t * (3.0 - 2.0 * t)).round() as i32,
        }
    }
}

/// 平滑滑行过渡（用于探头/栖息/回到工作区下缘）。
#[derive(Debug, Clone)]
pub struct SlideMotion {
    from: PetPoint,
    to: PetPoint,
    elapsed_ms: f64,
    duration_ms: f64,
}

impl SlideMotion {
    pub fn new(from: PetPoint, to: PetPoint, edge: i32) -> Self {
        let distance = f64::from(to.x - from.x).hypot(f64::from(to.y - from.y)) * 224.0
            / f64::from(edge.max(112));
        Self {
            from,
            to,
            elapsed_ms: 0.0,
            duration_ms: (distance * 2.5).clamp(320.0, 1800.0),
        }
    }

    pub fn step(&mut self, dt: Duration) -> (PetPoint, bool) {
        self.elapsed_ms += (dt.as_secs_f64() * 1000.0).min(64.0);
        if self.elapsed_ms >= self.duration_ms {
            return (self.to, true);
        }
        let t = self.elapsed_ms / self.duration_ms;
        let easing = t * t * (3.0 - 2.0 * t);
        let axis = |a: i32, b: i32| a + (f64::from(b - a) * easing).round() as i32;
        (
            PetPoint {
                x: axis(self.from.x, self.to.x),
                y: axis(self.from.y, self.to.y),
            },
            false,
        )
    }
}

/// 拖拽甩抛与重力弹跳物理积分器（严格限制单步时长，休眠唤醒不追赶旧轨迹）。
#[derive(Debug, Clone)]
pub struct InertiaMotion {
    bounds: MotionArea,
    bounce: bool,
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
}

impl InertiaMotion {
    pub fn new(p: PetPoint, (vx, vy): (f64, f64), bounds: MotionArea, bounce: bool) -> Self {
        let s = bounds.scale();
        Self {
            bounds,
            bounce,
            x: p.x.into(),
            y: p.y.into(),
            vx: vx.clamp(-1.9 * s, 1.9 * s),
            vy: vy.clamp(-1.6 * s, 1.6 * s),
        }
    }

    pub fn step(&mut self, dt: Duration) -> (PetPoint, bool) {
        let mut remaining = (dt.as_secs_f64() * 1000.0).min(64.0);
        let area = self.bounds;
        let scale = area.scale();
        let g = if self.bounce { 0.00235 * scale } else { 0.0 };
        let floor = area.bottom as f64;
        while remaining > 0.0 {
            let step = remaining.min(12.0);
            remaining -= step;
            if !self.bounce {
                let friction = (-step * 0.0022).exp();
                self.vx *= friction;
                self.vy *= friction;
            }
            self.x += self.vx * step;
            self.y += (self.vy + 0.5 * g * step) * step;
            self.vy += g * step;
            if self.x < area.left as f64 || self.x > area.right as f64 {
                self.x = self.x.clamp(area.left.into(), area.right.into());
                self.vx *= if self.bounce { -0.63 } else { 0.0 };
            }
            if self.y < area.top as f64 {
                self.y = area.top.into();
                self.vy = if self.bounce {
                    self.vy.abs() * 0.48
                } else {
                    0.0
                };
            }
            if self.y >= floor {
                self.y = floor;
                if self.bounce && self.vy > 0.16 * scale && area.bottom > area.top {
                    self.vy *= -0.48;
                    self.vx *= 0.83;
                } else {
                    self.vy = 0.0;
                    if self.bounce {
                        self.vx *= (-step * 0.009).exp();
                    }
                }
            }
        }
        let done = if self.bounce {
            self.y == floor && self.vy == 0.0 && self.vx.abs() <= 0.025 * scale
        } else {
            self.vx.hypot(self.vy) <= 0.04 * scale
        };
        (
            PetPoint {
                x: self.x.round() as i32,
                y: self.y.round() as i32,
            },
            done,
        )
    }
}

/// 自由漫游靠近让路守卫：鼠标靠近时暂停，但连续静止 8 秒的停放鼠标不再拦路。
#[derive(Debug, Default, Clone)]
pub struct PointerApproachGuard {
    last: Option<(PetPoint, Instant)>,
}

impl PointerApproachGuard {
    pub fn blocks(&mut self, near: Option<PetPoint>, now: Instant) -> bool {
        let Some(p) = near else {
            self.last = None;
            return false;
        };
        if let Some((prev, when)) = self.last {
            if p == prev {
                return now.saturating_duration_since(when) < Duration::from_secs(8);
            }
        }
        self.last = Some((p, now));
        true
    }
}

/// 三角色空闲节律与夜间降频调度器（星夜小招 95s / 桃桃猴 70s / 青团龙 85s，23:00–07:00 间隔加倍）。
#[derive(Debug, Clone)]
pub struct IdleRhythmScheduler {
    last_idle_action: Instant,
    action_index: usize,
}

impl IdleRhythmScheduler {
    pub fn new(now: Instant) -> Self {
        Self {
            last_idle_action: now,
            action_index: 0,
        }
    }

    /// 返回指定角色在当前当地小时（0..=23）的自发空闲动作间隔（秒）。
    pub fn interval_secs(pack_id: &str, local_hour: u32) -> u64 {
        let base = match pack_id {
            "momo-monkey" => 70,
            "taro-dragon" => 85,
            _ => 95,
        };
        if is_night_quiet_hour(local_hour) {
            base * 2
        } else {
            base
        }
    }

    /// 重置空闲累计计时（工作、交互、隐藏、勿扰或减少动态恢复后重新累计，不补播）。
    pub fn reset(&mut self, now: Instant) {
        self.last_idle_action = now;
    }

    /// 评估是否到达下一次自发空闲动作；到期返回动作 ID 并推进轮换索引。
    pub fn poll(
        &mut self,
        now: Instant,
        pack_id: &str,
        local_hour: u32,
        eligible: bool,
    ) -> Option<&'static str> {
        if !eligible {
            self.last_idle_action = now;
            return None;
        }
        let need = Duration::from_secs(Self::interval_secs(pack_id, local_hour));
        if now.saturating_duration_since(self.last_idle_action) < need {
            return None;
        }
        self.last_idle_action = now;
        let clip = select_idle_clip(pack_id, local_hour, self.action_index);
        self.action_index = self.action_index.wrapping_add(1);
        Some(clip)
    }
}

/// 当地 23:00 至次日 07:00 为安静时段（空闲节律间隔加倍，偏好安静动作）。
pub const fn is_night_quiet_hour(local_hour: u32) -> bool {
    local_hour >= 23 || local_hour < 7
}

fn select_idle_clip(pack_id: &str, local_hour: u32, index: usize) -> &'static str {
    if is_night_quiet_hour(local_hour) {
        const QUIET: [&str; 3] = ["yawn", "rub-face", "stretch"];
        return QUIET[index % QUIET.len()];
    }
    match pack_id {
        "momo-monkey" => {
            const CLIPS: [&str; 3] = ["scratch-ear", "rub-face", "look-around"];
            CLIPS[index % CLIPS.len()]
        }
        "taro-dragon" => {
            const CLIPS: [&str; 3] = ["look-around", "head-tilt", "stretch"];
            CLIPS[index % CLIPS.len()]
        }
        _ => {
            const CLIPS: [&str; 3] = ["stretch", "knead", "head-tilt"];
            CLIPS[index % CLIPS.len()]
        }
    }
}

/// 悬停 650 ms 响应 + 30 秒冷却守卫。
#[derive(Debug, Default, Clone)]
pub struct HoverGreetingGuard {
    hover_started: Option<Instant>,
    triggered_this_hover: bool,
    cooldown_until: Option<Instant>,
}

impl HoverGreetingGuard {
    pub const HOVER_TRIGGER_MS: u64 = 650;
    pub const COOLDOWN_SECS: u64 = 30;

    /// 更新当前是否悬停在角色非透明轮廓上；满足 650 ms 且未在 30 秒冷却内时返回 `true`。
    pub fn update(&mut self, hovering: bool, now: Instant, eligible: bool) -> bool {
        if !hovering || !eligible {
            self.hover_started = None;
            self.triggered_this_hover = false;
            return false;
        }
        let start = *self.hover_started.get_or_insert(now);
        if self.triggered_this_hover {
            return false;
        }
        if self.cooldown_until.is_some_and(|until| now < until) {
            return false;
        }
        if now.saturating_duration_since(start) >= Duration::from_millis(Self::HOVER_TRIGGER_MS) {
            self.triggered_this_hover = true;
            self.cooldown_until = Some(now + Duration::from_secs(Self::COOLDOWN_SECS));
            return true;
        }
        false
    }
}

/// SMTC 随音乐起舞节流与动作轮换器（至少 5 秒查询间隔，轮换三套内置角色共有的起舞和转圈）。
#[derive(Debug, Clone)]
pub struct MusicDancePlanner {
    last_poll: Option<Instant>,
    dance_index: usize,
    backoff_until: Option<Instant>,
}

impl Default for MusicDancePlanner {
    fn default() -> Self {
        Self::new()
    }
}

impl MusicDancePlanner {
    pub const MIN_POLL_INTERVAL: Duration = Duration::from_secs(5);
    const CLIPS: [&'static str; 2] = ["dance", "spin"];

    pub fn new() -> Self {
        Self {
            last_poll: None,
            dance_index: 0,
            backoff_until: None,
        }
    }

    pub fn should_poll(&self, now: Instant, enabled: bool, eligible: bool) -> bool {
        if !enabled || !eligible {
            return false;
        }
        if self.backoff_until.is_some_and(|until| now < until) {
            return false;
        }
        self.last_poll
            .map_or(true, |prev| now.saturating_duration_since(prev) >= Self::MIN_POLL_INTERVAL)
    }

    pub fn record_poll_started(&mut self, now: Instant) {
        self.last_poll = Some(now);
    }

    pub fn record_error_backoff(&mut self, now: Instant) {
        self.backoff_until = Some(now + Duration::from_secs(30));
    }

    pub fn next_dance_clip(&mut self) -> &'static str {
        let clip = Self::CLIPS[self.dance_index % Self::CLIPS.len()];
        self.dance_index = self.dance_index.wrapping_add(1);
        clip
    }
}

/// 检查当前桌宠状态是否允许自动移动（严格遵守全屏、勿扰、减少动态、面板打开、非空闲等护栏）。
#[allow(clippy::too_many_arguments)]
pub fn can_auto_move(
    mode: DesktopMotionMode,
    connected: bool,
    is_idle_state: bool,
    dnd: bool,
    reduce_motion: bool,
    fullscreen: bool,
    panel_or_bubble_open: bool,
    dragging: bool,
    visible: bool,
) -> bool {
    mode != DesktopMotionMode::Off
        && connected
        && is_idle_state
        && !dnd
        && !reduce_motion
        && !fullscreen
        && !panel_or_bubble_open
        && !dragging
        && visible
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadlines_are_phase_locked_after_early_messages_and_late_paints() {
        for ns in [0, 1, 33_333_333, 33_333_334, 99_000_000, 987_654_321_234] {
            let elapsed = Duration::from_nanos(ns);
            let due = next_frame(elapsed, 30);
            assert!(due > elapsed);
            assert!(due - elapsed <= Duration::from_nanos(33_333_334));
            assert_eq!(frame_at(due - Duration::from_nanos(1), 30), frame_at(elapsed, 30));
            assert_eq!(frame_at(due, 30), frame_at(elapsed, 30) + 1);
        }
    }

    #[test]
    fn idle_and_music_rotations_only_use_clips_in_each_shipped_pack() {
        let packs = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../apps/desktop/public/packs");
        for id in ["starlight-neko", "momo-monkey", "taro-dragon"] {
            let raw = std::fs::read(packs.join(id).join("pet-pack.json")).unwrap();
            let manifest: serde_json::Value = serde_json::from_slice(&raw).unwrap();
            let clips = manifest["clips"].as_object().unwrap();
            for clip in MusicDancePlanner::CLIPS.into_iter().chain(
                (0..3).flat_map(|i| [select_idle_clip(id, 12, i), select_idle_clip(id, 0, i)]),
            ) {
                assert!(clips.contains_key(clip), "{id} missing clip {clip}");
            }
        }
    }

    #[test]
    fn idle_rhythm_matches_three_characters_and_doubles_during_quiet_hours() {
        assert_eq!(IdleRhythmScheduler::interval_secs("starlight-neko", 14), 95);
        assert_eq!(IdleRhythmScheduler::interval_secs("momo-monkey", 14), 70);
        assert_eq!(IdleRhythmScheduler::interval_secs("taro-dragon", 14), 85);

        // 23:00–07:00 间隔加倍
        assert_eq!(IdleRhythmScheduler::interval_secs("starlight-neko", 23), 190);
        assert_eq!(IdleRhythmScheduler::interval_secs("momo-monkey", 2), 140);
        assert_eq!(IdleRhythmScheduler::interval_secs("taro-dragon", 6), 170);
        assert_eq!(IdleRhythmScheduler::interval_secs("starlight-neko", 7), 95);

        let t0 = Instant::now();
        let mut sched = IdleRhythmScheduler::new(t0);
        assert_eq!(
            sched.poll(t0 + Duration::from_secs(69), "momo-monkey", 15, true),
            None
        );
        assert_eq!(
            sched.poll(t0 + Duration::from_secs(70), "momo-monkey", 15, true),
            Some("scratch-ear")
        );
        // 夜间静谧动作
        let night = sched.poll(t0 + Duration::from_secs(210), "momo-monkey", 1, true);
        assert!(matches!(night, Some("yawn" | "rub-face" | "stretch")));
    }

    #[test]
    fn hover_650ms_triggers_once_and_respects_30s_cooldown() {
        let t0 = Instant::now();
        let mut guard = HoverGreetingGuard::default();
        assert!(!guard.update(true, t0, true));
        assert!(!guard.update(true, t0 + Duration::from_millis(640), true));
        assert!(guard.update(true, t0 + Duration::from_millis(650), true));
        // 同一次悬停不重复触发
        assert!(!guard.update(true, t0 + Duration::from_millis(900), true));
        // 移开再回来但在 30s 冷却内
        assert!(!guard.update(false, t0 + Duration::from_secs(2), true));
        assert!(!guard.update(true, t0 + Duration::from_secs(5), true));
        assert!(!guard.update(true, t0 + Duration::from_secs(6), true));
        // 冷却期过后重新悬停 650 ms 触发
        assert!(!guard.update(false, t0 + Duration::from_secs(31), true));
        assert!(!guard.update(true, t0 + Duration::from_secs(32), true));
        assert!(guard.update(true, t0 + Duration::from_secs(32) + Duration::from_millis(650), true));
    }

    #[test]
    fn roam_patrol_peek_perch_and_inertia_stay_within_work_area() {
        let area = MotionArea::new((0, 0, 1920, 1040), 224);
        let start = PetPoint { x: 800, y: 500 };
        let leg = area.plan_roam(start, false, 12345).unwrap();
        assert_eq!(leg.clip(), "walk");
        let end = leg.at(leg.duration);
        assert_eq!(area.clamp(end), end);

        let patrol = area.plan_patrol(PetPoint { x: area.right, y: area.bottom }, true).unwrap();
        assert!(patrol.facing_left());
        assert_eq!(patrol.at(patrol.duration).y, area.bottom);

        let peek_left = area.plan_peek(PetPoint { x: 100, y: 400 }, true, true);
        assert!(peek_left.x < area.left);
        let perch = area.plan_perch(start, Some((200, 420, 1200)));
        assert!(perch.y < area.bottom);

        let mut bounce = InertiaMotion::new(start, (0.8, -0.5), area, true);
        let mut settled = false;
        for _ in 0..400 {
            let (p, done) = bounce.step(Duration::from_millis(16));
            assert_eq!(area.clamp(p), p);
            if done {
                settled = true;
                break;
            }
        }
        assert!(settled);
    }

    #[test]
    fn music_dance_enforces_5s_poll_interval_and_reduce_motion_blocks_auto_move() {
        let t0 = Instant::now();
        let mut music = MusicDancePlanner::new();
        assert!(music.should_poll(t0, true, true));
        music.record_poll_started(t0);
        assert!(!music.should_poll(t0 + Duration::from_secs(4), true, true));
        assert!(music.should_poll(t0 + Duration::from_secs(5), true, true));
        assert_eq!(music.next_dance_clip(), "dance");
        assert_eq!(music.next_dance_clip(), "spin");
        assert_eq!(music.next_dance_clip(), "dance");

        assert!(can_auto_move(
            DesktopMotionMode::Roam,
            true,
            true,
            false,
            false,
            false,
            false,
            false,
            true
        ));
        assert!(!can_auto_move(
            DesktopMotionMode::Roam,
            true,
            true,
            false,
            true, // reduce_motion
            false,
            false,
            false,
            true
        ));
        assert!(!can_auto_move(
            DesktopMotionMode::Roam,
            true,
            true,
            true, // dnd
            false,
            false,
            false,
            false,
            true
        ));
    }
}
