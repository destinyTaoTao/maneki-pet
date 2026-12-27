import { createHash } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { emitBuiltinAssets } from "./lib/builtin-packs.mjs";
import { packVp9 } from "./lib/native-vp9.mjs";
import { verifyNativeFiles } from "./lib/native-files.mjs";
import { makeAtlas } from "./lib/native-atlas.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const out = join(root, "native", "target");
const vp9 = process.argv.includes("--vp9");
const folder = join(out, vp9 ? "vp9" : "atlas");
mkdirSync(folder, { recursive: true });
const index = {};
emitBuiltinAssets(join(root, "public", "packs"), (name, bytes) => {
  if (!name.endsWith(".webm")) return;
  const match = /^packs\/([a-z-]+)\/assets\/([a-z-]+)\.webm$/.exec(name);
  if (!match) throw new Error("Unexpected built-in clip");
  const [, character, clip] = match;
  const data = vp9 ? packVp9(bytes) : makeAtlas(bytes);
  const body = vp9 ? data.bytes : data.png;
  const sha256 = createHash("sha256").update(body).digest("hex");
  writeFileSync(join(folder, character + "." + clip + (vp9 ? ".vp9" : ".png")), body);
  (index[character] ??= {})[clip] = { frames: data.frames, bytes: body.length, sha256 };
  if (clip === "idle") console.log("Preparing", character);
});
if (Object.keys(index).length !== 3 || Object.values(index).some(pack => Object.keys(pack).length !== 27)) {
  throw new Error("Expected the complete approved native roster");
}
if (vp9) verifyNativeFiles(folder, index);
writeFileSync(join(out, vp9 ? "vp9-index.json" : "native-index.json"), JSON.stringify(index));
console.log("Prepared 81 native clips");
