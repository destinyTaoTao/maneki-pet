// 仅在修改角色画稿时运行。需要已构建的 core、FFmpeg（含 libvpx-vp9）、Playwright 和 Chromium。
// 可用 MANEKI_PLAYWRIGHT 指向本机 Playwright 包目录，MANEKI_CHROMIUM 指向独立 Chromium。
// node scripts/build-friends.mjs [--public-dir <dir>] [--replace]
import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs, promisify } from "node:util";

import { petStates, validatePetPack } from "@maneki-pet/core";
import { readPackJson, verifyPackOnDisk } from "./lib/pack-fs.mjs";

const run = promisify(execFile);
const size = 320;
const fps = 30;
const spriteSize = 192;
const stride = 3;
const friends = [
  { species: "cat", id: "mikan-cat", name: "橘子猫" },
  { species: "monkey", id: "momo-monkey", name: "桃桃猴" },
  { species: "dragon", id: "taro-dragon", name: "青团龙" },
];

// 以精灵图帧数定义时长，两路媒体在相同相位取样，共享循环边界。
const states = { idle: 36, thinking: 25, working: 25, waiting: 25, celebrating: 21, error: 24, sleeping: 36 };
const actions = {
  wave: 18, "click-response": 15, "nose-boop": 15, stretch: 20, knead: 20, "rub-face": 18,
  "scratch-ear": 18, "head-tilt": 16, "look-around": 20, clap: 16, jump: 15, dance: 20,
  spin: 16, yawn: 20, bow: 18, "finger-heart": 18,
};

export function friendPack(species) {
  const friend = friends.find(item => item.species === species);
  if (!friend) throw new Error("未知角色");
  return {
    schemaVersion: 1, id: friend.id, name: friend.name, version: "2.0.0", permissions: [],
    clips: Object.fromEntries(Object.entries({ ...states, ...actions }).map(([id, frameCount]) => [id, {
      sources: [
        { renderer: "video-alpha", path: "assets/" + id + ".webm", mimeType: "video/webm" },
        { renderer: "spritesheet", path: "assets/" + id + ".webp", mimeType: "image/webp",
          frameWidth: spriteSize, frameHeight: spriteSize, frameCount, framesPerSecond: fps / stride },
      ],
    }])),
    states: Object.fromEntries(petStates.map(state => [state, {
      clips: [state === "waiting_input" ? "waiting" : state], weights: [1],
    }])),
    actions: Object.keys(actions).map(id => ({ id, clips: [id], priority: 1, interruptible: true })),
  };
}

// 每个动作一次浏览器往返。按连续时间重新绘制 SVG，末帧不重复首帧。
async function rasterize({ frames, size, spriteSize, stride }) {
  function canvas(width, height) {
    const surface = document.createElement("canvas");
    surface.width = width;
    surface.height = height;
    const context = surface.getContext("2d", { willReadFrequently: true });
    context.imageSmoothingQuality = "high";
    return context;
  }
  const high = canvas(size * 2, size * 2);
  const video = canvas(size, size);
  const sheet = canvas(spriteSize * frames.length / stride, spriteSize);
  const png = [];
  for (const [index, svg] of frames.entries()) {
    const image = new Image();
    image.src = "data:image/svg+xml;charset=utf-8," + encodeURIComponent(svg);
    await image.decode();
    high.clearRect(0, 0, size * 2, size * 2);
    high.drawImage(image, 0, 0, size * 2, size * 2);
    video.clearRect(0, 0, size, size);
    video.drawImage(high.canvas, 0, 0, size, size);
    png.push(video.canvas.toDataURL().split(",")[1]);
    if (index % stride === 0) sheet.drawImage(high.canvas, index / stride * spriteSize, 0, spriteSize, spriteSize);
  }
  const webp = sheet.canvas.toDataURL("image/webp", 0.88);
  if (!webp.startsWith("data:image/webp;base64,")) throw new Error("当前 Chromium 不支持 WebP 编码");
  return { png, webp: webp.split(",")[1] };
}

