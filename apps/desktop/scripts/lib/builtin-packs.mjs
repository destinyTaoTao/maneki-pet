// 发布用的角色、头像和清单需要一起晋升。构建绝不从 public 自动更新批准指纹。
import { createHash } from "node:crypto";
import { lstatSync, readFileSync, readdirSync } from "node:fs";
import { dirname, join } from "node:path";
import { validatePetPack } from "@maneki-pet/core";
import packIds from "../../config/builtin-packs.json" with { type: "json" };
import optionalIds from "../../config/optional-packs.json" with { type: "json" };
import { readPackFile, verifyPackOnDisk } from "./pack-fs.mjs";
import { assertPackNotRetired } from "./pack-preparation.mjs";
import { verifyMedia } from "./verify-media.mjs";

function requireDirectory(path) {
  const entry = lstatSync(path);
  if (entry.isSymbolicLink() || !entry.isDirectory()) throw new Error("Expected a real directory: " + path);
}

function approvedFile(path, expectedHash, maxBytes = 1024 * 1024) {
  const bytes = readPackFile(path, maxBytes);
  if (createHash("sha256").update(bytes).digest("hex") !== expectedHash) {
    throw new Error("Unapproved built-in asset: " + path);
  }
  return bytes;
}

function* approvedPacks(packsRoot) {
  const delivery = JSON.parse(readFileSync(new URL("../../recipes/animals-delivery-v3.json", import.meta.url), "utf8"));
  if (packIds.length !== 3 || optionalIds.length || delivery.length !== packIds.length ||
      delivery.some(({ id }, index) => id !== packIds[index])) {
    throw new Error("Built-in roster does not match the approved three required characters");
  }
  const variants = join(dirname(packsRoot), "variants");
  requireDirectory(packsRoot);
  requireDirectory(variants);
  for (const { id, avatar, packDescriptorSha256, assetsManifestSha256, avatarSha256 } of delivery) {
    const root = join(packsRoot, id);
    requireDirectory(root);
    requireDirectory(join(root, "assets"));
    const descriptor = approvedFile(join(root, "pet-pack.json"), packDescriptorSha256);
    const listing = approvedFile(join(root, "assets.manifest.json"), assetsManifestSha256);
    const pack = JSON.parse(descriptor.toString("utf8"));
    const manifest = JSON.parse(listing.toString("utf8"));
    assertPackNotRetired(pack);
    const result = validatePetPack(pack, manifest);
    if (!result.success || pack.id !== id) throw new Error("Invalid built-in pack: " + id);
    const avatarPath = join(variants, avatar);
    const image = approvedFile(avatarPath, avatarSha256);
    yield { id, root, pack, manifest, descriptor, listing, avatar, avatarPath, image };
  }
}

/** 预构建、测试及 Windows 发布完整检查目录、内容、格式和可解码性。 */
export function verifyBuiltinPacks(packsRoot) {
  for (const { id, root, pack, manifest, avatarPath } of approvedPacks(packsRoot)) {
    const errors = verifyPackOnDisk(root, pack, manifest);
    if (errors.length) throw new Error(id + ": " + errors.join("; "));
    verifyMedia(avatarPath, [{ renderer: "spritesheet", mimeType: "image/png",
      frameCount: 1, frameWidth: 320, frameHeight: 320 }]);
  }
}

/** Vite 只分发清单和头像。两次校验之间即使源文件被换掉，也不能让未核验的字节进入安装包。 */
export function emitBuiltinAssets(packsRoot, emit) {
  for (const { id, root, manifest, descriptor, listing, avatar, image } of approvedPacks(packsRoot)) {
    const prefix = "packs/" + id + "/";
    emit(prefix + "pet-pack.json", descriptor);
    emit(prefix + "assets.manifest.json", listing);
    emit("variants/" + avatar, image);
    for (const entry of manifest.files) {
      const bytes = approvedFile(join(root, entry.path), entry.sha256, entry.bytes);
      if (bytes.length !== entry.bytes) throw new Error("Built-in asset size mismatch: " + entry.path);
      emit(prefix + entry.path, bytes);
    }
  }
}

/** 在 Windows 发行前复核实际嵌入的文件集合，拒绝旧包、旧头像和残留占位图。 */
export function verifyDesktopDistribution(dist) {
  const expected = new Set(["index.html", "assistant.html"]);
  emitBuiltinAssets(join(dist, "packs"), (name) => expected.add(name));
  function checkDirectory(directory, prefix) {
    for (const entry of readdirSync(directory, { withFileTypes: true })) {
      const name = prefix + entry.name;
      if (entry.isDirectory() && !entry.isSymbolicLink()) {
        checkDirectory(join(directory, entry.name), name + "/");
      } else if (!entry.isFile() || (!expected.delete(name) && !/^assets\/[^/]+\.(js|css)$/.test(name))) {
        throw new Error("Unexpected desktop distribution file: " + name);
      }
    }
  }
  checkDirectory(dist, "");
  if (expected.size) throw new Error("Missing desktop files: " + [...expected].join(", "));
}
