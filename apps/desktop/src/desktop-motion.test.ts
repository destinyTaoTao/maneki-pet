import { expect, it, vi } from "vitest";
import { DesktopMotion } from "./desktop-motion.js";
import { destination, falling, home, travel, type MotionMode } from "./desktop-physics.js";
import type { DesktopScene } from "./desktop-scene.js";
import type { Point } from "./fling.js";
import type { StridePlayback } from "./roam.js";

const initial = (): DesktopScene => ({
  window: { x: -900, y: 15, width: 450, height: 540 },
  workArea: { x: -1920, y: 0, width: 1920, height: 1032 },
  scale: 1.5, leftEdge: true, rightEdge: false, fullscreen: false, foreground: null, idleSeconds: null,
});

it("重力、惯性和弹性边界在不同刷新率下都会停稳，不会跑出工作区或重播休眠时间", () => {
  for (const dt of [8, 16, 33, 64]) {
    const move = falling(initial(), { x: 1.4, y: -.2 });
    let prior = initial().window as Point;
    let hitWall = false, hitFloor = false, done = false;
    for (let frame = 0; frame < 600 && !done; frame++) {
      const step = move(dt);
      const { x, y } = step.position;
      expect(x).toBeGreaterThanOrEqual(-1920);
      expect(x).toBeLessThanOrEqual(-450);
      expect(y).toBeGreaterThanOrEqual(0);
      expect(y).toBeLessThanOrEqual(537);
      if (prior.x > -500 && prior.x > x) hitWall = true;
      if (prior.y > 525 && prior.y > y) hitFloor = true;
      prior = step.position;
      done = step.done;
    }
    expect([hitWall, hitFloor, done, prior.y]).toEqual([true, true, true, 537]);
  }
  const make = () => falling(initial(), { x: 0, y: 0 });
  expect(make()(9999)).toEqual(make()(64));
});

it("巡逻先落地再分段，屏幕内侧不隐身，前台窗口没有足够位置时回到任务栏", () => {
  const scene = initial();
  expect(destination("patrol", scene, 1)).toEqual({ x: -900, y: 537 });
  scene.window.y = 537;
  expect(destination("patrol", scene, 1)).toEqual({ x: -630, y: 537 });
  expect(destination("patrol", scene, -1)).toEqual({ x: -1170, y: 537 });
  expect(destination("peek", scene, 1)).toEqual({ x: -2136, y: 537 });
  scene.leftEdge = false;
  expect(destination("peek", scene, 1)).toEqual(home(scene));
  scene.foreground = { x: -1700, y: 650, width: 670, height: 320 };
  const target = destination("perch", scene, 1);
  expect(target.y).toBe(155);
  expect(target.x + 225).toBeLessThan(-1030);
  const step = travel("perch", scene, 1, { x: 0, y: 0 });
  for (let i = 0; i < 120; i++) step(16);
  expect(step(16)).toEqual({ position: target, done: true });
  scene.foreground.y = 200;
  expect(destination("perch", scene, 1)).toEqual({ x: -900, y: 537 });
});

async function settle() { for (let i=0; i < 10; i++) await Promise.resolve(); }
function setup(saved: string | null) {
  let time = 0, serial = 0;
  const scene = initial();
  const frames = new Map<number, FrameRequestCallback>();
  const read = vi.fn(async () => structuredClone(scene));
  const move = vi.fn(async (point: Point, _mode: string) => { Object.assign(scene.window, point); return true; });
  const storage = { getItem: () => saved, setItem: vi.fn() };
  const animate = vi.fn();
  const stop = vi.fn();
  const status = vi.fn<() => "loading" | "playing" | "stopped">(() => "playing");
  const startStride = vi.fn<() => StridePlayback | undefined>(() => ({ status, stop }));
  const motion = new DesktopMotion({
    now: () => time, scene: read, move, storage, animate, startStride, random: () => .75,
    frame: run => { frames.set(++serial, run); return serial; },
    cancel: id => { frames.delete(id); },
  });
  motion.setAvailable(true);
  async function frame(dt=16) {
    time += dt;
    const pending = [...frames.values()];
    frames.clear();
    for (const run of pending) run(time);
    await settle();
  }
  async function finish() {
    for (let i = 0; i < 400 && frames.size; i++) await frame();
    expect(frames.size).toBe(0);
  }
  return { scene, motion, move, read, storage, frame, frames, finish, animate, startStride, status, stop };
}

