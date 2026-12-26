import { afterEach, expect, it, vi } from "vitest";
import type { PetPack, Playback, ValidatedPetPack } from "@maneki-pet/core";
import * as media from "./bounded-fetch.js";
import { PetPlayer } from "./player.js";

afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const manifest: ValidatedPetPack["manifest"] = {
  schemaVersion: 1, algorithm: "sha256",
  files: ["idle", "wave"].map(id => ({ path: "assets/" + id + ".webm", bytes: 8, sha256: "0".repeat(64) })),
};
const clip: PetPack["clips"][string] = { sources: [{ renderer: "spritesheet", path: "assets/frame.png", mimeType: "image/png", frameWidth: 1, frameHeight: 1, frameCount: 1, framesPerSecond: 1 }] };
const pack: PetPack = {
  schemaVersion: 1, id: "fixture", name: "测试", version: "1.0.0", permissions: [],
  clips: { idle: clip, working: clip, wave: clip },
  states: { idle: { clips: ["idle"], weights: [1] }, working: { clips: ["working"], weights: [1] } },
  actions: [{ id: "wave", clips: ["wave"], priority: 1, interruptible: true }],
};

function setup() {
  vi.stubGlobal("document", { createElement: () => ({}) });
  // 只观察实际 AnimationChain 输出，媒体解码/设备不进入本测试。
  const render = vi.spyOn(PetPlayer.prototype as unknown as { render(playback: Playback): void }, "render").mockImplementation(() => undefined);
  const player = new PetPlayer({} as HTMLElement, () => undefined);
  const current = () => render.mock.lastCall![0];
  const finish = () => (player as unknown as { complete(id: number): void }).complete(current().id);
  return { player, current, finish };
}

function packWithActions(...ids: string[]): PetPack {
  return { ...pack, actions: ids.map(id => ({ id, clips: ["wave"], priority: 1, interruptible: true })) };
}

it.each([["dance", "spin"], ["paw-tap", "tail-swish"]])("音乐以 %s 开始，和 %s 轮换，换包后重置", (primary, variation) => {
  const { player, current, finish } = setup();
  player.loadPack(packWithActions(variation), "no-main", manifest);
  expect(player.canDance()).toBe(false);
  const music = packWithActions(variation, primary);
  player.loadPack(music, "music", manifest);
  for (const id of [primary, variation, primary]) {
    expect(player.canDance()).toBe(true);
    player.dance();
    expect(current().actionId).toBe(id);
    expect(player.canDance()).toBe(false);
    player.dance();
    expect(current().actionId).toBe(id);
    finish();
    expect(current().actionId).toBeUndefined();
  }
  player.loadPack(music, "other", manifest);
  player.dance();
  expect(current().actionId).toBe(primary);
});

it("完成反馈仅在空闲时触发一次，优先鼓掌，可回退为跳跃，不覆盖已有动作", () => {
  const { player, current, finish } = setup();
  player.loadPack(pack, "minimal", manifest);
  player.playBubbleAction("clap", "jump");
  expect(current().actionId).toBeUndefined();
  player.loadPack(packWithActions("jump"), "kitten", manifest);
  player.playBubbleAction("clap", "jump");
  expect(current().actionId).toBe("jump");
  finish();
  expect(current().actionId).toBeUndefined();
  player.loadPack(packWithActions("jump", "clap", "dance"), "cat", manifest);
  player.playBubbleAction("clap", "jump");
  expect(current().actionId).toBe("clap");
  expect(player.canDance()).toBe(false);
  player.stopDance();
  expect(current().actionId).toBe("clap");
  player.stopBubbleAction();
  expect(current().actionId).toBeUndefined();
  player.playAction("jump");
  player.playBubbleAction("clap");
  player.stopBubbleAction();
  expect(current().actionId).toBe("jump");
});

it.each(["working", "waiting_input", "thinking"] as const)("气泡动作立即让位给 %s，即使动作包回退显示 idle", state => {
  const { player, current } = setup();
  player.loadPack(packWithActions("stretch", "clap"), "cat", manifest);
  player.playBubbleAction("stretch");
  expect(current().actionId).toBe("stretch");
  player.setState(state);
  player.playBubbleAction("clap");
  player.stopBubbleAction();
  expect(current().actionId).toBeUndefined();
  expect(current().state).toBe(state === "working" ? state : "idle");
});

