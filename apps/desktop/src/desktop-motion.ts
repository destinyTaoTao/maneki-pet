import type { DesktopScene } from "./desktop-scene.js";
import { destination, isMotionMode, limits, travel, type MotionMode, type Travel } from "./desktop-physics.js";
import { clampToMonitors, type Point } from "./fling.js";
import { planRoam, stride, type Gait, type RoamLeg, type StridePlayback } from "./roam.js";

interface MotionEnvironment {
  scene(): Promise<DesktopScene>;
  move(position: Point, mode: "travel" | "peek" | "recover"): Promise<boolean>;
  storage: Pick<Storage, "getItem" | "setItem">;
  animate(mode: Travel): void;
  startStride(gait: Gait, left: boolean): StridePlayback | undefined;
  random(): number;
  frame(run: FrameRequestCallback): number;
  cancel(id: number): void;
  now(): number;
}
export interface MotionPreference {
  current(): MotionMode;
  setMode(mode: MotionMode): void;
}
const key = "maneki.desktopMotion";
// 120 / 144 Hz 下每两次刷新移动一次。普通刷新率仍逐帧跟进。
const MIN_STRIDE_INTERVAL_MS = 9;
const still = { x: 0, y: 0 };
const same = (a: Point, b: Point) => a.x === b.x && a.y === b.y;

/** 与手动拖动共用一个写入序列。每帧等上次原生调用返回，切走后丢弃场景和旧轨迹。 */
export class DesktopMotion implements MotionPreference {
  private mode: MotionMode = "off";
  private enabled = false;
  private hover: "away" | "active" | "parked" = "away";
  private held = false;
  private disposed = false;
  private next = 0;
  private epoch = 0;
  private direction = 1;
  private frameId: number | undefined;
  private writing: Promise<boolean> | undefined;
  private activity: "idle" | "travel" | "recover" = "idle";
  private peeked = false;
  private playback: StridePlayback | undefined;
  private lastGait: Gait | undefined;

  constructor(private readonly env: MotionEnvironment) {
    try {
      const saved = env.storage.getItem(key);
      if (isMotionMode(saved)) this.mode = saved;
    } catch { /* 存储不可读时不自动移动。 */ }
  }
  current() { return this.mode; }
  setMode(mode: MotionMode) {
    if (!isMotionMode(mode) || mode === this.mode || this.disposed) return;
    this.mode = mode;
    this.lastGait = undefined;
    this.next = 0;
    try { this.env.storage.setItem(key, mode); } catch { /* 本次运行有效。 */ }
    this.pauseTravel();
  }

  setAvailable(value: boolean) {
    if (this.enabled === value) return;
    this.enabled = value;
    if (value) return;
    this.pauseTravel();
  }
  private get pausedForHover(): boolean {
    return this.hover === "active" || (this.hover === "parked" && this.mode !== "roam");
  }
  approach(nearby: boolean, stationary = false) {
    // 角色走到停放的光标下方时，仍可继续漫游。按下、拖动和面板另有独立保护。
    const paused = this.pausedForHover;
    this.hover = !nearby ? "away" : stationary ? "parked" : "active";
    if (paused || !this.pausedForHover) return;
    this.next = this.env.now() + 8000;
    if (this.held) return;
    this.pauseTravel();
  }

  hold() {
    this.held = true;
    this.pause();
    return this.writing;
  }
  release(velocity?: Point) {
    this.held = false;
    if (this.mode === "off") return false;
    if (velocity) this.peeked = false;
    if (this.peeked || velocity) void this.recover(velocity);
    return true;
  }

  // 暂停自动移动时仍需回收越界落点。重新读取当前工作区，不继续旧甩抛。
  // 新的拖动和退出直接调用 pause，取消整次回收。
  private pauseTravel() {
    if (!this.held && (this.peeked || this.activity === "recover")) void this.recover();
    else this.pause();
  }

  private pause() {
    this.epoch++;
    if (this.frameId !== undefined) this.env.cancel(this.frameId);
    this.frameId = undefined;
    this.activity = "idle";
    this.playback?.stop();
    this.playback = undefined;
  }
  private async write(position: Point, mode: "travel" | "peek" | "recover") {
    const request = this.writing = this.env.move(position, mode).catch(() => false);
    try { return await request; }
    finally { if (this.writing === request) this.writing = undefined; }
  }

