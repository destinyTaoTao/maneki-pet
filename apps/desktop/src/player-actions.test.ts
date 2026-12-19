import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { PetPack, Playback, ValidatedPetPack } from "@maneki-pet/core";
import { PetPlayer } from "./player.js";

const manifest: ValidatedPetPack["manifest"] = { schemaVersion: 1, algorithm: "sha256", files: [] };
function fixture(...ids: string[]): PetPack {
  return {
    schemaVersion: 1, id: "fixture", name: "测试", version: "1.0.0", permissions: [],
    clips: { idle: { sources: [] } },
    states: { idle: { clips: ["idle"], weights: [1] } },
    actions: ids.map(id => ({ id, clips: ["idle"], priority: 1, interruptible: true })),
  };
}

beforeEach(() => vi.useFakeTimers());
afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

function setup(...ids: string[]) {
  vi.stubGlobal("document", { createElement: () => ({}) });
  // 使用真实动画链，主动完成当前片段，不依赖媒体解码器或墙钟。
  const render = vi.spyOn(PetPlayer.prototype as unknown as { render(value: Playback): void }, "render")
    .mockImplementation(() => undefined);
  const container = { replaceChildren: vi.fn() } as unknown as HTMLElement;
  const player = new PetPlayer(container, vi.fn());
  player.loadPack(fixture(...ids), "fixture", manifest);
  const current = () => render.mock.lastCall![0];
  const finish = (id = current().id) => (player as unknown as { complete(id: number): void }).complete(id);
  return { player, current, finish, render };
}

function character(id: string, hour = 12) {
  vi.setSystemTime(new Date(2026, 11, 12, hour, 0));
  const test = setup();
  const pack = fixture("stretch", "knead", "rub-face", "scratch-ear", "yawn", "look-around", "head-tilt", "wave",
    "click-response", "nose-boop", "finger-heart", "jump", "clap");
  test.player.loadPack(pack, id, manifest);
  test.player.setIdleAvailable(true);
  return test;
}

it("收步动作只属于这一程，迟到的收步不能打断换装、待答或主动点播", () => {
  const { player, current, finish } = setup("walk", "run", "scout", "skip");
  player.setIdleAvailable(true);
  const walk = player.startStride("walk", false)!;
  expect(current().actionId).toBe("walk");
  walk.stop("scout");
  expect(current().actionId).toBe("scout");
  finish();
  expect(current().actionId).toBeUndefined();
  const run = player.startStride("run", true)!;
  player.setState("waiting_input");
  run.stop("skip");
  expect(current().actionId).toBeUndefined();
  expect(player.startStride("walk", true)).toBeUndefined();
  player.setState("idle");
  const old = player.startStride("walk", true)!;
  player.loadPack(fixture("walk", "skip"), "other", manifest);
  const next = player.startStride("walk", true)!;
  old.stop("skip");
  expect(current().actionId).toBe("walk");
  expect(next.status()).toBe("loading");
  player.setIdleAvailable(false);
  expect(next.status()).toBe("stopped");
  expect(current().actionId).toBeUndefined();
});

it.each([
  ["starlight-neko", 95, "stretch", "wave", "finger-heart", "clap"],
  ["custom-pack", 90, "stretch", undefined, "click-response", "clap"],
  ["momo-monkey", 70, "scratch-ear", "wave", "wave", "jump"],
  ["taro-dragon", 85, "look-around", "head-tilt", "nose-boop", "clap"],
] as const)("%s 按角色在片尾回应靠近、空闲、轻点和完成", (id, seconds, idle, nearby, tap, cheer) => {
  const { player, current, finish } = character(id);
  player.respondToTap();
  expect(current().actionId).toBe(tap);
  finish();
  vi.advanceTimersByTime(seconds * 1000 - 1);
  finish();
  expect(current().actionId).toBeUndefined();
  vi.advanceTimersByTime(1);
  finish();
  expect(current().actionId).toBe(idle);
  finish();
  player.setNearby(true);
  vi.advanceTimersByTime(650);
  expect(current().actionId).toBeUndefined();
  finish();
  expect(current().actionId).toBe(nearby);
  finish();
  player.playBubbleAction("clap", "jump");
  expect(current().actionId).toBe(cheer);
  expect(vi.getTimerCount()).toBe(0);
});

