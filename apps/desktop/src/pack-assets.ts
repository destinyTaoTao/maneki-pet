import { validatePetPack, type ClipSource, type ValidatedPetPack } from "@maneki-pet/core";
import { BoundedReadError, MEDIA_READ_TIMEOUT_MS, readBounded, readMedia } from "./bounded-fetch.js";
import { imageDimensions, withinPixelBudget } from "./media-budget.js";
import { uiText } from "./ui-text.js";

function boundedMessage(error: unknown): string {
  return error instanceof BoundedReadError && error.reason === "limit"
    ? uiText.integrityFailure
    : uiText.loadFailure;
}

async function fetchJson(url: string): Promise<unknown> {
  try {
    const response = await fetch(url, { signal: AbortSignal.timeout(MEDIA_READ_TIMEOUT_MS) });
    const bytes = await readBounded(response, 1024 * 1024);
    return JSON.parse(new TextDecoder().decode(bytes));
  } catch (error) {
    throw new Error(boundedMessage(error));
  }
}

/** 衣柜只需要经过完整结构验证的清单。媒体内容在第一次播放时验证。 */
export async function loadPack(packId: string): Promise<ValidatedPetPack> {
  const [pack, manifest] = await Promise.all([
    fetchJson(`/packs/${packId}/pet-pack.json`),
    fetchJson(`/packs/${packId}/assets.manifest.json`),
  ]);
  const result = validatePetPack(pack, manifest);
  if (!result.success) throw new Error(uiText.invalidPack);
  return result.value;
}

async function sha256(bytes: ArrayBuffer): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

/** 校验和解码共用同一份字节。缓存淘汰后重新加载也必须重新校验。 */
export async function verifiedMediaUrl(
  packId: string,
  manifest: ValidatedPetPack["manifest"],
  source: ClipSource,
  signal: AbortSignal,
): Promise<string> {
  const entry = manifest.files.find(file => file.path === source.path);
  if (!entry) throw new Error(uiText.invalidPack);
  const path = source.path.split("/").map(encodeURIComponent).join("/");
  const bytes = await readMedia(`/packs/${packId}/${path}`, entry.bytes, signal);
  signal.throwIfAborted();
  if (bytes.byteLength !== entry.bytes || (await sha256(bytes)) !== entry.sha256) {
    throw new Error(uiText.integrityFailure);
  }
  signal.throwIfAborted();
  if (source.renderer === "spritesheet") {
    const size = imageDimensions(bytes, source.mimeType);
    if (!size || size.width !== source.frameWidth * source.frameCount || size.height !== source.frameHeight) {
      throw new Error(uiText.mediaFailure);
    }
    if (!withinPixelBudget(size.width, size.height)) throw new Error(uiText.mediaBudget);
  }
  return URL.createObjectURL(new Blob([bytes], { type: source.mimeType }));
}