async function ffmpeg(args, input) {
  const job = run("ffmpeg", ["-nostdin", "-v", "error", "-xerror", ...args], {
    timeout: 90_000, maxBuffer: 1024 * 1024, encoding: "buffer", windowsHide: true,
  });
  job.child.stdin.on("error", () => {}); // 提前退出时由进程退出码和 stderr 报告原因。
  job.child.stdin.end(input);
  return (await job).stdout;
}

export async function encodeAlphaVideo(video, png, videoSize = size) {
  await ffmpeg([
    "-threads", "1", "-f", "image2pipe", "-framerate", String(fps), "-c:v", "png", "-i", "pipe:0",
    "-an", "-c:v", "libvpx-vp9", "-pix_fmt", "yuva420p", "-crf", "18", "-b:v", "0",
    "-deadline", "good", "-cpu-used", "3", "-auto-alt-ref", "0", "-threads", "2",
    "-fflags", "+bitexact", "-flags:v", "+bitexact", "-map_metadata", "-1", video,
  ], Buffer.concat(png));
  // FFmpeg 默认 VP9 解码器可能丢弃透明平面，显式用 libvpx 检查实际像素。
  const alpha = await ffmpeg(["-c:v", "libvpx-vp9", "-i", video, "-vf", "alphaextract",
    "-frames:v", "1", "-pix_fmt", "gray", "-f", "rawvideo", "pipe:1"]);
  if (alpha.length !== videoSize * videoSize || !alpha.includes(0) || !alpha.includes(255)) {
    throw new Error("视频缺少透明或不透明像素 " + video);
  }
}

async function buildPack(browser, root, species, renderFriend) {
  const pack = friendPack(species);
  const dir = join(root, "packs", pack.id);
  mkdirSync(join(dir, "assets"), { recursive: true });
  const page = await browser.newPage({ offline: true });
  const files = [];
  try {
    for (const [clip, { sources: [video, sheet] }] of Object.entries(pack.clips)) {
      const count = sheet.frameCount * stride;
      const frames = Array.from({ length: count }, (_, i) => renderFriend(species, clip, i / count));
      const images = await page.evaluate(rasterize, { frames, size, spriteSize, stride });
      const png = images.png.map(frame => Buffer.from(frame, "base64"));
      if (clip === "idle") writeFileSync(join(root, "variants", species + ".png"), png[0]);
      writeFileSync(join(dir, sheet.path), Buffer.from(images.webp, "base64"));
      await encodeAlphaVideo(join(dir, video.path), png);
      for (const { path } of [video, sheet]) {
        const bytes = readFileSync(join(dir, path));
        files.push({ path, bytes: bytes.length, sha256: createHash("sha256").update(bytes).digest("hex") });
      }
    }
  } finally {
    await page.close();
  }
  writePackMetadata(dir, pack, files);
}

export function writePackMetadata(dir, pack, files) {
  const manifest = { schemaVersion: 1, algorithm: "sha256", files };
  const checked = validatePetPack(pack, manifest);
  if (!checked.success) throw new Error(JSON.stringify(checked.errors));
  writeFileSync(join(dir, "pet-pack.json"), JSON.stringify(pack, null, 2) + "\n");
  writeFileSync(join(dir, "assets.manifest.json"), JSON.stringify(manifest, null, 2) + "\n");
  console.log(pack.name, files.length, "个媒体文件", files.reduce((sum, file) => sum + file.bytes, 0), "字节");
}

export function validateOutput(dir, pack) {
  const actual = readPackJson(join(dir, "pet-pack.json"));
  const manifest = readPackJson(join(dir, "assets.manifest.json"));
  if (!validatePetPack(actual, manifest).success || actual.id !== pack.id || actual.name !== pack.name ||
      readdirSync(dir).length !== 3 || !lstatSync(join(dir, "assets")).isDirectory()) {
    throw new Error("动作包目录不匹配 " + pack.id);
  }
  const errors = verifyPackOnDisk(dir, actual, manifest);
  if (errors.length) throw new Error(pack.id + " " + errors.join("\n"));
}

