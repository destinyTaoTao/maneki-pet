import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { test } from "vitest";
import { readFileSync } from "node:fs";
import { makeAtlas } from "../scripts/lib/native-atlas.mjs";

test("小跑以视频实际的 48 帧为准，保留透明轮廓，不按精灵图帧数推算", () => {
  const webm = readFileSync(new URL("../public/packs/starlight-neko/assets/run.webm", import.meta.url));
  const { png, frames } = makeAtlas(webm);
  assert.equal(frames, 48);
  assert.equal(png.readUInt32BE(16), 3 * 384);
  assert.equal(png.readUInt32BE(20), 16 * 384);
  assert.equal(png[25], 6); // PNG RGBA
  function decodedHash(input, decoder, filter) {
    const raw = execFileSync("ffmpeg", [
      "-loglevel", "error", "-protocol_whitelist", "pipe", "-c:v", decoder, "-i", "pipe:0",
      "-vf", filter, "-pix_fmt", "rgba", "-f", "rawvideo", "pipe:1",
    ], { input, windowsHide: true, timeout: 30_000, maxBuffer: 32 * 1024 * 1024 });
    assert.equal(raw.length, 384 * 384 * 4 * 48);
    return createHash("sha256").update(raw).digest("hex");
  }
  assert.equal(decodedHash(png, "png", "untile=3x16"), decodedHash(webm, "libvpx-vp9", "null"));
}, 30_000);
