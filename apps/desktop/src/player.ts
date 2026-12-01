import {
  AnimationChain,
  type ClipSource,
  type PetPack,
  type PetState,
  type Playback,
} from "@maneki-pet/core";

import { AssetCache } from "./asset-cache.js";
import { readMedia } from "./bounded-fetch.js";
import { imageWithinPixelBudget, withinPixelBudget } from "./media-budget.js";

// 与动作包 v1 单文件上限保持一致。
const MAX_ASSET_BYTES = 64 * 1024 * 1024;
const VIDEO_START_TIMEOUT_MS = 5_000;

export class PetPlayer {
  private chain: AnimationChain | undefined;
  private pack: PetPack | undefined;
  private packId = "";
  private latestState: PetState = "idle";
  private cancelCurrent: () => void = () => {};
  private readonly cache: AssetCache;
  private readonly video = document.createElement("video");
  private videoPath = "";

  constructor(
    private readonly container: HTMLElement,
    private readonly onFallback: () => void,
    private readonly onRestricted: () => void = () => {},
    private readonly onRecovered: () => void = () => {},
  ) {
    this.video.className = "pet-media";
    this.video.muted = true;
    this.video.playsInline = true;
    this.video.preload = "metadata";
    this.cache = new AssetCache(
      1,
      (key, signal) => this.loadAssetUrl(key, signal),
      (url) => URL.revokeObjectURL(url),
    );
  }

  dispose(): void {
    this.cancelCurrent();
    this.releaseVideo();
    this.cache.clear();
    this.container.replaceChildren();
    this.chain = undefined;
    this.pack = undefined;
  }

  loadPack(pack: PetPack, packId: string): void {
    this.cancelCurrent();
    this.holdVideoFrame();
    this.releaseVideo();
    this.cache.clear();
    this.pack = pack;
    this.packId = packId;
    this.chain = new AnimationChain(pack, Math.random);
    this.render(this.latestState === "idle" ? this.chain.current : this.chain.setState(this.latestState));
  }

  setState(state: PetState): void {
    this.latestState = state;
    if (this.chain) {
      this.render(this.chain.setState(state));
    }
  }

  playAction(actionId: string): void {
    if (!this.chain) return;
    const playback = this.chain.play(actionId);
    if (playback) this.render(playback);
  }

  private async loadAssetUrl(key: string, signal: AbortSignal): Promise<string> {
    const prefix = `${this.packId}/`;
    if (!key.startsWith(prefix)) throw new Error("asset pack changed");
    const path = key.slice(prefix.length);
    const source = Object.values(this.pack?.clips ?? {}).flatMap((clip) => clip.sources).find((item) => item.path === path);
    if (!source) throw new Error("asset source missing");
    const bytes = await readMedia(`/packs/${key}`, MAX_ASSET_BYTES, signal);
    signal.throwIfAborted();
    if (source.renderer === "spritesheet" && !imageWithinPixelBudget(bytes, source.mimeType)) throw new Error("image exceeds resource budget");
    return URL.createObjectURL(new Blob([bytes], { type: source.mimeType }));
  }

  private resolveAssetUrl(path: string): Promise<string> {
    return this.cache.get(`${this.packId}/${path}`);
  }

  private complete(playbackId: number): void {
    if (!this.chain || this.chain.current.id !== playbackId) return;
    const playback = this.chain.complete(playbackId);
    if (playback.id !== playbackId) this.render(playback);
  }

  private render(playback: Playback): void {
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
    this.cancelCurrent();
    this.cancelCurrent = () => {};
    const source = sources[index];
    if (!source) {
      this.renderFallback();
      return;
    }
    const path = source.path;
    const retry = () => {
      if (this.chain?.current.id === playback.id) {
        this.onRestricted();
        this.renderSource(playback, sources, index + 1);
      }
    };
    if (source.renderer === "video-alpha") {
      this.renderVideo(playback, path, retry);
    } else {
      this.holdVideoFrame();
      this.releaseVideo();
      this.renderSpritesheet(playback, path, source, retry);
    }
  }

  private renderVideo(playback: Playback, path: string, retry: () => void): void {
    const video = this.video;
    if (this.videoPath !== path) {
      this.holdVideoFrame();
      this.releaseVideo();
      this.videoPath = path;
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
      this.holdVideoFrame();
      this.releaseVideo();
      this.cache.clear();
      retry();
    };
    this.cancelCurrent = () => {
      settled = true;
      window.clearTimeout(startTimer);
      video.onended = null;
      video.onerror = null;
      video.onloadedmetadata = null;
      video.pause();
    };
    void this.resolveAssetUrl(path).then(
      (url) => {
        if (settled) return;
        // 媒体读取有独立超时。这里限制从交给解码器到开始播放的等待。
        startTimer = window.setTimeout(fail, VIDEO_START_TIMEOUT_MS);
        video.onended = finish;
        video.onerror = () => { if (video.error) fail(); };
        const start = () => {
          if (settled || video.currentSrc !== url || video.readyState < 1) return;
          if (!withinPixelBudget(video.videoWidth, video.videoHeight)) { fail(); return; }
          video.currentTime = 0;
          void video.play().then(() => {
            if (settled) return;
            window.clearTimeout(startTimer);
            if (video.parentElement !== this.container) this.container.replaceChildren(video);
            this.onRecovered();
          }).catch(fail);
        };
        video.onloadedmetadata = start;
        // 同源重播只重置播放位置，避免每轮重建 WebView 的媒体解码管线。
        if (video.getAttribute("src") === url) start();
        else video.src = url;
      },
      () => fail(),
    );
  }

  private renderSpritesheet(
    playback: Playback,
    path: string,
    source: Extract<ClipSource, { renderer: "spritesheet" }>,
    retry: () => void,
  ): void {
    const frameWindow = document.createElement("div");
    frameWindow.className = "sprite-frame";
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
      this.container.replaceChildren(frameWindow);
      this.onRecovered();
      interval = window.setInterval(() => {
        frame += 1;
        if (frame >= source.frameCount) {
          finish();
          return;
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
    void this.resolveAssetUrl(path).then(
      (url) => {
        if (settled) return;
        strip.src = url;
      },
      () => fail(),
    );
  }

  private renderFallback(): void {
    this.cancelCurrent();
    this.cancelCurrent = () => {};
    this.releaseVideo();
    this.showPlaceholder();
    this.onFallback();
  }

  private releaseVideo(): void {
    if (!this.videoPath) return;
    this.videoPath = "";
    this.video.pause();
    this.video.removeAttribute("src");
    this.video.load();
  }

  private holdVideoFrame(): void {
    const video = this.video;
    if (video.parentElement !== this.container || video.readyState < 2 || !video.videoWidth || !video.videoHeight) return;
    // 只在切换片段时复制当前显示尺寸的一帧，继续复用唯一的视频解码器。
    const scale = Math.min(1, 384 / Math.max(video.videoWidth, video.videoHeight));
    const still = document.createElement("canvas");
    still.className = "pet-media";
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
    image.src = "/fallback.png";
    image.alt = "";
    image.draggable = false;
    this.container.replaceChildren(image);
  }
}
