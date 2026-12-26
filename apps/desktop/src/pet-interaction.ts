import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { MASK_SIZE, containRect, packAlphaMask, type InteractionRect } from "./interaction-mask.js";

interface RegionStatus {
  nearPet?: boolean;
  stationary?: boolean;
  unavailable: boolean;
  overPet: boolean;
  overControls: boolean;
}

// 当前内置空闲片段共 108 帧。长片段达到上限后仍按原方式采样。
const MAX_VIDEO_MASKS = 128;
// 原生每秒重发状态。未再收到远离确认时，恢复主动取样。
const FAR_TIMEOUT_MS = 1_500;
const emptyMask = new Uint8Array(MASK_SIZE * MASK_SIZE / 8);

interface HitMap {
  pet: InteractionRect;
  mask: Uint8Array;
  controls: InteractionRect[];
  pressed: boolean;
}

function sameRect(a: InteractionRect, b: InteractionRect) {
  return a.left === b.left && a.top === b.top && a.width === b.width && a.height === b.height && a.radius === b.radius;
}

function sameMap(a: HitMap, b: HitMap) {
  if (a.pressed !== b.pressed || !sameRect(a.pet, b.pet) || a.controls.length !== b.controls.length ||
      !a.controls.every((rect, i) => sameRect(rect, b.controls[i]!))) return false;
  if (a.mask === b.mask) return true;
  if (a.mask.length !== b.mask.length) return false;
  for (let i = 0; i < a.mask.length; i++) if (a.mask[i] !== b.mask[i]) return false;
  return true;
}

function frameTimestamp(video: HTMLVideoElement): number | undefined {
  if (typeof VideoFrame !== "function" || video.seeking || video.readyState < 2) return;
  try {
    const frame = new VideoFrame(video);
    try { return frame.timestamp; }
    finally { frame.close(); }
  } catch {
    // 部分 WebView 虽有 VideoFrame，但不支持从该视频取帧。轮廓仍可从画布读取。
    return undefined;
  }
}

export interface PetInteraction {
  setWindowVisible(visible: boolean): void;
  refresh(): void;
  dispose(): void;
}

function rectOf(element: HTMLElement): InteractionRect {
  const rect = element.getBoundingClientRect();
  const left = Math.max(0, rect.left);
  const top = Math.max(0, rect.top);
  const width = Math.max(0, Math.min(innerWidth, rect.right) - left);
  const height = Math.max(0, Math.min(innerHeight, rect.bottom) - top);
  const css = getComputedStyle(element).borderTopLeftRadius;
  const value = Number.parseFloat(css) || 0;
  const side = Math.min(width, height);
  const radius = Math.min(side / 2, css.endsWith("%") ? side * value / 100 : value);
  return { left, top, width, height, radius };
}

function controlRects(element: HTMLElement): InteractionRect[] {
  if (!element.matches(".orbit-item")) return [rectOf(element)];
  // 快捷按钮外框仅负责布局和键盘焦点，两个可见区域之间的透明缝隙透传。
  return Array.from(element.querySelectorAll<HTMLElement>(":scope > .orbit-disc, :scope > .orbit-label"), rectOf);
}

