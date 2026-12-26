import { execFile } from "node:child_process";
import { createHash } from "node:crypto";
import { EventEmitter, on } from "node:events";
import { existsSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { afterEach, expect, it, vi } from "vitest";
import { startRuntime } from "@maneki-pet/runtime";
import { ManekiClientError } from "@maneki-pet/sdk";
import { reportHookSession } from "../src/hooks.js";
import { openCodePlugin } from "../src/opencode-plugin.js";

const exec = promisify(execFile);
const cli = resolve(import.meta.dirname, "../dist/main.js");
const cleanups: Array<() => void | Promise<void>> = [];
afterEach(async () => {
  while (cleanups.length) await cleanups.pop()?.();
});

function fixture() {
  const home = mkdtempSync(join(tmpdir(), "maneki opencode & 测试-"));
  cleanups.push(() => rm(home, { recursive: true, force: true, maxRetries: 3 }));
  const configDir = join(home, "runtime");
  const dir = join(home, "opencode");
  const plugins = join(dir, "plugins");
  const file = join(plugins, "maneki-watchdog.js");
  const token = join(configDir, "clients", "opencode-watchdog.json");
  const env = { ...process.env, MANEKI_CONFIG_DIR: configDir, OPENCODE_CONFIG_DIR: dir, MANEKI_RUNTIME_PORT: "18100" };
  const setup = (...args: string[]) => exec(process.execPath, [cli, "setup", "opencode", ...args], { env });
  const check = async () => JSON.parse((await setup("--check", "--json")).stdout);
  const start = async () => {
    const runtime = await startRuntime({ configDir, port: 0 });
    cleanups.push(() => runtime.stop());
    env.MANEKI_RUNTIME_PORT = String(runtime.port);
    return runtime;
  };
  return { home, plugins, file, token, env, setup, check, start };
}

it("只在用户目录安装插件，保留修改过的文件，升级及移除时均备份且保留凭证", async () => {
  const { home, plugins, file, token, env, setup, check, start } = fixture();
  const empty = { configured: false, installedEvents: 0, totalEvents: 1, legacyPreToolUse: false, lastDrop: null, mode: null };
  expect(await check()).toEqual(empty);
  expect(readdirSync(home)).toEqual([]);
  const runtime = await start();
  await setup();
  const installed = readFileSync(file, "utf8");
  const credential = JSON.parse(readFileSync(token, "utf8"));
  expect(credential.scopes).toEqual(["observe"]);
  expect(installed).not.toContain(credential.token);
  expect(installed).toBe(openCodePlugin(process.execPath, cli, token, runtime.port));
  expect(await check()).toEqual({ ...empty, configured: true, installedEvents: 1, mode: "plugin" });
  await setup();
  expect(readdirSync(plugins)).toEqual(["maneki-watchdog.js"]);
  const changed = installed + "\n// PRIVATE\n";
  writeFileSync(file, changed);
  for (const args of [[], ["--uninstall"], ["--check", "--json"]]) {
    await expect(setup(...args)).rejects.toMatchObject({ stdout: "", stderr: expect.not.stringContaining("PRIVATE") });
    expect(readFileSync(file, "utf8")).toBe(changed);
  }
  const stale = openCodePlugin(process.execPath, join(home, "old", "main.js"), token, runtime.port);
  writeFileSync(file, stale);
  expect(await check()).toEqual({ ...empty, staleManaged: true, mode: "plugin" });
  await setup();
  expect(readFileSync(file, "utf8")).toBe(installed);
  await setup("--uninstall");
  expect(existsSync(file)).toBe(false);
  expect(readdirSync(plugins).every(item => item.endsWith(".bak"))).toBe(true);
  expect(new Set(readdirSync(plugins).map(item => readFileSync(join(plugins, item), "utf8")))).toEqual(new Set([installed, stale]));
  expect(existsSync(token)).toBe(true);
  expect(await check()).toEqual(empty);
  env.OPENCODE_CONFIG_DIR = "relative";
  await expect(setup()).rejects.toThrow("绝对路径");
}, 20_000);

it("可从原样 v1 备份升级或移除，拒绝变化过的旧模板", async () => {
  const { file, plugins, token, setup, check, start } = fixture();
  const runtime = await start();
  // 固定升级前的整个文件，防止修改新模板时一并放宽旧文件的识别。
  expect(createHash("sha256").update(openCodePlugin("node", "cli", "token", 1234, 1)).digest("hex"))
    .toBe("9891a9ab14fbc27927465ac672dcfcce43466d3fedfd8df9b6e4af7d4db31f3e");
  const legacy = openCodePlugin(process.execPath, cli, token, runtime.port, 1);
  await setup();
  expect(readFileSync(file, "utf8")).not.toBe(legacy);
  writeFileSync(file, legacy + "// 本机修改");
  await expect(setup()).rejects.toThrow("已被修改");
  await expect(setup("--uninstall")).rejects.toThrow("已被修改");
  expect(readFileSync(file, "utf8")).toBe(legacy + "// 本机修改");
  writeFileSync(file, legacy);
  expect(await check()).toMatchObject({ configured: false, staleManaged: true });
  await setup();
  expect(readFileSync(file, "utf8")).toBe(openCodePlugin(process.execPath, cli, token, runtime.port));
  const backup = readdirSync(plugins).filter(name => name.endsWith(".bak"));
  expect(backup).toHaveLength(1);
  expect(readFileSync(join(plugins, backup[0]!), "utf8")).toBe(legacy);
  writeFileSync(file, legacy);
  await setup("--uninstall");
  expect(existsSync(file)).toBe(false);
  expect(existsSync(token)).toBe(true);
}, 16_000);

it("同名项目只带有效直接父目录，忽略根目录、过长或含点的路径与共享服务进程", async () => {
  const { home, file, setup, start } = fixture();
  const runtime = await start();
  await setup();
  const { default: plugin } = await import("data:text/javascript;base64," + readFileSync(file).toString("base64"));
  const cases: [string, string | undefined][] = [
    [join(home, "甲组", "sample"), "甲组"], [join(home, "乙组", "sample"), "乙组"],
    [resolve(home, "/sample"), undefined], [join(home, "a".repeat(65), "sample"), undefined],
    [home + "/PRIVATE/../hidden/sample", undefined],
  ];
  if (process.platform === "win32") cases.push(
    [String.raw`\\server\share\sample`, undefined],
    [String.raw`\\?\C:\hidden\sample`, undefined],
  );
  for (const [i, [directory, parent]] of cases.entries()) {
    const location = { directory };
    const sessionID = "ses_parent_" + i;
    const events = new EventEmitter();
    async function* subscribe({ signal }: { signal: AbortSignal }) {
      for await (const [event] of on(events, "status", { signal })) yield event;
    }
    const stop = plugin.setup({ app: { version: "2.5.1" }, location, event: { subscribe },
      session: { get: async () => ({ id: sessionID, location }) } });
    cleanups.push(stop);
    events.emit("status", { type: "session.execution.started", created: Date.now(),
      durable: { aggregateID: sessionID, seq: 1 }, data: { sessionID } });
    const row = () => runtime.observations.snapshot().flatMap(source => source.sessions).find(x => x.sessionId === sessionID);
    await vi.waitFor(() => expect(row()).toBeDefined(), { timeout: 2500 });
    expect(row()?.projectName).toBe("sample");
    expect(row()?.projectParent).toBe(parent);
    expect(row()?.focusHint).toBeUndefined();
    expect(JSON.stringify(row())).not.toContain("PRIVATE");
    stop();
  }
}, 20_000);

it("内部命令复核父目录，兼容没有目录提示的 v1 事件", async () => {
  const { token, setup, start } = fixture();
  const runtime = await start();
  await setup();
  const emit = (projectParent?: unknown) => new Promise<void>((done, fail) => {
    const child = execFile(process.execPath, [cli, "opencode-event", token, String(runtime.port)],
      { windowsHide: true, timeout: 3500 }, (error, stdout, stderr) => {
        if (error || stdout || stderr) fail(error ?? Error("OpenCode 观察命令应静默"));
        else done();
      });
    child.stdin!.end(JSON.stringify({
      sessionId: "ses_input", projectName: "source", projectParent, phase: "working", observedAt: Date.now(),
    }));
  });
  const sessions = () => runtime.observations.snapshot().flatMap(source => source.sessions);
  for (const value of ["D:/PRIVATE", "..", "a\nb", 2]) await emit(value);
  expect(sessions()).toEqual([]);
  await emit();
  expect(sessions()).toMatchObject([{ sessionId: "ses_input", sequence: 1 }]);
  expect(sessions()[0]?.projectParent).toBeUndefined();
  await emit("backend");
  expect(sessions()).toMatchObject([{ sessionId: "ses_input", sequence: 2, projectParent: "backend" }]);
}, 15_000);

it("旧 Runtime 拒绝 OpenCode 的父目录时只重发一次原事件", async () => {
  const event = {
    host: "opencode", sessionId: "ses_legacy", projectName: "source", phase: "completed", observedAt: 100,
  } as const;
  const reportSession = vi.fn().mockRejectedValueOnce(new ManekiClientError("unknown field", 400)).mockResolvedValue({});
  await reportHookSession({ reportSession }, { ...event, projectParent: "backend" }, undefined);
  expect(reportSession.mock.calls.map(([body]) => body)).toEqual([{ ...event, projectParent: "backend" }, event]);
});

it("运行生成的插件，按位置过滤、会话去重，单次失败不阻塞后续阶段，卸载取消订阅与查询", async () => {
  const { home, file, setup, start } = fixture();
  const runtime = await start();
  await setup();
  const { default: plugin } = await import("data:text/javascript;base64," + readFileSync(file).toString("base64"));
  const location = { directory: join(home, "sample"), workspaceID: "ws-a" };
  const other = { ...location, workspaceID: "ws-b" };
  const make = (type: string, seq: number, sessionID = "ses_fixture") => ({
    type, created: Date.now(), durable: { aggregateID: sessionID, seq, version: 1 },
    data: { sessionID, text: "PRIVATE", error: "PRIVATE" },
  });
  const started = "session.execution.started";
  const working = "session.step.first-token";
  let pendingSignal: AbortSignal | undefined;
  let timeoutSignal: AbortSignal | undefined;
  const get = vi.fn(async ({ sessionID }: { sessionID: string }, { signal }: { signal: AbortSignal }) => {
    if (sessionID === "ses_timeout") {
      timeoutSignal = signal;
      return new Promise(() => {});
    }
    if (sessionID === "ses_slow") {
      pendingSignal = signal;
      return new Promise(() => {});
    }
    if (sessionID === "ses_broken") throw new Error("unavailable");
    if (sessionID === "ses_wrong") return { id: "ses_other", location };
    if (sessionID === "ses_foreign") return { id: sessionID, location: other };
    if (sessionID === "ses_child") return { id: sessionID, location, parentID: "ses_parent" };
    return { id: sessionID, location };
  });
  let subscription: AbortSignal | undefined;
  const subscribe = vi.fn(async function* ({ signal }: { signal: AbortSignal }) {
    subscription = signal;
    yield { ...make(started, 1, "ses_other"), location: other };
    yield make(started, 1, "ses_timeout");
    yield make(started, 1, "ses_broken");
    yield make(started, 1, "ses_child");
    yield { ...make(working, 2, "ses_child"), location };
    yield { ...make(working, 1, "ses_foreign"), location };
    yield make(started, 1, "ses_wrong");
    yield make(started, 1);
    yield make(working, 2);
    yield make(working, 3);
    yield make(started, 1);
    yield make("permission.asked", 4);
    yield make("session.execution.succeeded", 5);
    yield { ...make("session.execution.interrupted", 1, "ses_cancel"), location };
    yield { ...make("session.execution.failed", 1, "ses_failed"), location };
    // 宿主每一步都可能发出首 token；等待中的工作事件不能淹没先前的终态。
    for (let seq = 1; seq <= 40; seq++) yield make(working, seq, "ses_busy");
    yield make("session.execution.succeeded", 41, "ses_busy");
    yield make(started, 6, "ses_slow");
    await new Promise<void>(resolve => signal.addEventListener("abort", () => resolve(), { once: true }));
  });
  const ctx = { app: { version: "2.5.1" }, location, event: { subscribe }, session: { get } };
  expect(plugin.setup({ ...ctx, app: { version: "1.18.29" } })).toBeUndefined();
  expect(subscribe).not.toHaveBeenCalled();
  const stop = plugin.setup(ctx);
  cleanups.push(stop);
  await vi.waitFor(() => expect(pendingSignal).toBeDefined(), { timeout: 5000 });
  expect(timeoutSignal?.aborted).toBe(true);
  expect(pendingSignal?.aborted).toBe(false);
  stop();
  expect(subscription?.aborted).toBe(true);
  expect(pendingSignal?.aborted).toBe(true);
  const rows = runtime.observations.snapshot().flatMap(source => source.sessions);
  expect(rows.map(row => [row.sessionId, row.phase, row.sequence])).toEqual([
    ["ses_fixture", "completed", 3], ["ses_cancel", "cancelled", 1], ["ses_failed", "failed", 1],
    ["ses_busy", "completed", 2],
  ]);
  expect(rows.every(row => row.host === "opencode" && row.projectName === "sample")).toBe(true);
  expect(JSON.stringify(rows)).not.toContain("PRIVATE");
  expect(get.mock.calls.map(([query]) => query.sessionID)).not.toContain("ses_other");
  expect(get.mock.calls.filter(([query]) => query.sessionID === "ses_busy")).toHaveLength(2);
}, 12_000);

it("短间隔工作事件跨过上一次上报后 60 秒才续期", async () => {
  const { home, file, setup, start } = fixture();
  const runtime = await start();
  await setup();
  const { default: plugin } = await import("data:text/javascript;base64," + readFileSync(file).toString("base64"));
  const location = { directory: join(home, "sample") };
  const events = new EventEmitter();
  async function* subscribe({ signal }: { signal: AbortSignal }) {
    for await (const [event] of on(events, "status", { signal })) yield event;
  }
  const sessionID = "ses_renew";
  const get = vi.fn(async () => ({ id: sessionID, location }));
  cleanups.push(plugin.setup({ app: { version: "2.5.1" }, location, event: { subscribe }, session: { get } }));
  const startTime = Date.now() - 70_000;
  for (const [seq, offset] of [0, 20_000, 40_000, 59_999, 60_000, 65_000].entries()) {
    events.emit("status", { type: "session.step.first-token", created: startTime + offset,
      durable: { aggregateID: sessionID, seq }, data: { sessionID } });
    // 等上一条进入处理，单独验证去重窗口，避免同一批待发事件预先合并。
    await vi.waitFor(() => expect(get).toHaveBeenCalledTimes(seq + 1), { timeout: 2500 });
  }
  expect(runtime.observations.snapshot().flatMap(source => source.sessions)).toMatchObject([
    { sessionId: sessionID, phase: "working", sequence: 2, observedAt: startTime + 60_000 },
  ]);
}, 12_000);
