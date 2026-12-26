import {
  AnimationChain,
  type ClipSource,
  type PetPack,
  type PetState,
  type Playback,
  type ValidatedPetPack,
} from "@maneki-pet/core";

import { petPortrait } from "./pet-wardrobe.js";
import { idleBehavior, petBehavior } from "./pet-behavior.js";
import { AssetCache } from "./asset-cache.js";
import { withinPixelBudget } from "./media-budget.js";
import { verifiedMediaUrl } from "./pack-assets.js";
import type { Gait, StridePlayback } from "./roam.js";

const VIDEO_START_TIMEOUT_MS = 5_000;
const ROAM_CACHE_BYTES = 2 * 1024 * 1024;
const ROAM_ACTIONS = new Set(["walk", "run", "skip", "scout"]);

const HANDOFF_FILE_BYTES = 1024 * 1024;
const STILL_EDGE = 384;

function createVideo(): HTMLVideoElement {
  const video = document.createElement("video");
  video.className = "pet-media";
  // 桌宠本身是唯一交互目标，透明视频不显示浏览器的媒体浮层。
  video.controls = false;
  video.disablePictureInPicture = true;
  video.disableRemotePlayback = true;
  video.tabIndex = -1;
  video.muted = true;
  video.playsInline = true;
  video.preload = "metadata";
  return video;
}

export class PetPlayer {
  private chain: AnimationChain | undefined;
  private pack: PetPack | undefined;
  private packId = "";
  private manifest: ValidatedPetPack["manifest"] | undefined;
  private visible = true;
  private disposed = false;
  private reducedMotion = false;
  private latestState: PetState = "idle";
  private automaticAction: "music" | "bubble" | "idle" | "waiting" | undefined;
  private character = petBehavior("");
  private nearby = false;
  private approachedAt: number | undefined;
  private lastApproach = -Infinity;
  private approachIndex = 0;
  private lastReaction: string | undefined;
  private tap: "playing" | "again" | undefined;
  private idleAvailable = false;
  private idleSince = 0;
  private idleIndex = 0;
  private tapIndex = 0;
  private musicVariation = false;
  private cancelCurrent: () => void = () => {};
  private readonly cache: AssetCache<ClipSource>;
  private video = createVideo();
  private standby: HTMLVideoElement | undefined;
  private displayed: { source: ClipSource; compact: boolean } | undefined;
  private stride: { playback: Playback; left: boolean; ready: boolean } | undefined;

  constructor(
    private readonly container: HTMLElement,
    private readonly onFallback: () => void,
    private readonly onRestricted: () => void = () => {},
    private readonly onRecovered: () => void = () => {},
  ) {
    this.cache = new AssetCache<ClipSource>(
      1 + ROAM_ACTIONS.size,
      (source, signal) => {
        if (!this.manifest) throw new Error("asset manifest missing");
        return verifiedMediaUrl(this.packId, this.manifest, source, signal);
      },
      (url) => URL.revokeObjectURL(url),
      ROAM_CACHE_BYTES,
    );
  }

  private releaseMedia(): void {
    this.stride = undefined;
    this.cancelCurrent();
    this.cancelCurrent = () => {};
    this.releaseVideo();
    this.standby = undefined;
    this.cache.clear();
    this.container.replaceChildren();
  }

  setReducedMotion(enabled: boolean): void {
    if (this.reducedMotion === enabled) return;
    this.reducedMotion = enabled;
    if (enabled) this.setIdleAvailable(false);
    if (this.visible && this.chain) this.setState(this.latestState);
  }

  setVisible(visible: boolean): void {
    if (this.disposed || this.visible === visible) return;
    this.visible = visible;
    if (!visible) {
      this.setIdleAvailable(false);
      this.tap = undefined;
      this.setNearby(false);
      this.automaticAction = undefined;
      this.releaseMedia();
    } else if (this.chain) {
      this.setState(this.latestState);
    } else {
      this.showPlaceholder();
    }
  }

  dispose(): void {
    this.disposed = true;
    this.visible = false;
    this.releaseMedia();
    this.manifest = undefined;
    this.chain = undefined;
    this.pack = undefined;
  }

