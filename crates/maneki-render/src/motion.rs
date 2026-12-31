//! 按需驱动微动效引擎（0% 空闲 CPU，严格遵守 `SPI_GETCLIENTAREAANIMATION` 减少动态效果）。
//!
//! 精确对齐「笺纸星阁 · Atelier Folio」时序：
//! - 星弧浮坞展开：`180 ms` cubic-out `(0.22, 1.0, 0.36, 1.0)` + `18 ms` 逐枚交错（5 枚）
//! - 气泡浮现 / 淡出：`160 ms` 透明度 + `6 dip` 竖向滑入；淡出 `110 ms` ease-in
//! - 浮窗打开 / 标签切换：`140 ms` 交叉淡变 + `4 dip` 滑动（无弹跳）
//! - 额度燃料条过渡：`240 ms` ease-out
//! - 拨动开关滑块：`130 ms` ease-out；悬停底色：`90 ms` 线性

/// 标准微动效时长常量（毫秒）。
pub struct MotionTimings;

impl MotionTimings {
    pub const ARC_DOCK_BLOOM_MS: f32 = 180.0;
    pub const ARC_DOCK_STAGGER_MS: f32 = 18.0;
    pub const BUBBLE_ENTER_MS: f32 = 160.0;
    pub const BUBBLE_EXIT_MS: f32 = 110.0;
    pub const FLYOUT_TAB_MS: f32 = 140.0;
    pub const GAUGE_FILL_MS: f32 = 240.0;
    pub const TOGGLE_THUMB_MS: f32 = 130.0;
    pub const HOVER_FILL_MS: f32 = 90.0;
}

/// 三次贝塞尔缓动曲线（P0=(0,0), P1=(x1,y1), P2=(x2,y2), P3=(1,1)）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CubicBezier {
    pub x1: f32,
    pub y1: f32,
    pub x2: f32,
    pub y2: f32,
}

impl CubicBezier {
    /// 「笺纸星阁」标准缓出曲线：`cubic-bezier(0.22, 1.0, 0.36, 1.0)`。
    pub const ATELIER_OUT: Self = Self {
        x1: 0.22,
        y1: 1.0,
        x2: 0.36,
        y2: 1.0,
    };

    /// 气泡收起缓入曲线：`cubic-bezier(0.4, 0.0, 1.0, 1.0)`。
    pub const EASE_IN: Self = Self {
        x1: 0.4,
        y1: 0.0,
        x2: 1.0,
        y2: 1.0,
    };

    /// 通用柔和缓出：`cubic-bezier(0.16, 1.0, 0.30, 1.0)`。
    pub const EASE_OUT_SOFT: Self = Self {
        x1: 0.16,
        y1: 1.0,
        x2: 0.30,
        y2: 1.0,
    };

    /// 线性曲线。
    pub const LINEAR: Self = Self {
        x1: 0.0,
        y1: 0.0,
        x2: 1.0,
        y2: 1.0,
    };

    /// 给定归一化时间 `t ∈ [0, 1]`，以牛顿-二分混合求解精确曲线值。
    pub fn sample(self, t: f32) -> f32 {
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        // 牛顿迭代求解 x(u) = t，退化时回落二分法保证单调收敛。
        let mut lo = 0.0_f32;
        let mut hi = 1.0_f32;
        let mut u = t;
        for _ in 0..8 {
            let x = sample_axis(u, self.x1, self.x2);
            let err = x - t;
            if err.abs() < 1e-5 {
                break;
            }
            if err < 0.0 {
                lo = u;
            } else {
                hi = u;
            }
            let dx = sample_axis_deriv(u, self.x1, self.x2);
            if dx.abs() > 1e-5 {
                let next = u - err / dx;
                u = if next > lo && next < hi {
                    next
                } else {
                    0.5 * (lo + hi)
                };
            } else {
                u = 0.5 * (lo + hi);
            }
        }
        sample_axis(u, self.y1, self.y2).clamp(0.0, 1.0)
    }
}

#[inline]
fn sample_axis(u: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * u * p1 + 3.0 * inv * u * u * p2 + u * u * u
}

#[inline]
fn sample_axis_deriv(u: f32, p1: f32, p2: f32) -> f32 {
    let inv = 1.0 - u;
    3.0 * inv * inv * p1 + 6.0 * inv * u * (p2 - p1) + 3.0 * u * u * (1.0 - p2)
}

/// 临界阻尼一维弹簧（无过冲抖动，收敛即静止，`is_active() == false`）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CriticallyDampedSpring {
    value: f32,
    target: f32,
    velocity: f32,
    /// 自然角频率 ω（rad/s），越大收敛越迅速。
    omega: f32,
    epsilon: f32,
}

