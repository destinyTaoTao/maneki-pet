import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmdirSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { afterEach, expect, it } from "vitest";
import { startRuntime } from "@maneki-pet/runtime";
import { clientCredential } from "@maneki-pet/runtime/client-management";
import { directHandler } from "../src/direct-hooks.js";
import { writeSetupFile } from "../src/setup-config.js";
import { mapCursorHook } from "../src/hooks.js";

const exec = promisify(execFile);
const cli = resolve(import.meta.dirname, "../dist/main.js");
const windows = process.platform === "win32";
const cleanups: Array<() => void | Promise<void>> = [];
afterEach(async () => {
  while (cleanups.length) await cleanups.pop()?.();
});

async function fixture() {
  const home = mkdtempSync(join(tmpdir(), windows ? "maneki Cursor 测试 & ' $home-" : "maneki Cursor 测试 & $home-"));
  cleanups.push(() => rm(home, { recursive: true, force: true, maxRetries: 3 }));
  const configDir = join(home, "runtime");
  const hooksDir = join(home, ".cursor");
  const settings = join(hooksDir, "hooks.json");
  const env = { ...process.env, USERPROFILE: home, HOME: home, MANEKI_CONFIG_DIR: configDir };
  // 调用任何 setup 前，确认该进程会落到测试用户目录。
  expect((await exec(process.execPath, ["-p", "require('node:os').homedir()"], { env })).stdout.trim()).toBe(home);
  const setup = (...args: string[]) => exec(process.execPath, [cli, "setup", "cursor", ...args], { env, cwd: home });
  const check = async () => JSON.parse((await setup("--check", "--json")).stdout);
  const start = async () => {
    const runtime = await startRuntime({ configDir, port: 0 });
    cleanups.push(() => runtime.stop());
    Object.assign(env, { MANEKI_RUNTIME_PORT: String(runtime.port), MANEKI_RUNTIME_URL: "http://127.0.0.1:" + runtime.port });
    return runtime;
  };
  return { home, configDir, hooksDir, settings, env, setup, check, start };
}

it("中文目录发生设置写入冲突时保留并发内容并清除自己的暂存文件", async () => {
  const { hooksDir, settings } = await fixture();
  mkdirSync(hooksDir, { recursive: true });
  writeFileSync(settings, "other");
  expect(() => writeSetupFile(settings, Buffer.from("original"), "new")).toThrow("配置已被其他程序更新");
  expect(readFileSync(settings, "utf8")).toBe("other");
  expect(readdirSync(hooksDir)).toEqual(["hooks.json"]);
});

it("中文配置目录复用已有配对时清除残留凭证临时文件，清理异常也要释放锁", async () => {
  const { configDir, start } = await fixture();
  const runtime = await start();
  const credential = (allowPair: boolean) => clientCredential(configDir, runtime.port, "desktop-client", "fixture", "observe", allowPair);
  const { clientId } = await credential(true);
  const pending = join(configDir, "desktop-client.json.pending");
  writeFileSync(pending, "interrupted");
  expect((await credential(false)).clientId).toBe(clientId);
  expect(readdirSync(configDir)).not.toContain("desktop-client.json.pending");
  mkdirSync(pending);
  await expect(credential(false)).rejects.toThrow("invalid_config");
  expect(readdirSync(configDir)).toContain("desktop-client.json.pending");
  rmdirSync(pending);
  expect((await credential(false)).clientId).toBe(clientId);
});

it("Cursor 只认会话 ID、唯一工作区和确切的工具或结束事件", () => {
  const raw = {
    hook_event_name: "stop", conversation_id: "chat-1", generation_id: "PRIVATE", session_id: "PRIVATE",
    user_email: "PRIVATE", transcript_path: "PRIVATE", workspace_roots: ["/c:/PRIVATE/项目/示例"], cwd: "C:/PRIVATE",
  };
  for (const [status, phase] of Object.entries({ completed: "completed", aborted: "cancelled", error: "failed" })) {
    const event = mapCursorHook({ ...raw, status }, 123);
    expect(event).toMatchObject({ host: "cursor", sessionId: "chat-1", observedAt: 123, phase, projectName: "示例" });
    expect(JSON.stringify(event)).not.toContain("PRIVATE");
  }
  for (const change of [
    { conversation_id: undefined }, { conversation_id: "invalid/id" }, { conversation_id: "" },
    { conversation_id: "x".repeat(161) }, { subagent_id: "child" }, { parent_conversation_id: "other" },
    { hook_event_name: "beforeSubmitPrompt" }, { hook_event_name: "sessionStart" }, { hook_event_name: "Stop" },
    { hook_event_name: "preToolUse" }, { status: "failed" }, { status: undefined },
  ]) {
    expect(mapCursorHook({ ...raw, status: "completed", ...change })).toBeNull();
  }
  for (const workspace_roots of [undefined, [], ["relative"], ["C:/root/../other"], ["C:/"], ["/one", "/two"], [42]]) {
    expect(mapCursorHook({ ...raw, workspace_roots, hook_event_name: "postToolUse" }))
      .toMatchObject({ phase: "working", projectName: "Cursor 工作区" });
  }
});

