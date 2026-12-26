import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { attachPetInteraction } from "./pet-interaction.js";
import { MASK_SIZE } from "./interaction-mask.js";

const native = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: native.listen }));

class Element extends EventTarget {
  matches(_selector: string): boolean { return false; }
  contains(target: unknown): boolean { return target === this; }
  getBoundingClientRect(): DOMRect {
    return { left: 10, top: 20, right: 234, bottom: 244, width: 224, height: 224 } as DOMRect;
  }
  querySelector(): null { return null; }
}

async function settle(): Promise<void> { for (let i = 0; i < 12; i += 1) await Promise.resolve(); }

describe("pet interaction native bridge", () => {
  let pet: Element;
  let documentEvents: EventTarget;
  let windowEvents: EventTarget;
  let timer: () => void;
  let interaction: Awaited<ReturnType<typeof attachPetInteraction>> | undefined;
  let context: { clearRect: ReturnType<typeof vi.fn>; getImageData: ReturnType<typeof vi.fn> };
  let canvas: { width: number; height: number; getContext: ReturnType<typeof vi.fn> };
  let unavailable: ReturnType<typeof vi.fn>;
  let unsubscribes: Array<ReturnType<typeof vi.fn>>;
  let controls: HTMLElement[];
  const attach = () => attachPetInteraction(pet as unknown as HTMLElement, () => controls, vi.fn(), unavailable);
  const pointer = (type: string, pointerId: number): void => {
    const event = new Event(type);
    Object.defineProperties(event, { target: { value: pet }, button: { value: 0 }, pointerId: { value: pointerId } });
    documentEvents.dispatchEvent(event);
  };
  const lastMap = (): { pressed: boolean; mask: number[] } => native.invoke.mock.calls.at(-1)![1].map;

  beforeEach(() => {
    vi.resetAllMocks();
    pet = new Element(); documentEvents = new EventTarget(); windowEvents = new EventTarget();
    context = { clearRect: vi.fn(), getImageData: vi.fn(() => ({ data: new Uint8ClampedArray(MASK_SIZE * MASK_SIZE * 4) })) };
    canvas = { width: 0, height: 0, getContext: vi.fn(() => context) };
    vi.stubGlobal("Node", Element);
    vi.stubGlobal("innerWidth", 300); vi.stubGlobal("innerHeight", 360);
    vi.stubGlobal("getComputedStyle", () => ({ borderTopLeftRadius: "0px" }));
    vi.stubGlobal("document", Object.assign(documentEvents, { createElement: () => canvas }));
    vi.stubGlobal("window", Object.assign(windowEvents, { setInterval: (callback: () => void) => { timer = callback; return 42; } }));
    vi.stubGlobal("clearInterval", vi.fn());
    native.invoke.mockResolvedValue(undefined);
    unsubscribes = [];
    native.listen.mockImplementation(async () => { const unsubscribe = vi.fn(); unsubscribes.push(unsubscribe); return unsubscribe; });
    unavailable = vi.fn(); controls = [];
  });
  afterEach(() => { interaction?.dispose(); interaction = undefined; vi.unstubAllGlobals(); });

  it("停放标记独立于实际悬停命中，旧事件不视为静止", async () => {
    const approach = vi.fn();
    interaction = await attachPetInteraction(pet as unknown as HTMLElement, () => [], vi.fn(), unavailable, approach);
    const hover = native.listen.mock.calls[0]![1];
    hover({ payload: { overPet: true } });
    expect(approach).toHaveBeenLastCalledWith(true, false);
    hover({ payload: { overPet: true, stationary: true } });
    expect(approach).toHaveBeenLastCalledWith(true, true);
    hover({ payload: { overPet: true, overControls: true, stationary: true } });
    expect(approach).toHaveBeenLastCalledWith(false, true);
  });

  it("远离后清空旧轮廓、保留控件和续约，重新靠近立即使用当前帧", async () => {
    const now = vi.spyOn(performance, "now").mockReturnValue(5);
    try {
      const pixels = new Uint8ClampedArray(MASK_SIZE * MASK_SIZE * 4);
      pixels[3] = 255;
      context.getImageData.mockReturnValue({ data: pixels });
      const video = { paused: true, readyState: 4, currentSrc: "blob:pet", currentTime: 0, videoWidth: 320, videoHeight: 320 };
      Object.assign(context, { drawImage: vi.fn() });
      Object.assign(pet, { querySelector: (selector: string) => selector === "video" ? video : null });
      interaction = await attach(); await settle();
      expect(lastMap().mask[0]).toBe(1);
      const hover = native.listen.mock.calls[0]![1];
      hover({ payload: { nearPet: false } }); await settle();
      expect(lastMap().mask).toHaveLength(MASK_SIZE ** 2 / 8);
      expect(lastMap().mask.every(v => v === 0)).toBe(true);
      controls = [pet as unknown as HTMLElement];
      interaction.refresh(); await settle();
      expect(lastMap()).toMatchObject({ controls: [expect.objectContaining({ width: 224 })] });
      const sent = native.invoke.mock.calls.length;
      now.mockReturnValue(1050);
      timer(); await settle();
      expect(native.invoke).toHaveBeenCalledTimes(sent + 1);
      expect(context.getImageData).toHaveBeenCalledOnce();
      pixels[7] = 255;
      hover({ payload: { nearPet: true } }); await settle();
      expect(lastMap().mask[0]).toBe(3);
      expect(context.getImageData).toHaveBeenCalledTimes(2);
      expect(unavailable).not.toHaveBeenCalled();
    } finally { now.mockRestore(); }
  });

  it("远离时不读取播放帧，拖动、事件丢失、位置故障或旧版事件恢复检查", async () => {
    const now = vi.spyOn(performance, "now").mockReturnValue(10);
    try {
      interaction = await attach(); await settle();
      const hover = native.listen.mock.calls[0]![1];
      const far = () => hover({ payload: { nearPet: false } });
      far(); await settle();
      context.getImageData.mockClear();
      for (let i = 0; i < 10; i++) timer();
      expect(context.getImageData).not.toHaveBeenCalled();
      pointer("pointerdown", 2); await settle();
      expect(lastMap().pressed).toBe(true);
      far(); timer(); await settle();
      expect(context.getImageData).toHaveBeenCalledTimes(2);
      pointer("lostpointercapture", 2); await settle();
      expect(lastMap().pressed).toBe(false);
      context.getImageData.mockClear();
      now.mockReturnValue(1100);
      far();
      now.mockReturnValue(2010);
      timer();
      expect(context.getImageData).not.toHaveBeenCalled();
      now.mockReturnValue(3210);
      timer();
      expect(context.getImageData).toHaveBeenCalledOnce();
      far();
      hover({ payload: { overPet: false, overControls: false } });
      expect(context.getImageData).toHaveBeenCalledTimes(2);
      far();
      hover({ payload: { unavailable: true, nearPet: false } });
      expect(context.getImageData).toHaveBeenCalledTimes(3);
      expect(unavailable).toHaveBeenCalledOnce();
      far();
      interaction.setWindowVisible(false);
      interaction.setWindowVisible(true);
      expect(context.getImageData).toHaveBeenCalledTimes(4);
    } finally { now.mockRestore(); }
  });

  it("相同内容不重复发送，控件圆角、外框或最后一位变化都重新发送原生数组", async () => {
    const now = vi.spyOn(performance, "now").mockReturnValue(1);
    try {
      const rgba = new Uint8ClampedArray(MASK_SIZE ** 2 * 4);
      context.getImageData.mockReturnValue({ data: rgba });
      const button = new Element();
      controls = [button as unknown as HTMLElement];
      interaction = await attach(); await settle();
      for (let i = 0; i < 10; i++) { timer(); await settle(); }
      expect(native.invoke).toHaveBeenCalledOnce();
      vi.stubGlobal("getComputedStyle", () => ({ borderTopLeftRadius: "5px" }));
      timer(); await settle();
      expect(native.invoke).toHaveBeenCalledTimes(2);
      const original = pet.getBoundingClientRect();
      pet.getBoundingClientRect = () => ({ ...original, left: 20 });
      timer(); await settle();
      expect(native.invoke).toHaveBeenCalledTimes(3);
      rgba[rgba.length - 1] = 255;
      timer(); await settle();
      expect(native.invoke).toHaveBeenCalledTimes(4);
      expect(Array.isArray(lastMap().mask)).toBe(true);
      expect(lastMap().mask).toHaveLength(2048);
      expect(lastMap().mask[2047]).toBe(128);
      controls = [];
      timer(); await settle();
      expect(native.invoke).toHaveBeenCalledTimes(5);
      now.mockReturnValue(1001);
      timer(); await settle();
      expect(native.invoke).toHaveBeenCalledTimes(6);
    } finally { now.mockRestore(); }
  });

  it("光标快速往返时慢调用之后只发送最新命中图", async () => {
    const pixels = new Uint8ClampedArray(MASK_SIZE ** 2 * 4);
    pixels[3] = 255;
    context.getImageData.mockReturnValue({ data: pixels });
    let finish!: () => void;
    native.invoke.mockReturnValueOnce(new Promise<void>(resolve => { finish = resolve; }));
    interaction = await attach();
    const hover = native.listen.mock.calls[0]![1];
    hover({ payload: { nearPet: false } });
    pixels[3] = 0; pixels[7] = 255;
    hover({ payload: { nearPet: true } });
    expect(native.invoke).toHaveBeenCalledOnce();
    finish(); await settle();
    expect(native.invoke).toHaveBeenCalledTimes(2);
    expect(lastMap().mask[0]).toBe(2);
  });

  it("向左时镜像轮廓，精灵条仍裁取同一帧，换向后丢弃缓存", async () => {
    const drawImage = vi.fn();
    Object.assign(context, { drawImage });
    const data = new Uint8ClampedArray(MASK_SIZE * MASK_SIZE * 4);
    data[3] = 255;
    context.getImageData.mockReturnValue({ data });
    const parent = { className: "sprite-frame facing-left", getBoundingClientRect: () => ({ left: 10, right: 110, width: 100 }) };
    const strip = { parentElement: parent, currentSrc: "blob:steps", style: { transform: "translateX(-25%)" },
      complete: true, naturalWidth: 768, naturalHeight: 192,
      getBoundingClientRect: () => ({ left: -190, right: 210, width: 400 }) };
    Object.assign(pet, { querySelector: (selector: string) => selector === ".sprite-strip" ? strip : null });
    interaction = await attach(); await settle();
    expect(drawImage.mock.calls[0]?.slice(1, 5)).toEqual([192, 0, 192, 192]);
    expect(lastMap().mask[MASK_SIZE / 8 - 1]).toBe(128);
    expect(lastMap().mask[0]).toBe(0);
    parent.className = "sprite-frame";
    timer(); await settle();
    expect(lastMap().mask[0]).toBe(1);
  });

  it("快捷操作仅上报圆章和文字胶囊，58 像素外框以及标签间隙不拦截透明区域", async () => {
    const disc = { getBoundingClientRect: () => ({ left: 28, top: 50, right: 72, bottom: 94, width: 44, height: 44 }) };
    const label = { getBoundingClientRect: () => ({ left: 31, top: 97, right: 69, bottom: 117, width: 38, height: 20 }) };
    const item = Object.assign(new Element(), {
      matches: (selector: string) => selector === ".orbit-item",
      querySelectorAll: () => [disc, label],
    });
    vi.stubGlobal("getComputedStyle", (node: unknown) => ({ borderTopLeftRadius: node === disc ? "50%" : "999px" }));
    controls.push(item as unknown as HTMLElement);
    interaction = await attach();
    await settle();
    expect(lastMap()).toMatchObject({ controls: [
      { left: 28, top: 50, width: 44, height: 44, radius: 22 },
      { left: 31, top: 97, width: 38, height: 20, radius: 10 },
    ] });
  });

  it("releases a lost pointer capture and ignores a different pointer release", async () => {
    interaction = await attach(); await settle();
    pointer("pointerdown", 7); await settle(); expect(lastMap().pressed).toBe(true);
    pointer("lostpointercapture", 8); await settle(); expect(lastMap().pressed).toBe(true);
    pointer("lostpointercapture", 7); await settle(); expect(lastMap().pressed).toBe(false);
  });

  it("sends only the latest map while slow IPC is in flight", async () => {
    let finish!: () => void;
    native.invoke.mockReturnValueOnce(new Promise<void>((resolve) => { finish = resolve; }));
    interaction = await attach();
    pointer("pointerdown", 7);
    pointer("lostpointercapture", 7);
    timer();
    expect(native.invoke).toHaveBeenCalledTimes(1);
    finish(); await settle();
    expect(native.invoke).toHaveBeenCalledTimes(1);
    pointer("pointerdown", 7); await settle();
    expect(lastMap().pressed).toBe(true);
    expect(native.invoke).toHaveBeenCalledTimes(2);
  });

  it("减少动态效果下复用静帧轮廓，仍更新控件、按下状态和换源后的像素", async () => {
    Object.assign(context, { drawImage: vi.fn() });
    const video = { paused: true, readyState: 4, currentSrc: "blob:first", currentTime: 0, videoWidth: 320, videoHeight: 320 };
    Object.assign(pet, { querySelector: (selector: string) => selector === "video" ? video : null });
    interaction = await attach(); await settle();
    for (let i = 0; i < 30; i++) timer();
    controls = [pet as unknown as HTMLElement];
    pointer("pointerdown", 5); await settle();
    expect(lastMap().pressed).toBe(true);
    expect(native.invoke.mock.lastCall?.[1].map.controls).toHaveLength(1);
    expect(context.getImageData).toHaveBeenCalledOnce();
    video.currentSrc = "blob:second";
    timer(); timer();
    expect(context.getImageData).toHaveBeenCalledTimes(2);
    video.paused = false;
    timer(); timer();
    expect(context.getImageData).toHaveBeenCalledTimes(4);
  });

  it("循环视频按解码帧复用轮廓，换源、隐藏后重新取样，命中控件和按下状态仍实时更新", async () => {
    const video = { paused: false, readyState: 4, currentSrc: "blob:cat", videoWidth: 320, videoHeight: 320 };
    Object.assign(pet, { querySelector: (selector: string) => selector === "video" ? video : null });
    let timestamp = 0;
    const releases: ReturnType<typeof vi.fn>[] = [];
    vi.stubGlobal("VideoFrame", class {
      timestamp = timestamp;
      close = vi.fn();
      constructor() { releases.push(this.close); }
    });
    const drawImage = vi.fn();
    Object.assign(context, { drawImage });
    const pixels = new Uint8ClampedArray(MASK_SIZE * MASK_SIZE * 4);
    pixels[3] = 255;
    context.getImageData.mockReturnValueOnce({ data: pixels });
    interaction = await attach(); await settle();
    expect(lastMap().mask[0]).toBe(1);
    timestamp = 33_000;
    timer(); await settle();
    expect(lastMap().mask[0]).toBe(0);
    timestamp = 0;
    controls = [pet as unknown as HTMLElement];
    pointer("pointerdown", 4); await settle();
    expect(lastMap().mask[0]).toBe(1);
    expect(lastMap().pressed).toBe(true);
    expect(native.invoke.mock.lastCall?.[1].map.controls).toHaveLength(1);
    expect(drawImage).toHaveBeenCalledTimes(2);
    expect(drawImage.mock.calls[0]?.[0]).toBe(video);
    video.currentSrc = "blob:dragon";
    timer(); await settle();
    expect(lastMap().mask[0]).toBe(0);
    expect(context.getImageData).toHaveBeenCalledTimes(3);
    interaction.setWindowVisible(false);
    interaction.setWindowVisible(true);
    expect(context.getImageData).toHaveBeenCalledTimes(4);
    expect(releases.length).toBeGreaterThan(0);
    for (const release of releases) expect(release).toHaveBeenCalledOnce();
  });

  it("长视频只缓存前 128 个不同时间戳，跳转和没有 VideoFrame 时仍读当前画面", async () => {
    const video = { paused: false, seeking: false, readyState: 4, currentSrc: "blob:long", videoWidth: 320, videoHeight: 320 };
    Object.assign(pet, { querySelector: (selector: string) => selector === "video" ? video : null });
    Object.assign(context, { drawImage: vi.fn() });
    let timestamp = 0;
    vi.stubGlobal("VideoFrame", class { timestamp = timestamp; close() {} });
    interaction = await attach(); await settle();
    for (timestamp = 1; timestamp < 128; timestamp += 1) timer();
    expect(context.getImageData).toHaveBeenCalledTimes(128);
    timer(); timer();
    expect(context.getImageData).toHaveBeenCalledTimes(130);
    timestamp = 0;
    timer();
    expect(context.getImageData).toHaveBeenCalledTimes(130);
    video.seeking = true;
    timer();
    video.seeking = false;
    vi.stubGlobal("VideoFrame", undefined);
    timer();
    expect(context.getImageData).toHaveBeenCalledTimes(132);
    expect(unavailable).not.toHaveBeenCalled();
  });

  it("长视频暂停后只保留当前静帧，恢复播放时重新缓存循环帧", async () => {
    const video = { paused: false, currentTime: 0, readyState: 4, currentSrc: "blob:pause", videoWidth: 320, videoHeight: 320 };
    Object.assign(pet, { querySelector: (selector: string) => selector === "video" ? video : null });
    Object.assign(context, { drawImage: vi.fn() });
    let timestamp = 0;
    vi.stubGlobal("VideoFrame", class { timestamp = timestamp; close() {} });
    interaction = await attach(); await settle();
    for (timestamp = 1; timestamp < 128; timestamp += 1) timer();
    expect(context.getImageData).toHaveBeenCalledTimes(128);
    video.paused = true;
    video.currentTime = 5;
    timer(); timer();
    expect(context.getImageData).toHaveBeenCalledTimes(129);
    video.paused = false;
    timestamp = 0;
    timer(); timer();
    expect(context.getImageData).toHaveBeenCalledTimes(130);
    expect(unavailable).not.toHaveBeenCalled();
  });

  it("采样中途换帧或读不到时间戳时不复用错帧，也不报告轮廓故障", async () => {
    const video = { paused: false, readyState: 4, currentSrc: "blob:cat", videoWidth: 320, videoHeight: 320 };
    Object.assign(pet, { querySelector: (selector: string) => selector === "video" ? video : null });
    let timestamp = 0;
    vi.stubGlobal("VideoFrame", class {
      timestamp = timestamp;
      constructor() { if (timestamp < 0) throw new Error("unsupported"); }
      close() {}
    });
    Object.assign(context, { drawImage: vi.fn().mockImplementationOnce(() => { timestamp = 33_000; }) });
    interaction = await attach(); await settle();
    timestamp = 0;
    timer(); timer();
    expect(context.getImageData).toHaveBeenCalledTimes(2);
    timestamp = -1;
    timer(); timer();
    expect(context.getImageData).toHaveBeenCalledTimes(4);
    expect(unavailable).not.toHaveBeenCalled();
  });

  it("隐藏时停掉采样并丢弃拖动，恢复立即提交全新轮廓，取消后不再启动", async () => {
    interaction = await attach(); await settle();
    pointer("pointerdown", 5); await settle();
    const setVisible = (visible: boolean) => {
      Object.assign(documentEvents, { hidden: !visible });
      documentEvents.dispatchEvent(new Event("visibilitychange"));
    };
    setVisible(false);
    expect(clearInterval).toHaveBeenCalledWith(42);
    context.getImageData.mockClear();
    timer(); timer();
    expect(context.getImageData).not.toHaveBeenCalled();
    setVisible(true); await settle();
    expect(lastMap().pressed).toBe(false);
    expect(context.getImageData).toHaveBeenCalledOnce();
    interaction.dispose(); interaction = undefined;
    setVisible(true);
    expect(context.getImageData).toHaveBeenCalledOnce();
  });

  it("原生窗口隐藏但 WebView 仍可见时不采样、不报过期，恢复时只续新图", async () => {
    interaction = await attach(); await settle();
    const hover = native.listen.mock.calls[0]![1];
    pointer("pointerdown", 8); await settle();
    interaction.setWindowVisible(false);
    context.getImageData.mockClear();
    native.invoke.mockClear();
    timer(); timer();
    documentEvents.dispatchEvent(new Event("visibilitychange"));
    hover({ payload: { unavailable: true } });
    expect(clearInterval).toHaveBeenCalledWith(42);
    expect(native.invoke).not.toHaveBeenCalled();
    expect(context.getImageData).not.toHaveBeenCalled();
    expect(unavailable).not.toHaveBeenCalled();
    interaction.setWindowVisible(true); await settle();
    interaction.setWindowVisible(true);
    expect(context.getImageData).toHaveBeenCalledOnce();
    expect(lastMap().pressed).toBe(false);
    interaction.dispose();
    interaction.setWindowVisible(false);
    interaction.setWindowVisible(true);
    expect(context.getImageData).toHaveBeenCalledOnce();
    interaction = undefined;
  });

  it("clears stale alpha after an unreadable frame and allows the next frame to recover", async () => {
    context.getImageData.mockImplementationOnce(() => { throw new Error("unreadable alpha"); });
    interaction = await attach(); await settle();
    expect(lastMap().mask).toHaveLength(MASK_SIZE * MASK_SIZE / 8);
    expect(lastMap().mask.every((value) => value === 0)).toBe(true);
    expect(unavailable).toHaveBeenCalledTimes(1);
    const data = new Uint8ClampedArray(MASK_SIZE * MASK_SIZE * 4); data[3] = 255;
    context.getImageData.mockReturnValue({ data }); timer(); await settle();
    expect(lastMap().mask[0]).toBe(1);
  });

  it("在单窗降级时控件与主窗共用一份命中图，独立副窗不收取光标和视频帧", async () => {
    controls = [pet as unknown as HTMLElement];
    interaction = await attach();
    await settle();
    expect(lastMap()).toMatchObject({
      pressed: false,
      controls: [expect.objectContaining({ left: 10, top: 20, width: 224, height: 224 })],
    });
    pointer("pointerdown", 4);
    await settle();
    expect(lastMap().pressed).toBe(true);
    controls = [];
    pointer("lostpointercapture", 4);
    await settle();
    expect(lastMap()).toMatchObject({ controls: [], pressed: false });
    expect(native.invoke.mock.calls.every(([name]) => name === "update_hit_map")).toBe(true);
    expect(unavailable).not.toHaveBeenCalled();
  });

  it("keeps tray recovery and control hit maps available without a canvas context", async () => {
    canvas.getContext.mockReturnValue(null);
    interaction = await attach(); await settle();
    expect(unavailable).toHaveBeenCalledOnce();
    expect(native.listen).toHaveBeenCalledWith("maneki://show-controls", expect.any(Function));
    controls = [pet as unknown as HTMLElement]; timer(); await settle();
    expect(native.invoke).toHaveBeenLastCalledWith("update_hit_map", expect.objectContaining({
      map: expect.objectContaining({ controls: [expect.objectContaining({ left: 10, top: 20, width: 224, height: 224 })] }),
    }));
    expect(lastMap().mask.every((value) => value === 0)).toBe(true);
  });

  it("removes subscriptions and listeners and never drains queued maps after disposal", async () => {
    let finish!: () => void;
    native.invoke.mockReturnValueOnce(new Promise<void>((resolve) => { finish = resolve; }));
    interaction = await attach(); pointer("pointerdown", 7);
    interaction.dispose(); interaction = undefined; finish(); await settle();
    pointer("lostpointercapture", 7); timer(); await settle();
    expect(native.invoke).toHaveBeenCalledTimes(1);
    expect(unsubscribes.every((unsubscribe) => unsubscribe.mock.calls.length === 1)).toBe(true);
    expect(clearInterval).toHaveBeenCalledWith(42);
    expect(canvas.width).toBe(0);
  });

  it("removes the first subscription when the second subscription fails", async () => {
    native.listen.mockRejectedValueOnce(new Error("listen unavailable"));
    await expect(attach()).rejects.toThrow("listen unavailable");
    expect(native.invoke).not.toHaveBeenCalled();
    // 第一项成功、第二项失败时也不遗留第一项订阅。
    native.listen.mockImplementationOnce(async () => { const unsubscribe = vi.fn(); unsubscribes.push(unsubscribe); return unsubscribe; });
    native.listen.mockRejectedValueOnce(new Error("show unavailable"));
    await expect(attach()).rejects.toThrow("show unavailable");
    expect(unsubscribes[0]).toHaveBeenCalledOnce();
  });
});