it("自由漫游不会因停放的光标永久停住，再次移动光标会暂停，不绕过拖动与忙碌", async () => {
  const f = setup("roam");
  f.motion.approach(true);
  await f.frame(8000);
  await f.motion.tick();
  expect(f.startStride).not.toHaveBeenCalled();
  f.motion.approach(true, true);
  await f.motion.tick();
  expect(f.startStride).toHaveBeenCalledOnce();
  await f.frame(48);
  expect(f.move).toHaveBeenCalled();
  f.motion.approach(true, false);
  expect(f.stop).toHaveBeenCalledOnce();
  expect(f.frames.size).toBe(0);
  await f.frame(10_000);
  f.motion.hold();
  f.motion.approach(true, true);
  await f.motion.tick();
  f.motion.setAvailable(false);
  f.motion.release();
  await f.motion.tick();
  expect(f.startStride).toHaveBeenCalledOnce();
  f.motion.setAvailable(true);
  await f.motion.tick();
  expect(f.startStride).toHaveBeenCalledTimes(2);
});

it.each(["peek", "bounce", "patrol", "perch"] as const)("停放光标不改变 %s 的悬停保护", async mode => {
  const f = setup(mode);
  f.motion.approach(true, true);
  await f.frame(30_000);
  await f.motion.tick();
  expect(f.move).not.toHaveBeenCalled();
  expect(f.frames.size).toBe(0);
});

it("模式改变后按最后一次真实悬停状态判断，无需等下一条光标事件", async () => {
  const f = setup("roam");
  f.motion.approach(true, true);
  f.motion.setMode("patrol");
  await f.motion.tick();
  expect(f.read).not.toHaveBeenCalled();
  f.motion.setMode("roam");
  await f.motion.tick();
  expect(f.startStride).toHaveBeenCalledOnce();

  const g = setup("patrol");
  g.motion.approach(true, true);
  g.motion.setMode("roam");
  await g.motion.tick();
  expect(g.startStride).toHaveBeenCalledOnce();
});

it.each(["roam", "patrol"] as const)("%s 高频刷新合并步态写入，按累计时间走同一路径", async mode => {
  const a = setup(mode), b = setup(mode);
  if (mode === "patrol") a.scene.window.y = b.scene.window.y = 537;
  await a.motion.tick(); await b.motion.tick();
  for (let i = 0; i < 400 && a.frames.size; i++) {
    const writes = b.move.mock.calls.length;
    await b.frame(8);
    expect(b.move).toHaveBeenCalledTimes(writes);
    await b.frame(8);
    await a.frame(16);
    expect(b.scene.window).toEqual(a.scene.window);
    expect(b.frames.size).toBe(a.frames.size);
  }
  expect(a.frames.size).toBe(0);
  expect(a.move).toHaveBeenCalled();
  expect(b.move.mock.calls).toEqual(a.move.mock.calls);
  expect(b.stop.mock.calls).toEqual(a.stop.mock.calls);
});

it("合并步态写入时仍逐帧处理被其他动作打断的播放", async () => {
  const f = setup("roam");
  await f.motion.tick();
  await f.frame(32);
  const writes = f.move.mock.calls.length;
  f.status.mockReturnValue("stopped");
  await f.frame(4);
  expect(f.move).toHaveBeenCalledTimes(writes);
  expect(f.stop).toHaveBeenCalledOnce();
  expect(f.frames.size).toBe(0);
});

it("漫游只在首帧就绪后移动，抵达后休息，换方向和步态时重新读取场景", async () => {
  const f = setup("roam");
  f.status.mockReturnValue("loading");
  await f.motion.tick();
  await f.frame(100);
  await f.frame(100);
  expect(f.startStride).toHaveBeenCalledWith("walk", false);
  expect(f.move).not.toHaveBeenCalled();
  f.status.mockReturnValue("playing");
  await f.finish();
  expect(f.move).toHaveBeenCalled();
  expect(f.move.mock.calls.every(([, mode]) => mode === "travel")).toBe(true);
  expect(f.stop).toHaveBeenLastCalledWith("scout");
  expect(f.scene.window.x).toBeGreaterThan(-900);
  expect(f.scene.window.y).toBeGreaterThan(15);
  await f.motion.tick();
  expect(f.read).toHaveBeenCalledOnce();
  await f.frame(14_000);
  await f.motion.tick();
  expect(f.startStride).toHaveBeenLastCalledWith("run", true);
  await f.finish();
  expect(f.stop).toHaveBeenLastCalledWith("skip");
  expect(f.stop).toHaveBeenCalledTimes(2);
  expect(f.animate).not.toHaveBeenCalled();
});

