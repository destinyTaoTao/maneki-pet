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
