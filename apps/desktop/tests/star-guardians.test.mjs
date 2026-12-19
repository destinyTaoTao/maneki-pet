import { readFileSync } from "node:fs";
import { createHash } from "node:crypto";
import { join } from "node:path";
import { expect, it } from "vitest";
import { validatePetPack } from "@maneki-pet/core";
import { friendPack } from "../scripts/build-friends.mjs";
import { guardianFrame } from "../scripts/lib/guardian-frames.mjs";
import { imageDimensions } from "../src/media-budget.ts";

const root = join(import.meta.dirname, "..", "public");
const json = f => JSON.parse(readFileSync(f, "utf8"));

const previous = json(join(root, "../recipes/animals-delivery-v3.json"));
const hash = value => createHash("sha256").update(JSON.stringify(value, null, 2) + "\n").digest("hex");
it.each(previous)("$id 保留七种状态和十六个动作的全部原素材，新增四种可降级的出游动作", approved => {
  const species = approved.avatar.split(".")[0];
  const dir = join(root, "packs", approved.id);
  const pack = json(join(dir, "pet-pack.json"));
  const manifest = json(join(dir, "assets.manifest.json"));
  const added = ["walk", "run", "skip", "scout"];
  const legacy = {
    ...pack, version: species === "starlight" ? "1.0.0" : "3.0.0",
    actions: pack.actions.slice(0, 16),
    clips: Object.fromEntries(Object.entries(pack.clips).filter(([id]) => !added.includes(id))),
  };
  if (species !== "starlight") expect(legacy).toEqual({ ...friendPack(species), version: "3.0.0" });
  expect(hash(legacy)).toBe(approved.packDescriptorSha256);
  expect(hash({ ...manifest, files: manifest.files.slice(0, 46) })).toBe(approved.assetsManifestSha256);
  expect(pack.version).toBe(species === "starlight" ? "1.1.0" : "3.1.0");
  expect(pack.actions.slice(16)).toEqual(added.map(id => ({ id, clips: [id], priority: 1, interruptible: true })));
  expect(Object.keys(pack.clips)).toHaveLength(27);
  for (const id of added) {
    const [video, strip] = pack.clips[id].sources;
    expect(video).toEqual({ renderer: "video-alpha", path: `assets/${id}.webm`, mimeType: "video/webm" });
    expect(strip).toMatchObject({ renderer: "spritesheet", path: `assets/${id}.webp`, frameHeight: 192, frameWidth: 192 });
    if (id === "walk") expect(strip).toMatchObject({ frameCount: 16, framesPerSecond: 10 });
    if (id === "run") expect(strip).toMatchObject({ frameCount: 24, framesPerSecond: 15 });
  }
  expect(validatePetPack(pack, manifest).success).toBe(true);
  expect(new Set(manifest.files.map(file => file.sha256)).size).toBe(54);
  const avatar = readFileSync(join(root, "variants", species + ".png"));
  expect(createHash("sha256").update(avatar).digest("hex")).toBe(approved.avatarSha256);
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