impl CriticallyDampedSpring {
    pub const fn new(initial: f32, omega: f32) -> Self {
        Self {
            value: initial,
            target: initial,
            velocity: 0.0,
            omega,
            epsilon: 0.0005,
        }
    }

    pub const fn value(&self) -> f32 {
        self.value
    }

    pub const fn target(&self) -> f32 {
        self.target
    }

    /// 设定目标值；当 `reduce_motion` 为真时立即落位且速度归零。
    pub fn set_target(&mut self, target: f32, reduce_motion: bool) {
        self.target = target;
        if reduce_motion {
            self.value = target;
            self.velocity = 0.0;
        }
    }

    /// 直接瞬时落位。
    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    /// 是否仍在运动中（为 `false` 时渲染循环可完全休眠，CPU = 0%）。
    pub fn is_active(&self) -> bool {
        (self.value - self.target).abs() > self.epsilon || self.velocity.abs() > self.epsilon
    }

    /// 按解析临界阻尼公式推进 `dt_seconds` 秒（对大帧间隔绝对数值稳定）。
    pub fn step(&mut self, dt_seconds: f32, reduce_motion: bool) -> f32 {
        if reduce_motion {
            self.value = self.target;
            self.velocity = 0.0;
            return self.value;
        }
        if !self.is_active() || dt_seconds <= 0.0 {
            return self.value;
        }
        let dt = dt_seconds.min(0.1);
        let x0 = self.value - self.target;
        let v0 = self.velocity;
        let w = self.omega.max(1.0);
        let exp = (-w * dt).exp();
        let c1 = x0;
        let c2 = v0 + w * x0;
        self.value = self.target + (c1 + c2 * dt) * exp;
        self.velocity = (c2 - w * (c1 + c2 * dt)) * exp;

        if !self.is_active() {
            self.value = self.target;
            self.velocity = 0.0;
        }
        self.value
    }
}

/// 定时缓动过渡（支持延迟交错与减少动态瞬间收敛）。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimedTransition {
    from: f32,
    to: f32,
    elapsed_ms: f32,
    delay_ms: f32,
    duration_ms: f32,
    curve: CubicBezier,
    active: bool,
}

impl TimedTransition {
    pub const fn settled(value: f32, duration_ms: f32, curve: CubicBezier) -> Self {
        Self {
            from: value,
            to: value,
            elapsed_ms: duration_ms,
            delay_ms: 0.0,
            duration_ms,
            curve,
            active: false,
        }
    }

    /// 从当前值平滑过渡到 `target`。
    pub fn start(&mut self, target: f32, delay_ms: f32, reduce_motion: bool) {
        let current = self.value();
        self.from = current;
        self.to = target;
        self.delay_ms = delay_ms.max(0.0);
        if reduce_motion || self.duration_ms <= 0.0 || (current - target).abs() < 1e-5 {
            self.elapsed_ms = self.delay_ms + self.duration_ms;
            self.active = false;
        } else {
            self.elapsed_ms = 0.0;
            self.active = true;
        }
    }

    /// 从明确起点到终点重新播放过渡（适用于打开气泡/浮窗/标签切入）。
    pub fn restart(&mut self, from: f32, to: f32, delay_ms: f32, reduce_motion: bool) {
        self.from = from;
        self.to = to;
        self.delay_ms = delay_ms.max(0.0);
        if reduce_motion || self.duration_ms <= 0.0 {
            self.elapsed_ms = self.delay_ms + self.duration_ms;
            self.active = false;
        } else {
            self.elapsed_ms = 0.0;
            self.active = true;
        }
    }

    /// 推进 `dt_ms` 毫秒并返回当前插值结果。
    pub fn advance(&mut self, dt_ms: f32, reduce_motion: bool) -> f32 {
        if reduce_motion {
            self.elapsed_ms = self.delay_ms + self.duration_ms;
            self.active = false;
            return self.to;
        }
        if self.active && dt_ms > 0.0 {
            self.elapsed_ms += dt_ms;
            if self.elapsed_ms >= self.delay_ms + self.duration_ms {
                self.elapsed_ms = self.delay_ms + self.duration_ms;
                self.active = false;
            }
        }
        self.value()
    }

    /// 读取当前插值。
    pub fn value(&self) -> f32 {
        if !self.active {
            return self.to;
        }
        if self.elapsed_ms <= self.delay_ms {
            return self.from;
        }
        let t = ((self.elapsed_ms - self.delay_ms) / self.duration_ms).clamp(0.0, 1.0);
        let eased = self.curve.sample(t);
        self.from + (self.to - self.from) * eased
    }