  loadPack(pack: PetPack, packId: string, manifest: ValidatedPetPack["manifest"]): void {
    if (this.disposed) return;
    this.resetIdle();
    this.character = petBehavior(packId);
    this.manifest = manifest;
    this.automaticAction = undefined;
    this.musicVariation = false;
    this.cancelCurrent();
    // 旧包 URL 立即失效，只允许暂停的小画面等候新包首帧。
    if (!this.canKeepFrame()) {
      this.holdVideoFrame();
      this.releaseVideo();
    }
    this.cache.clear();
    this.pack = pack;
    this.packId = packId;
    this.chain = new AnimationChain(pack, Math.random);
    if (this.visible) this.render(this.latestState === "idle" ? this.chain.current : this.chain.setState(this.latestState));
  }

  setState(state: PetState): void {
    this.automaticAction = undefined;
    this.tap = undefined;
    this.approachedAt = undefined;
    this.latestState = state;
    this.idleSince = performance.now();
    if (this.visible && this.chain) {
      this.render(this.chain.setState(state));
    }
  }

  resetIdle(): void {
    this.idleSince = performance.now();
    this.idleIndex = 0;
    this.tapIndex = 0;
    this.tap = undefined;
    this.approachIndex = 0;
    this.lastApproach = -Infinity;
    this.lastReaction = undefined;
    this.approachedAt = undefined;
  }

  setIdleAvailable(available: boolean): void {
    const enabled = this.visible && !this.reducedMotion && available;
    if (this.idleAvailable === enabled) return;
    this.idleAvailable = enabled;
    this.idleSince = performance.now();
    this.approachedAt = undefined;
    if (!enabled && this.tap === "again") this.tap = "playing";
    if (!enabled && this.automaticAction === "idle") this.setState(this.latestState);
  }

  // 原生轮廓每秒也会重发。同一次停留只回应一次；短暂路过和冷却期间不排队。
  setNearby(nearby: boolean): void {
    if (this.nearby === nearby) return;
    this.nearby = nearby;
    const now = performance.now();
    this.approachedAt = nearby && this.idleAvailable && this.canPlayWhenIdle() &&
      !this.automaticAction && now - this.lastApproach >= 30_000 ? now : undefined;
  }

  private rotation(choices: string[], index: number): string | undefined {
    const available = choices.filter(id => this.hasAction(id));
    if (!available.length) return undefined;
    const preferred = available[index % available.length];
    return preferred === this.lastReaction ? available[(index + 1) % available.length] : preferred;
  }

  respondToTap(): void {
    if (!this.visible || this.reducedMotion || !this.chain || this.latestState !== "idle") return;
    // 快速连点只在当前片段结束后接一次，不反复取消正在加载的素材。
    if (this.tap) { this.tap = "again"; return; }
    const action = this.rotation(this.character.tap, this.tapIndex);
    if (!action) return;
    this.playAction(action);
    if (this.chain.current.actionId === action) {
      this.tap = "playing";
      this.lastReaction = action;
      this.tapIndex++;
    }
  }

  playExternalAction(actionId: string): void {
    if (this.latestState === "working" || this.latestState === "thinking" || this.latestState === "waiting_input") return;
    this.playAction(actionId);
  }

  playAction(actionId: string): void {
    if (!this.visible || !this.chain) return;
    // 主动点播不应被动作包的自动动作优先级或不可打断标记挡住。
    if (this.automaticAction && this.hasAction(actionId)) this.chain.setState(this.latestState);
    const playback = this.chain.play(actionId);
    if (playback) {
      this.tap = undefined;
      this.approachedAt = undefined;
      this.automaticAction = undefined;
      this.render(playback);
    }
  }

  private hasAction(id: string): boolean {
    return this.pack?.actions.some(action => action.id === id) ?? false;
  }

  private canPlayWhenIdle(): boolean {
    return this.visible && !!this.chain && this.latestState === "idle" &&
      (!this.chain.current.actionId || this.automaticAction === "idle");
  }

  private playWhenIdle(owner: "music" | "bubble" | "idle", action?: string): boolean {
    if (this.reducedMotion || !action || !this.chain || !this.canPlayWhenIdle()) return false;
    if (this.automaticAction === "idle") this.chain.setState(this.latestState);
    const playback = this.chain.play(action);
    if (!playback) return false;
    this.approachedAt = undefined;
    this.automaticAction = owner;
    this.render(playback);
    return true;
  }