it("短暂路过、原生轮廓重发、冷却与勿扰恢复不会重复触发靠近动作", () => {
  const { player, finish, current } = character("taro-dragon");
  player.setNearby(true);
  vi.advanceTimersByTime(640);
  finish();
  player.setNearby(false);
  vi.advanceTimersByTime(1000);
  finish();
  expect(current().actionId).toBeUndefined();
  player.setNearby(true);
  vi.advanceTimersByTime(700);
  finish();
  expect(current().actionId).toBe("head-tilt");
  finish();
  player.setNearby(true);
  player.setNearby(false);
  player.setNearby(true);
  vi.advanceTimersByTime(31_000);
  player.setNearby(true);
  finish();
  expect(current().actionId).toBeUndefined();
  player.setNearby(false);
  player.setNearby(true);
  player.setIdleAvailable(false);
  player.setIdleAvailable(true);
  vi.advanceTimersByTime(2000);
  finish();
  expect(current().actionId).toBeUndefined();
  player.setNearby(false);
  player.setNearby(true);
  vi.advanceTimersByTime(800);
  finish();
  expect(current().actionId).toBe("look-around");
});

it.each([23, 0, 6])("本地 %s 点空闲频率减半，深夜动作不影响主动点播", hour => {
  const { player, finish, current } = character("momo-monkey", hour);
  vi.advanceTimersByTime(139_999);
  finish();
  expect(current().actionId).toBeUndefined();
  vi.advanceTimersByTime(1);
  finish();
  expect(current().actionId).toBe("yawn");
  player.playAction("jump");
  expect(current().actionId).toBe("jump");
  finish();
  player.setNearby(true);
  vi.advanceTimersByTime(1000);
  finish();
  expect(current().actionId).toBe("head-tilt");
});

it("一串轻点最多追加一次不同的回应，不抢占工作或让旧动作在恢复时回放", () => {
  const { player, finish, current, render } = character("momo-monkey");
  const start = render.mock.calls.length;
  for (let i = 0; i < 12; i++) player.respondToTap();
  expect(render).toHaveBeenCalledTimes(start + 1);
  expect(current().actionId).toBe("wave");
  finish();
  expect(current().actionId).toBe("finger-heart");
  finish();
  expect(current().actionId).toBeUndefined();
  player.respondToTap();
  player.respondToTap();
  const old = current().id;
  player.setState("working");
  finish(old);
  vi.advanceTimersByTime(600_000);
  finish();
  player.setState("idle");
  finish();
  expect(current().actionId).toBeUndefined();
  player.respondToTap();
  player.respondToTap();
  player.setVisible(false);
  player.setVisible(true);
  finish();
  expect(current().actionId).toBeUndefined();
});

it("多个待答不会连续打断招手，勿扰只停自动招手，减少动态效果保留主动点播", () => {
  const { player, current, render } = character("starlight-neko");
  player.setState("waiting_input");
  player.waveWhileWaiting();
  const count = render.mock.calls.length;
  player.waveWhileWaiting();
  expect(render).toHaveBeenCalledTimes(count);
  player.stopWaitingWave();
  expect(current().actionId).toBeUndefined();
  player.playAction("wave");
  player.stopWaitingWave();
  expect(current().actionId).toBe("wave");
  player.setReducedMotion(true);
  player.waveWhileWaiting();
  expect(current().actionId).toBeUndefined();
  player.setState("idle");
  player.respondToTap();
  expect(current().actionId).toBeUndefined();
  player.playAction("wave");
  expect(current().actionId).toBe("wave");
});

it.each(["click-response", "nose-boop"])("轻点按包能力交替播放 %s 和招手，换包回到首选动作", preferred => {
  const { player, current, finish } = setup("wave", preferred);
  for (const expected of [preferred, "wave", preferred]) {
    player.respondToTap();
    expect(current().actionId).toBe(expected);
    finish();
  }
  player.loadPack(fixture("wave", preferred), "other", manifest);
  player.respondToTap();
  expect(current().actionId).toBe(preferred);
  player.loadPack(fixture("wave"), "minimal", manifest);
  player.respondToTap();
  expect(current().actionId).toBe("wave");
});

