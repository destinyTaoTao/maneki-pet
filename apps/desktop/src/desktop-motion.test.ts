import { expect, it, vi } from "vitest";
import { DesktopMotion } from "./desktop-motion.js";
import { destination, falling, home, travel, type MotionMode } from "./desktop-physics.js";
import type { DesktopScene } from "./desktop-scene.js";
import type { Point } from "./fling.js";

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
  const motion = new DesktopMotion({
    now: () => time, scene: read, move, storage, animate,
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
  return { scene, motion, move, read, storage, frame, frames, finish, animate };
}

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
