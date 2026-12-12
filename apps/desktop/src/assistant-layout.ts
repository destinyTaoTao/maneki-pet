export type AssistantLayout = "closed" | "compact" | "panel";

const BLUR_DELAY_MS = 60;
const FOCUS_TRANSFER_MS = 2_500;

/** 仅容忍辅助功能点击附近的一次焦点抖动。直接跳转前仍需由调用方重新校验会话和轮次。 */
export function createSessionNavigation() {
  let active: { started: number; blurred?: number } | undefined;
  return {
    begin() {
      const request = { started: performance.now() };
      active = request;
      return {
        canReturn() {
          if (active !== request) return false;
          const { started, blurred } = active;
          // 读取很慢才失焦时立即放弃。连续失焦不延长首个失焦事件的截止时间。
          return blurred === undefined ||
            (blurred - started < BLUR_DELAY_MS && performance.now() - blurred < BLUR_DELAY_MS);
        },
        canOpenBoard: () => active === request && active.blurred === undefined,
      };
    },
    blur() { if (active) active.blurred ??= performance.now(); },
    cancel() { active = undefined; },
  };
}

/** WebView2 的辅助功能操作可能先连续失焦再派发点击，也可能在概览刚展开后单次失焦。 */
export function bindPopupDismiss(
  view: EventTarget,
  dismiss: () => void,
  initialFocusAt: () => number | undefined = () => undefined,
) {
  let timer: ReturnType<typeof setTimeout> | undefined;
  let lastBlur = -Infinity;
  const cancel = () => clearTimeout(timer);
  const leave = () => {
    cancel();
    const now = performance.now();
    const transferring = now - lastBlur < BLUR_DELAY_MS;
    lastBlur = now;
    const opened = initialFocusAt();
    // 从主动展开算起，读取快照或刷新列表都不能延长阅读时间。
    const remaining = opened === undefined ? 0 : opened + FOCUS_TRANSFER_MS - now;
    timer = setTimeout(() => {
      if (opened === initialFocusAt()) dismiss();
    }, transferring ? FOCUS_TRANSFER_MS : Math.max(BLUR_DELAY_MS, remaining));
  };
  view.addEventListener("blur", leave);
  // 恢复窗口后，按钮点击有时在失焦之后才送达。新操作应取消上一次离开的计时器。
  const resume = ["focus", "click", "contextmenu"];
  for (const event of resume) view.addEventListener(event, cancel);
  return () => {
    cancel();
    view.removeEventListener("blur", leave);
    for (const event of resume) view.removeEventListener(event, cancel);
  };
}

/** 同一次导航可能连续修改标签和子页。只向原生窗口串行提交最终尺寸。 */
export function createLayoutController(
  resize: (layout: AssistantLayout) => Promise<void>,
  failed: (layout: AssistantLayout) => void,
) {
  let applied: AssistantLayout | undefined = "closed";
  let desired: AssistantLayout = applied;
  let pending = false;
  let activating = false;
  let disposed = false;
  async function flush() {
    while (!disposed && (applied !== desired || activating)) {
      const target = desired;
      activating = false;
      try {
        await resize(target);
        applied = target;
      } catch {
        // 调整位置失败前，尺寸可能已改变。下次请求仍须重试。
        applied = undefined;
        if (desired !== target || activating) continue;
        pending = false;
        if (!disposed) failed(target);
        return;
      }
    }
    pending = false;
  }
  return {
    request(layout: AssistantLayout, activate = false): void {
      desired = layout;
      activating ||= activate;
      if (pending || disposed || (applied === desired && !activating)) return;
      pending = true;
      queueMicrotask(() => void flush());
    },
    dispose(): void { disposed = true; },
  };
}
