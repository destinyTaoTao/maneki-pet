import { expect, it } from "vitest";
import { containRect, packAlphaMask } from "./interaction-mask.js";

it("透明留白不进入位图，人物像素与可见边缘进入位图", () => {
  expect(packAlphaMask(new Uint8ClampedArray([
    255, 255, 255, 0,
    255, 255, 255, 255,
    0, 0, 0, 16,
    0, 0, 0, 1,
  ]))).toEqual(new Uint8Array([6]));
});

it("完整轮廓只占 2048 字节，最后一位和镜像仍对齐", () => {
  const rgba = new Uint8ClampedArray(128 * 128 * 4);
  rgba[rgba.length - 1] = 255;
  const mask = packAlphaMask(rgba);
  expect(mask).toBeInstanceOf(Uint8Array);
  expect(mask.byteLength).toBe(2048);
  expect(mask[2047]).toBe(128);
  expect(packAlphaMask(rgba, true)[2032]).toBe(1);
});

it("非正方形素材保留 contain 留白，避免把透明边距拉成可点击区域", () => {
  expect(containRect(128, 128, 256, 128)).toEqual({ left: 0, top: 32, width: 128, height: 64 });
  expect(containRect(128, 128, 128, 256)).toEqual({ left: 32, top: 0, width: 64, height: 128 });
});