it.each(["approach", "busy", "drag", "mode", "stalled", "refused", "lost", "dispose"])(
  "漫游被 %s 打断时撤下步态，不补播到站动作", async cause => {
    const f = setup("roam");
    await f.motion.tick();
    await f.frame(32);
    expect(f.startStride).toHaveBeenCalledOnce();
    if (cause === "approach") f.motion.approach(true);
    if (cause === "busy") f.motion.setAvailable(false);
    if (cause === "mode") f.motion.setMode("off");
    if (cause === "lost") f.status.mockReturnValue("stopped");
    if (cause === "refused") f.move.mockResolvedValueOnce(false);
    if (cause === "dispose") f.motion.dispose();
    if (cause === "drag") {
      await f.motion.hold();
      expect(f.motion.release({ x: 2, y: -1 })).toBe(true);
      await settle();
      await f.motion.tick();
    }
    await f.frame(cause === "stalled" ? 550 : 32);
    expect(f.frames.size).toBe(0);
    expect(f.stop).toHaveBeenCalledOnce();
    expect(f.stop.mock.calls[0]?.[0]).toBeUndefined();
    const count = f.move.mock.calls.length;
    await f.frame(1000);
    expect(f.move).toHaveBeenCalledTimes(count);
    expect(f.startStride).toHaveBeenCalledOnce();
  },
);

it("步态缺失或加载超时不会让窗口滑行或永久占用，前台全屏不发起播放", async () => {
  const f = setup("roam");
  f.scene.fullscreen = true;
  await f.motion.tick();
  expect(f.startStride).not.toHaveBeenCalled();
  f.scene.fullscreen = false;
  await f.frame(14_000);
  f.startStride.mockImplementationOnce(() => undefined);
  await f.motion.tick();
  expect(f.frames.size).toBe(0);
  await f.frame(14_000);
  f.status.mockReturnValue("loading");
  await f.motion.tick();
  for (let i=0; i<120; i++) await f.frame(100);
  expect(f.move).not.toHaveBeenCalled();
  expect(f.frames.size).toBe(0);
  expect(f.stop).toHaveBeenCalledOnce();
});

it("任务栏水平巡逻也用步态，落地时保留原有跳跃", async () => {
  const f = setup("patrol");
  await f.motion.tick();
  await f.finish();
  expect(f.animate).toHaveBeenCalledExactlyOnceWith("patrol");
  await f.frame(15_000);
  await f.motion.tick();
  await f.finish();
  expect(f.startStride).toHaveBeenCalledWith("walk", false);
  expect(f.scene.window).toMatchObject({ x: -630, y: 537 });
  await f.frame(15_000);
  await f.motion.tick();
  await f.finish();
  expect(f.startStride).toHaveBeenLastCalledWith("walk", true);
  expect(f.scene.window).toMatchObject({ x: -900, y: 537 });
});

it("只有选中的模式才会读取窗口，暂停、全屏、被抓取和销毁后不再推动桌宠", async () => {
  for (const value of [null, "unknown", "off"]) {
    const f = setup(value);
    await f.motion.tick();
    expect(f.read).not.toHaveBeenCalled();
    f.motion.setMode("patrol");
    expect(f.storage.setItem).toHaveBeenCalledWith("maneki.desktopMotion", "patrol");
    f.motion.setAvailable(false);
    await f.motion.tick();
    expect(f.read).not.toHaveBeenCalled();
    f.motion.setAvailable(true);
    f.scene.fullscreen = true;
    await f.motion.tick();
    await f.finish();
    expect(f.move).not.toHaveBeenCalled();
    f.scene.fullscreen = false;
    await f.frame(15_000);
    await f.motion.tick();
    await f.frame(100);
    expect(f.move).toHaveBeenCalledOnce();
    f.motion.hold();
    await f.frame();
    expect(f.move).toHaveBeenCalledOnce();
    f.motion.release({ x: 0, y: 0 });
    await settle();
    f.motion.dispose();
    await f.frame();
    expect(f.move).toHaveBeenCalledOnce();
  }
});

