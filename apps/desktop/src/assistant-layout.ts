export type AssistantLayout = "closed" | "compact" | "panel";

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
