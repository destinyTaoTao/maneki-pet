import { createHash } from "node:crypto";
import { execFileSync, spawnSync } from "node:child_process";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { pnpmInvocation } from "./lib/pnpm-invocation.mjs";
import { verifyNativePayload } from "../apps/desktop/scripts/lib/native-files.mjs";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const read = (path) => JSON.parse(readFileSync(join(root, path), "utf8"));
const hash = (path) =>
  createHash("sha256").update(readFileSync(path)).digest("hex");
export async function releaseInputs() {
  const { verifyBuiltinPacks } = await import(
    "../apps/desktop/scripts/lib/builtin-packs.mjs"
  );
  const tauri = read("apps/desktop/src-tauri/tauri.conf.json"),
    desktop = read("apps/desktop/package.json"),
    runtime = read("packages/runtime/package.json"),
    plugin = read("apps/dsh-plugin/package.json");
  const version = tauri.version;
  if (
    desktop.version !== version ||
    runtime.version !== version ||
    !readFileSync(
      join(root, "apps/desktop/native/Cargo.toml"),
      "utf8",
    ).includes(`version = "${version}"`) ||
    !readFileSync(
      join(root, "apps/desktop/src-tauri/Cargo.toml"),
      "utf8",
    ).includes(`version = "${version}"`) ||
    !readFileSync(
      join(root, "packages/runtime/src/release-version.ts"),
      "utf8",
    ).includes(`"${version}"`)
  )
    throw new Error("Release versions disagree");
  if (
    desktop.devDependencies["@tauri-apps/cli"] !== "2.12.4" ||
    read("apps/desktop/node_modules/@tauri-apps/cli/package.json").version !==
      "2.12.4"
  )
    throw new Error(
      "Review the pinned NSIS template before changing Tauri CLI",
    );
  verifyBuiltinPacks(join(root, "apps/desktop/public/packs"));
  return { version, pluginVersion: plugin.version };
}
async function main() {
  const flags = process.argv.slice(2);
  const dogfood = flags.length === 1 && flags[0] === "--dogfood";
  if (flags.length && !dogfood) throw new Error("Usage: pnpm release:windows [--dogfood]");
  if (
    process.platform !== "win32" ||
    process.arch !== "x64" ||
    process.version !== "v24.12.0"
  )
    throw new Error("Release requires Windows x64 / Node 24.12.0");
  const run = (args) => {
    const [command, commandArgs] = pnpmInvocation("release:windows", args);
    return execFileSync(command, commandArgs, {
      cwd: root,
      stdio: "inherit",
      windowsHide: true,
    });
  };
  const getSourceCommit = () => execFileSync("git", ["rev-parse", "HEAD"], {
    cwd: root,
    encoding: "utf8",
    windowsHide: true,
  }).trim();
  const sourceCommit = getSourceCommit();
  run(["-r", "build"]);
  const { version, pluginVersion } = await releaseInputs();
  const label = dogfood ? `-dogfood-${sourceCommit.slice(0, 7)}` : "";
  const destination = join(root, "dist/releases", `maneki-${version}-windows-x64${label}`);
  if (existsSync(destination)) throw new Error("Release directory already exists; move it aside before rebuilding");
  run(["-r", "test"]);
  run(["-r", "typecheck"]);
  run([
    "--filter",
    "@maneki-pet/desktop",
    "tauri",
    "build",
    "--bundles",
    "nsis",
  ]);
  const { verifyDesktopDistribution } = await import("../apps/desktop/scripts/lib/builtin-packs.mjs");
  verifyDesktopDistribution(join(root, "apps/desktop/dist"));
  const base = join(root, "apps/desktop/src-tauri");
  const copies = {
    ...read("apps/desktop/src-tauri/tauri.conf.json").bundle.resources,
    ...read("apps/desktop/src-tauri/tauri.windows.conf.json").bundle.resources,
  };
  const hashes = Object.fromEntries(Object.entries(copies)
    .filter(([, target]) => target !== "vp9/")
    .map(([source, target]) => [target, hash(join(base, source))]));
  hashes["maneki-runtime.exe"] = hash(join(base, "binaries/maneki-runtime-x86_64-pc-windows-msvc.exe"));
  verifyNativePayload(
    join(base, "target/release"),
    read("apps/desktop/native/target/vp9-index.json"),
    hashes,
  );
  if (getSourceCommit() !== sourceCommit) throw new Error("Source commit changed during build");
  mkdirSync(dirname(destination), { recursive: true });
  mkdirSync(destination);
  const bundle = join(
    root,
    "apps/desktop/src-tauri/target/release/bundle/nsis",
    `Maneki_${version}_x64-setup.exe`,
  );
  copyFileSync(bundle, join(destination, `Maneki_${version}_x64-setup.exe`));
  run([
    "--filter",
    "@maneki-pet/dsh-plugin",
    "pack",
    "--pack-destination",
    destination,
  ]);
  if (
    !existsSync(join(destination, `maneki-pet-dsh-plugin-${pluginVersion}.tgz`))
  )
    throw new Error("Missing dsh plugin archive");
  copyFileSync(
    join(root, "docs/install-windows.md"),
    join(destination, "INSTALL.zh-CN.md"),
  );
  mkdirSync(join(destination, "docs"), { recursive: true });
  copyFileSync(
    join(root, "docs/install-windows.md"),
    join(destination, "docs/install-windows.md"),
  );
  copyFileSync(join(root, "LICENSE"), join(destination, "LICENSE.txt"));
  copyFileSync(
    join(root, "apps/desktop/src-tauri/installer/TAURI-LICENSE-MIT"),
    join(destination, "TAURI-LICENSE-MIT.txt"),
  );
  const diff = spawnSync("git", ["diff", "--quiet", "HEAD", "--"], {
    cwd: root,
    windowsHide: true,
  });
  if (diff.status !== 0 && diff.status !== 1)
    throw new Error("Cannot establish release source state");
  const dirty = diff.status === 1;
  const walk = (relative = "") =>
    readdirSync(join(destination, relative), { withFileTypes: true }).flatMap(
      (entry) =>
        entry.isDirectory()
          ? walk(join(relative, entry.name))
          : [join(relative, entry.name)],
    );
  const files = walk()
    .sort()
    .map((name) => ({
      name: name.replaceAll("\\", "/"),
      bytes: statSync(join(destination, name)).size,
      sha256: hash(join(destination, name)),
    }));
  writeFileSync(
    join(destination, "release.json"),
    JSON.stringify(
      {
        schemaVersion: 1,
        version,
        platform: "windows-x64",
        sourceCommit,
        dirty,
        pluginVersion,
        nodeVersion: process.version,
        files,
        manualAcceptance:
          "See INSTALL.zh-CN.md; no real cloud/device authorization performed",
      },
      null,
      2,
    ),
  );
  writeFileSync(
    join(destination, "SHA256SUMS.txt"),
    [
      ...files,
      { name: "release.json", sha256: hash(join(destination, "release.json")) },
    ]
      .map((f) => `${f.sha256}  ${f.name}`)
      .join("\n") + "\n",
  );
  console.log(`Preview delivery ready: ${destination}`);
}
if (
  process.argv[1] &&
  resolve(process.argv[1]) === fileURLToPath(import.meta.url)
)
  main().catch((error) => {
    console.error(error.message);
    process.exitCode = 1;
  });