it.each(["thinking", "working", "waiting_input"] as const)("缺少 %s 素材时回退 idle 也不会被普通点击、外部点播或自主动作遮住", state => {
  const { player, current, finish, render } = setup("wave", "stretch", "dance");
  player.setIdleAvailable(true);
  player.setState(state);
  const count = render.mock.calls.length;
  player.respondToTap();
  player.playExternalAction("wave");
  player.dance();
  expect(render).toHaveBeenCalledTimes(count);
  vi.advanceTimersByTime(100_000);
  finish();
  expect(current().actionId).toBeUndefined();
  player.playAction("wave");
  expect(current().actionId).toBe("wave");
  player.setState("idle");
  player.playExternalAction("wave");
  expect(current().actionId).toBe("wave");
});

it("连续空闲满 90 秒后仅在片段自然结束时轮换动作，不增加定时器", () => {
  const { player, current, finish } = setup("rub-face", "stretch", "scratch-ear");
  player.setIdleAvailable(true);
  for (const id of ["stretch", "rub-face", "scratch-ear", "stretch"]) {
    vi.advanceTimersByTime(89_999);
    player.setIdleAvailable(true);
    finish();
    vi.advanceTimersByTime(1);
    expect(current().actionId).toBeUndefined();
    finish();
    expect(current().actionId).toBe(id);
    vi.advanceTimersByTime(5000);
    finish();
    expect(current().actionId).toBeUndefined();
  }
  expect(vi.getTimerCount()).toBe(0);
});

it("暂停打断自主动作，恢复或换包后重新计时，旧片段结束回调不触发补播", () => {
  const { player, current, finish } = setup("stretch", "knead");
  player.setIdleAvailable(true);
  vi.advanceTimersByTime(90_000);
  finish();
  expect(current().actionId).toBe("stretch");
  const old = current().id;
  player.setIdleAvailable(false);
  expect(current().actionId).toBeUndefined();
  vi.advanceTimersByTime(120_000);
  player.setIdleAvailable(true);
  finish(old);
  finish();
  expect(current().actionId).toBeUndefined();
  vi.advanceTimersByTime(90_000);
  finish();
  expect(current().actionId).toBe("knead");
  finish();
  vi.advanceTimersByTime(90_000);
  player.loadPack(fixture("stretch"), "other", manifest);
  finish();
  expect(current().actionId).toBeUndefined();
});

it("真实任务打断自主动作，结束后重新累计，缺少对应动作的形象只保持正常循环", () => {
  const { player, current, finish } = setup("stretch");
  player.setIdleAvailable(true);
  vi.advanceTimersByTime(90_000);
  finish();
  expect(current().actionId).toBe("stretch");
  player.setState("waiting_input");
  expect(current().actionId).toBeUndefined();
  vi.advanceTimersByTime(120_000);
  player.setState("idle");
  finish();
  expect(current().actionId).toBeUndefined();
  player.loadPack(fixture(), "plain", manifest);
  vi.advanceTimersByTime(90_000);
  const before = current().id;
  finish();
  player.respondToTap();
  expect(current().id).toBeGreaterThan(before);
  expect(current().actionId).toBeUndefined();
});

it.each(["music", "bubble", "manual"])("空闲动作让位给 %s，暂停不会清掉接替动作，结束后重新计时", source => {
  const { player, current, finish } = setup("stretch", "dance", "clap", "wave");
  player.setIdleAvailable(true);
  vi.advanceTimersByTime(90_000);
  finish();
  expect(current().actionId).toBe("stretch");
  if (source === "music") {
    expect(player.canDance()).toBe(true);
    player.dance();
  } else if (source === "bubble") player.playBubbleAction("clap");
  else player.playAction("wave");
  player.setIdleAvailable(false);
  expect(current().actionId).toBe({ music: "dance", bubble: "clap", manual: "wave" }[source]);
  player.setIdleAvailable(true);
  vi.advanceTimersByTime(100_000);
  finish();
  expect(current().actionId).toBeUndefined();
  finish();
  expect(current().actionId).toBeUndefined();
});

it("隐藏期间的所有动作入口都不会开始播放，恢复只展示最新状态", () => {
  const { player, current, finish, render } = setup("wave", "stretch", "dance");
  player.setIdleAvailable(true);
  player.setVisible(false);
  const count = render.mock.calls.length;
  player.respondToTap();
  player.playAction("wave");
  player.playExternalAction("wave");
  player.playBubbleAction("stretch");
  player.dance();
  expect(player.canDance()).toBe(false);
  vi.advanceTimersByTime(90_000);
  finish();
  player.setState("working");
  expect(render).toHaveBeenCalledTimes(count);
  player.setVisible(true);
  player.respondToTap();
  expect(current().actionId).toBeUndefined();
});