  travel(mode: "bounce" | "peek" | "patrol" | "perch"): void {
    if (!this.idleAvailable) return;
    const action = mode === "peek" ? "head-tilt" : mode === "perch" ? "look-around" : "jump";
    if (this.hasAction(action)) this.playWhenIdle("idle", action);
  }

  /** 只有本次自动行进能循环。用播放对象区分同名点播和换装后重新编号的片段。 */
  startStride(gait: Gait, left: boolean): StridePlayback | undefined {
    if (!this.idleAvailable || !this.canPlayWhenIdle() || !this.chain || this.chain.current.actionId) return;
    const playback = this.chain.play(gait);
    if (!playback) return;
    const stride = this.stride = { playback, left, ready: false };
    this.automaticAction = "idle";
    this.approachedAt = undefined;
    this.render(playback);
    const active = () => this.stride === stride && this.chain?.current === playback;
    return {
      status: () => !active() ? "stopped" : stride.ready ? "playing" : "loading",
      stop: arrival => {
        if (!active()) return;
        if (arrival && this.idleAvailable && this.hasAction(arrival) && this.playWhenIdle("idle", arrival)) return;
        this.setState(this.latestState);
      },
    };
  }

  playBubbleAction(...choices: string[]): void {
    const cheer = this.character.cheer;
    const preferred = choices.includes(cheer) && this.hasAction(cheer) ? cheer : choices.find(id => this.hasAction(id));
    this.playWhenIdle("bubble", preferred);
  }

  stopBubbleAction(): void {
    if (this.automaticAction === "bubble") this.setState(this.latestState);
  }

  waveWhileWaiting(): void {
    if (this.reducedMotion || this.latestState !== "waiting_input" || this.automaticAction === "waiting") return;
    this.playAction("wave");
    if (this.chain?.current.actionId === "wave") this.automaticAction = "waiting";
  }

  stopWaitingWave(): void {
    if (this.automaticAction === "waiting") this.setState(this.latestState);
  }

  private musicAction(): string | undefined {
    if (this.hasAction("dance")) return this.musicVariation && this.hasAction("spin") ? "spin" : "dance";
    if (this.hasAction("paw-tap")) return this.musicVariation && this.hasAction("tail-swish") ? "tail-swish" : "paw-tap";
    return undefined;
  }

  canDance(): boolean {
    return !this.reducedMotion && this.canPlayWhenIdle() && this.musicAction() !== undefined;
  }

  dance(): void {
    if (this.playWhenIdle("music", this.musicAction())) this.musicVariation = !this.musicVariation;
  }

  stopDance(): void {
    if (this.automaticAction === "music") this.setState(this.latestState);
  }

  private complete(playbackId: number): void {
    if (!this.visible || !this.chain || this.chain.current.id !== playbackId) return;
    // 借用自然片段边界，避免额外计时器，也不在其他动作刚结束时接着打扰。
    if (this.chain.current.actionId) {
      this.idleSince = performance.now();
    } else if (this.idleAvailable && this.latestState === "idle" && this.reactWhileIdle()) return;
    const playback = this.chain.complete(playbackId);
    if (!playback.actionId) {
      this.automaticAction = undefined;
      const again = this.tap === "again";
      this.tap = undefined;
      if (again) {
        this.respondToTap();
        if (this.chain.current.id !== playback.id) return;
      }
    }
    if (playback.id !== playbackId) this.render(playback);
  }

  private reactWhileIdle(): boolean {
    const now = performance.now();
    const { idleSeconds, idle, approach } = idleBehavior(this.character, new Date().getHours());
    if (this.approachedAt !== undefined && now - this.approachedAt >= 650) {
      this.approachedAt = undefined;
      const action = this.rotation(approach, this.approachIndex);
      if (this.playWhenIdle("idle", action)) {
        this.lastApproach = now;
        this.lastReaction = action;
        this.approachIndex++;
        return true;
      }
    }
    if (now - this.idleSince < idleSeconds * 1000) return false;
    this.idleSince = now;
    const action = this.rotation(idle, this.idleIndex);
    if (!this.playWhenIdle("idle", action)) return false;
    this.lastReaction = action;
    this.idleIndex++;
    return true;
  }

