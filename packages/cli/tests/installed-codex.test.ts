import { execFile } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { expect, it } from "vitest";
import { directCodexHook } from "../src/invocation.js";

const executable = "C:\\Apps\\Maneki\\maneki-runtime.exe";
const entry = "C:\\Apps\\Maneki\\resources\\maneki-cli-bundle.mjs";
const credential = "D:\\Test_1.0\\clients\\codex-watchdog.json";
const command = executable + ' "C:/Apps/Maneki/resources/maneki-cli-bundle.mjs" hook codex --token-file "D:/Test_1.0/clients/codex-watchdog.json" --maneki-managed';

it("Codex 仅对规范的安装路径和专用凭证生成无需内层解释器的命令", () => {
  expect(directCodexHook(executable, entry, credential)).toBe(command);
  for (const path of ["安装目录", "App Data", "A&B", "x!y", "x%y", "x^y", "x(y)", "..", "a.", "a\\..\\b"]) {
    expect(directCodexHook(executable.replace("Apps", path), entry.replace("Apps", path), credential)).toBeUndefined();
    expect(directCodexHook(executable, entry, credential.replace("Test_1.0", path))).toBeUndefined();
  }
  expect(directCodexHook(executable, entry.replace("Apps", "Other"), credential)).toBeUndefined();
  expect(directCodexHook(executable, entry, credential.replace("clients", "other"))).toBeUndefined();
  expect(directCodexHook(executable, entry, credential.replace("codex", "bot"))).toBeUndefined();
  expect(directCodexHook("maneki-runtime.exe", entry, credential)).toBeUndefined();
  expect(directCodexHook(executable, entry, credential.slice(3))).toBeUndefined();
});

it("Codex 能检查和移除新旧托管命令，保留顺序、相似命令和额外参数", async () => {
  const dir = mkdtempSync(join(tmpdir(), "maneki-codex-installed-"));
  try {
    const path = join(dir, "hooks.json");
    const cli = resolve(import.meta.dirname, "../dist/main.js");
    const setup = (...args: string[]) => promisify(execFile)(process.execPath, [cli, "setup", "codex", ...args], {
      env: { ...process.env, CODEX_HOME: dir, MANEKI_CONFIG_DIR: join(dir, "runtime") },
    });
    const managed = { type: "command", command };
    const legacy = { type: "command", command: 'C:\\Windows\\System32\\cmd.exe /d /c call "C:/Apps/Maneki/maneki-runtime.exe"' + command.slice(executable.length) };
    const others = [
      { ...managed, command: command.replace(":/Apps/", ":/Other/") },
      { ...managed, command: command.replace("/clients/", "/else/") },
      { ...managed, command: command.replace("codex-watchdog", "claude-code-watchdog") },
      { ...managed, command: command.replace("--maneki", "--extra --maneki") },
      { ...managed, command: command + " --extra" },
      { ...managed, args: ["--extra"] },
      { ...managed, command: "echo " + command },
    ];
    const source = JSON.stringify({ hooks: { Stop: [{ hooks: [others[0], managed, ...others.slice(1)] }], Interrupt: [{ hooks: [legacy] }] } });
    writeFileSync(path, source);
    const status = async () => JSON.parse((await setup("--check", "--json")).stdout);
    expect(await status()).toMatchObject({ configured: false, installedEvents: 2 });
    expect(readFileSync(path, "utf8")).toBe(source);
    expect(readdirSync(dir)).toEqual(["hooks.json"]);
    await setup("--uninstall");
    expect(JSON.parse(readFileSync(path, "utf8"))).toEqual({ hooks: { Stop: [{ hooks: others }] } });
    expect(await status()).toMatchObject({ installedEvents: 0 });
    const backups = readdirSync(dir).filter((file) => file.endsWith(".bak"));
    expect(backups).toHaveLength(1);
    expect(readFileSync(join(dir, backups[0]!), "utf8")).toBe(source);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}, 10_000);
