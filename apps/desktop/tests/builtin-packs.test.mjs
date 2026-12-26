import { afterAll, beforeAll, expect, it } from "vitest";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, unlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "vite";
import { verifyDesktopDistribution } from "../scripts/lib/builtin-packs.mjs";

const desktop = dirname(dirname(fileURLToPath(import.meta.url)));
const ids = ["starlight-neko", "momo-monkey", "taro-dragon"];
const readJson = path => JSON.parse(readFileSync(path, "utf8"));
let root, dist;

beforeAll(async () => {
  // Windows 的 TEMP 可能是 8.3 短路径，Vite 解析入口后使用长路径，两者必须指向同一构建根。
  root = realpathSync.native(mkdtempSync(join(tmpdir(), "maneki-builtin-")));
  dist = join(root, "dist");
  writeFileSync(join(root, "index.html"), "<!doctype html><title>Fixture</title>");
  writeFileSync(join(root, "assistant.html"), "<!doctype html><title>Assistant</title>");
  // 使用实际构建配置和 public，入口与产物仅放在测试目录。
  await build({
    root,
    configFile: join(desktop, "vite.config.ts"),
    publicDir: join(desktop, "public"),
    logLevel: "error",
    build: { outDir: dist, emptyOutDir: false },
  });
}, 30_000);

afterAll(() => {
  if (root) rmSync(root, { recursive: true, force: true });
});

it("只打包三套必需角色和对应头像，旧角色、旧 fallback 和生成器暂存文件不进入产物", () => {
  expect(readJson(join(desktop, "config/builtin-packs.json"))).toEqual(ids);
  expect(readJson(join(desktop, "config/optional-packs.json"))).toEqual([]);
  expect(readdirSync(join(dist, "packs")).sort()).toEqual([...ids].sort());
  expect(readdirSync(join(dist, "variants")).sort()).toEqual(["dragon.png", "monkey.png", "starlight.png"]);
  expect(() => verifyDesktopDistribution(dist)).not.toThrow();
  expect(readdirSync(dist)).not.toContain("assistant.html");
  const page = join(dist, "index.html");
  const before = readFileSync(page);
  unlinkSync(page);
  try { expect(() => verifyDesktopDistribution(dist)).toThrow(/Missing desktop files: index\.html/); }
  finally { writeFileSync(page, before); }
});

it.each(["assistant.html", "fallback.png", "packs/xiaozhao-default/pet-pack.json", "variants/cloud-kitten.png", "variants/cat.png", "packs/mikan-cat/pet-pack.json"])(
  "拒绝发行时混入的旧文件 %s", name => {
    const path = join(dist, name);
    mkdirSync(dirname(path), { recursive: true });
    writeFileSync(path, "unexpected");
    try {
      expect(() => verifyDesktopDistribution(dist)).toThrow(/Unexpected desktop distribution file/);
    } finally { unlinkSync(path); }
  },
);

it.each([
  "packs/starlight-neko/pet-pack.json", "packs/starlight-neko/assets/idle.webm", "packs/starlight-neko/assets/waiting.webp",
  "packs/taro-dragon/pet-pack.json", "packs/momo-monkey/assets.manifest.json",
  "packs/taro-dragon/assets/working.webm", "packs/momo-monkey/assets/wave.webp",
  "variants/starlight.png", "variants/monkey.png", "variants/dragon.png",
])("拒绝缺失或等长替换的 %s", name => {
  const path = join(dist, name);
  const before = readFileSync(path);
  try {
    unlinkSync(path);
    expect(() => verifyDesktopDistribution(dist)).toThrow(/ENOENT/);
    const damaged = Buffer.from(before);
    damaged[0] ^= 1;
    writeFileSync(path, damaged);
    expect(() => verifyDesktopDistribution(dist)).toThrow(/Unapproved built-in asset/);
  } finally { writeFileSync(path, before); }
});