it("手动点播可抢占动作包中的高优先级自动动作，气泡随后消失不影响点播", () => {
  const { player, current } = setup();
  const selected = packWithActions("wave", "clap");
  selected.actions[1]!.interruptible = false;
  player.loadPack(selected, "cat", manifest);
  player.playBubbleAction("clap");
  expect(current().actionId).toBe("clap");
  player.playAction("wave");
  player.stopBubbleAction();
  expect(current().actionId).toBe("wave");
});

it.each(["dance", "paw-tap"])("音乐动作 %s 让位给工作与用户点播，停止时不撤销同名手动动作", id => {
  const { player, current } = setup();
  player.loadPack(pack, "minimal", manifest);
  expect(player.canDance()).toBe(false);
  player.loadPack({ ...pack, actions: [...pack.actions, { id, clips: ["wave"], priority: 1, interruptible: true }] }, "music", manifest);
  player.setState("working");
  player.dance();
  expect(current().state).toBe("working");
  expect(current().actionId).toBeUndefined();
  player.setState("idle");
  player.dance();
  expect(current().actionId).toBe(id);
  player.stopDance();
  expect(current().actionId).toBeUndefined();
  player.dance();
  player.playAction(id);
  player.stopDance();
  expect(current().actionId).toBe(id);
  player.playAction("wave");
  player.dance();
  expect(current().actionId).toBe("wave");
});

it("素材校验完成前到达的共享状态在首次加载后显示", () => {
  const { player, current } = setup();
  player.setState("working");
  player.loadPack(pack, "fixture", manifest);
  expect(current()).toMatchObject({ state: "working", clipId: "working" });
});

it("换包重新选择最新状态，不重放已经开始的短动作", () => {
  const { player, current } = setup();
  player.loadPack(pack, "fixture", manifest);
  player.setState("working");
  player.playAction("wave");
  expect(current().actionId).toBe("wave");
  player.loadPack(pack, "other", manifest);
  expect(current()).toMatchObject({ state: "working", clipId: "working" });
  expect(current().actionId).toBeUndefined();
});

it("缺省状态的包回退 idle 后，完整包仍恢复最近状态且已过期状态不重播", () => {
  const { player, current } = setup();
  player.setState("celebrating");
  player.setState("working");
  player.loadPack({ ...pack, states: { idle: pack.states.idle } }, "minimal", manifest);
  expect(current().state).toBe("idle");
  player.loadPack(pack, "fixture", manifest);
  expect(current().state).toBe("working");
});

it("透明视频只负责绘制，不显示原生播放控件、画中画或投屏入口", () => {
  const { player, video } = setupVideo();
  try {
    expect(video).toMatchObject({
      controls: false, disablePictureInPicture: true, disableRemotePlayback: true,
      playsInline: true, muted: true, tabIndex: -1,
    });
  } finally { player.dispose(); vi.useRealTimers(); }
});

function setupVideo() {
  vi.useFakeTimers();
  const video = {
    parentElement: null as HTMLElement | null,
    className: "", loop: false,
    onloadedmetadata: null as (() => void) | null,
    src: "", currentSrc: "", readyState: 0, duration: 5, videoWidth: 384, videoHeight: 384,
    canPlayType: () => "probably",
    getAttribute: () => video.src,
    removeAttribute: vi.fn(() => { video.src = ""; }),
    pause: vi.fn(), load: vi.fn(), play: vi.fn(async () => {}),
  };
  const still = { getContext: () => ({ drawImage: vi.fn() }) };
  vi.stubGlobal("document", { createElement: (tag: string) => tag === "video" ? video : tag === "canvas" ? still : {} });
  vi.stubGlobal("window", { setTimeout, clearTimeout });
  vi.spyOn(crypto.subtle, "digest").mockResolvedValue(new ArrayBuffer(32));
  vi.spyOn(media, "readMedia").mockResolvedValue(new ArrayBuffer(8));
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:fixture");
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  const onFallback = vi.fn(), onRestricted = vi.fn(), onRecovered = vi.fn();
  const container = { replaceChildren: vi.fn((child?: unknown) => {
    video.parentElement = child === video ? container as unknown as HTMLElement : null;
  }) };
  const player = new PetPlayer(container as unknown as HTMLElement, onFallback, onRestricted, onRecovered);
  const videoPack: PetPack = {
    ...packWithActions("wave", "walk", "run", "scout", "skip"),
    clips: {
      idle: { sources: [{ renderer: "video-alpha", mimeType: "video/webm", path: "assets/idle.webm" }] },
      wave: { sources: [{ renderer: "video-alpha", mimeType: "video/webm", path: "assets/wave.webm" }] },
    },
    states: { idle: pack.states.idle },
  };
  player.loadPack(videoPack, "fixture", manifest);
  return { player, video, onFallback, onRestricted, onRecovered, container, still };
}