it("Cursor 用实际命令管道上报，不泄露工具内容，离线与异常输入仍返回空 JSON", async () => {
  const { home, configDir, hooksDir, settings, env, setup, check, start } = await fixture();
  expect(await check()).toMatchObject({ configured: false, installedEvents: 0, totalEvents: 2, mode: null });
  expect(readdirSync(home)).toEqual([]);
  const runtime = await start();
  await setup();
  const tokenFile = join(configDir, "clients", "cursor-watchdog.json");
  expect(JSON.parse(readFileSync(tokenFile, "utf8")).scopes).toEqual(["observe"]);
  const config = JSON.parse(readFileSync(settings, "utf8"));
  expect(config.version).toBe(1);
  expect(Object.keys(config.hooks)).toEqual(["postToolUse", "stop"]);
  const quote = (text: string) => "'" + text.replaceAll("'", "''") + "'";
  const expected = (windows ? "& " : "") + quote(process.execPath) + " " + quote(cli)
    + " hook cursor --token-file " + quote(tokenFile) + " --maneki-managed";
  const send = async (event: string, extra: Record<string, unknown> = {}, input?: string) => {
    const [handler] = config.hooks[event];
    expect(handler).toEqual({ type: "command", command: expected, timeout: 2, failClosed: false });
    const shell = windows ? join(process.env.SystemRoot!, "System32/WindowsPowerShell/v1.0/powershell.exe") : "/bin/sh";
    const args = windows ? ["-NoProfile", "-NonInteractive", "-Command", "[Console]::In.ReadToEnd() | " + handler.command]
      : ["-c", handler.command];
    const child = exec(shell, args, { env, cwd: hooksDir, timeout: 5000, windowsHide: true });
    child.child.stdin!.end(input ?? JSON.stringify({
      hook_event_name: event, conversation_id: "chat", generation_id: "gen-1", workspace_roots: ["/c:/PRIVATE/work/app"],
      cwd: "C:/PRIVATE/tools", user_email: "PRIVATE", transcript_path: "PRIVATE", prompt: "PRIVATE",
      tool_name: "PRIVATE", tool_input: { command: "PRIVATE" }, tool_output: "PRIVATE", ...extra,
    }));
    const { stdout, stderr } = await child;
    expect(stdout.trim()).toBe("{}");
    expect(stderr).toBe("");
  };
  const rows = () => runtime.observations.snapshot().flatMap(source => source.sessions);
  await send("postToolUse");
  expect(rows()).toMatchObject([{
    host: "cursor", sessionId: "chat", projectName: "app", projectParent: "work", sequence: 1, phase: "working",
  }]);
  expect(JSON.stringify(rows())).not.toContain("PRIVATE");
  await send("stop", { status: "error", generation_id: "gen-2", workspace_roots: ["/one", "/two"] });
  expect(rows()).toMatchObject([{ sessionId: "chat", phase: "failed", sequence: 2, projectName: "Cursor 工作区" }]);
  expect(rows()[0]).not.toHaveProperty("projectParent");
  await send("stop", { status: "completed", conversation_id: "" });
  await send("stop", {}, "PRIVATE");
  expect(rows()).toMatchObject([{ phase: "failed", sequence: 2 }]);
  expect((await check()).lastDrop.reason).toBe("invalid_input");
  await runtime.stop();
  await send("postToolUse");
  expect((await check()).lastDrop.reason).toBe("report_failed");
  await setup("--uninstall");
  expect(JSON.parse(readFileSync(settings, "utf8"))).toEqual({ version: 1, hooks: {} });
  expect(JSON.parse(readFileSync(tokenFile, "utf8")).scopes).toEqual(["observe"]);
}, 25_000);

