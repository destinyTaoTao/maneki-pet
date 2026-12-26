import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { afterEach, expect, it } from "vitest";
import { startRuntime } from "@maneki-pet/runtime";
import { mapCopilotHook } from "../src/hooks.js";

const exec = promisify(execFile);
const cli = resolve(import.meta.dirname, "../dist/main.js");
const cleanups: Array<() => void | Promise<void>> = [];
afterEach(async () => {
  while (cleanups.length) await cleanups.pop()?.();
});

function fixture() {
  const home = mkdtempSync(join(tmpdir(), "maneki copilot & 测试-"));
  cleanups.push(() => rm(home, { recursive: true, force: true, maxRetries: 3 }));
  const configDir = join(home, "runtime");
  const hooksDir = join(home, "hooks");
  const settings = join(hooksDir, "maneki.json");
  const env = { ...process.env, COPILOT_HOME: home, MANEKI_CONFIG_DIR: configDir };
  const setup = (...args: string[]) => exec(process.execPath, [cli, "setup", "copilot-cli", ...args], { env });
  const check = async () => JSON.parse((await setup("--check", "--json")).stdout);
  return { home, configDir, hooksDir, settings, env, setup, check };
}

it("Copilot CLI 只映射主代理事件，按宿主时间上报，不猜测关闭原因或待答状态", () => {
  const input = {
    session_id: "fixture", cwd: "C:/projects/sample", timestamp: new Date(1000).toISOString(),
    hook_event_name: "SessionEnd", prompt: "PRIVATE", transcript_path: "PRIVATE", tool_output: "PRIVATE",
  };
  for (const [reason, phase] of Object.entries({
    complete: "completed", error: "failed", timeout: "failed", abort: "cancelled", user_exit: "cancelled",
  })) {
    const event = mapCopilotHook({ ...input, reason }, 1100);
    expect(event).toMatchObject({ host: "copilot-cli", phase, sessionId: "fixture", projectName: "sample", observedAt: 1000 });
    expect(event?.eventKind).toBe(phase === "cancelled" ? "session_ended" : undefined);
    expect(JSON.stringify(event)).not.toContain("PRIVATE");
  }
  expect(mapCopilotHook(input)).toBeNull();
  for (const invalid of [
    { session_id: "bad/id" }, { session_id: "" }, { timestamp: "1000" }, { timestamp: new Date(2000).toISOString() },
    { agent_id: "child" }, { parent_agent_id: "root" }, { agent_type: "task" },
    { hook_event_name: "Notification", notification_type: "permission_prompt" }, { hook_event_name: "SubagentStop" },
  ]) {
    expect(mapCopilotHook({ ...input, hook_event_name: "PostToolUse", ...invalid }, 1100)).toBeNull();
  }
});

it("Copilot CLI 使用独立凭证、绝对路径与参数，按实际配置上报，移除后保留有效空配置", async () => {
  const { home, configDir, settings, env, setup, check } = fixture();
  expect(await check()).toEqual({
    configured: false, installedEvents: 0, totalEvents: 4, mode: null, legacyPreToolUse: false, lastDrop: null,
  });
  expect(readdirSync(home)).toEqual([]);
  const runtime = await startRuntime({ configDir, port: 0 });
  cleanups.push(() => runtime.stop());
  Object.assign(env, { MANEKI_RUNTIME_PORT: String(runtime.port), MANEKI_RUNTIME_URL: `http://127.0.0.1:${runtime.port}` });
  await setup();
  const tokenFile = join(configDir, "clients", "copilot-cli-watchdog.json");
  expect(JSON.parse(readFileSync(tokenFile, "utf8")).scopes).toEqual(["observe"]);
  const config = JSON.parse(readFileSync(settings, "utf8"));
  expect(config.version).toBe(1);
  expect(Object.keys(config.hooks)).toEqual(["UserPromptSubmit", "PostToolUse", "Stop", "SessionEnd"]);
  expect(await check()).toMatchObject({ configured: true, installedEvents: 4, mode: "command" });
  const send = async (event: string, extra: Record<string, unknown> = {}) => {
    const [handler] = config.hooks[event];
    expect(handler).toEqual({
      type: "command", exec: process.execPath, timeoutSec: 2,
      args: [cli, "hook", "copilot-cli", "--token-file", tokenFile, "--maneki-managed"],
    });
    const call = exec(handler.exec, handler.args, { env, timeout: 5000 });
    call.child.stdin!.end(JSON.stringify({
      hook_event_name: event, session_id: "fixture", cwd: "C:/PRIVATE/projects/sample", timestamp: new Date().toISOString(),
      prompt: "PRIVATE", transcript_path: "PRIVATE", tool_name: "PRIVATE", tool_response: { text: "PRIVATE" }, ...extra,
    }));
    expect(await call).toEqual({ stdout: "", stderr: "" });
    const sessions = runtime.observations.snapshot().flatMap(source => source.sessions);
    expect(sessions).toHaveLength(1);
    expect(sessions[0]).toMatchObject({ host: "copilot-cli", sessionId: "fixture", projectName: "sample", projectParent: "projects" });
    expect(JSON.stringify(sessions)).not.toContain("PRIVATE");
    return sessions[0]!;
  };
  expect((await send("UserPromptSubmit")).phase).toBe("thinking");
  const working = await send("PostToolUse");
  expect(working.phase).toBe("working");
  expect(await send("Stop", { agent_id: "child" })).toEqual(working);
  const done = await send("Stop");
  expect(done.phase).toBe("completed");
  expect(await send("PostToolUse", { timestamp: new Date(working.observedAt).toISOString() })).toEqual(done);
  expect(await send("SessionEnd", { reason: "user_exit" })).toEqual(done);
  await setup("--uninstall");
  expect(JSON.parse(readFileSync(settings, "utf8"))).toEqual({ version: 1, hooks: {} });
  expect(await check()).toMatchObject({ configured: false, installedEvents: 0, mode: null });
  expect(JSON.parse(readFileSync(tokenFile, "utf8")).scopes).toEqual(["observe"]);
}, 20_000);

