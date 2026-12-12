import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createBubbleView } from "./bubble-view.js";

class FakeNode extends EventTarget {
  children: FakeNode[] = [];
  dataset: Record<string, string> = {};
  textContent = "";
  className = "";
  title = "";
  type = "";
  inert = false;
  hovered = false;
  attributes: Record<string, string> = {};
  onclick: (() => void) | null = null;

  constructor(readonly tag: string) {
    super();
  }

  append(...nodes: FakeNode[]) {
    this.children.push(...nodes);
  }
  replaceChildren(...nodes: FakeNode[]) {
    this.children = nodes;
  }
  setAttribute(name: string, value: string) {
    this.attributes[name] = value;
  }
  all(): FakeNode[] {
    return [this, ...this.children.flatMap((child) => child.all())];
  }
  contains(node: unknown): boolean {
    return node instanceof FakeNode && this.all().includes(node);
  }
  matches(selector: string): boolean {
    return selector === ":hover" && this.hovered;
  }
  querySelector(selector: string): FakeNode | null {
    const selectors = selector.split(",").map((part) => part.trim());
    return (
      this.all()
        .slice(1)
        .find((node) =>
          selectors.some((part) =>
            part.startsWith(".") ? node.className === part.slice(1) : node.tag === part,
          ),
        ) ?? null
    );
  }
}

function setupView() {
  const status = new FakeNode("div");
  const windowTarget = new EventTarget();
  const doc = Object.assign(new EventTarget(), {
    hidden: false,
    activeElement: null as FakeNode | null,
    hasFocus: () => true,
    createElement: (tag: string) => new FakeNode(tag),
  });
  vi.stubGlobal("document", doc);
  vi.stubGlobal("window", Object.assign(windowTarget, {
    setTimeout: globalThis.setTimeout.bind(globalThis),
    clearTimeout: globalThis.clearTimeout.bind(globalThis),
  }));

  const onFocusPet = vi.fn();
  const onDismissUtterance = vi.fn();
  const onImportantChange = vi.fn();
  const onVisibilityChange = vi.fn();
  const onEmpty = vi.fn();
  const onWaitingReadingChange = vi.fn();
  const view = createBubbleView({
    status: status as unknown as HTMLElement,
    overviewId: "session-overview",
    isPanelHidden: () => true,
    onFocusPet,
    onDismissUtterance,
    onImportantChange,
    onVisibilityChange,
    onEmpty,
    onWaitingReadingChange,
  });
  return {
    status,
    doc,
    view,
    onFocusPet,
    onDismissUtterance,
    onImportantChange,
    onVisibilityChange,
    onEmpty,
    onWaitingReadingChange,
  };
}

describe("createBubbleView", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it("渲染待答气泡、同步阅读态并在撤销后将焦点还给桌宠", async () => {
    const { status, doc, view, onFocusPet, onWaitingReadingChange, onEmpty } = setupView();
    const activate = vi.fn();
    const openOthers = vi.fn();
    view.render({
      utteranceId: "w-1",
      text: "是否继续执行？",
      mode: "important",
      waiting: {
        source: "Codex · maneki-pet",
        label: "去 Codex 回应",
        activate,
        others: { label: "另有 1 项待答", activate: openOthers },
      },
    });
    expect(status.dataset.visible).toBe("true");
    expect(status.dataset.interactive).toBe("true");
    const action = status.querySelector(".waiting-action")!;
    const others = status.querySelector(".waiting-others")!;
    expect(others.attributes["aria-controls"]).toBe("session-overview");
    view.updateWaitingOthers("会话概览");
    expect(others.textContent).toBe("会话概览");

    doc.activeElement = action;
    status.dispatchEvent(new Event("focusin"));
    expect(onWaitingReadingChange).toHaveBeenLastCalledWith(true);

    view.render(null);
    await Promise.resolve();
    expect(onFocusPet).toHaveBeenCalledOnce();
    expect(onEmpty).toHaveBeenCalledOnce();
    expect(status.dataset.visible).toBe("false");
    expect(status.dataset.interactive).toBeUndefined();
    view.dispose();
  });

  it("第二个用量来源到达时原位更新文案和点击回调，不重建按钮", () => {
    const { status, view } = setupView();
    const firstOpen = vi.fn();
    const secondOpen = vi.fn();
    view.render({ utteranceId: "u-1", text: "Codex 仅剩 8%", mode: "usage", openUsage: firstOpen });
    const button = status.querySelector(".usage-action")!;
    view.render({ utteranceId: "u-2", text: "Codex 和 Claude Code 额度偏低", mode: "usage", openUsage: secondOpen });
    expect(status.querySelector(".usage-action")).toBe(button);
    expect(status.querySelector("span")?.textContent).toBe("Codex 和 Claude Code 额度偏低");
    button.onclick?.();
    expect(secondOpen).toHaveBeenCalledOnce();
    expect(firstOpen).not.toHaveBeenCalled();
    view.dispose();
  });

  it("真实通知气泡接管后，短暂媒体提示不得覆盖或提前清空", () => {
    const { status, view } = setupView();
    view.showMediaStatus("正在恢复", true);
    expect(status.dataset.mediaStatus).toBe("temporary");
    view.render({ utteranceId: "n-1", text: "到点喝水", mode: "important" });
    view.showMediaStatus("不应覆盖", true);
    vi.advanceTimersByTime(4500);
    expect(status.dataset.visible).toBe("true");
    expect(status.querySelector("span")?.textContent).toBe("到点喝水");
    view.dispose();
  });
});