    pub const fn is_active(&self) -> bool {
        self.active
    }
}

/// 星弧浮坞（5 枚圆章）交错绽放动效状态机。
#[derive(Debug, Clone, PartialEq)]
pub struct ArcDockMotion {
    items: [TimedTransition; 5],
}

impl Default for ArcDockMotion {
    fn default() -> Self {
        Self::settled_open()
    }
}

impl ArcDockMotion {
    /// 静止完全展开态（默认用于快照渲染与减少动态模式）。
    pub fn settled_open() -> Self {
        Self {
            items: [TimedTransition::settled(
                1.0,
                MotionTimings::ARC_DOCK_BLOOM_MS,
                CubicBezier::ATELIER_OUT,
            ); 5],
        }
    }

    /// 触发 5 枚徽章 `18 ms` 逐枚交错展开（`180 ms` cubic-out）。
    pub fn trigger_bloom(&mut self, reduce_motion: bool) {
        for (i, item) in self.items.iter_mut().enumerate() {
            item.restart(
                0.0,
                1.0,
                (i as f32) * MotionTimings::ARC_DOCK_STAGGER_MS,
                reduce_motion,
            );
        }
    }

    /// 推进 `dt_ms` 毫秒并返回是否仍需下一帧。
    pub fn advance(&mut self, dt_ms: f32, reduce_motion: bool) -> bool {
        for item in &mut self.items {
            item.advance(dt_ms, reduce_motion);
        }
        self.is_active()
    }

    /// 返回第 `index` 枚徽章的展开进度 `[0.0, 1.0]`。
    pub fn item_progress(&self, index: usize) -> f32 {
        self.items.get(index).map_or(1.0, TimedTransition::value)
    }

    /// 是否仍有任一徽章处于运动中。
    pub fn is_active(&self) -> bool {
        self.items.iter().any(TimedTransition::is_active)
    }
}

/// 气泡浮现 / 淡出与悬停暂停进度条动效。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BubbleMotion {
    progress: TimedTransition,
}

impl Default for BubbleMotion {
    fn default() -> Self {
        Self::settled_visible()
    }
}

impl BubbleMotion {
    pub const fn settled_visible() -> Self {
        Self {
            progress: TimedTransition::settled(
                1.0,
                MotionTimings::BUBBLE_ENTER_MS,
                CubicBezier::ATELIER_OUT,
            ),
        }
    }

    pub fn enter(&mut self, reduce_motion: bool) {
        self.progress = TimedTransition::settled(
            0.0,
            MotionTimings::BUBBLE_ENTER_MS,
            CubicBezier::ATELIER_OUT,
        );
        self.progress.restart(0.0, 1.0, 0.0, reduce_motion);
    }

    pub fn exit(&mut self, reduce_motion: bool) {
        let current = self.progress.value();
        self.progress = TimedTransition::settled(
            current,
            MotionTimings::BUBBLE_EXIT_MS,
            CubicBezier::EASE_IN,
        );
        self.progress.restart(current, 0.0, 0.0, reduce_motion);
    }

    pub fn advance(&mut self, dt_ms: f32, reduce_motion: bool) -> bool {
        self.progress.advance(dt_ms, reduce_motion);
        self.is_active()
    }

    /// 当前不透明度 `[0.0, 1.0]`。
    pub fn opacity(&self) -> f32 {
        self.progress.value().clamp(0.0, 1.0)
    }

    /// 当前竖向滑入偏移（dip，`6.0 -> 0.0`）。
    pub fn slide_offset_dip(&self) -> f32 {
        (1.0 - self.opacity()) * 6.0
    }

    pub const fn is_active(&self) -> bool {
        self.progress.is_active()
    }
}

/// 统一按需步进微动效集合（聚合检查 `is_active()`，避免空闲唤醒）。
#[derive(Debug, Clone)]
pub struct UiMotionState {
    pub reduce_motion: bool,
    pub arc_dock: ArcDockMotion,
    pub bubble: BubbleMotion,
    pub tab_fade: TimedTransition,
    pub gauge_fill: TimedTransition,
    pub toggle_thumb: TimedTransition,
    pub hover_blend: TimedTransition,
}

impl Default for UiMotionState {
    fn default() -> Self {
        Self::new(false)
    }
}

