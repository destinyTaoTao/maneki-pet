import { createHash } from "node:crypto";
import { lstatSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";

export function verifyNativePayload(root, index, copies) {
  verifyNativeFiles(join(root, "vp9"), index);
  for (const [path, sha256] of Object.entries(copies)) {
    const file = join(root, path);
    if (!lstatSync(file).isFile() ||
        createHash("sha256").update(readFileSync(file)).digest("hex") !== sha256) {
      throw Error("Native resource mismatch: " + path);
    }
  }
}

export function verifyNativeFiles(root, index) {
  const names = ["starlight-neko","momo-monkey","taro-dragon"];
  if (Object.keys(index).length !== names.length || !names.every(name => Object.keys(index[name] ?? {}).length === 27)) {
    throw Error("Unexpected native roster");
  }
  if (!lstatSync(root).isDirectory() || readdirSync(root).length!==81) throw Error("Unexpected native asset count");
  for (const name of names) {
    for (const [clip,spec] of Object.entries(index[name])) {
      if (!/^[a-z-]+$/.test(clip)) throw Error("Invalid clip name");
      const file=join(root,name+"."+clip+".vp9");
      const info=lstatSync(file);
      if (!info.isFile() || info.size>20*1024*1024 || info.size!==spec.bytes ||
          createHash("sha256").update(readFileSync(file)).digest("hex")!==spec.sha256) {
        throw Error("Native clip mismatch: "+name+"."+clip);
      }
    }
  }
}
