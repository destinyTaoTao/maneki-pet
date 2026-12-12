export type AssistantLayout = "closed" | "compact" | "panel";

const BLUR_DELAY_MS = 60;
const FOCUS_TRANSFER_MS = 2_500;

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
  let disposed = false;
  async function flush() {
    while (!disposed && applied !== desired) {
      const target = desired;
      try {
        await resize(target);
        applied = target;
      } catch {
        // 调整位置失败前，尺寸可能已改变。下次请求仍须重试。
        applied = undefined;
        if (desired !== target) continue;
        pending = false;
        if (!disposed) failed(target);
        return;
      }
    }
    pending = false;
  }
  return {
    request(layout: AssistantLayout): void {
      desired = layout;
      if (pending || disposed || applied === desired) return;
      pending = true;
      queueMicrotask(() => void flush());
    },
    dispose(): void { disposed = true; },
  };
}
