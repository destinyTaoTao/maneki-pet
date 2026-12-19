// 构建期内置包校验：Schema/语义校验走 @maneki-pet/core，真实文件层校验走共享 pack-fs。
import { validatePetPack } from "@maneki-pet/core";
import { existsSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { readPackJson, verifyPackOnDisk } from "./lib/pack-fs.mjs";
import { assertPackNotRetired } from "./lib/pack-preparation.mjs";
import { verifyBuiltinPacks } from "./lib/builtin-packs.mjs";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const args = process.argv.slice(2);
const legacy = args[0] === "--legacy";
if (legacy) args.shift();
if (args.length !== 0 && (args.length !== 2 || args[0] !== "--packs-dir" || !args[1])) {
  throw new Error("Usage: node scripts/validate-packs.mjs [--legacy] [--packs-dir <dir>]");
}
const packsRoot = args.length ? resolve(args[1]) : join(root, "public", "packs");
if (legacy) {
  validateLegacyPacks(packsRoot);
} else {
  verifyBuiltinPacks(packsRoot);
  console.log("Validated the three built-in characters and their portraits");
}

function validateLegacyPacks(packsRoot) {
  const packIds = ["xiaozhao-default", "cloud-kitten", "xiaozhao-white", "xiaozhao-black", "mint-test"];
  const optionalPackIds = ["xiaozhao-white", "xiaozhao-black", "cloud-kitten"];
  let validated = 0;
  let skipped = 0;

  for (const packId of packIds) {
    const packRoot = resolve(packsRoot, packId);
    if (!existsSync(join(packRoot, "pet-pack.json")) || !existsSync(join(packRoot, "assets.manifest.json"))) {
      if (optionalPackIds.includes(packId)) {
        skipped += 1;
        continue;
      }
      throw new Error(`Missing prepared pack ${packId} in ${packsRoot}. Import the versioned asset directory with node scripts/install-pack.mjs <source-pack-dir> --packs-dir <dir>.`);
    }
    const pack = readPackJson(join(packRoot, "pet-pack.json"));
    assertPackNotRetired(pack);
    const manifest = readPackJson(join(packRoot, "assets.manifest.json"));
    const result = validatePetPack(pack, manifest);
    if (!result.success) {
      throw new Error(`${packId}: ${JSON.stringify(result.errors)}`);
    }
    if (result.value.pack.id !== packId) throw new Error(`Pack id must match directory ${packId}`);
    const errors = verifyPackOnDisk(packRoot, result.value.pack, result.value.manifest);
    if (errors.length > 0) {
      throw new Error(`${packId}: ${errors.join("; ")}`);
    }
    validated += 1;
  }

  console.log(`Validated ${validated} pet packs${skipped > 0 ? `; ${skipped} optional packs not imported` : ""}`);
}
