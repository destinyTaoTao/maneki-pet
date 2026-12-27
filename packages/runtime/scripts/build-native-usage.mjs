// 为原生预览复用现有 Node / esbuild 工具链，不改变安装版 Runtime 产物。
import { build } from "esbuild";
import { copyFileSync, mkdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

if (process.platform !== "win32" || process.arch !== "x64" || process.version !== "v24.12.0") {
  throw new Error("Windows native trial packaging requires Node 24.12.0 x64");
}
const desktop = fileURLToPath(new URL("../../../apps/desktop/", import.meta.url));
const native = join(desktop, "native");
const dir = join(native, "target", "resources");
mkdirSync(dir, { recursive: true });
const result = await build({
  entryPoints: [join(native, "usage-entry.mjs")],
  target: "node24",
  format: "esm",
  platform: "node",
  bundle: true,
  metafile: true,
  outfile: join(dir, "usage.mjs"),
});
if (Object.keys(result.metafile.inputs).some(file => /(^|[\\/])node_modules[\\/]/.test(file))) {
  throw new Error("Native menu reader should only contain workspace code and Node builtins");
}
copyFileSync(process.execPath, join(dir, "maneki-runtime.exe"));
copyFileSync(fileURLToPath(new URL("../notices/Node-v24.12.0-LICENSE", import.meta.url)), join(dir, "Node-LICENSE.txt"));
