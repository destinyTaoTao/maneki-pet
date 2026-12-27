import { createHash } from "node:crypto";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { emitBuiltinAssets } from "./lib/builtin-packs.mjs";
import { makeAtlas } from "./lib/native-atlas.mjs";

const root = fileURLToPath(new URL("../", import.meta.url));
const out = join(root, "native", "target");
const folder = join(out, "atlas");
mkdirSync(folder, { recursive: true });
const index = {};
emitBuiltinAssets(join(root, "public", "packs"), (name, bytes) => {
  if (!name.endsWith(".webm")) return;
  const match = /^packs\/([a-z-]+)\/assets\/([a-z-]+)\.webm$/.exec(name);
  if (!match) throw new Error("Unexpected built-in clip");
  const [, character, clip] = match;
  const { png, frames } = makeAtlas(bytes);
  const sha256 = createHash("sha256").update(png).digest("hex");
  writeFileSync(join(folder, character + "." + clip + ".png"), png);
  (index[character] ??= {})[clip] = { frames, bytes: png.length, sha256 };
  if (clip === "idle") console.log("Preparing", character);
});
if (Object.keys(index).length !== 3 || Object.values(index).some(pack => Object.keys(pack).length !== 27)) {
  throw new Error("Expected the complete approved native roster");
}
writeFileSync(join(out, "native-index.json"), JSON.stringify(index));
console.log("Prepared 81 native clips");
