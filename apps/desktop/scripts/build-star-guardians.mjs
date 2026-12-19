// core 构建后离线运行。与 build-friends.mjs 共用编码、内容校验和原版动作约定。
// 仅创建新的 renders 候选目录。审核图像后再归档老版、更新 public 和批准清单。
import { createHash } from "node:crypto";
import { mkdirSync, mkdtempSync, readFileSync, realpathSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { encodeAlphaVideo, friendPack, validateOutput, writePackMetadata } from "./build-friends.mjs";
import { guardianFrame } from "./lib/guardian-frames.mjs";
import { joints, poses, prepareStage, renderClip } from "./lib/guardian-stage.mjs";

const renders = resolve(import.meta.dirname, "../../../renders");
mkdirSync(renders, { recursive: true });
const root = mkdtempSync(join(realpathSync(renders), "guardians-"));
console.log(root);
mkdirSync(join(root, "variants"));

async function draw(browser, species) {
  const pack = { ...friendPack(species), version: "3.0.0" };
  const dir = join(root, "packs", pack.id);
  mkdirSync(join(dir, "assets"), { recursive: true });
  const page = await browser.newPage({ offline: true });
  const files = [];
  try {
    const atlas = poses[species];
    const sheets = Array.from({ length: 5 }, (_, index) => {
      const path = join(import.meta.dirname, "../recipes/star-guardians", species + "-" + (index + 1) + ".png");
      return "data:image/png;base64," + readFileSync(path).toString("base64");
    });
    const avatar = await page.evaluate(prepareStage, { sheets, atlas });
    writeFileSync(join(root, "variants", species + ".png"), Buffer.from(avatar, "base64"));
    for (const [clip, { sources: [video, sheet] }] of Object.entries(pack.clips)) {
      const count = sheet.frameCount * 3;
      const frames = Array.from({ length: count }, (_, i) => guardianFrame(clip, i / count));
      const images = await page.evaluate(renderClip, { frames, clip, atlas, rig: joints[species], species });
      writeFileSync(join(dir, sheet.path), Buffer.from(images.webp, "base64"));
      await encodeAlphaVideo(join(dir, video.path), images.png.map(frame => Buffer.from(frame, "base64")), 384);
      for (const { path } of [video, sheet]) {
        const bytes = readFileSync(join(dir, path));
        files.push({ path, bytes: bytes.length, sha256: createHash("sha256").update(bytes).digest("hex") });
      }
      console.log(species, clip);
    }
  } finally { await page.close(); }
  writePackMetadata(dir, pack, files);
  validateOutput(dir, pack);
}

const { chromium } = createRequire(import.meta.url)(process.env.MANEKI_PLAYWRIGHT || "playwright");
const browser = await chromium.launch({ executablePath: process.env.MANEKI_CHROMIUM, headless: true });
try {
  const jobs = await Promise.allSettled(Object.keys(poses).map(species => draw(browser, species)));
  for (const job of jobs) if (job.status === "rejected") throw job.reason;
} finally { await browser.close(); }