  async recover(velocity?: Point) {
    if (this.disposed || this.held) return;
    this.pause();
    const epoch = this.epoch;
    this.activity = "recover";
    const resume = velocity && this.enabled && this.mode !== "peek" && this.mode !== "roam";
    this.next = resume ? 0 : this.env.now() + 8000;
    try {
      await this.writing;
      if (epoch !== this.epoch) return;
      const scene = await this.env.scene();
      if (epoch !== this.epoch) return;
      // 手动落点与菜单恢复须容纳整个主窗。自动运动恢复后再沿用角色脚底的碰撞边界。
      const target = clampToMonitors(scene.window, scene.window, [scene.workArea], "full");
      if (!same(scene.window, target) && !await this.write(target, "recover")) return;
      if (epoch !== this.epoch) return;
      this.peeked = false;
    } catch { /* 原生窗口暂不可用或已隐藏。 */ return; }
    finally { if (epoch === this.epoch) this.activity = "idle"; }
    if (resume) await this.tick(velocity);
  }

  /** 每两秒跟随已有可见性检查；巡逻两段之间休息，扒边时等到靠近再回来。 */
  async tick(velocity?: Point) {
    const mode = this.mode;
    if (mode === "off" || this.disposed || this.held || this.activity !== "idle" || !this.enabled || this.writing ||
        (!velocity && (this.pausedForHover || this.peeked || this.env.now() < this.next))) return;
    const epoch = ++this.epoch;
    this.activity = "travel";
    let leg: RoamLeg | undefined;
    const stop = (arrived = false) => {
      if (epoch !== this.epoch) return;
      this.activity = "idle";
      if (arrived && mode === "roam") this.lastGait = leg?.gait;
      this.next = this.env.now() + (leg?.restMs ?? (mode === "patrol" ? 12_000 : mode === "bounce" ? 8000 : 1500));
      this.playback?.stop(arrived ? leg?.arrival : undefined);
      this.playback = undefined;
    };
    let scene: DesktopScene;
    try { scene = await this.env.scene(); }
    catch { stop(); return; }
    if (this.epoch !== epoch) return;
    if (scene.fullscreen) { stop(); return; }
    let step: ReturnType<typeof travel>;
    if (mode === "roam" || (mode === "patrol" && scene.window.y === limits(scene).bottom)) {
      leg = mode === "roam" ? planRoam(scene, this.lastGait, this.env.random) : {
        target: destination("patrol", scene, this.direction), gait: "walk", restMs: 12_000,
      };
      if (!leg || same(leg.target, scene.window)) { stop(); return; }
      this.playback = this.env.startStride(leg.gait, leg.target.x < scene.window.x);
      if (!this.playback) { stop(); return; }
      step = stride(scene, leg.target, leg.gait);
    } else {
      step = travel(mode, scene, this.direction, velocity ?? still);
    }
    let last: Point = scene.window;
    let previous = this.env.now();
    let loading = 0;
    let started = false;
    const frame = async (now: number) => {
      if (epoch !== this.epoch) return;
      this.frameId = undefined;
      if (now - previous > 500) { stop(); return; }
      const status = this.playback?.status();
      if (status === "stopped") { stop(); return; }
      if (status === "loading") {
        loading += now - previous;
        if (loading > 8000) { stop(); return; }
        previous = now;
        this.frameId = this.env.frame(frame);
        return;
      }
      if (leg && now - previous < MIN_STRIDE_INTERVAL_MS) {
        // 保留 previous，下一次按完整经过时间推进，避免减慢步态。
        this.frameId = this.env.frame(frame);
        return;
      }
      const { position, done } = step(now - previous);
      previous = now;
      if (!same(position, last)) {
        if (!started) {
          started = true;
          if (!leg && mode !== "roam") this.env.animate(mode);
          if (mode === "peek") this.peeked = true;
        }
        const moved = await this.write(position, mode === "peek" ? "peek" : "travel");
        if (epoch !== this.epoch) return;
        if (!moved) {
          if (mode === "peek") this.peeked = false;
          stop();
          return;
        }
        last = position;
      }
      if (done) {
        if (mode === "patrol" && last.x !== scene.window.x) this.direction = last.x > scene.window.x ? -1 : 1;
        stop(true);
      } else this.frameId = this.env.frame(frame);
    };
    this.frameId = this.env.frame(frame);
  }

  dispose() {
    this.disposed = true;
    this.pause();
  }
}