  private render(playback: Playback): void {
    if (!this.visible) return;
    if (this.stride?.playback !== playback) this.stride = undefined;
    this.cancelCurrent();
    this.cancelCurrent = () => {};
    const clip = this.pack?.clips[playback.clipId];
    if (!clip) {
      this.renderFallback();
      return;
    }
    const sources = clip.sources.filter(
      (source) =>
        source.renderer === "spritesheet" || this.video.canPlayType(source.mimeType) !== "",
    );
    this.renderSource(playback, sources, 0);
  }

  private renderSource(playback: Playback, sources: ClipSource[], index: number): void {
    if (!this.chain || this.chain.current.id !== playback.id) return;
    if (this.stride) this.stride.ready = false;
    this.cancelCurrent();
    this.cancelCurrent = () => {};
    const source = sources[index];
    if (!source) {
      // 单个动作损坏不能锁死在 actionId 上。回到当前状态，其本身也不可用时仅显示安全图。
      if (playback.actionId) {
        this.setState(this.latestState);
        return;
      }
      this.renderFallback();
      return;
    }
    const retry = () => {
      if (this.chain?.current.id === playback.id) {
        this.onRestricted();
        this.renderSource(playback, sources, index + 1);
      }
    };
    if (source.renderer === "video-alpha") {
      this.renderVideo(playback, source, retry);
    } else {
      this.holdVideoFrame();
      this.releaseVideo();
      this.renderSpritesheet(playback, source, retry);
    }
  }

  private canKeepFrame(): boolean {
    const video = this.video;
    return !!this.displayed?.compact && video.parentElement === this.container && video.readyState >= 2 &&
      video.videoWidth > 0 && video.videoWidth <= STILL_EDGE && video.videoHeight > 0 && video.videoHeight <= STILL_EDGE;
  }

  private renderVideo(playback: Playback, source: ClipSource, retry: () => void): void {
    const bytes = this.manifest?.files.find(file => file.path === source.path)?.bytes;
    if (!bytes) { retry(); return; }
    const compact = bytes <= HANDOFF_FILE_BYTES;
    // 上一段已暂停。小片段直接保留原画面，避免每次切换都把视频复制到画布。
    const handoff = compact && this.canKeepFrame();
    const video = handoff ? (this.standby ??= createVideo()) : this.video;
    if (!handoff && this.displayed?.source !== source) {
      this.holdVideoFrame();
      this.releaseVideo();
    }
    let settled = false;
    let startTimer: number | undefined;
    const finish = () => {
      if (settled || !video.ended) return;
      settled = true;
      this.complete(playback.id);
    };
    const fail = () => {
      if (settled) return;
      settled = true;
      if (video === this.video) this.holdVideoFrame();
      this.releaseVideo(video);
      this.cache.clear();
      retry();
    };
    this.cancelCurrent = () => {
      settled = true;
      window.clearTimeout(startTimer);
      video.onended = null;
      video.onerror = null;
      video.onloadedmetadata = null;
      video.loop = false;
      if (video.parentElement === this.container) video.pause();
      else this.releaseVideo(video);
    };
    // 自动行走会反复回到待机。只缓存已校验的小视频，不预取。
    const reusable = playback.state === "idle" && (!playback.actionId ||
      (this.automaticAction === "idle" && ROAM_ACTIONS.has(playback.actionId)));
    void this.cache.get(source, reusable ? bytes : undefined).then(
      (url) => {
        if (settled) return;
        // 媒体读取有独立超时。这里限制从交给解码器到开始播放的等待。
        startTimer = window.setTimeout(fail, VIDEO_START_TIMEOUT_MS);
        video.onended = finish;
        video.onerror = () => { if (video.error) fail(); };
        const start = () => {
          if (settled || video.currentSrc !== url || video.readyState < 1) return;
          if (!withinPixelBudget(video.videoWidth, video.videoHeight) ||
              !Number.isFinite(video.duration) || video.duration <= 0) { fail(); return; }
          video.onloadedmetadata = null;
          if (video.currentTime !== 0) video.currentTime = 0;
          video.loop = !!this.stride;
          void video.play().then(() => {
            if (settled) return;
            window.clearTimeout(startTimer);
            // 获得第一帧再暂停。手动点播仍完整播放，结束后回到当前状态静帧。
            if (this.reducedMotion && !playback.actionId) video.pause();
            video.className = this.stride?.left ? "pet-media facing-left" : "pet-media";
            if (video.parentElement !== this.container) this.container.replaceChildren(video);
            if (handoff) {
              this.releaseVideo();
              this.standby = this.video;
              this.video = video;
            }
            this.displayed = { source, compact };
            if (this.stride) this.stride.ready = true;
            this.onRecovered();
          }).catch(fail);
        };
        video.onloadedmetadata = start;
        // 较大的同源视频仍复用当前元素和解码管线。
        if (video.getAttribute("src") === url) start();
        else video.src = url;
      },
      () => fail(),
    );
  }