impl UiMotionState {
    pub fn new(reduce_motion: bool) -> Self {
        Self {
            reduce_motion,
            arc_dock: ArcDockMotion::settled_open(),
            bubble: BubbleMotion::settled_visible(),
            tab_fade: TimedTransition::settled(
                1.0,
                MotionTimings::FLYOUT_TAB_MS,
                CubicBezier::ATELIER_OUT,
            ),
            gauge_fill: TimedTransition::settled(
                1.0,
                MotionTimings::GAUGE_FILL_MS,
                CubicBezier::ATELIER_OUT,
            ),
            toggle_thumb: TimedTransition::settled(
                0.0,
                MotionTimings::TOGGLE_THUMB_MS,
                CubicBezier::EASE_OUT_SOFT,
            ),
            hover_blend: TimedTransition::settled(
                0.0,
                MotionTimings::HOVER_FILL_MS,
                CubicBezier::LINEAR,
            ),
        }
    }

    /// 推进所有活跃动画 `dt_ms` 毫秒，返回是否仍需要下一渲染帧。
    pub fn advance(&mut self, dt_ms: f32) -> bool {
        let rm = self.reduce_motion;
        self.arc_dock.advance(dt_ms, rm);
        self.bubble.advance(dt_ms, rm);
        self.tab_fade.advance(dt_ms, rm);
        self.gauge_fill.advance(dt_ms, rm);
        self.toggle_thumb.advance(dt_ms, rm);
        self.hover_blend.advance(dt_ms, rm);
        self.is_active()
    }

    /// 是否存在尚未静止的动画（为 `false` 时 UI 线程完全停止动画计时器，CPU 0%）。
    pub fn is_active(&self) -> bool {
        self.arc_dock.is_active()
            || self.bubble.is_active()
            || self.tab_fade.is_active()
            || self.gauge_fill.is_active()
            || self.toggle_thumb.is_active()
            || self.hover_blend.is_active()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atelier_cubic_bezier_is_monotonic_and_endpoints_exact() {
        let curve = CubicBezier::ATELIER_OUT;
        assert_eq!(curve.sample(0.0), 0.0);
        assert_eq!(curve.sample(1.0), 1.0);
        let mut prev = 0.0;
        for step in 1..=20 {
            let y = curve.sample(step as f32 / 20.0);
            assert!(y >= prev, "curve must be monotonic at step {step}");
            prev = y;
        }
        // cubic-out (0.22, 1.0, 0.36, 1.0) 前半段显著加速，t=0.5 应明显大于 0.75
        assert!(curve.sample(0.5) > 0.75);
    }

    #[test]
    fn arc_dock_stagger_settles_cleanly_and_respects_reduce_motion() {
        let mut dock = ArcDockMotion::settled_open();
        assert!(!dock.is_active());

        dock.trigger_bloom(false);
        assert!(dock.is_active());
        dock.advance(36.0, false);
        // 第 0 枚已推进 36ms，第 4 枚延迟 72ms 尚未开始
        assert!(dock.item_progress(0) > 0.2);
        assert_eq!(dock.item_progress(4), 0.0);

        // 180ms + 4*18ms = 252ms 后全部静止
        dock.advance(250.0, false);
        assert!(!dock.is_active());
        for i in 0..5 {
            assert_eq!(dock.item_progress(i), 1.0);
        }

        // reduce_motion 立即落位
        dock.trigger_bloom(true);
        assert!(!dock.is_active());
        assert_eq!(dock.item_progress(4), 1.0);
    }

    #[test]
    fn critically_damped_spring_converges_without_overshoot() {
        let mut spring = CriticallyDampedSpring::new(0.0, 22.0);
        spring.set_target(1.0, false);
        assert!(spring.is_active());
        for _ in 0..60 {
            let v = spring.step(1.0 / 60.0, false);
            assert!((0.0..=1.0001).contains(&v), "unexpected overshoot {v}");
        }
        assert!(!spring.is_active());
        assert_eq!(spring.value(), 1.0);

        spring.set_target(0.25, true);
        assert!(!spring.is_active());
        assert_eq!(spring.value(), 0.25);
    }

    #[test]
    fn bubble_and_ui_motion_state_report_idle_when_settled() {
        let mut state = UiMotionState::new(false);
        assert!(!state.is_active());

        state.bubble.enter(false);
        assert!(state.is_active());
        assert_eq!(state.bubble.slide_offset_dip(), 6.0);

        state.advance(80.0);
        assert!(state.bubble.opacity() > 0.5);
        assert!(state.bubble.slide_offset_dip() < 3.0);

        state.advance(100.0);
        assert!(!state.is_active());
        assert_eq!(state.bubble.opacity(), 1.0);
        assert_eq!(state.bubble.slide_offset_dip(), 0.0);

        // 开启减少动态后立即收敛
        state.reduce_motion = true;
        state.tab_fade.restart(0.0, 1.0, 0.0, true);
        assert!(!state.is_active());
    }
}
