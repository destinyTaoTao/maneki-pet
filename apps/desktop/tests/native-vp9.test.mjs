import { expect, it } from "vitest";
import { readFileSync } from "node:fs";
import { packVp9 } from "../scripts/lib/native-vp9.mjs";

it("保留小跑动作全部彩色与 alpha 包，首帧和 47 个后续帧均不重新编码", () => {
  const source = readFileSync(new URL("../public/packs/starlight-neko/assets/run.webm", import.meta.url));
  const { bytes, frames } = packVp9(source);
  expect(frames).toBe(48);
  expect(bytes.length).toBeLessThan(source.length);
  let cursor = 0, offset = 0;
  for (let i = 0; i < frames; i++) {
    const sizes = [bytes.readUInt32LE(cursor), bytes.readUInt32LE(cursor + 4)];
    cursor += 8;
    for (const size of sizes) {
      expect(size).toBeGreaterThan(0);
      const packet = bytes.subarray(cursor, cursor + size);
      const next = source.indexOf(packet, offset);
      expect(next).toBeGreaterThanOrEqual(offset);
      offset = next + size;
      cursor += size;
    }
  }
  expect(cursor).toBe(bytes.length);
}, 30_000);