it("Copilot CLI 原位修复重复与过期命令，保留其他处理器、独立配置和备份", async () => {
  const { configDir, hooksDir, settings, env, setup, check } = fixture();
  mkdirSync(hooksDir);
  const other = { type: "command", command: "echo existing" };
  const original = JSON.stringify({ version: 1, hooks: { Stop: [other], sessionStart: [other] } });
  writeFileSync(settings, original);
  writeFileSync(join(hooksDir, "user.json"), original);
  const runtime = await startRuntime({ configDir, port: 0 });
  cleanups.push(() => runtime.stop());
  Object.assign(env, { MANEKI_RUNTIME_PORT: String(runtime.port) });
  await setup();
  const installed = readFileSync(settings, "utf8");
  await setup();
  expect(readFileSync(settings, "utf8")).toBe(installed);
  const backups = readdirSync(hooksDir).filter(file => file.endsWith(".bak"));
  expect(backups).toHaveLength(1);
  expect(readFileSync(join(hooksDir, backups[0]!), "utf8")).toBe(original);
  const { hooks } = JSON.parse(installed);
  const managed = hooks.Stop[1];
  const unmarked = { ...managed, args: managed.args.slice(0, -1) };
  hooks.Stop = [other, { ...managed, timeoutSec: 90 }, unmarked, managed];
  hooks.PostToolUse[0].timeoutSec = 90;
  writeFileSync(settings, JSON.stringify({ version: 1, hooks }));
  expect(await check()).toMatchObject({ configured: false, installedEvents: 2, mode: null, staleManaged: true });
  await setup();
  expect(JSON.parse(readFileSync(settings, "utf8")).hooks.Stop).toEqual([other, managed, unmarked]);
  const repaired = await check();
  expect(repaired).toMatchObject({ configured: true, installedEvents: 4, mode: "command" });
  expect(repaired).not.toHaveProperty("staleManaged");
  await setup("--uninstall");
  expect(JSON.parse(readFileSync(settings, "utf8"))).toEqual({
    version: 1, hooks: { Stop: [other, unmarked], sessionStart: [other] },
  });
  expect(readFileSync(join(hooksDir, "user.json"), "utf8")).toBe(original);
}, 20_000);

it("Copilot CLI 旧安装路径的四项命令均已失效时，依然可以检查和移除，无需配对", async () => {
  const { home, hooksDir, settings, setup, check } = fixture();
  mkdirSync(hooksDir);
  const old = {
    type: "command", exec: join(home, "old", "maneki-runtime.exe"), timeoutSec: 2,
    args: [join(home, "old", "maneki-cli-bundle.mjs"), "hook", "copilot-cli",
      "--token-file", join(home, "clients", "copilot-cli-watchdog.json"), "--maneki-managed"],
  };
  const hooks = { UserPromptSubmit: [old], PostToolUse: [old], Stop: [old], SessionEnd: [old] };
  const original = JSON.stringify({ version: 1, hooks });
  writeFileSync(settings, original);
  expect(await check()).toEqual({
    configured: false, installedEvents: 0, totalEvents: 4, mode: null,
    legacyPreToolUse: false, lastDrop: null, staleManaged: true,
  });
  expect(readFileSync(settings, "utf8")).toBe(original);
  await setup("--uninstall");
  expect(JSON.parse(readFileSync(settings, "utf8"))).toEqual({ version: 1, hooks: {} });
  expect(await check()).not.toHaveProperty("staleManaged");
  expect(readdirSync(home)).toEqual(["hooks"]);
});

it("Copilot CLI 对相对目录和未知格式拒绝写入，诊断不回显宿主数据", async () => {
  const { env, hooksDir, settings, setup, check } = fixture();
  mkdirSync(hooksDir);
  for (const original of ['{"version":2,"hooks":{}}', '{"version":1,"hooks":{"Stop":"PRIVATE"}}', 'PRIVATE']) {
    writeFileSync(settings, original);
    await expect(check()).rejects.toMatchObject({ stdout: "", stderr: expect.not.stringContaining("PRIVATE") });
    await expect(setup()).rejects.toMatchObject({ stdout: "", stderr: expect.not.stringContaining("PRIVATE") });
    expect(readFileSync(settings, "utf8")).toBe(original);
  }
  env.COPILOT_HOME = "relative";
  await expect(setup()).rejects.toThrow("COPILOT_HOME");
  expect(readdirSync(hooksDir)).toEqual(["maneki.json"]);
}, 15_000);
