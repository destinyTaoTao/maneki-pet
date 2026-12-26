import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { expect, it } from "vitest";
import { startRuntime } from "@maneki-pet/runtime";
import { directCodexHook } from "../src/invocation.js";

const systemRoot = process.env.SystemRoot || "C:\\Windows";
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
      env: { ...process.env, SystemRoot: systemRoot, CODEX_HOME: dir, MANEKI_CONFIG_DIR: join(dir, "runtime") },
    });
    const managed = { type: "command", command };
    const legacy = { type: "command", command: systemRoot + '\\System32\\cmd.exe /d /c call "C:/Apps/Maneki/maneki-runtime.exe"' + command.slice(executable.length) };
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

it.each(["codex", "claude-code", "gemini-cli"])("只移除 %s 的完整旧命令，不按标记认领相似命令", async (host) => {
  const dir = mkdtempSync(join(tmpdir(), "maneki-owned-"));
  try {
    const root = host === "gemini-cli" ? join(dir, ".gemini") : dir;
    if (root !== dir) mkdirSync(root);
    const file = join(root, host === "codex" ? "hooks.json" : "settings.json");
    const event = host === "gemini-cli" ? "SessionEnd" : "Stop";
    const cli = resolve(import.meta.dirname, "../dist/main.js");
    const configDir = join(dir, "runtime");
    const env: NodeJS.ProcessEnv = {
      ...process.env, SystemRoot: systemRoot, CODEX_HOME: dir, CLAUDE_CONFIG_DIR: dir, GEMINI_CLI_HOME: dir, MANEKI_CONFIG_DIR: configDir,
    };
    const setup = (...args: string[]) => promisify(execFile)(process.execPath, [cli, "setup", host, ...args], {
      env,
    });
    const action = " hook " + host + " --token-file ";
    const suffix = " --maneki-managed";
    const token = "D:/Data/clients/" + host + "-watchdog.json";
    const args = action + '"' + token + '"' + suffix;
    const legacy = 'node "C:/old app/cli.js"' + action + '"C:/old/token.json"' + suffix;
    const bundled = 'cmd.exe /d /c call "C:/App/maneki-runtime.exe" "C:/App/resources/maneki-cli-bundle.mjs"' + args;
    const structured = { type: "command", command: executable, args: [entry, "hook", host, "--token-file", token, "--maneki-managed"] };
    const handler = (command: string) => ({ type: "command", command });
    const known = [
      handler(legacy), handler(bundled), handler(systemRoot.toLowerCase() + "\\System32\\" + bundled),
      handler("node '/opt/my cli/dist/main.js'" + action + "'/home/me/old.json'" + suffix),
      handler('node "D:/custom/bin/watch"' + args),
      ...(host === "claude-code" ? [structured] : []),
    ];
    const others = [
      handler(legacy.replace("C:/old app/cli.js", "C:/other.js")),
      handler(legacy.replace("C:/old app/cli.js", "./cli.js")),
      handler(legacy.replace("C:/old/token.json", "old/token.json")),
      handler(legacy.replace("C:/old/token.json", "D:/Data/clients/other-watchdog.json")),
      handler(legacy.replace("C:/old/token.json", "D:/Data/clients/arbitrary.json")),
      handler(legacy.replace("C:/old/token.json", "D:/Data/other-watchdog.json")),
      handler(legacy.replace("node ", "node --extra ")),
      handler(legacy.replace(" hook ", " --extra hook ")),
      handler(legacy.replace(suffix, " --extra" + suffix)),
      handler(bundled.replace(" hook ", " --extra hook ")),
      handler(systemRoot + "\\Other\\System32\\" + bundled),
      handler(systemRoot + "\\..\\NotWindows\\System32\\" + bundled),
      handler(bundled.replace("/resources/", "/other/")),
      handler(bundled.replace(token, "D:/Data/clients/other.json")),
      { ...handler(legacy), args: [] },
      { ...structured, args: [entry, "hook", host, "--token-file", "D:/Data/other.json", "--maneki-managed"] },
      ...(host === "claude-code" ? [] : [structured]),
    ];
    const config = (hooks: unknown[]) => ({ hooks: { [event]: [{ hooks }] } });
    const status = async () => JSON.parse((await setup("--check", "--json")).stdout);
    const onlyOther = JSON.stringify(config(others));
    writeFileSync(file, onlyOther);
    expect(await status()).toMatchObject({ configured: false, installedEvents: 0 });
    await setup("--uninstall");
    expect(readFileSync(file, "utf8")).toBe(onlyOther);
    const mixed = JSON.stringify(config([others[0], ...known, ...others.slice(1)]));
    writeFileSync(file, mixed);
    expect(await status()).toMatchObject({ installedEvents: 1 });
    await setup("--uninstall");
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual(config(others));

    writeFileSync(file, mixed);
    const runtime = await startRuntime({ configDir });
    try {
      env.MANEKI_RUNTIME_PORT = String(runtime.port);
      await setup();
      const updated = JSON.parse(readFileSync(file, "utf8")).hooks[event][0].hooks;
      expect(updated).toEqual([others[0], expect.objectContaining({ type: "command" }), ...others.slice(1)]);
      expect(updated[1].command).toContain("/clients/" + host + "-watchdog.json");
      await setup("--uninstall");
      expect(JSON.parse(readFileSync(file, "utf8"))).toEqual(config(others));
    } finally {
      await runtime.stop();
    }
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
}, 20_000);