it.each(["roam", "peek", "bounce", "patrol", "perch"] as const)("启用 %s 仍先回收手动拖动落点，全屏时保留完整菜单", async mode => {
  const f = setup(mode);
  f.scene.fullscreen = true;
  f.scene.workArea.y = 40;
  f.scene.workArea.height = 992;
  for (const [y, expected] of [[-50, 40], [535, 492]] as const) {
    f.motion.hold();
    f.scene.window.y = y;
    expect(f.motion.release({ x: 0, y: 0 })).toBe(true);
    await settle();
    expect(f.scene.window.y).toBe(expected);
    expect(f.move.mock.calls.at(-1)?.[1]).toBe("recover");
    expect(f.frames.size).toBe(0);
  }
  f.motion.dispose();
});

it.each(["busy", "hover", "mode", "hold", "dispose"])("松手读场景时发生 %s，暂停不取消回收，新拖动或退出不移动", async cause => {
  const f = setup("bounce");
  f.scene.window.y = -82;
  let finish!: (scene: DesktopScene) => void;
  const read = new Promise<DesktopScene>(resolve => { finish = resolve; });
  f.read.mockImplementation(() => read);
  f.motion.hold();
  f.motion.release({ x: 1, y: -.2 });
  await settle();
  expect(f.read).toHaveBeenCalledOnce();
  if (cause === "busy") f.motion.setAvailable(false);
  if (cause === "hover") f.motion.approach(true);
  if (cause === "mode") f.motion.setMode("off");
  if (cause === "hold") f.motion.hold();
  if (cause === "dispose") f.motion.dispose();
  finish(structuredClone(f.scene));
  await settle();
  if (cause === "hold" || cause === "dispose") {
    expect(f.move).not.toHaveBeenCalled();
  } else {
    expect(f.move).toHaveBeenCalledExactlyOnceWith({ x: -900, y: 0 }, "recover");
  }
  expect(f.frames.size).toBe(0);
  f.motion.dispose();
});

it("在途场景不能覆盖新的拖动，慢 IPC 一次只提交一帧", async () => {
  const f = setup("bounce");
  let finish!: (scene: DesktopScene) => void;
  f.read.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  const stale = f.motion.tick();
  f.motion.hold();
  finish(initial());
  await stale;
  expect(f.frames.size).toBe(0);
  let done!: (value: boolean) => void;
  f.move.mockImplementationOnce(() => new Promise(resolve => { done = resolve; }));
  expect(f.motion.release({ x: 1.3, y: -.35 })).toBe(true);
  await settle();
  await f.frame();
  await f.frame();
  expect(f.move).toHaveBeenCalledOnce();
  const wait = f.motion.hold();
  expect(wait).toBeInstanceOf(Promise);
  done(true);
  await wait;
  await f.frame();
  expect(f.move).toHaveBeenCalledOnce();
});

it.each(["hover", "disable", "activity", "tray"])("扒边后通过 %s 回到屏内，停留期间不再次隐藏", async action => {
  const f = setup("peek");
  await f.motion.tick();
  await f.finish();
  expect(f.scene.window.x).toBe(-2136);
  expect(f.animate).toHaveBeenCalledOnce();
  if (action === "hover") f.motion.approach(true);
  if (action === "disable") f.motion.setMode("off");
  if (action === "activity") f.motion.setAvailable(false);
  if (action === "tray") await f.motion.recover();
  await settle();
  expect(f.scene.window.x).toBe(-1920);
  expect(f.move.mock.calls.at(-1)?.[1]).toBe("recover");
  await f.motion.tick();
  expect(f.frames.size).toBe(0);
});

it("非法选项、过时帧和原生拒绝都不会导致失控的帧循环", async () => {
  const f = setup("patrol");
  f.motion.setMode("x" as MotionMode);
  expect(f.motion.current()).toBe("patrol");
  await f.motion.tick();
  await f.frame(1200);
  expect(f.move).not.toHaveBeenCalled();
  expect(f.frames.size).toBe(0);
  f.move.mockResolvedValueOnce(false);
  await f.frame(15_000);
  await f.motion.tick();
  await f.finish();
  expect(f.move).toHaveBeenCalledOnce();
});
