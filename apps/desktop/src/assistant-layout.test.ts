import { describe, expect, it, vi } from "vitest";
import { bindPopupDismiss, createLayoutController, createSessionNavigation, type AssistantLayout } from "./assistant-layout.js";

describe("桌宠窗口切换", () => {
  it("点击后 34ms 失焦仍允许本次直达，禁止在后台打开兜底面板", () => {
    vi.useFakeTimers();
    try {
      const navigation = createSessionNavigation();
      const current = navigation.begin();
      vi.advanceTimersByTime(34);
      navigation.blur();
      vi.advanceTimersByTime(16);
      expect(current.canReturn()).toBe(true);
      expect(current.canOpenBoard()).toBe(false);
      navigation.blur();
      vi.advanceTimersByTime(44);
      expect(current.canReturn()).toBe(false);
    } finally { vi.useRealTimers(); }
  });

  it("长请求遇到失焦立即取消，主动关闭或下一次定位也不能借用前一次的保护时间", () => {
    vi.useFakeTimers();
    try {
      const navigation = createSessionNavigation();
      const slow = navigation.begin();
      vi.advanceTimersByTime(100);
      expect(slow.canReturn()).toBe(true);
      navigation.blur();
      expect(slow.canReturn()).toBe(false);
      const old = navigation.begin();
      navigation.blur();
      const next = navigation.begin();
      expect(old.canReturn()).toBe(false);
      expect(next.canOpenBoard()).toBe(true);
      navigation.cancel();
      expect(next.canReturn()).toBe(false);
      expect(next.canOpenBoard()).toBe(false);
    } finally { vi.useRealTimers(); }
  });

  it("刚点开概览后失焦，先保留初次阅读时间，已打开一段时间时仍及时收起", () => {
    vi.useFakeTimers();
    const view = new EventTarget();
    const dismiss = vi.fn();
    let opened = performance.now();
    const stop = bindPopupDismiss(view, dismiss, () => opened);
    try {
      view.dispatchEvent(new Event("click"));
      vi.advanceTimersByTime(27);
      view.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(2_472);
      expect(dismiss).not.toHaveBeenCalled();
      vi.advanceTimersByTime(2);
      expect(dismiss).toHaveBeenCalledOnce();
      opened = performance.now();
      vi.advanceTimersByTime(3_000);
      view.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(61);
      expect(dismiss).toHaveBeenCalledTimes(2);
    } finally { stop(); vi.useRealTimers(); }
  });

  it("阅读期内恢复焦点或主动关掉概览，旧失焦计时不能收起新菜单", () => {
    vi.useFakeTimers();
    const view = new EventTarget();
    const dismiss = vi.fn();
    let opened: number | undefined = performance.now();
    const stop = bindPopupDismiss(view, dismiss, () => opened);
    try {
      vi.advanceTimersByTime(349);
      view.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(800);
      view.dispatchEvent(new Event("focus"));
      vi.advanceTimersByTime(2_500);
      expect(dismiss).not.toHaveBeenCalled();
      opened = performance.now();
      view.dispatchEvent(new Event("blur"));
      opened = undefined;
      vi.advanceTimersByTime(2_600);
      expect(dismiss).not.toHaveBeenCalled();
      view.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(61);
      expect(dismiss).toHaveBeenCalledOnce();
    } finally { stop(); vi.useRealTimers(); }
  });

  it("窗口恢复后，迟于失焦送达的主动点击不被旧的收起计时器覆盖", () => {
    vi.useFakeTimers();
    const view = new EventTarget();
    const dismiss = vi.fn();
    const stop = bindPopupDismiss(view, dismiss);
    try {
      for (const action of ["click", "contextmenu"]) {
        view.dispatchEvent(new Event("blur"));
        vi.advanceTimersByTime(39);
        view.dispatchEvent(new Event(action));
        vi.advanceTimersByTime(200);
        expect(dismiss).not.toHaveBeenCalled();
      }
      view.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(61);
      expect(dismiss).toHaveBeenCalledOnce();
    } finally { stop(); vi.useRealTimers(); }
  });

  it("WebView2 连续切换焦点时等待辅助操作落到按钮，真正离开仍会自动收起", () => {
    vi.useFakeTimers();
    const view = new EventTarget();
    const dismiss = vi.fn();
    const stop = bindPopupDismiss(view, dismiss);
    const transfer = () => {
      view.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(4);
      view.dispatchEvent(new Event("focus"));
      vi.advanceTimersByTime(2);
      view.dispatchEvent(new Event("blur"));
    };
    try {
      transfer();
      vi.advanceTimersByTime(2_050);
      view.dispatchEvent(new Event("focus"));
      vi.advanceTimersByTime(1_000);
      expect(dismiss).not.toHaveBeenCalled();
      transfer();
      vi.advanceTimersByTime(2_600);
      expect(dismiss).toHaveBeenCalledOnce();
    } finally { stop(); vi.useRealTimers(); }
  });

  it("辅助功能焦点转移时保留当前按钮，持续失焦才收起，卸载后不再触发", () => {
    vi.useFakeTimers();
    const view = new EventTarget();
    const dismiss = vi.fn();
    const stop = bindPopupDismiss(view, dismiss);
    try {
      view.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(8);
      view.dispatchEvent(new Event("focus"));
      vi.advanceTimersByTime(100);
      expect(dismiss).not.toHaveBeenCalled();
      view.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(100);
      expect(dismiss).toHaveBeenCalledOnce();
      view.dispatchEvent(new Event("blur"));
      stop();
      view.dispatchEvent(new Event("blur"));
      vi.advanceTimersByTime(100);
      expect(dismiss).toHaveBeenCalledOnce();
    } finally { stop(); vi.useRealTimers(); }
  });

  it("同尺寸再次显式打开仍激活窗口，等待中的激活请求只执行一次", async () => {
    const resize = vi.fn(async (_layout: AssistantLayout) => {});
    const layout = createLayoutController(resize, vi.fn());
    layout.request("panel", true);
    await Promise.resolve();
    layout.request("panel", true);
    layout.request("panel", true);
    await Promise.resolve();
    await Promise.resolve();
    layout.request("panel");
    await Promise.resolve();
    expect(resize.mock.calls).toEqual([["panel"], ["panel"]]);
  });

  it("从守夜直接打开连接时跳过中间的常用设置尺寸", async () => {
    const resize = vi.fn(async (_layout: AssistantLayout) => {});
    const controller = createLayoutController(resize, vi.fn());
    controller.request("panel");
    await Promise.resolve();
    controller.request("compact");
    controller.request("panel");
    await Promise.resolve();
    expect(resize.mock.calls).toEqual([["panel"]]);
  });

  it("等待正在进行的原生操作，跳过过期视图，最终收起", async () => {
    let finish!: () => void;
    const resize = vi.fn((_layout: AssistantLayout) => new Promise<void>(resolve => { finish = resolve; }));
    const controller = createLayoutController(resize, vi.fn());
    controller.request("compact");
    await Promise.resolve();
    controller.request("panel");
    controller.request("closed");
    expect(resize).toHaveBeenCalledOnce();
    finish();
    await Promise.resolve();
    expect(resize.mock.calls).toEqual([["compact"], ["closed"]]);
    finish();
  });

  it("失败后允许重新提交，销毁后不再触发窗口操作", async () => {
    const failed = vi.fn();
    const resize = vi.fn(async (_layout: AssistantLayout) => {}).mockRejectedValueOnce(new Error("native"));
    const controller = createLayoutController(resize, failed);
    controller.request("compact");
    await Promise.resolve();
    await Promise.resolve();
    expect(failed).toHaveBeenCalledWith("compact");
    controller.request("compact");
    await Promise.resolve();
    controller.request("closed");
    controller.dispose();
    await Promise.resolve();
    expect(resize.mock.calls).toEqual([["compact"], ["compact"]]);
  });
});
