import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const native = vi.hoisted(() => ({
  outerPosition: vi.fn(), scaleFactor: vi.fn(), setPosition: vi.fn(),
  outerSize: vi.fn(), startDragging: vi.fn(), availableMonitors: vi.fn(),
}));
vi.mock("@tauri-apps/api/window", () => ({
  getCurrentWindow: () => native,
  availableMonitors: native.availableMonitors,
  PhysicalPosition: class { constructor(public x: number, public y: number) {} },
}));
import { attachWindowDrag } from "./window-drag.js";

class Handle extends EventTarget {
  captured = new Set<number>();
  setPointerCapture(id: number): void { this.captured.add(id); }
  hasPointerCapture(id: number): boolean { return this.captured.has(id); }
  releasePointerCapture(id: number): void { this.captured.delete(id); }
}

const settle = async (): Promise<void> => { for (let i = 0; i < 32; i++) await Promise.resolve(); };
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

describe("window drag", () => {
  let element: Handle;
  let handle: ReturnType<typeof attachWindowDrag>;
  let frames: Map<number, FrameRequestCallback>;
  let now: number;
  let origin: { x: number; y: number };
  let scale: number;
  let frameId: number;
  const pointer = (type: string, screenX: number, screenY = 250, pointerId = 1): void => {
    const event = new Event(type);
    // 真实窗口每次移动后 client 坐标随之改变，屏幕上的光标轨迹保持连续。
    Object.assign(event, { button: 0, pointerId, screenX, screenY,
      clientX: screenX - origin.x / scale, clientY: screenY - origin.y / scale });
    element.dispatchEvent(event);
  };
  const frame = async (): Promise<void> => {
    now += 16;
    const callbacks = [...frames.values()];
    frames.clear();
    callbacks.forEach((callback) => callback(now));
    await settle();
  };
  beforeEach(() => {
    vi.resetAllMocks();
    now = 0; frameId = 0; scale = 1.5; origin = { x: 300, y: 200 };
    frames = new Map();
    const window = Object.assign(new EventTarget(), {
      requestAnimationFrame: (callback: FrameRequestCallback) => { frames.set(++frameId, callback); return frameId; },
      cancelAnimationFrame: (id: number) => { frames.delete(id); },
    });
    vi.stubGlobal("window", window);
    vi.spyOn(performance, "now").mockImplementation(() => now);
    native.outerPosition.mockImplementation(async () => ({ ...origin }));
    native.scaleFactor.mockImplementation(async () => scale);
    native.setPosition.mockImplementation(async (position: typeof origin) => { origin = { ...position }; });
    native.outerSize.mockResolvedValue({ width: 300, height: 360 });
    native.availableMonitors.mockResolvedValue([]);
    native.startDragging.mockResolvedValue(undefined);
    element = new Handle();
    handle = attachWindowDrag(element as unknown as HTMLElement);
  });
  afterEach(() => { handle.detach(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

  it("真实显示器下的非整数位移也会连续滑行，慢拖到边界会收回可交互区", async () => {
    native.availableMonitors.mockResolvedValue([{
      position: { x: 0, y: 0 }, size: { width: 1600, height: 1000 },
      workArea: { position: { x: 0, y: 0 }, size: { width: 1600, height: 952 } },
    }]);
    pointer("pointerdown", 250); await settle();
    now += 42; pointer("pointermove", 270); pointer("pointerup", 270); await settle();
    await frame();
    const first = origin.x;
    await frame();
    expect(origin.x).toBeGreaterThan(first);
    pointer("pointerdown", 270); await settle();
    now += 100; pointer("pointermove", -120);
    now += 300; pointer("pointerup", -120);
    await settle(); await frame();
    expect(origin.x).toBeGreaterThanOrEqual(0);
  });

  it.each([1, 1.5, 2])("手动拖到有顶部任务栏的屏幕上沿，%s 倍缩放下菜单标题仍在工作区内", async dpi => {
    scale = dpi;
    native.outerSize.mockResolvedValue({ width: 300 * dpi, height: 360 * dpi });
    native.availableMonitors.mockResolvedValue([{
      position: { x: 0, y: 0 }, size: { width: 1920, height: 1080 },
      workArea: { position: { x: 0, y: 40 }, size: { width: 1920, height: 1040 } },
    }]);
    pointer("pointerdown", 250, 250); await settle();
    now += 160; pointer("pointermove", 250, 5);
    now += 300; pointer("pointerup", 250, 5);
    await settle(); await frame(); await frame();
    expect(origin.y).toBe(40);
    expect(origin.x).toBe(300);
  });

  it("拖动与游走串行交接，最后一帧写完才传递速度，旧甩抛不再启动", async () => {
    handle.detach();
    const held = deferred<boolean>();
    const drag = deferred<void>();
    const hooks = { hold: vi.fn(() => held.promise), release: vi.fn(() => true) };
    handle = attachWindowDrag(element as unknown as HTMLElement, undefined, hooks);
    pointer("pointerdown", 250);
    await settle();
    expect(native.outerPosition).not.toHaveBeenCalled();
    held.resolve(true);
    await settle();
    native.setPosition.mockReturnValueOnce(drag.promise);
    now += 30;
    pointer("pointerup", 270);
    await settle();
    expect(hooks.release).not.toHaveBeenCalled();
    drag.resolve();
    await settle();
    expect(hooks.release).toHaveBeenCalledWith({ x: 1, y: 0 });
    expect(native.availableMonitors).not.toHaveBeenCalled();
  });

  it("只有确实拖动桌宠才触发拖动回调，单击和轻微抖动不打断交互", async () => {
    handle.detach();
    const closePanel = vi.fn();
    handle = attachWindowDrag(element as unknown as HTMLElement, closePanel);
    pointer("pointerdown", 250);
    await settle();
    pointer("pointermove", 253);
    pointer("pointerup", 254);
    expect(closePanel).not.toHaveBeenCalled();
    pointer("pointerdown", 250);
    await settle();
    pointer("pointermove", 256);
    pointer("pointermove", 260);
    pointer("pointerup", 270);
    expect(closePanel).toHaveBeenCalledOnce();
    expect(handle.consumeRecentDrag()).toBe(true);
  });

  it("follows screen movement without jumping back as the window moves", async () => {
    pointer("pointerdown", 250);
    await settle();
    for (const x of [270, 290, 310, 330]) {
      pointer("pointermove", x);
      await frame();
      expect(origin.x).toBe(300 + (x - 250) * scale);
    }
  });

  it("coalesces high frequency input and never overlaps native moves", async () => {
    const move = deferred<void>();
    native.setPosition.mockReturnValueOnce(move.promise);
    pointer("pointerdown", 250);
    await settle();
    for (const x of [260, 270, 280]) pointer("pointermove", x);
    expect(native.setPosition).not.toHaveBeenCalled();
    await frame();
    expect(native.setPosition).toHaveBeenCalledTimes(1);
    for (const x of [290, 300, 310]) pointer("pointermove", x);
    await frame();
    expect(native.setPosition).toHaveBeenCalledTimes(1);
    move.resolve(); await settle(); await frame();
    expect(native.setPosition).toHaveBeenCalledTimes(2);
    expect(native.setPosition).toHaveBeenLastCalledWith(expect.objectContaining({ x: 390, y: 200 }));
  });

  it("keeps a click still and suppresses only the click following a drag", async () => {
    pointer("pointerdown", 250); await settle();
    pointer("pointermove", 252); pointer("pointerup", 252); await frame();
    expect(native.setPosition).not.toHaveBeenCalled();
    expect(handle.consumeRecentDrag()).toBe(false);
    pointer("pointerdown", 250); await settle();
    now += 200;
    pointer("pointermove", 270); pointer("pointerup", 270); await frame();
    expect(origin.x).toBe(330);
    expect(element.captured.size).toBe(0);
    expect(handle.consumeRecentDrag()).toBe(true);
    expect(handle.consumeRecentDrag()).toBe(false);
  });

  it.each(["pointercancel", "lostpointercapture"])("stops queued movement without flinging after %s", async (type) => {
    pointer("pointerdown", 250); await settle();
    now += 16; pointer("pointermove", 300);
    pointer(type, 300); await settle(); await frame();
    expect(native.setPosition).not.toHaveBeenCalled();
    expect(native.availableMonitors).not.toHaveBeenCalled();
    expect(frames.size).toBe(0);
  });

  it("ignores an old initialization resolving during a new gesture", async () => {
    const first = deferred<typeof origin>();
    native.outerPosition.mockReturnValueOnce(first.promise);
    pointer("pointerdown", 250); await settle();
    pointer("pointerup", 250);
    pointer("pointerdown", 300); await settle();
    first.resolve({ x: -999, y: -999 }); await settle();
    pointer("pointermove", 320); await frame();
    expect(origin).toEqual({ x: 330, y: 200 });
  });

  it.each(["new gesture", "detach"])("does not revive an old fling after %s", async (action) => {
    const monitors = deferred<never[]>();
    native.availableMonitors.mockReturnValueOnce(monitors.promise);
    pointer("pointerdown", 250); await settle();
    now += 16; pointer("pointermove", 300); pointer("pointerup", 300); await settle();
    expect(native.availableMonitors).toHaveBeenCalledTimes(1);
    if (action === "detach") handle.detach();
    else { pointer("pointerdown", 300); await settle(); }
    const count = native.setPosition.mock.calls.length;
    monitors.resolve([]); await settle(); await frame(); await frame();
    expect(native.setPosition).toHaveBeenCalledTimes(count);
    expect(frames.size).toBe(0);
  });

  it("serializes the last drag position and fling while native movement is slow", async () => {
    const movement = deferred<void>();
    native.setPosition.mockReturnValueOnce(movement.promise);
    pointer("pointerdown", 250); await settle();
    pointer("pointermove", 270); await frame();
    pointer("pointermove", 300); pointer("pointerup", 310); await settle();
    expect(native.setPosition).toHaveBeenCalledTimes(1);
    movement.resolve(); await settle();
    expect(native.setPosition).toHaveBeenCalledTimes(2);
    expect(origin.x).toBe(390);
    await frame();
    expect(origin.x).toBeGreaterThan(390);
  });
});
