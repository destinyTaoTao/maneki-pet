//! 浮层资源与消息泵的生命周期。桌宠逐帧绘制不依赖 Direct2D。
use std::time::{Duration, Instant};

use maneki_render::d2d::RenderContext;
use windows::core::Owned;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Memory::{HeapOptimizeResources, HeapSetInformation};
use windows::Win32::System::SystemServices::{
    HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION, HEAP_OPTIMIZE_RESOURCES_INFORMATION,
};
use windows::Win32::System::Threading::{
    CreateWaitableTimerExW, SetWaitableTimer, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
    SYNCHRONIZATION_SYNCHRONIZE, TIMER_MODIFY_STATE,
};
use windows::Win32::UI::WindowsAndMessaging::{MsgWaitForMultipleObjects, QS_ALLINPUT};

use crate::DesktopResult;

#[derive(Default)]
pub(super) struct OverlayResources {
    context: Option<RenderContext>,
    last_draw: Option<Instant>,
    reclaim_pending: bool,
}

impl OverlayResources {
    pub fn context(&mut self) -> DesktopResult<&RenderContext> {
        self.last_draw = Some(Instant::now());
        match self.context {
            Some(ref ctx) => Ok(ctx),
            None => Ok(self.context.insert(RenderContext::new()?)),
        }
    }

    /// 静止的浮层已提交给窗口系统。悬停、编辑或重绘请求到来时才需要重建绘图表面。
    pub fn can_release(&self, now: Instant) -> bool {
        self.context.is_some()
            && self
                .last_draw
                .is_some_and(|t| now.saturating_duration_since(t) >= Duration::from_millis(500))
    }

    pub fn after_paint(&mut self, keep_surfaces: bool, playing_or_decoding: bool) {
        // 关闭最后一个表面后还要放开共享工厂，否则软件绘图设备及字形缓存会继续驻留。
        if !keep_surfaces && self.context.take().is_some() {
            self.last_draw = None;
            self.reclaim_pending = true;
        }
        if playing_or_decoding {
            self.reclaim_pending = true;
        } else if self.context.is_none() && std::mem::take(&mut self.reclaim_pending) {
            release_heap_cache();
        }
    }
}

/// 仅在停止绘制、交还大型缓存等边界请求归还空闲堆页。不会逐帧调用或裁剪工作集。
pub(super) fn release_heap_cache() {
    let info = HEAP_OPTIMIZE_RESOURCES_INFORMATION {
        Version: HEAP_OPTIMIZE_RESOURCES_CURRENT_VERSION,
        Flags: 0,
    };
    // SAFETY: 空句柄指定本进程的堆，结构体在同步调用期间有效。回收失败不影响绘制。
    unsafe {
        let _ = HeapSetInformation(
            None,
            HeapOptimizeResources,
            Some(std::ptr::from_ref(&info).cast()),
            std::mem::size_of_val(&info),
        );
    }
}

/// 单个可等待的单次计时器，与窗口消息一起等待，不改变系统时钟精度。
pub(super) struct FrameWait(Option<Owned<HANDLE>>);

impl FrameWait {
    pub fn new() -> Self {
        // SAFETY: 无名、不可继承的同步计时器，创建成功后由 Owned 唯一持有。
        let timer = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                (SYNCHRONIZATION_SYNCHRONIZE | TIMER_MODIFY_STATE).0,
            )
            .ok()
            .map(|timer| Owned::new(timer))
        };
        Self(timer)
    }

    pub fn wait(&self, deadline: Option<Instant>, loading: bool, moving: bool, bubble: bool) {
        let limit = if loading {
            8
        } else if moving {
            16
        } else if bubble {
            100
        } else {
            250
        };
        let mut delay = Duration::from_millis(limit);
        if let Some(due) = deadline {
            delay = delay.min(due.saturating_duration_since(Instant::now()));
        }
        if delay.is_zero() {
            return;
        }
        let timeout = delay.as_nanos().div_ceil(1_000_000) as u32;
        // SAFETY: 负数表示相对时间，单位 100 ns，最长 250 ms。提前收到消息后下一轮重新设定。
        unsafe {
            if let Some(timer) = &self.0 {
                let due = -(delay.as_nanos().div_ceil(100) as i64);
                if (deadline.is_some() || loading || moving)
                    && SetWaitableTimer(**timer, &due, 0, None, None, false).is_ok()
                {
                    let _ = MsgWaitForMultipleObjects(
                        Some(&[**timer]),
                        false,
                        timeout + 50,
                        QS_ALLINPUT,
                    );
                    return;
                }
            }
            // 减少动态、计时器不可用或设置失败时仍能响应消息并按超时推进。
            let _ = MsgWaitForMultipleObjects(None, false, timeout, QS_ALLINPUT);
        }
    }
}
