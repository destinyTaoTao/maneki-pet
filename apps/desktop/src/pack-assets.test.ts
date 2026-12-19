import { createHash } from "node:crypto";
import { readFile } from "node:fs/promises";
import type { ClipSource, ValidatedPetPack } from "@maneki-pet/core";
import { afterEach, expect, it, vi } from "vitest";
import { loadPack, verifiedMediaUrl } from "./pack-assets.js";
import { uiText } from "./ui-text.js";

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const source: ClipSource = { renderer: "video-alpha", path: "assets/demo.webm", mimeType: "video/webm" };
const bytes = new Uint8Array([3, 5, 7, 9]);
function manifestFor(data: Uint8Array, path = source.path): ValidatedPetPack["manifest"] {
  const sha256 = createHash("sha256").update(data).digest("hex");
  return { schemaVersion: 1, algorithm: "sha256", files: [{ path, bytes: data.length, sha256 }] };
}

it("列出形象时只读取两份 JSON，未选动作无需下载或解码", async () => {
  const fetchFile = vi.fn(async (path: string) => {
    const body = await readFile(new URL("../public" + path, import.meta.url), "utf8");
    return new Response(body);
  });
  vi.stubGlobal("fetch", fetchFile);
  const loaded = await loadPack("starlight-neko");
  expect(loaded.pack.states.idle.clips.length).toBeGreaterThan(0);
  expect(fetchFile.mock.calls.map(([path]) => path)).toEqual([
    "/packs/starlight-neko/pet-pack.json", "/packs/starlight-neko/assets.manifest.json",
  ]);
});

it("解码使用通过校验的原始字节，重新请求时拒绝同长度被替换的素材", async () => {
  const fetchFile = vi.fn().mockResolvedValueOnce(new Response(bytes)).mockResolvedValueOnce(new Response(bytes.slice().reverse()));
  vi.stubGlobal("fetch", fetchFile);
  const url = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:test");
  const read = () => verifiedMediaUrl("demo", manifestFor(bytes), source, new AbortController().signal);
  expect(await read()).toBe("blob:test");
  expect(fetchFile).toHaveBeenCalledOnce();
  const blob = url.mock.calls[0]![0];
  if (!(blob instanceof Blob)) throw new Error("Expected verified Blob");
  expect(new Uint8Array(await blob.arrayBuffer())).toEqual(bytes);
  await expect(read()).rejects.toThrow(uiText.integrityFailure);
  expect(url).toHaveBeenCalledOnce();
});

it("清单缺项、超长或不足的响应都不能进入解码器", async () => {
  const fetchFile = vi.fn().mockResolvedValueOnce(new Response(bytes.slice(1))).mockResolvedValueOnce(new Response(new Uint8Array(5)));
  vi.stubGlobal("fetch", fetchFile);
  const url = vi.spyOn(URL, "createObjectURL");
  const signal = new AbortController().signal;
  await expect(verifiedMediaUrl("demo", manifestFor(bytes, "other"), source, signal)).rejects.toThrow(uiText.invalidPack);
  expect(fetchFile).not.toHaveBeenCalled();
  for (let i = 0; i < 2; i++) await expect(verifiedMediaUrl("demo", manifestFor(bytes), source, signal)).rejects.toThrow();
  expect(url).not.toHaveBeenCalled();
});

it("精灵图先限制头部像素，再交给浏览器解码", async () => {
  const png = new Uint8Array(24);
  png.set([137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82]);
  const view = new DataView(png.buffer);
  view.setUint32(16, 8192);
  view.setUint32(20, 2048);
  const sprite: ClipSource = {
    renderer: "spritesheet", mimeType: "image/png", path: "assets/strip.png",
    frameWidth: 1024, frameHeight: 2048, frameCount: 8, framesPerSecond: 8,
  };
  vi.stubGlobal("fetch", vi.fn(async () => new Response(png)));
  const url = vi.spyOn(URL, "createObjectURL");
  await expect(verifiedMediaUrl("demo", manifestFor(png, sprite.path), sprite, new AbortController().signal))
    .rejects.toThrow(uiText.mediaBudget);
  expect(url).not.toHaveBeenCalled();
});