it("Cursor 保留其他处理器及备份，识别旧路径、重复或失效的托管命令，支持原位修复和移除", async () => {
  const { hooksDir, settings, setup, check, start } = await fixture();
  mkdirSync(hooksDir);
  const user = { type: "prompt", prompt: "user" };
  const original = JSON.stringify({ version: 1, other: true, hooks: { stop: [user], preToolUse: [user] } });
  writeFileSync(settings, original);
  await start();
  await setup();
  const installed = readFileSync(settings, "utf8");
  await setup();
  expect(readFileSync(settings, "utf8")).toBe(installed);
  const backups = readdirSync(hooksDir).filter(name => name.endsWith(".bak"));
  expect(backups).toHaveLength(1);
  expect(readFileSync(join(hooksDir, backups[0]!), "utf8")).toBe(original);
  const config = JSON.parse(installed);
  const managed = config.hooks.stop[1];
  const userHooks = [
    { ...managed, command: managed.command.replace("cursor-watchdog.json", "custom.json") },
    { ...managed, command: managed.command.replace(" --maneki-managed", "") },
    { ...managed, command: "echo " + managed.command },
    { ...managed, command: managed.command + " --other" },
  ];
  config.hooks.stop = [user, { ...managed, timeout: 99 }, ...userHooks, managed];
  config.hooks.postToolUse[0].command = managed.command.replace("main.js", "old/main.js");
  writeFileSync(settings, JSON.stringify(config));
  expect(await check()).toMatchObject({ configured: false, installedEvents: 0, mode: null, staleManaged: true });
  await setup();
  const repaired = await check();
  expect(repaired).toMatchObject({ configured: true, installedEvents: 2, mode: "command" });
  expect(repaired).not.toHaveProperty("staleManaged");
  expect(JSON.parse(readFileSync(settings, "utf8")).hooks.stop).toEqual([user, managed, ...userHooks]);
  await setup("--uninstall");
  expect(JSON.parse(readFileSync(settings, "utf8"))).toEqual({
    version: 1, other: true, hooks: { stop: [user, ...userHooks], preToolUse: [user] },
  });
  expect(await check()).toMatchObject({ configured: false, installedEvents: 0, mode: null });
}, 15_000);

it("Cursor 遇到未知格式时不配对、不修改文件、不回显原文", async () => {
  const { hooksDir, settings, setup, check, home } = await fixture();
  mkdirSync(hooksDir);
  for (const original of ["PRIVATE", '{"version":2}', '{"version":1,"hooks":{"stop":"PRIVATE"}}']) {
    writeFileSync(settings, original);
    await expect(check()).rejects.toMatchObject({ stdout: "", stderr: expect.not.stringContaining("PRIVATE") });
    await expect(setup()).rejects.toMatchObject({ stdout: "", stderr: expect.not.stringContaining("PRIVATE") });
    expect(readFileSync(settings, "utf8")).toBe(original);
  }
  expect(readdirSync(home)).toEqual([".cursor"]);
  expect(readdirSync(hooksDir)).toEqual(["hooks.json"]);
}, 15_000);

it("Cursor 不生成可中断 PowerShell 字面量的路径，支持离线移除旧安装版的命令", async () => {
  const { home, hooksDir, settings, setup, check } = await fixture();
  const token = join(home, "clients", "cursor-watchdog.json");
  for (const entry of ["relative", join(home, "a\nb"), join(home, "a\u2019b")]) {
    expect(() => directHandler("cursor", entry, token)).toThrow("路径");
  }
  mkdirSync(hooksDir);
  const old = {
    type: "command",
    command: (windows ? "& " : "") + "'C:/旧 目录/maneki-runtime.exe' 'C:/旧 目录/maneki-cli-bundle.mjs'"
      + " hook cursor --token-file 'C:/旧 目录/clients/cursor-watchdog.json' --maneki-managed",
    timeout: 2, failClosed: false,
  };
  const hooks = { postToolUse: [old], stop: [old] };
  writeFileSync(settings, JSON.stringify({ version: 1, hooks }));
  // 非 Windows 下 Windows 盘符不是本机绝对路径，不应当识别并移除。
  if (windows) {
    expect(await check()).toMatchObject({ configured: false, installedEvents: 0, staleManaged: true });
  }
  await setup("--uninstall");
  expect(JSON.parse(readFileSync(settings, "utf8"))).toEqual({ version: 1, hooks: windows ? {} : hooks });
  expect(readdirSync(home)).toEqual([".cursor"]);
});
