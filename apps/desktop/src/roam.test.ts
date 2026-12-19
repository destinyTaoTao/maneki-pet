import { expect, it } from "vitest";
import type { DesktopScene } from "./desktop-scene.js";
import { home, limits } from "./desktop-physics.js";
import { planRoam, stride, type Gait } from "./roam.js";

function desktop(scale = 1): DesktopScene {
  return {
    window: { x: -320 * scale, y: 330 * scale, width: 300 * scale, height: 360 * scale },
    workArea: { x: -1600 * scale, y: -320 * scale, width: 1600 * scale, height: 980 * scale },
    scale, leftEdge: true, rightEdge: false, fullscreen: false, foreground: null, idleSeconds: null,
  };
}

it("自由漫游从边缘向内走，下一程能跑过屏幕中部，纵向也会探索和折返", () => {
  const scene = desktop();
  const { top, bottom, left, right } = limits(scene);
  let seed = 7;
  const random = () => (seed = 48271 * seed % 2147483647) / 2147483647;
  let previous: Gait | undefined;
  const xs = [], ys = [], arrivals = new Set<string | undefined>();
  for (let i = 0; i < 50; i++) {
    const leg = planRoam(scene, previous, random)!;
    const { target, gait } = leg;
    if (i === 0) expect(target.x).toBeLessThan(scene.window.x);
    expect(gait).toBe(previous === "walk" ? "run" : "walk");
    expect(Math.abs(target.x - scene.window.x)).toBeGreaterThanOrEqual(120);
    expect(leg.restMs).toBeGreaterThanOrEqual(2000);
    xs.push(target.x);
    ys.push(target.y);
    arrivals.add(leg.arrival);
    Object.assign(scene.window, target);
    previous = gait;
  }
  expect(Math.min(...xs)).toBeLessThan(left + 220);
  expect(Math.max(...xs)).toBeGreaterThan(right - 220);
  expect(Math.min(...ys)).toBeLessThan(top + 200);
  expect(Math.max(...ys)).toBeGreaterThan(bottom - 200);
  expect(arrivals).toEqual(new Set(["scout", "skip", undefined]));
});

it("小工作区不原地踏步，垂直空间有限时仍能横向散步", () => {
  const scene = desktop();
  scene.workArea = { x: -320, y: 330, width: 305, height: 280 };
  expect(planRoam(scene, undefined, Math.random)).toBeUndefined();
  scene.workArea.width = 1000;
  expect(planRoam(scene, undefined, Math.random)).toBeUndefined();
  scene.workArea.height = 330;
  const leg = planRoam(scene, "walk", () => 0)!;
  expect(leg.target.y).toBe(330);
  expect(leg.target.x).toBeGreaterThan(-320);
  scene.workArea.width = 384;
  expect(planRoam(scene, "walk", () => .95)?.target).toEqual({ x: -236, y: 330 });
});

it.each([1, 1.25, 1.5, 2])("%s 倍缩放下，走和跑的速度、边界、首尾落点不随刷新率改变", scale => {
  const scene = desktop(scale);
  const { top, bottom, left, right } = limits(scene);
  const from = home(scene);
  for (const dt of [8, 16, 33, 64]) {
    const target = { x: from.x - 420 * scale, y: from.y - 140 * scale };
    for (const gait of ["walk", "run"] as const) {
      const step = stride(scene, target, gait);
      expect(step(0).position).toEqual(from);
      let prev = from, time = 0;
      while (time < 5000) {
        const { position: p, done } = step(dt);
        time += dt;
        expect(p.x >= left && p.x <= right && p.y >= top && p.y <= bottom).toBe(true);
        expect(p.x).toBeLessThanOrEqual(prev.x);
        expect(Math.hypot(prev.x - p.x, prev.y - p.y)).toBeLessThan(dt * .48 * scale + 2);
        prev = p;
        if (done) break;
      }
      expect(prev).toEqual(target);
      expect(time).toBeGreaterThan(gait === "walk" ? 2100 : 1000);
      expect(time).toBeLessThan(gait === "walk" ? 3800 : 1900);
      expect(step(1000)).toEqual({ position: target, done: true });
    }
    expect(stride(scene, target, "run")(9999)).toEqual(stride(scene, target, "run")(64));
  }
});