export async function attachPetInteraction(
  pet: HTMLElement,
  controls: () => HTMLElement[],
  onShow: () => void,
  onUnavailable: () => void,
  onHover?: (hoveringPet: boolean, stationary: boolean) => void,
): Promise<PetInteraction> {
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = MASK_SIZE;
  const context = canvas.getContext("2d", { willReadFrequently: true });
  let closed = false;
  let windowVisible = true;
  const visible = () => !closed && windowVisible && !document.hidden;
  let pressedPointer: number | undefined;
  let pending = false;
  let queued: HitMap | undefined;
  let last: HitMap | undefined;
  let lastSent = 0;
  let cached: { media: HTMLVideoElement | HTMLImageElement; frame: string; mask: Uint8Array } | undefined;
  let videoSource: string | undefined;
  let facingLeft = false;
  const videoMasks = new Map<number, Uint8Array>();
  let farUntil = 0;
  let sampling = true;
  const shouldSample = () => pressedPointer !== undefined || performance.now() >= farUntil;
  const clearMasks = () => {
    cached = undefined;
    videoMasks.clear();
    videoSource = undefined;
  };
  let reported = false;
  const unavailable = (): void => { if (!reported) { reported = true; onUnavailable(); } };
  const send = (payload: HitMap): void => {
    if (closed) return;
    // 比较前先替换队列。快速按下又松开时，松开状态可能与在途请求相同。
    if (pending) { queued = payload; return; }
    if (last && performance.now() - lastSent < 1_000 && sameMap(last, payload)) return;
    pending = true;
    last = payload;
    lastSent = performance.now();
    // 缓存保留紧凑的只读位图。只有真正上报时才展开为原生接口的 JSON 数组。
    const map = { ...payload, mask: Array.from(payload.mask) };
    const sent = invoke("update_hit_map", { map });
    void sent.catch(unavailable).finally(() => {
      pending = false;
      if (queued !== undefined && !closed) {
        const next = queued;
        queued = undefined;
        send(next);
      }
    });
  };
  const sampleMask = (): Uint8Array => {
    if (!context) throw new Error("alpha sampling unavailable");
    const video = pet.querySelector("video");
    const strip = pet.querySelector<HTMLImageElement>(".sprite-strip");
    const image = pet.querySelector<HTMLImageElement>("img.pet-media");
    const still = pet.querySelector<HTMLCanvasElement>("canvas.pet-media");
    const mirror = (video ?? strip?.parentElement ?? still)?.className?.includes("facing-left") ?? false;
    if (facingLeft !== mirror) {
      facingLeft = mirror;
      cached = undefined;
      videoMasks.clear();
    }
    // 只复用已解码且没有变化的帧。窗口几何、控件和原生租约仍独立更新。
    const picture = strip ?? image;
    const media = video ?? picture;
    let frame: string | undefined;
    if (video?.paused && !video.seeking && video.readyState >= 2) frame = `${video.currentSrc}#${video.currentTime}`;
    else if (picture?.complete && picture.naturalWidth) frame = picture.currentSrc + picture.style.transform;
    if (media && cached?.media === media && cached.frame === frame) return cached.mask;
    cached = undefined;
    // 播放器复用 video 元素，但每次加载都会生成新的、已校验的 Blob URL。
    if (videoSource !== video?.currentSrc) {
      videoMasks.clear();
      videoSource = video?.currentSrc;
    }
    const timestamp = video && !video.paused && videoSource?.startsWith("blob:") ? frameTimestamp(video) : undefined;
    const found = timestamp === undefined ? undefined : videoMasks.get(timestamp);
    if (found) return found;
    context.clearRect(0, 0, MASK_SIZE, MASK_SIZE);
    if (video && video.readyState >= 2) {
      const fit = containRect(MASK_SIZE, MASK_SIZE, video.videoWidth, video.videoHeight);
      context.drawImage(video, fit.left, fit.top, fit.width, fit.height);
    } else if (strip?.complete && strip.naturalWidth > 0) {
      const rect = strip.parentElement!.getBoundingClientRect();
      const full = strip.getBoundingClientRect();
      const offset = facingLeft ? full.right - rect.right : rect.left - full.left;
      const sourceX = offset / full.width * strip.naturalWidth;
      const sourceWidth = rect.width / full.width * strip.naturalWidth;
      context.drawImage(strip, sourceX, 0, sourceWidth, strip.naturalHeight, 0, 0, MASK_SIZE, MASK_SIZE);
    } else if (image?.complete && image.naturalWidth > 0) {
      const fit = containRect(MASK_SIZE, MASK_SIZE, image.naturalWidth, image.naturalHeight);
      context.drawImage(image, fit.left, fit.top, fit.width, fit.height);
    } else if (still) {
      const fit = containRect(MASK_SIZE, MASK_SIZE, still.width, still.height);
      context.drawImage(still, fit.left, fit.top, fit.width, fit.height);
    }
    const mask = packAlphaMask(context.getImageData(0, 0, MASK_SIZE, MASK_SIZE).data, facingLeft);
    if (media && frame !== undefined) {
      // 暂停时只保留一张静帧，避免在满额的播放缓存外再存一张。
      videoMasks.clear();
      cached = { media, frame, mask };
    }
    // 仍用原视频绘制，避免 VideoFrame 的缩放改变透明边缘。跨帧的读回不写入缓存。
    if (video && timestamp !== undefined && videoMasks.size < MAX_VIDEO_MASKS && frameTimestamp(video) === timestamp) {
      videoMasks.set(timestamp, mask);
    }
    return mask;
  };
  const readMask = (): Uint8Array => {
    try {
      return sampleMask();
    } catch {
      // 无法读取 alpha 时清除旧轮廓，控件仍可由托盘“显示”恢复。
      clearMasks();
      canvas.width = MASK_SIZE;
      unavailable();
      return emptyMask;
    }
  };
  const update = (): void => {
    if (!visible()) return;
    const next = shouldSample();
    if (!next && sampling) clearMasks();
    sampling = next;
    const regions = { controls: controls().flatMap(controlRects), pressed: pressedPointer !== undefined };
    send({ pet: { ...rectOf(pet), radius: 0 }, mask: sampling ? readMask() : emptyMask, ...regions });
  };
  const down = (event: PointerEvent): void => {
    if (event.button !== 0 || pressedPointer !== undefined || !(event.target instanceof Node)) return;
    if (pet.contains(event.target) || controls().some((element) => element.contains(event.target as Node))) {
      pressedPointer = event.pointerId;
      update();
    }
  };
  const release = (event: Event): void => {
    if ("pointerId" in event && event.pointerId !== pressedPointer) return;
    pressedPointer = undefined;
    update();
  };
  const stopHover = await listen<RegionStatus>("maneki://pointer-region", (event) => {
    if (!visible()) return;
    const { nearPet, overPet, overControls, unavailable: failed, stationary } = event.payload;
    if (failed) unavailable();
    farUntil = nearPet === false && !failed && !overPet ? performance.now() + FAR_TIMEOUT_MS : 0;
    if (sampling !== shouldSample()) update();
    const hoveringPet = overPet && !overControls && !failed && pressedPointer === undefined;
    onHover?.(hoveringPet, stationary === true);
  });
  let stopShow: (() => void) | undefined;
  try { stopShow = await listen("maneki://show-controls", onShow); }
  catch (error) { stopHover?.(); throw error; }
  let timer: number | undefined;
  const visibility = (): void => {
    if (timer !== undefined) clearInterval(timer);
    timer = undefined;
    pressedPointer = undefined;
    queued = undefined;
    farUntil = 0;
    clearMasks();
    last = undefined;
    if (visible()) {
      update();
      timer = window.setInterval(update, 80);
    }
  };
  document.addEventListener("visibilitychange", visibility);
  document.addEventListener("pointerdown", down, true);
  window.addEventListener("pointerup", release);
  window.addEventListener("pointercancel", release);
  document.addEventListener("lostpointercapture", release, true);
  window.addEventListener("blur", release);
  visibility();
  function dispose() {
    closed = true;
    clearInterval(timer);
    clearMasks();
    stopHover?.(); stopShow?.();
    document.removeEventListener("visibilitychange", visibility);
    document.removeEventListener("pointerdown", down, true);
    window.removeEventListener("pointerup", release);
    window.removeEventListener("pointercancel", release);
    document.removeEventListener("lostpointercapture", release, true);
    window.removeEventListener("blur", release);
    canvas.width = canvas.height = 0;
  }
  return {
    dispose,
    refresh: update,
    // 原生隐藏并不总会触发 WebView2 的 visibilitychange。
    setWindowVisible(value) {
      if (closed || value === windowVisible) return;
      windowVisible = value;
      visibility();
    },
  };
}
