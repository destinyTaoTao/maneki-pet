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

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const read = (path) => JSON.parse(readFileSync(join(root, path), "utf8"));
const hash = (path) =>
  createHash("sha256").update(readFileSync(path)).digest("hex");
export async function releaseInputs() {
  const { validatePetPack } = await import("../packages/core/dist/index.js");
  const { verifyPackOnDisk } = await import(
    "../apps/desktop/scripts/lib/pack-fs.mjs"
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
  const packRoot = join(root, "apps/desktop/public/packs/xiaozhao-default");
  const descriptorHash = hash(join(packRoot, "pet-pack.json"));
  const manifestHash = hash(join(packRoot, "assets.manifest.json"));
  const fallbackHash = hash(join(root, "apps/desktop/public/fallback.png"));
  const approved = ["1.1.0", "2.0.0"].some((assetVersion) => {
    const delivery = read(`apps/desktop/recipes/orange-catgirl-delivery-v${assetVersion}.json`);
    return descriptorHash === delivery.packDescriptorSha256 &&
      manifestHash === delivery.assetsManifestSha256 && fallbackHash === delivery.fallbackSha256;
  });
  if (!approved)
    throw new Error(
      "Approved default pack is required; development placeholders cannot ship",
    );
  for (const id of read("apps/desktop/config/builtin-packs.json")) {
    const path = join(root, "apps/desktop/public/packs", id),
      pack = JSON.parse(readFileSync(join(path, "pet-pack.json"), "utf8")),
      manifest = JSON.parse(
        readFileSync(join(path, "assets.manifest.json"), "utf8"),
      );
    const checked = validatePetPack(pack, manifest);
    if (!checked.success) throw new Error(`Invalid built-in pack: ${id}`);
    const errors = verifyPackOnDisk(
      path,
      checked.value.pack,
      checked.value.manifest,
    );
    if (errors.length)
      throw new Error(`Invalid built-in media ${id}: ${errors.join("; ")}`);
  }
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
