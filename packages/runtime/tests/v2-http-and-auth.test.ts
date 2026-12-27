import { mkdtempSync, rmSync } from "node:fs";
import { request } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { StartedRuntime } from "../src/index.js";
import { startFetchCompatibleRuntime } from "./fetch-compatible-runtime.js";
import type { ReadCodexUsage } from "../src/codex-usage.js";

const runtimes: StartedRuntime[] = [];
const dirs: string[] = [];

afterEach(async () => {
  for (const rt of runtimes.splice(0)) await rt.stop();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

async function makeRuntime(readCodexUsage?: ReadCodexUsage) {
  const dir = mkdtempSync(join(tmpdir(), "maneki-v2-api-"));
  dirs.push(dir);
  const rt = await startFetchCompatibleRuntime({
    configDir: dir,
    originAllowlist: ["http://tauri.localhost"],
    notifier: { notify: async () => ({ status: "accepted" }) },
    ...(readCodexUsage ? { readCodexUsage } : {}),
  });
  runtimes.push(rt);
  const base = `http://127.0.0.1:${rt.port}`;
  const pair = async (name: string, scopes: string) => {
    const res = await fetch(`${base}/v1/pair`, {
      method: "POST",
      headers: { authorization: `Bearer ${rt.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify({ name, scopes }),
    });
    expect(res.status).toBe(200);
    return (await res.json()) as { clientId: string; token: string };
  };
  return { rt, base, pair };
}

describe("Maneki v2 HTTP 鉴权、表达与守夜接口", () => {
  it("拒绝非法 Origin 与未鉴权访问，保护安装根身份不可被撤销", async () => {
    const { rt, base } = await makeRuntime();
    const badOrigin = await fetch(`${base}/v1/health`, { headers: { origin: "https://evil.example" } });
    expect(badOrigin.status).toBe(403);

    const noAuth = await fetch(`${base}/v1/briefing`);
    expect(noAuth.status).toBe(401);

    const revokeRoot = await fetch(`${base}/v1/clients/revoke`, {
      method: "POST",
      headers: { authorization: `Bearer ${rt.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify({ clientId: "root" }),
    });
    expect(revokeRoot.status).toBe(409);
  });

  it("守夜快照保留待答选择，与完整读取同权，无提醒、设置和个人记录", async () => {
    const { rt, base, pair } = await makeRuntime();
    const desktop = await pair("snapshot-desktop", "desktop");
    const assistant = await pair("snapshot-personal", "assistant");
    const observer = await pair("snapshot-external", "observe,express,briefing,remind");
    const get = (token: string, query = "?view=sessions") => fetch(base + "/v1/assistant/snapshot" + query, {
      headers: { authorization: "Bearer " + token },
    });
    expect((await get(observer.token)).status).toBe(403);
    expect((await get(observer.token, "?view=bad")).status).toBe(403);
    expect(await (await get(desktop.token)).json()).toEqual({ observations: [] });
    rt.assistant.createAgentReminder(observer.clientId, { requestId: "only-full", message: "只在完整快照展示", afterSeconds: 3600 });
    const event = await fetch(base + "/v1/observations/event", {
      method: "POST", headers: { authorization: "Bearer " + observer.token, "content-type": "application/json" },
      body: JSON.stringify({ host: "codex", sessionId: "same-thread", projectName: "demo", phase: "waiting_input" }),
    });
    expect(event.status).toBe(202);
    const full = await (await get(desktop.token, "")).json() as ReturnType<typeof rt.assistant.snapshot>;
    expect(full.reminders).toMatchObject([{ message: "只在完整快照展示" }]);
    expect(full.observations?.[0]?.sessions[0]?.selectionId).toEqual(expect.any(String));
    expect(full.observationReport?.host).toBe("codex");
    for (const token of [rt.rootToken, desktop.token, assistant.token]) {
      const result = await get(token);
      expect(result.status).toBe(200);
      expect(result.headers.get("cache-control")).toBe("no-store");
      expect(await result.json()).toEqual({ observations: full.observations, observationReport: full.observationReport });
    }
    for (const query of ["?view=", "?view=typo", "?view=sessions&view=sessions", "?extra=1&view=sessions"]) {
      expect((await get(desktop.token, query)).status).toBe(400);
    }
  });

  // 包括独立 Runtime 冷启动和多轮真实回环请求，不改动单次请求的超时与权限断言。
  it("4-scope 严格隔离：observe / express / briefing / remind 互不越权", { timeout: 15_000 }, async () => {
    const { rt, base, pair } = await makeRuntime();

    const watcher = await pair("claude-watcher", "observe");
    const bot = await pair("orca-bot", "express,briefing");

    // observe 上报成功但不能调 briefing / say / remind
    const report = await fetch(`${base}/v1/observations/event`, {
      method: "POST",
      headers: { authorization: `Bearer ${watcher.token}`, "content-type": "application/json" },
      body: JSON.stringify({ host: "claude-code", sessionId: "s1", projectName: "maneki-pet", phase: "waiting_input", focusHint: { app: "vscode", pid: 4321 } }),
    });
    expect(report.status).toBe(202);
    const receipt = await report.json();
    expect(receipt).not.toHaveProperty("session.focusHint");
    expect(receipt).not.toHaveProperty("session.focusPidAt");
    expect((await fetch(`${base}/v1/briefing`, { headers: { authorization: `Bearer ${watcher.token}` } })).status).toBe(403);
    expect(
      (await fetch(`${base}/v1/expressions/say`, {
        method: "POST",
        headers: { authorization: `Bearer ${watcher.token}`, "content-type": "application/json" },
        body: JSON.stringify({ text: "hello" }),
      })).status,
    ).toBe(403);

    // bot 读取简报看到 waiting_input，且能 say / play，但不能 observe 或 remind
    const briefingRes = await fetch(`${base}/v1/briefing`, { headers: { authorization: `Bearer ${bot.token}` } });
    expect(briefingRes.status).toBe(200);
    const briefing = (await briefingRes.json()) as { waiting: Array<{ host: string; projectName: string }> };
    expect(briefing.waiting[0]).toMatchObject({ host: "claude-code", projectName: "maneki-pet" });

    const ack = (token: string) => fetch(base + "/v1/observations/ack", {
      method: "POST", headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
      body: JSON.stringify({ clientId: watcher.clientId, sourceId: "hook-claude-code", host: "claude-code",
        sessionId: "s1", sequence: 1, selectionId: rt.observations.snapshot()[0]?.sessions[0]?.selectionId }),
    });
    expect((await ack(watcher.token)).status).toBe(403);
    expect((await ack(bot.token)).status).toBe(403);
    const desktop = await pair("desktop-panel", "desktop");
    const accepted = await ack(desktop.token);
    expect(accepted.status).toBe(200);
    expect(await accepted.json()).toEqual({ acknowledged: true });
    expect(rt.observations.snapshot()[0]?.sessions[0]).toMatchObject({ acknowledged: true, phase: "waiting_input" });

    // 仅表达/简报的凭证不能通过兼容快照入口伪造守夜进度。
    const rejectedSnapshot = await fetch(`${base}/v1/observations/sessions`, {
      method: "POST",
      headers: { authorization: `Bearer ${bot.token}`, "content-type": "application/json" },
      body: "{}",
    });
    expect(rejectedSnapshot.status).toBe(403);
    expect(rejectedSnapshot.headers.has("x-maneki-focus-hint")).toBe(false);
    expect(rejectedSnapshot.headers.has("x-maneki-wait-start")).toBe(false);
    const ready = await fetch(`${base}/v1/observations/sessions`, {
      method: "POST",
      headers: { authorization: `Bearer ${watcher.token}`, "content-type": "application/json" },
      body: JSON.stringify({ sourceId: "00000000-0000-4000-8000-000000000004", reportSequence: 1,
        profileId: "dsh", host: "dsh", sessions: [], connected: true, truncated: false }),
    });
    expect(ready.status).toBe(202);
    expect(ready.headers.get("x-maneki-focus-hint")).toBe("1");
    expect(ready.headers.get("x-maneki-wait-start")).toBe("1");

    // 勿扰期间 say 被抑制
    await fetch(`${base}/v1/dnd`, {
      method: "POST",
      headers: { authorization: `Bearer ${rt.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify({ enabled: true }),
    });
    const suppressed = await fetch(`${base}/v1/expressions/say`, {
      method: "POST",
      headers: { authorization: `Bearer ${bot.token}`, "content-type": "application/json" },
      body: JSON.stringify({ text: "打扰一下" }),
    });
    expect(await suppressed.json()).toEqual({ accepted: false, suppressed: "dnd" });

    // 撤销 watcher 后，其观察来源立刻清空
    const revoked = await fetch(`${base}/v1/clients/revoke`, {
      method: "POST",
      headers: { authorization: `Bearer ${rt.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify({ name: "claude-watcher" }),
    });
    expect(revoked.status).toBe(200);
    expect(rt.observations.snapshot()).toHaveLength(0);
  });
});

it("只有桌面权限可查订阅额度，GET 不启动采集且刷新结果不被 HTTP 缓存", async () => {
  let reads = 0;
  const windows = [{ durationMinutes: 300, usedPercent: 50, resetsAt: null }];
  const { rt, base } = await makeRuntime(async () => {
    reads++;
    return { plan: "Plus", windows };
  });
  const pair = async (name: string, scopes: string) => {
    const response = await fetch(base + "/v1/pair", {
      method: "POST",
      headers: { authorization: `Bearer ${rt.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify({ name, scopes }),
    });
    expect(response.status).toBe(200);
    return (await response.json() as { token: string }).token;
  };
  const desktop = await pair("usage-desktop", "desktop");
  const watcher = await pair("usage-watcher", "observe");
  const get = (token: string) => fetch(base + "/v1/usage/codex", { headers: { authorization: `Bearer ${token}` } });
  const refresh = (token: string) => fetch(base + "/v1/usage/codex/refresh", {
    method: "POST", headers: { authorization: `Bearer ${token}` },
  });
  expect((await fetch(base + "/v1/usage/codex")).status).toBe(401);
  expect((await get(watcher)).status).toBe(403);
  expect((await refresh(watcher)).status).toBe(403);
  const cached = await get(desktop);
  expect(cached.headers.get("cache-control")).toBe("no-store");
  expect(await cached.json()).toEqual({ status: "idle", snapshot: null });
  expect(reads).toBe(0);
  const refreshed = await refresh(desktop);
  expect(refreshed.headers.get("cache-control")).toBe("no-store");
  const ready = await refreshed.json();
  expect(ready).toEqual({ status: "ready", plan: "Plus", snapshot: { observedAt: expect.any(Number), windows } });
  expect(await (await get(desktop)).json()).toEqual(ready);
  expect(reads).toBe(1);
});

it("Claude Code 订阅额度按权限上报和读取，错误样本保留最近的有效读数", async () => {
  const { rt, base } = await makeRuntime();
  const pair = async (name: string, scopes: string) => {
    const response = await fetch(base + "/v1/pair", {
      method: "POST",
      headers: { authorization: `Bearer ${rt.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify({ name, scopes }),
    });
    expect(response.status).toBe(200);
    return await response.json() as { clientId: string; token: string };
  };
  const path = base + "/v1/usage/claude-code";
  const desktop = await pair("usage-desktop", "desktop");
  const reporter = await pair("claude-code-usage", "observe");
  const watchdog = await pair("codex-watchdog", "observe");
  const wrongScope = await pair("claude-code-usage", "express");
  const get = (token: string) => fetch(path, { headers: { authorization: `Bearer ${token}` } });
  const report = (token: string, input: object) => fetch(path + "/report", {
    method: "POST",
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
    body: JSON.stringify(input),
  });
  const windows = [
    { durationMinutes: 300, usedPercent: 92.5, resetsAt: 1_950_000_000_000 },
    { durationMinutes: 10_080, usedPercent: 51, resetsAt: null },
  ];
  const first = windows[0]!;

  expect((await fetch(path)).status).toBe(401);
  expect((await get(reporter.token)).status).toBe(403);
  expect((await report(desktop.token, { windows })).status).toBe(403);
  expect((await report(watchdog.token, { windows })).status).toBe(403);
  expect((await report(wrongScope.token, { windows })).status).toBe(403);
  const idle = await get(desktop.token);
  expect(idle.headers.get("cache-control")).toBe("no-store");
  expect(await idle.json()).toEqual({ status: "idle", snapshot: null });

  const before = Date.now();
  const accepted = await report(reporter.token, { windows });
  expect(accepted.status).toBe(202);
  expect(await accepted.json()).toEqual({ ok: true });
  const ready = await (await get(desktop.token)).json();
  expect(ready).toEqual({ status: "ready", snapshot: { observedAt: expect.any(Number), windows } });
  const { observedAt } = (ready as { snapshot: { observedAt: number } }).snapshot;
  expect(observedAt).toBeGreaterThanOrEqual(before);
  expect(observedAt).toBeLessThanOrEqual(Date.now());

  for (const invalid of [
    { windows: [] },
    { windows: [first, first] },
    { windows: [{ ...first, durationMinutes: 301 }] },
    { windows: [{ ...first, usedPercent: 100.01 }] },
    { windows: [{ ...first, resetsAt: -1 }] },
    { windows: [{ ...first, resetsAt: 8_640_000_000_000_001 }] },
    { windows: [{ ...first, hidden: "ignored host payload" }] },
    { windows, observedAt: before },
  ]) expect((await report(reporter.token, invalid)).status).toBe(400);

  expect(await (await get(desktop.token)).json()).toEqual(ready);
  expect((await report(reporter.token, { windows: [windows[1]] })).status).toBe(202);
  expect(await (await get(desktop.token)).json()).toMatchObject({ snapshot: { windows: [windows[1]] } });

  // 在已鉴权、请求体尚未到达的时点撤销，避免仅覆盖重试已撤凭证的路径。
  let markAuthenticated!: () => void;
  const authenticated = new Promise<void>(resolve => { markAuthenticated = resolve; });
  const findClient = rt.store.findClientByTokenHash.bind(rt.store);
  const authSpy = vi.spyOn(rt.store, "findClientByTokenHash").mockImplementation(hash => {
    const client = findClient(hash);
    if (client?.clientId === reporter.clientId) markAuthenticated();
    return client;
  });
  const body = JSON.stringify({ windows });
  const pending = request(path + "/report", { method: "POST", headers: {
    authorization: "Bearer " + reporter.token,
    "content-type": "application/json",
    "content-length": Buffer.byteLength(body),
  } });
  const pendingStatus = new Promise<number | undefined>(resolve => {
    pending.once("response", response => { response.resume(); resolve(response.statusCode); });
    pending.once("error", () => resolve(undefined));
  });
  try {
    pending.flushHeaders();
    await authenticated;
    const revoke = await fetch(base + "/v1/clients/revoke", {
      method: "POST",
      headers: { authorization: "Bearer " + desktop.token, "content-type": "application/json" },
      body: JSON.stringify({ clientId: reporter.clientId }),
    });
    expect(revoke.status).toBe(200);
    expect(await (await get(desktop.token)).json()).toEqual({ status: "idle", snapshot: null });
    pending.end(body);
    expect(await pendingStatus).toBe(401);
    expect((await report(reporter.token, { windows })).status).toBe(401);
    expect(await (await get(desktop.token)).json()).toEqual({ status: "idle", snapshot: null });
  } finally {
    pending.destroy();
    authSpy.mockRestore();
  }
});

it("仅桌面或管理员可撤销客户端，桌面只可撤销外部授权", async () => {
  const { rt, base } = await makeRuntime();
  const call = (token: string, path: string, body: object) => fetch(base + path, {
    method: "POST",
    headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
    body: JSON.stringify(body),
  });
  const pair = async (name: string, scopes: string) => {
    const response = await call(rt.rootToken, "/v1/pair", { name, scopes });
    expect(response.status).toBe(200);
    return await response.json() as { token: string; clientId: string };
  };
  const desktop = await pair("desktop-panel", "desktop,assistant,settings");
  const shell = await pair("desktop-shell", "express,notify,settings");
  const bot = await pair("bot", "express,briefing");
  const revoke = (token: string, clientId: string) => call(token, "/v1/clients/revoke", { clientId });
  expect((await revoke(shell.token, bot.clientId)).status).toBe(403);
  expect((await revoke(desktop.token, shell.clientId)).status).toBe(403);
  expect((await revoke(desktop.token, desktop.clientId)).status).toBe(403);
  expect((await call(bot.token, "/v1/expressions/say", { text: "hello", mood: "idle" })).status).toBe(400);
  expect((await revoke(desktop.token, bot.clientId)).status).toBe(200);
  expect((await revoke(rt.rootToken, shell.clientId)).status).toBe(200);
});