  private renderSpritesheet(
    playback: Playback,
    source: Extract<ClipSource, { renderer: "spritesheet" }>,
    retry: () => void,
  ): void {
    const frameWindow = document.createElement("div");
    frameWindow.className = this.stride?.left ? "sprite-frame facing-left" : "sprite-frame";
    const strip = document.createElement("img");
    strip.className = "sprite-strip";
    strip.draggable = false;
    strip.alt = "";
    strip.style.width = `${source.frameCount * 100}%`;
    frameWindow.append(strip);
    let frame = 0;
    let settled = false;
    const finish = () => {
      if (!settled) {
        settled = true;
        this.complete(playback.id);
      }
    };
    const fail = () => {
      if (settled) return;
      settled = true;
      retry();
    };
    let interval: number | undefined;
    strip.onload = () => {
      if (settled) return;
      if (strip.naturalWidth !== source.frameCount * source.frameWidth ||
          strip.naturalHeight !== source.frameHeight) { fail(); return; }
      this.container.replaceChildren(frameWindow);
      if (this.stride) this.stride.ready = true;
      this.onRecovered();
      if (settled || (this.reducedMotion && !playback.actionId)) return;
      interval = window.setInterval(() => {
        frame += 1;
        if (frame >= source.frameCount) {
          if (!this.stride) { finish(); return; }
          frame = 0;
        }
        strip.style.transform = `translateX(-${(frame * 100) / source.frameCount}%)`;
      }, 1000 / source.framesPerSecond);
    };
    strip.onerror = fail;
    this.cancelCurrent = () => {
      settled = true;
      window.clearInterval(interval);
      strip.onload = null;
      strip.onerror = null;
      // 已显示的帧保留到新媒体就绪；替换 DOM 后随旧节点一起释放。
      if (frameWindow.parentElement !== this.container) strip.removeAttribute("src");
    };
    void this.cache.get(source).then(
      (url) => {
        if (settled) return;
        strip.src = url;
      },
      () => fail(),
    );
  }

  private renderFallback(): void {
    this.cache.clear();
    this.cancelCurrent();
    this.cancelCurrent = () => {};
    this.releaseVideo();
    this.showPlaceholder();
    this.onFallback();
  }

  private releaseVideo(video = this.video): void {
    if (video === this.video) this.displayed = undefined;
    if (!video.src) return;
    video.pause();
    video.removeAttribute("src");
    video.load();
  }

  private holdVideoFrame(): void {
    const video = this.video;
    if (video.parentElement !== this.container || video.readyState < 2 || !video.videoWidth || !video.videoHeight) return;
    // 大素材和精灵条切换不能再保留旧解码器，只复制一帧。
    const scale = Math.min(1, STILL_EDGE / Math.max(video.videoWidth, video.videoHeight));
    const still = document.createElement("canvas");
    still.className = video.className;
    still.width = Math.max(1, Math.round(video.videoWidth * scale));
    still.height = Math.max(1, Math.round(video.videoHeight * scale));
    const context = still.getContext("2d");
    if (!context) return;
    try {
      context.drawImage(video, 0, 0, still.width, still.height);
    } catch (error) {
      // 解码器已丢弃当前帧时仍继续加载下一段。
      if (error instanceof DOMException && error.name === "InvalidStateError") return;
      throw error;
    }
    this.container.replaceChildren(still);
  }

  private showPlaceholder(): void {
    const image = document.createElement("img");
    image.className = "pet-media";
    image.src = petPortrait(this.packId);
    image.alt = "";
    image.draggable = false;
    this.container.replaceChildren(image);
  }
}
