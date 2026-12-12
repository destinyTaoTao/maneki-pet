import { assistantText } from "./assistant-text.js";
import type { BubbleValue } from "./companion-bubble.js";
import { uiText } from "./ui-text.js";

export interface BubbleViewDeps {
  status: HTMLElement;
  overviewId: string;
  isPanelHidden(): boolean;
  onFocusPet(): void;
  onDismissUtterance(id: string): void;
  onImportantChange(important: boolean): void;
  onVisibilityChange(): void;
  onEmpty(): void;
  onWaitingReadingChange(reading: boolean): void;
}

export interface BubbleView {
  showMediaStatus(text: string, transient?: boolean): void;
  clearMediaStatus(): void;
  render(value: BubbleValue | null): void;
  syncWaitingReading(): void;
  updateWaitingOthers(label: string): void;
  isReadingWaiting(): boolean;
  dispose(): void;
}

/**
 * 统一桌宠气泡视图协调器：
 * 隔离媒体降级提示、待答卡片、用量告急原位合并与碎碎念关闭按钮的 DOM 渲染和阅读态追踪，
 * 便于后续接入整点/天气与外部通知气泡，而不继续膨胀 main.ts。
 */
export function createBubbleView(deps: BubbleViewDeps): BubbleView {
  const { status } = deps;
  let mediaTimer: number | undefined;
  let disposed = false;

  function clearMediaStatus(): void {
    window.clearTimeout(mediaTimer);
    mediaTimer = undefined;
    delete status.dataset.mediaStatus;
  }

  function showMediaStatus(text: string, transient = false): void {
    // 媒体提示与真实会话共用一个位置。通知接管后，旧的加载回调和计时器均不得清空它。
    if (status.dataset.visible === "true" && !status.dataset.mediaStatus) return;
    clearMediaStatus();
    status.dataset.mediaStatus = transient ? "temporary" : "unavailable";
    status.textContent = text;
    status.dataset.visible = "true";
    if (transient) {
      mediaTimer = window.setTimeout(() => {
        if (disposed || status.dataset.mediaStatus !== "temporary") return;
        clearMediaStatus();
        status.dataset.visible = "false";
        deps.onVisibilityChange();
      }, 4000);
    }
    deps.onVisibilityChange();
  }

  function isReadingWaiting(): boolean {
    return (
      !document.hidden &&
      !!status.querySelector(".waiting-action") &&
      (status.matches(":hover") || (document.hasFocus() && status.contains(document.activeElement)))
    );
  }

  function syncWaitingReading(): void {
    if (disposed) return;
    deps.onWaitingReadingChange(isReadingWaiting());
  }

  function render(value: BubbleValue | null): void {
    clearMediaStatus();
    // 第二个来源加入时保留当前按钮，键盘焦点和按下中的点击都能进入总览。
    if (value?.openUsage) {
      const action = status.querySelector<HTMLButtonElement>(".usage-action");
      const message = status.querySelector("span");
      if (action && message) {
        message.textContent = value.text;
        action.onclick = value.openUsage;
        return;
      }
    }
    const actionHadFocus =
      status.contains(document.activeElement) && !!status.querySelector(".waiting-action, .usage-action");
    status.replaceChildren();
    if (actionHadFocus && deps.isPanelHidden()) deps.onFocusPet();
    queueMicrotask(syncWaitingReading);
    status.dataset.visible = value ? "true" : "false";
    status.inert = !deps.isPanelHidden() && !value?.utterance;
    deps.onImportantChange(value?.mode === "important" || value?.mode === "external");
    deps.onVisibilityChange();
    if (!value) queueMicrotask(() => deps.onEmpty());
    if (!value) {
      delete status.dataset.interactive;
      return;
    }

    const text = document.createElement("span");
    text.textContent = value.text;
    status.append(text);

    if (value.waiting) {
      status.dataset.interactive = "true";
      const action = document.createElement("button");
      action.type = "button";
      action.className = "waiting-action";
      const source = document.createElement("small");
      source.textContent = value.waiting.source;
      const question = document.createElement("strong");
      question.textContent = value.text;
      question.title = value.text;
      const label = document.createElement("span");
      label.textContent = value.waiting.label;
      action.append(source, question, label);
      action.addEventListener("click", value.waiting.activate);
      status.replaceChildren(action);
      if (value.waiting.others) {
        const others = document.createElement("button");
        others.type = "button";
        others.className = "waiting-others";
        others.textContent = value.waiting.others.label;
        others.title = uiText.overview;
        others.setAttribute("aria-controls", deps.overviewId);
        others.addEventListener("click", value.waiting.others.activate);
        status.append(others);
      }
    } else if (value.openUsage) {
      status.dataset.interactive = "true";
      const action = document.createElement("button");
      action.type = "button";
      action.className = "usage-action";
      action.textContent = assistantText.viewUsage;
      action.onclick = value.openUsage;
      status.append(action);
    } else if (value.utterance) {
      status.dataset.interactive = "true";
      const close = document.createElement("button");
      close.type = "button";
      close.className = "bubble-close";
      close.setAttribute("aria-label", assistantText.companionClose);
      close.addEventListener("click", () => deps.onDismissUtterance(value.utteranceId));
      status.append(close);
    } else {
      delete status.dataset.interactive;
    }
  }

  function updateWaitingOthers(label: string): void {
    const others = status.querySelector<HTMLButtonElement>(".waiting-others");
    if (others) others.textContent = label;
  }

  const onFocusOut = () => queueMicrotask(syncWaitingReading);
  for (const event of ["pointerenter", "pointerleave", "focusin"] as const) {
    status.addEventListener(event, syncWaitingReading);
  }
  status.addEventListener("focusout", onFocusOut);
  for (const event of ["blur", "focus"] as const) {
    window.addEventListener(event, syncWaitingReading);
  }
  document.addEventListener("visibilitychange", syncWaitingReading);

  return {
    showMediaStatus,
    clearMediaStatus,
    render,
    syncWaitingReading,
    updateWaitingOthers,
    isReadingWaiting,
    dispose(): void {
      disposed = true;
      clearMediaStatus();
      for (const event of ["pointerenter", "pointerleave", "focusin"] as const) {
        status.removeEventListener(event, syncWaitingReading);
      }
      status.removeEventListener("focusout", onFocusOut);
      for (const event of ["blur", "focus"] as const) {
        window.removeEventListener(event, syncWaitingReading);
      }
      document.removeEventListener("visibilitychange", syncWaitingReading);
    },
  };
}