it("漫游往返复用已校验的小视频，手动点播与隐藏后重新校验被淘汰的素材", async () => {
  const { player } = setupVideo();
  try {
    await vi.advanceTimersByTimeAsync(0);
    player.setIdleAvailable(true);
    for (let i = 0; i < 3; i++) {
      const stride = player.startStride("walk", false)!;
      await vi.advanceTimersByTimeAsync(0);
      stride.stop();
      await vi.advanceTimersByTimeAsync(0);
    }
    expect(media.readMedia).toHaveBeenCalledTimes(2);
    expect(crypto.subtle.digest).toHaveBeenCalledTimes(2);
    expect(URL.revokeObjectURL).not.toHaveBeenCalled();
    player.playAction("wave");
    await vi.advanceTimersByTimeAsync(0);
    expect(URL.revokeObjectURL).toHaveBeenCalledTimes(1);
    player.setState("idle");
    await vi.advanceTimersByTimeAsync(0);
    expect(media.readMedia).toHaveBeenCalledTimes(3);
    player.setVisible(false);
    await vi.advanceTimersByTimeAsync(0);
    expect(URL.revokeObjectURL).toHaveBeenCalledTimes(3);
    player.setVisible(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(crypto.subtle.digest).toHaveBeenCalledTimes(4);
  } finally { player.dispose(); }
});

it("自动步态等到视频可播才放行，循环复用同一解码器，被手动同名点播替换后不再镜像或循环", async () => {
  const { player, video } = setupVideo();
  try {
    expect(player.startStride("walk", false)).toBeUndefined();
    player.setIdleAvailable(true);
    const walk = player.startStride("walk", true)!;
    expect(walk.status()).toBe("loading");
    expect(player.startStride("run", false)).toBeUndefined();
    await vi.advanceTimersByTimeAsync(0);
    video.currentSrc = video.src;
    video.readyState = 4;
    video.onloadedmetadata?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(walk.status()).toBe("playing");
    expect(video.loop).toBe(true);
    expect(video.className).toContain("facing-left");
    await vi.advanceTimersByTimeAsync(6000);
    expect(video.play).toHaveBeenCalledOnce();
    player.playAction("walk");
    expect(walk.status()).toBe("stopped");
    walk.stop("skip");
    await vi.advanceTimersByTimeAsync(0);
    expect(video.loop).toBe(false);
    expect(video.className).toBe("pet-media");
    expect(player.startStride("run", false)).toBeUndefined();
  } finally { player.dispose(); }
});

it("所有步态素材失效时撤回移动许可并恢复正常状态", async () => {
  const { player, onRestricted } = setupVideo();
  try {
    await vi.advanceTimersByTimeAsync(0);
    player.setIdleAvailable(true);
    vi.mocked(media.readMedia).mockResolvedValueOnce(new ArrayBuffer(1));
    const run = player.startStride("run", false)!;
    await vi.advanceTimersByTimeAsync(0);
    expect(onRestricted).toHaveBeenCalledOnce();
    expect(run.status()).toBe("stopped");
    expect(media.readMedia).toHaveBeenLastCalledWith("/packs/fixture/assets/idle.webm", 8, expect.any(AbortSignal));
  } finally { player.dispose(); }
});

it("透明视频不可用时，精灵条首帧解码后才移动，循环结束收步立即释放计时器", async () => {
  const { player, video } = setupVideo();
  const strip = { naturalWidth: 4, naturalHeight: 1, style: { transform: "" }, src: "",
    onload: null as (() => void) | null, removeAttribute: vi.fn() };
  const frame = { append: vi.fn(), className: "" };
  vi.stubGlobal("document", { createElement: (tag: string) => tag === "img" ? strip : frame });
  vi.stubGlobal("window", { setTimeout, clearTimeout, setInterval, clearInterval });
  const source = { renderer: "spritesheet", path: "assets/walk.png", mimeType: "image/png",
    frameWidth: 1, frameHeight: 1, framesPerSecond: 10, frameCount: 4 } as const;
  const bytes = new Uint8Array(24);
  bytes.set([137, 80, 78, 71, 13, 10, 26, 10]);
  bytes.set(new TextEncoder().encode("IHDR"), 12);
  bytes[19] = 4;
  bytes[23] = 1;
  vi.mocked(media.readMedia).mockResolvedValue(bytes.buffer);
  video.canPlayType = () => "";
  try {
    const fixture = structuredClone(packWithActions("walk"));
    fixture.clips.wave = { sources: [
      { renderer: "video-alpha", path: "assets/wave.webm", mimeType: "video/webm" }, source,
    ] };
    player.loadPack(fixture, "fixture", { ...manifest, files: [
      { path: source.path, bytes: 24, sha256: "0".repeat(64) },
    ] });
    player.setIdleAvailable(true);
    const walk = player.startStride("walk", true)!;
    await vi.advanceTimersByTimeAsync(0);
    expect(walk.status()).toBe("loading");
    expect(strip.src).toBe("blob:fixture");
    strip.onload?.();
    expect(walk.status()).toBe("playing");
    expect(frame.className).toContain("facing-left");
    await vi.advanceTimersByTimeAsync(900);
    expect(strip.style.transform).toBe("translateX(-25%)");
    expect(walk.status()).toBe("playing");
    walk.stop();
    expect(walk.status()).toBe("stopped");
    expect(vi.getTimerCount()).toBe(0);
  } finally { player.dispose(); }
});

it("动作切换时保留上一帧直到下一段能够播放", async () => {
  const { player, video, container, still } = setupVideo();
  try {
    await vi.advanceTimersByTimeAsync(0);
    video.currentSrc = video.src;
    video.readyState = 4;
    video.onloadedmetadata?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(container.replaceChildren).toHaveBeenLastCalledWith(video);
    player.playAction("wave");
    await vi.advanceTimersByTimeAsync(100);
    expect(container.replaceChildren).toHaveBeenLastCalledWith(still);
    video.currentSrc = video.src;
    video.onloadedmetadata?.();
    await vi.advanceTimersByTimeAsync(0);
    expect(container.replaceChildren).toHaveBeenLastCalledWith(video);
  } finally { player.dispose(); }
});

it.each(["未收到元数据", "播放启动迟到"])("视频启动超时（%s）时释放解码器并回退到安全形象", async (stage) => {
  const { player, video, onFallback, onRestricted, onRecovered } = setupVideo();
  try {
    await vi.advanceTimersByTimeAsync(0);
    expect(video.src).toBe("blob:fixture");
    let resolvePlay = () => {};
    if (stage === "播放启动迟到") {
      video.play.mockImplementationOnce(() => new Promise<void>((resolve) => { resolvePlay = resolve; }));
      video.currentSrc = video.src;
      video.readyState = 1;
      video.onloadedmetadata?.();
      expect(video.play).toHaveBeenCalledOnce();
    }
    await vi.advanceTimersByTimeAsync(4999);
    expect(onFallback).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(1);
    expect(onRestricted).toHaveBeenCalledOnce();
    expect(onFallback).toHaveBeenCalledOnce();
    expect(video.src).toBe("");
    expect(video.load).toHaveBeenCalledOnce();
    expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:fixture");
    resolvePlay();
    await vi.advanceTimersByTimeAsync(0);
    expect(onRecovered).not.toHaveBeenCalled();
  } finally { player.dispose(); }
});

it("视频及时开始播放后不会被启动计时器中断", async () => {
  const { player, video, onFallback, onRestricted, onRecovered } = setupVideo();
  try {
    await vi.advanceTimersByTimeAsync(0);
    video.currentSrc = video.src;
    video.readyState = 1;
    video.onloadedmetadata?.();
    await vi.advanceTimersByTimeAsync(6000);
    expect(onRecovered).toHaveBeenCalledOnce();
    expect(onFallback).not.toHaveBeenCalled();
    expect(onRestricted).not.toHaveBeenCalled();
    expect(video.src).toBe("blob:fixture");
  } finally { player.dispose(); }
});

it("没有可用形象时恢复安全图，销毁后迟到的可见性回调不会复活播放器", () => {
  vi.stubGlobal("document", { createElement: () => ({}) });
  const replaceChildren = vi.fn();
  const player = new PetPlayer({ replaceChildren } as unknown as HTMLElement, vi.fn());
  player.setVisible(false);
  player.setVisible(true);
  expect(replaceChildren).toHaveBeenLastCalledWith(expect.objectContaining({ src: "/variants/starlight.png" }));
  player.dispose();
  player.setVisible(true);
  expect(replaceChildren).toHaveBeenLastCalledWith();
});

it("隐藏时取消在途素材并释放 URL，恢复只渲染最新状态", async () => {
  const { player, video, onFallback, container } = setupVideo();
  try {
    await vi.advanceTimersByTimeAsync(0);
    expect(video.src).toBe("blob:fixture");
    const late = video.onloadedmetadata;
    player.setVisible(false);
    player.setState("working");
    player.playAction("wave");
    player.setState("idle");
    late?.();
    await vi.advanceTimersByTimeAsync(10_000);
    expect(video.play).not.toHaveBeenCalled();
    expect(container.replaceChildren).toHaveBeenLastCalledWith();
    expect(URL.revokeObjectURL).toHaveBeenCalledOnce();
    expect(onFallback).not.toHaveBeenCalled();
    expect(media.readMedia).toHaveBeenCalledOnce();
    player.setVisible(true);
    player.setVisible(true);
    await vi.advanceTimersByTimeAsync(0);
    expect(media.readMedia).toHaveBeenCalledTimes(2);
    expect(media.readMedia).toHaveBeenLastCalledWith("/packs/fixture/assets/idle.webm", 8, expect.any(AbortSignal));
  } finally { player.dispose(); }
});

it("减少动态效果只展示状态静帧，用户仍能手动点播", async () => {
  const { player, video } = setupVideo();
  try {
    player.setReducedMotion(true);
    await vi.advanceTimersByTimeAsync(0);
    const start = async () => {
      video.pause.mockClear();
      video.currentSrc = video.src;
      video.readyState = 4;
      video.onloadedmetadata?.();
      await vi.advanceTimersByTimeAsync(0);
    };
    await start();
    expect(video.pause).toHaveBeenCalledOnce();
    player.playAction("wave");
    await vi.advanceTimersByTimeAsync(0);
    await start();
    expect(video.play).toHaveBeenCalledTimes(2);
    expect(video.pause).not.toHaveBeenCalled();
  } finally { player.dispose(); }
});

it("短动作损坏时回到可用的状态，损坏的状态不循环重试", async () => {
  const { player, video, onRestricted, onFallback } = setupVideo();
  try {
    await vi.advanceTimersByTimeAsync(0);
    vi.mocked(media.readMedia).mockResolvedValueOnce(new ArrayBuffer(1));
    player.playAction("wave");
    await vi.advanceTimersByTimeAsync(0);
    expect(onRestricted).toHaveBeenCalledOnce();
    expect(media.readMedia).toHaveBeenLastCalledWith("/packs/fixture/assets/idle.webm", 8, expect.any(AbortSignal));
    video.currentSrc = video.src;
    video.readyState = 1;
    video.duration = Infinity;
    video.onloadedmetadata?.();
    await vi.advanceTimersByTimeAsync(15_000);
    expect(video.play).not.toHaveBeenCalled();
    expect(onFallback).toHaveBeenCalledOnce();
    expect(media.readMedia).toHaveBeenCalledTimes(3);
  } finally { player.dispose(); }
});
