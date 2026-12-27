/**
 * 打包 Runtime 供 Tauri 安装器分发（M2 出口项：安装包无须用户另装 Node）：
 * 1. esbuild 分别打包 Runtime 与统一客户端 CLI
 * 2. 把 Node 运行时本身复制为带 target triple 的 sidecar 二进制
 * 产物进入 src-tauri 的 externalBin / resources 位置，随安装器分发；
 * 均为可重建产物，不入库（.gitignore）。
 */
import { build } from "esbuild";
import {
  copyFileSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  existsSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import process from "node:process";
import "./build-instance-lock.mjs";

const runtimeRoot = dirname(dirname(fileURLToPath(import.meta.url)));
const desktopTauri = join(
  runtimeRoot,
  "..",
  "..",
  "apps",
  "desktop",
  "src-tauri",
);

if (
  process.platform !== "win32" ||
  process.arch !== "x64" ||
  process.version !== "v24.12.0"
)
  throw new Error(
    "Windows preview packaging requires Node 24.12.0 x64; TypeScript-only builds are unaffected.",
  );
const triple = "x86_64-pc-windows-msvc";
// 布局测试独占空目录，不允许与 NSIS 构建同时写入桌面资源。
let output = desktopTauri;
if (process.argv.length > 2) {
  if (process.argv.length !== 4 || process.argv[2] !== "--test-layout" || !process.argv[3]) {
    throw new Error("Expected --test-layout <empty directory>");
  }
  output = resolve(process.argv[3]);
  if (readdirSync(output).length) throw new Error("Test layout must be empty");
}
const resourcesDir = join(output, "resources");
const binariesDir = join(output, "binaries");

mkdirSync(resourcesDir, { recursive: true });
mkdirSync(binariesDir, { recursive: true });
copyFileSync(join(runtimeRoot, "native/instance-lock/maneki-instance-lock.node"), join(resourcesDir, "maneki-instance-lock.node"));

const buildOptions = {
  absWorkingDir: runtimeRoot,
  bundle: true,
  platform: "node",
  format: "esm",
  target: "node22",
  external: ["node:*"],
  legalComments: "none",
  logLevel: "info",
  metafile: true,
};
const runtime = await build({
  ...buildOptions,
  entryPoints: [join(runtimeRoot, "src", "cli.ts")],
  outfile: join(resourcesDir, "maneki-runtime-bundle.js"),
});
const cliSource = join(runtimeRoot, "..", "cli", "src");
const nativeHost = await build({
  ...buildOptions,
  entryPoints: [join(desktopTauri, "..", "native", "host-entry.mjs")],
  outfile: join(resourcesDir, "maneki-native-host.mjs"),
  minify: true,
  keepNames: true,
});
const cli = await build({
  ...buildOptions,
  entryPoints: {
    "maneki-cli-bundle": join(cliSource, "main.ts"),
    "maneki-cli-commands": join(cliSource, "maneki-cli-commands.mts"),
  },
  external: [...buildOptions.external, "./maneki-cli-commands.mjs"],
  outdir: resourcesDir,
  outExtension: { ".js": ".mjs" },
  banner: { js: 'import { createRequire as bundleCreateRequire } from "node:module"; const require = bundleCreateRequire(import.meta.url);' },
});

// 一旦打包器把动态导入内联，Hook 每次启动又得解析设置和 MCP 的依赖。
const entry = Object.entries(cli.metafile.outputs).find(([path]) => path.endsWith("/maneki-cli-bundle.mjs"))?.[1];
if (!entry?.imports.some((item) => item.kind === "dynamic-import" && item.external && item.path === "./maneki-cli-commands.mjs") ||
    Object.keys(entry.inputs).some((path) => /\/cli\/src\/(setup|mcp)\.ts$/.test(path))) {
  throw new Error("Installed hooks must start without loading CLI setup or MCP");
}

const licenses = join(resourcesDir, "licenses");
mkdirSync(licenses, { recursive: true });
copyFileSync(
  join(runtimeRoot, "notices/Node-v24.12.0-LICENSE"),
  join(licenses, "Node-LICENSE.txt"),
);
const roots = new Set();
for (const input of Object.keys({ ...runtime.metafile.inputs, ...nativeHost.metafile.inputs, ...cli.metafile.inputs })) {
  let candidate = dirname(resolve(runtimeRoot, input));
  if (!candidate.includes("node_modules")) continue;
  while (dirname(candidate) !== candidate) {
    const metadata = join(candidate, "package.json");
    if (
      existsSync(metadata) &&
      JSON.parse(readFileSync(metadata, "utf8")).name
    ) {
      roots.add(candidate);
      break;
    }
    candidate = dirname(candidate);
  }
}
const notices = [...roots].sort().map((root) => {
  const pkg = JSON.parse(readFileSync(join(root, "package.json"), "utf8"));
  const files = readdirSync(root).filter((name) =>
    /^(LICENSE|LICENCE|COPYING|NOTICE)([.\-_]|$)/i.test(name),
  );
  if (!files.length)
    throw new Error(`Missing redistribution notice for ${pkg.name}`);
  return `\n===== ${pkg.name}@${pkg.version} (${pkg.license ?? "see notice"}) =====\n${files.map((name) => readFileSync(join(root, name), "utf8")).join("\n")}`;
});
writeFileSync(join(licenses, "Runtime-THIRD-PARTY.txt"), notices.join("\n") + "\n" + readFileSync(join(runtimeRoot, "notices/Instance-lock-THIRD-PARTY.txt"), "utf8"));

copyFileSync(
  process.execPath,
  join(binariesDir, `maneki-runtime-${triple}.exe`),
);
console.log(
  `runtime and CLI bundles ready: resources/maneki-runtime-bundle.js, resources/maneki-cli-{bundle,commands}.mjs, binaries/maneki-runtime-${triple}.exe (node ${process.version})`,
);
