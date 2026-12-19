// 仅制作离线候选。每次从已批准的原 23 个片段出发，绝不在构建时改写 public 或发行指纹。
import { createHash } from "node:crypto";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import previous from "../recipes/animals-delivery-v3.json" with { type: "json" };
import { encodeAlphaVideo, validateOutput, writePackMetadata } from "./build-friends.mjs";
import { readPackJson } from "./lib/pack-fs.mjs";
import { frames, register, render } from "./lib/roaming-stage.mjs";

const renders = resolve(import.meta.dirname, "../../../renders");
mkdirSync(renders, { recursive: true });
const root = mkdtempSync(join(realpathSync(renders), "roaming-"));
console.log(root);
const hash = bytes => createHash("sha256").update(bytes).digest("hex");
const fingerprint = obj => hash(JSON.stringify(obj, null, 2) + "\n");

function basePack(approved, dir) {
  const source = join(import.meta.dirname, "../public/packs", approved.id);
  const pack = readPackJson(join(source, "pet-pack.json"));
  const manifest = readPackJson(join(source, "assets.manifest.json"));
  pack.version = approved.id === "starlight-neko" ? "1.0.0" : "3.0.0";
  for (const name of Object.keys(frames)) delete pack.clips[name];
  pack.actions = pack.actions.slice(0, 16);
  manifest.files = manifest.files.slice(0, 46);
  if (fingerprint(pack) !== approved.packDescriptorSha256 || fingerprint(manifest) !== approved.assetsManifestSha256) {
    throw new Error("原始片段与第三版角色清单不一致 " + approved.id);
  }
  for (const { path } of manifest.files) copyFileSync(join(source, path), join(dir, path));
  pack.version = approved.id === "starlight-neko" ? "1.1.0" : "3.1.0";
  return { pack, files: manifest.files };
}

async function draw(browser, approved) {
  const species = approved.avatar.split(".")[0];
  const dir = join(root, "packs", approved.id);
  mkdirSync(join(dir, "assets"), { recursive: true });
  const { pack, files } = basePack(approved, dir);
  const page = await browser.newPage({ offline: true });
  try {
    for (const [id, { frameCount, framesPerSecond, sheet }] of Object.entries(frames)) {
      const input = join(import.meta.dirname, "../recipes/roaming", species + "-" + sheet + ".png");
      const art = "data:image/png;base64," + readFileSync(input).toString("base64");
      const images = await page.evaluate(render, {
        id, species, art, frameCount, framesPerSecond, registration: register[species][sheet],
      });
      const sources = [
        { renderer: "video-alpha", path: "assets/" + id + ".webm", mimeType: "video/webm" },
        { renderer: "spritesheet", path: "assets/" + id + ".webp", mimeType: "image/webp",
          frameWidth: 192, frameHeight: 192, frameCount, framesPerSecond },
      ];
      writeFileSync(join(dir, sources[1].path), Buffer.from(images.webp, "base64"));
      await encodeAlphaVideo(join(dir, sources[0].path), images.png.map(b => Buffer.from(b, "base64")), 384);
      for (const { path } of sources) {
        const bytes = readFileSync(join(dir, path));
        files.push({ path, bytes: bytes.length, sha256: hash(bytes) });
      }
      pack.clips[id] = { sources };
      pack.actions.push({ id, clips: [id], priority: 1, interruptible: true });
      console.log(species, id);
    }
  } finally { await page.close(); }
  writePackMetadata(dir, pack, files);
  validateOutput(dir, pack);
}

const { chromium } = createRequire(import.meta.url)(process.env.MANEKI_PLAYWRIGHT || "playwright");
const browser = await chromium.launch({ executablePath: process.env.MANEKI_CHROMIUM, headless: true });
try {
  for (const approved of previous) await draw(browser, approved);
} finally { await browser.close(); }
