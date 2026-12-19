import type { DesktopScene } from "./desktop-scene.js";
import type { Point } from "./fling.js";

export const desktopMotionModes = ["off", "bounce", "patrol", "peek", "perch"] as const;
export type MotionMode = typeof desktopMotionModes[number];
export type Travel = Exclude<MotionMode, "off">;
export function isMotionMode(value: unknown): value is MotionMode {
  return desktopMotionModes.some(mode => mode === value);
}
const clamp = (v: number, min: number, max: number) => Math.max(min, Math.min(max, v));
const at = (p: Point): Point => ({ x: Math.round(p.x), y: Math.round(p.y) });

/** 全部按物理像素计算。脚底与桌宠透明底边相距约 30 个逻辑像素。 */
export function limits({ scale, workArea: area, window: pet }: DesktopScene) {
  const feet = pet.height - Math.round(30 * scale);
  const bottom = Math.max(area.y, area.y + area.height - feet);
  const right = Math.max(area.x, area.x + area.width - pet.width);
  return { left: area.x, right, top: area.y, bottom, feet };
}

export function home(scene: DesktopScene): Point {
  const { left, right, top, bottom } = limits(scene);
  return at({ x: clamp(scene.window.x, left, right), y: clamp(scene.window.y, top, bottom) });
}

/** 固定最大子步，以免帧率下降或从休眠恢复后越过地面。 */
export function falling(scene: DesktopScene, initial: Point) {
  const { left, right, top, bottom } = limits(scene);
  const { scale } = scene;
  let { x, y } = home(scene);
  let vx = clamp(initial.x, -1.9 * scale, 1.9 * scale);
  let vy = clamp(initial.y, -1.6 * scale, 1.6 * scale);
  const g = .00235 * scale;
  return (elapsed: number) => {
    let remaining = clamp(elapsed, 0, 64);
    while (remaining > 0) {
      const dt = Math.min(remaining, 12);
      remaining -= dt;
      x += vx * dt;
      y += (vy + .5 * g * dt) * dt;
      vy += g * dt;
      if (x < left || x > right) {
        x = clamp(x, left, right);
        vx *= -.63;
      }
      if (y < top) { y = top; vy = Math.abs(vy) * .48; }
      if (y >= bottom) {
        y = bottom;
        if (vy > .16 * scale && bottom > top) {
          vy *= -.48;
          vx *= .83;
        } else {
          vy = 0;
          vx *= Math.exp(-dt * .009);
        }
      }
      if (right === left) vx = 0;
    }
    const done = y === bottom && vy === 0 && Math.abs(vx) <= .025 * scale;
    return { position: at({ x, y }), done };
  };
}

export function destination(mode: Exclude<Travel, "bounce">, scene: DesktopScene, direction: number): Point {
  const { left, right, top, bottom, feet } = limits(scene);
  const { foreground: active, window: pet, scale } = scene;
  const { x, y } = home(scene);
  if (mode === "peek") {
    if ((!scene.leftEdge && !scene.rightEdge) || scene.workArea.width < pet.width) return { x, y };
    const inset = Math.max(0, Math.floor(pet.width / 2) - Math.ceil(6 * scale));
    const toLeft = scene.leftEdge && (!scene.rightEdge || x - left <= right - x);
    return { x: toLeft ? left - inset : right + inset, y };
  }
  if (mode === "perch") {
    if (active && active.width >= 100 * scale && active.y - feet >= top && active.y - feet <= bottom) {
      const margin = Math.min(active.width / 2, scale * 72);
      const min = Math.max(left, active.x + margin - pet.width / 2);
      const max = Math.min(right, active.x + active.width - margin - pet.width / 2);
      if (min <= max) return at({ x: clamp(x, min, max), y: active.y - feet });
    }
    return { x, y: bottom };
  }
  // 先落到任务栏上方，再分段往返。临近屏幕边缘时主动转向。
  if (y < bottom) return { x, y: bottom };
  const room = direction > 0 ? right - x : x - left;
  const sign = room < Math.min(64 * scale, (right - left) / 2) ? -direction : direction;
  return at({ x: clamp(x + 180 * scale * sign, left, right), y: bottom });
}

export function travel(mode: Travel, scene: DesktopScene, direction: number, velocity: Point) {
  if (mode === "bounce") return falling(scene, velocity);
  const target = destination(mode, scene, direction);
  const { x, y } = scene.window;
  const dx = target.x - x, dy = target.y - y;
  const patrol = mode === "patrol" && !dy;
  const distance = Math.hypot(dx, dy) / scene.scale;
  const duration = distance === 0 ? 0 : clamp(distance * (patrol ? 10 : 2.5), 320, patrol ? 2300 : 1800);
  let time = 0;
  return (dt: number) => {
    time += clamp(dt, 0, 64);
    if (time >= duration) return { position: target, done: true };
    const t = time / duration;
    const eased = t * t * (3 - 2 * t);
    const lift = patrol ? 8 * scene.scale * Math.abs(Math.sin(Math.PI * 4 * t)) : 0;
    return { position: at({ x: x + dx * eased, y: y + dy * eased - lift }), done: false };
  };
}
