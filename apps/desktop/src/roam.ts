import { home, limits } from "./desktop-physics.js";
import type { DesktopScene } from "./desktop-scene.js";
import type { Point } from "./fling.js";

export type Gait = "walk" | "run";
export type Arrival = "scout" | "skip";
export interface StridePlayback {
  status(): "loading" | "playing" | "stopped";
  stop(arrival?: Arrival): void;
}
export interface RoamLeg {
  target: Point;
  gait: Gait;
  restMs: number;
  arrival?: Arrival;
}

function offset(negative: number, positive: number, wanted: number, random: () => number) {
  const length = Math.min(wanted, Math.max(negative, positive));
  const preferNegative = random() < .5;
  return positive < length || (preferNegative && negative >= length) ? -length : length;
}

/** 在当前工作区内挑落脚点。水平空间不足就掉头，不通过反复重抽来找路。 */
export function planRoam(scene: DesktopScene, previous: Gait | undefined, random: () => number): RoamLeg | undefined {
  const { left, right, top, bottom, feet } = limits(scene);
  const { scale } = scene;
  const { x, y } = home(scene);
  const room = Math.max(x - left, right - x);
  if (room < 80 * scale || scene.workArea.height < feet) return;

  const run = previous === "walk" && room >= 300 * scale;
  const wanted = (run ? 360 + 400 * random() : 145 + 180 * random()) * scale;
  const dx = offset(x - left, right - x, wanted, random);
  // 偶尔沿同一高度走一段。其余路线限制坡度，避免直上直下或一直贴住边界。
  const rise = random() < .18 ? 0 : Math.abs(dx) * (.22 + .42 * random());
  const dy = offset(y - top, bottom - y, rise, random);
  const pause = random();
  return {
    target: { x: Math.round(x + dx), y: Math.round(y + dy) },
    gait: run ? "run" : "walk",
    restMs: Math.round(2600 + 9500 * pause ** 2),
    ...(pause >= .5 && { arrival: run ? "skip" : "scout" }),
  };
}

/** 脚步每 400 / 267 ms 换脚，按整步停下。只在起步和收步短暂加减速。 */
export function stride(scene: DesktopScene, target: Point, gait: Gait) {
  const from = home(scene);
  const dx = target.x - from.x, dy = target.y - from.y;
  const distance = Math.hypot(dx, dy) / scene.scale;
  const stepMs = gait === "run" ? 800 / 3 : 400;
  const steps = Math.max(1, Math.round(distance / (gait === "run" ? 86 : 62)));
  const duration = steps * stepMs;
  const ramp = Math.min(110, duration * .15);
  let time = 0;
  return (dt: number) => {
    time += Math.max(0, Math.min(dt, 64));
    if (time >= duration) return { position: target, done: true };
    const remaining = duration - time;
    const progress = time < ramp ? time ** 2 / (2 * ramp)
      : remaining < ramp ? duration - ramp - remaining ** 2 / (2 * ramp)
      : time - ramp / 2;
    const t = progress / (duration - ramp);
    // 高度用平滑曲线过渡，脚底的上下起伏由原画完成。
    const x = from.x + dx * t;
    const y = from.y + dy * t * t * (3 - 2 * t);
    return { position: { x: Math.round(x), y: Math.round(y) }, done: false };
  };
}