// 全部渲染和校验成功后才切换。默认禁止覆盖，显式更新也只允许上述三个角色。
function outputPaths(root, stage, replace) {
  const paths = [];
  for (const { id, species } of friends) {
    for (const relative of [join("packs", id), join("variants", species + ".png")]) {
      const target = join(root, relative);
      const current = lstatSync(target, { throwIfNoEntry: false });
      if (current) {
        if (!replace || current.isSymbolicLink()) throw new Error("拒绝覆盖 " + relative);
        if (relative.endsWith(".png") ? !current.isFile() : !current.isDirectory()) throw new Error("目标类型异常 " + relative);
      }
      paths.push({ target, species, current, from: join(stage, relative), backup: current && join(stage, "previous-" + paths.length) });
    }
  }
  return paths;
}

function publish(paths) {
  const undo = [];
  try {
    for (const { target, from, backup } of paths) {
      if (backup) {
        renameSync(target, backup);
        undo.push(() => renameSync(backup, target));
      }
      renameSync(from, target);
      undo.push(() => renameSync(target, from));
    }
  } catch (error) {
    const failures = [];
    for (const restore of undo.reverse()) {
      try { restore(); } catch (failure) { failures.push(failure); }
    }
    if (failures.length) throw new AggregateError([error, ...failures], "切换素材失败，旧文件已保留在暂存目录");
    throw error;
  }
}

export async function buildFriends(root, renderFriend, replace = false) {
  for (const subdir of ["", "packs", "variants"]) {
    const dir = join(root, subdir);
    mkdirSync(dir, { recursive: true });
    if (!lstatSync(dir).isDirectory()) throw new Error("拒绝通过链接写入角色目录");
  }
  const stage = mkdtempSync(join(root, ".friends-"));
  let published = false;
  try {
    const paths = outputPaths(root, stage, replace);
    const { chromium } = createRequire(import.meta.url)(process.env.MANEKI_PLAYWRIGHT || "playwright");
    mkdirSync(join(stage, "variants"));
    const browser = await chromium.launch({ executablePath: process.env.MANEKI_CHROMIUM, headless: true });
    try {
      const results = await Promise.allSettled(friends.map(({ species }) => buildPack(browser, stage, species, renderFriend)));
      for (const result of results) if (result.status === "rejected") throw result.reason;
    } finally {
      await browser.close();
    }
    for (const { species, id } of friends) validateOutput(join(stage, "packs", id), friendPack(species));
    for (const { target, current, species } of paths) {
      const existing = lstatSync(target, { throwIfNoEntry: false });
      if (existing?.ino !== current?.ino || existing?.dev !== current?.dev || existing?.mtimeMs !== current?.mtimeMs ||
          existing?.isSymbolicLink()) {
        throw new Error("渲染期间目标目录已改变 " + target);
      }
      if (existing?.isDirectory()) validateOutput(target, friendPack(species));
    }
    publish(paths);
    published = true;
  } finally {
    if (published || !readdirSync(stage).some(name => name.startsWith("previous-"))) {
      rmSync(stage, { recursive: true, force: true });
    } else console.error("请检查暂存目录中的备份", stage);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const { values } = parseArgs({ options: { "public-dir": { type: "string" }, replace: { type: "boolean" } } });
  const { renderFriend } = await import("./lib/friend-art.mjs");
  const dir = resolve(values["public-dir"] ?? join(import.meta.dirname, "..", "..", "..", "renders", "friends-v2"));
  if (dir === resolve(import.meta.dirname, "..", "public")) throw new Error("旧版画稿只可输出到候选目录");
  await buildFriends(dir, renderFriend, values.replace);
}
