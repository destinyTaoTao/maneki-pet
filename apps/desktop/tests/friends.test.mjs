import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { petStates, validatePetPack } from "@maneki-pet/core";
import { expect, it } from "vitest";

import { buildFriends, friendPack } from "../scripts/build-friends.mjs";
import { renderFriend } from "../scripts/lib/friend-art.mjs";
import { imageDimensions, withinPixelBudget } from "../src/media-budget.ts";

const root = join(import.meta.dirname, "..", "recipes", "animals-v2");
const actions = [
  "wave", "click-response", "nose-boop", "stretch", "knead", "rub-face", "scratch-ear",
  "head-tilt", "look-around", "clap", "jump", "dance", "spin", "yawn", "bow", "finger-heart",
];

it("未经明确要求不覆盖同名目录，保留其他角色与许可，退出时回收暂存", async () => {
  const dir = mkdtempSync(join(tmpdir(), "maneki-friends-safety-"));
  try {
    for (const id of ["mikan-cat", "xiaozhao-default"]) {
      mkdirSync(join(dir, "packs", id), { recursive: true });
      writeFileSync(join(dir, "packs", id, "pet-pack.json"), id);
    }
    writeFileSync(join(dir, "packs", "ASSET-LICENSE.txt"), "keep");
    await expect(buildFriends(dir, renderFriend)).rejects.toThrow("拒绝覆盖");
    expect(readdirSync(dir).some(name => name.startsWith(".friends-"))).toBe(false);
    for (const id of ["mikan-cat", "xiaozhao-default"]) {
      expect(readFileSync(join(dir, "packs", id, "pet-pack.json"), "utf8")).toBe(id);
    }
    expect(readFileSync(join(dir, "packs", "ASSET-LICENSE.txt"), "utf8")).toBe("keep");
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

it.each([
  ["cat", "mikan-cat", "橘子猫"],
  ["monkey", "momo-monkey", "桃桃猴"],
  ["dragon", "taro-dragon", "青团龙"],
])("%s 画稿、动作映射、头像与实际精灵图满足同一套播放约定", (species, id, name) => {
  const dir = join(root, "packs", id);
  const pack = JSON.parse(readFileSync(join(dir, "pet-pack.json"), "utf8"));
  const manifest = JSON.parse(readFileSync(join(dir, "assets.manifest.json"), "utf8"));
  expect(pack).toEqual(friendPack(species));
  expect(pack).toMatchObject({ schemaVersion: 1, version: "2.0.0", id, name, permissions: [] });
  const original = JSON.parse(readFileSync(join(root, "../animals-v1/packs", id, "pet-pack.json"), "utf8"));
  expect({ ...original, version: "2.0.0" }).toEqual(pack);
  expect(validatePetPack(pack, manifest).success).toBe(true);
  expect(Object.keys(pack.states)).toEqual(petStates);
  expect(pack.states.waiting_input.clips).toEqual(["waiting"]);
  expect(pack.actions.map(action => action.id)).toEqual(actions);
  expect(pack.actions.every(action => action.interruptible)).toBe(true);
  expect(Object.keys(pack.clips)).toHaveLength(petStates.length + actions.length);
  const avatar = readFileSync(join(root, "variants", species + ".png"));
  expect(imageDimensions(Uint8Array.from(avatar).buffer, "image/png")).toEqual({ width: 320, height: 320 });
  const poses = new Set();
  for (const [clip, { sources: [video, sheet] }] of Object.entries(pack.clips)) {
    expect(video).toEqual({ renderer: "video-alpha", path: "assets/" + clip + ".webm", mimeType: "video/webm" });
    expect(sheet).toMatchObject({
      renderer: "spritesheet", path: "assets/" + clip + ".webp", mimeType: "image/webp",
      frameWidth: 192, frameHeight: 192, framesPerSecond: 10,
    });
    const strip = readFileSync(join(dir, sheet.path));
    const dimensions = imageDimensions(Uint8Array.from(strip).buffer, sheet.mimeType);
    expect(dimensions).toEqual({ width: sheet.frameWidth * sheet.frameCount, height: sheet.frameHeight });
    expect(withinPixelBudget(dimensions.width, dimensions.height)).toBe(true);
    const seconds = sheet.frameCount / sheet.framesPerSecond;
    if (clip === "idle") expect(seconds).toBe(3.6);
    if (["thinking", "working", "waiting"].includes(clip)) expect(seconds).toBe(2.5);
    if (actions.includes(clip)) {
      expect(seconds).toBeGreaterThanOrEqual(1.5);
      expect(seconds).toBeLessThanOrEqual(2);
    }
    const cycle = [0, 0.125, 0.375, 0.5, 0.75].map(t => renderFriend(species, clip, t));
    expect(new Set(cycle).size).toBeGreaterThan(1);
    expect(cycle.join("")).not.toMatch(/NaN|Infinity|undefined|<script|<image|<foreignObject/i);
    for (const svg of cycle) {
      const ids = [...svg.matchAll(/ id="([^"]+)"/g)].map(match => match[1]);
      const definitions = new Set(ids);
      expect(definitions.size).toBe(ids.length);
      for (const [, ref] of svg.matchAll(/url\(#([^)]+)\)/g)) expect(definitions.has(ref)).toBe(true);
    }
    poses.add(cycle.join(""));
  }
  expect(poses.size).toBe(Object.keys(pack.clips).length);
});
