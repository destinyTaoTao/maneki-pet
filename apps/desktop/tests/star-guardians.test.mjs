import { readFileSync } from "node:fs";
import { join } from "node:path";
import { expect, it } from "vitest";
import { validatePetPack } from "@maneki-pet/core";
import { friendPack } from "../scripts/build-friends.mjs";
import { guardianFrame } from "../scripts/lib/guardian-frames.mjs";
import { imageDimensions } from "../src/media-budget.ts";

const root = join(import.meta.dirname, "..", "public");
const json = f => JSON.parse(readFileSync(f, "utf8"));

it.each(["monkey", "dragon"])("%s 的新画稿完整覆盖旧版 7 个状态和 16 个动作", species => {
  const legacy = friendPack(species);
  const dir = join(root, "packs", legacy.id);
  const pack = json(join(dir, "pet-pack.json"));
  const manifest = json(join(dir, "assets.manifest.json"));
  expect(pack).toEqual({ ...legacy, version: "3.0.0" });
  expect(validatePetPack(pack, manifest).success).toBe(true);
  expect(new Set(manifest.files.map(file => file.sha256)).size).toBe(46);
  const avatar = readFileSync(join(root, "variants", species + ".png"));
  expect(imageDimensions(Uint8Array.from(avatar).buffer, "image/png")).toEqual({ width: 320, height: 320 });
  for (const { sources: [, sheet] } of Object.values(pack.clips)) {
    const strip = readFileSync(join(dir, sheet.path));
    expect(imageDimensions(Uint8Array.from(strip).buffer, sheet.mimeType)).toEqual({
      width: 192 * sheet.frameCount, height: 192,
    });
  }
});

it("每个动作有自己的编排，循环首尾同帧，抛物线跳跃起落均回到地面", () => {
  const poses = new Set();
  const clips = new Set();
  for (const clip of Object.keys(friendPack("dragon").clips)) {
    const sequence = Array.from({ length: 120 }, (_, i) => guardianFrame(clip, i / 120));
    expect(guardianFrame(clip, 1)).toEqual(sequence[0]);
    expect(new Set(sequence.map(p => JSON.stringify(p))).size).toBeGreaterThan(12);
    for (const { pose, lift, angle, arm } of sequence) {
      expect(Number.isInteger(pose) && pose >= 0 && pose < 20).toBe(true);
      expect(lift).toBeGreaterThanOrEqual(0);
      expect(lift).toBeLessThan(65);
      expect(Math.abs(angle)).toBeLessThan(0.12);
      expect(Math.abs(arm)).toBeLessThan(0.45);
      poses.add(pose);
    }
    clips.add(JSON.stringify(sequence));
  }
  expect(poses.size).toBe(20);
  expect(clips.size).toBe(23);
  expect(guardianFrame("jump", 0).lift).toBe(0);
  expect(guardianFrame("jump", 0.5).lift).toBeGreaterThan(40);
  expect(guardianFrame("jump", 0.95).lift).toBe(0);
});
