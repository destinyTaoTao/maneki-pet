import { expect, it, vi } from "vitest";
import { readMenu, usageRow } from "../native/usage.mjs";

const now = 1_800_000_000_000;
const window = (durationMinutes, usedPercent, resetsAt = null) => ({ durationMinutes, usedPercent, resetsAt });
const sample = (...windows) => ({ status: "ready", plan: "Plus", snapshot: { observedAt: now, windows } });

it("普通读数和刷新限时 10 秒，仅 Antigravity 刷新延长到 15 秒", async () => {
  const deadlines = new Map();
  const timer = vi.spyOn(AbortSignal, "timeout").mockImplementation(ms => {
    const { signal } = new AbortController();
    deadlines.set(signal, ms);
    return signal;
  });
  const calls = [];
  try {
    await readMenu(async (method, path, _body, options) => {
      calls.push([method, path, deadlines.get(options.signal)]);
      if (path === "/v1/usage/providers") return { providers: [{ provider: "glm", configured: true }] };
      return sample(window(300, 12));
    }, true, () => {});
  } finally {
    timer.mockRestore();
  }
  expect(calls).toHaveLength(8);
  for (const [method, path, ms] of calls) {
    expect(ms, method + " " + path).toBe(method === "POST" && path === "/v1/usage/antigravity/refresh" ? 15_000 : 10_000);
  }
});

it("额度桥保留窗口顺序、余量、重置时刻与套餐，不泄露响应中的其他字段", () => {
  const data = sample(window(300, 8), window(10080, 96, now + 1), window(43200, 35));
  const value = usageRow("codex", { ...data, secret: "never" }, now);
  expect(value.plan).toBe("Plus");
  expect(value.windows.map(w => [w.period, w.value])).toEqual([["5h", "92%"], ["周", "4%"], ["月", "65%"]]);
  expect(value.windows[1].resetsAt).toBe(now + 1);
  expect(JSON.stringify(value)).not.toContain("never");
  expect(usageRow("codex", data, now + 1).windows.map(w => w.value)).toEqual(["92%", "65%"]);
});

it("余额、未授权、缺少月窗口与未配置来源不会虚构百分比或发起额外请求", async () => {
  const data = { ...sample({ ...window(null, 100), valueText: "¥12.50" }), balanceTargetConfigured: false };
  expect(usageRow("deepseek", data, now).windows[0].remaining).toBeUndefined();
  const calls = [], rows = [];
  await readMenu(async (method, path) => {
    calls.push([method, path]);
    if (path === "/v1/usage/providers") return { providers: [{ provider: "glm", configured: false },
      { provider: "../invalid", configured: true }] };
    if (path === "/v1/clients") return { clients: [] };
    if (path === "/v1/usage/claude-code") return {status: "idle", snapshot: null};
    if (path.startsWith("/v1/usage/antigravity")) throw new Error("private");
    return { ...sample(window(10080, 12)), snapshot: { observedAt: Date.now(), windows: [window(10080, 12)] } };
  }, false, row => rows.push(row));
  expect(calls).toHaveLength(5);
  expect(calls.every(([method]) => method === "GET")).toBe(true);
  expect(rows.find(r => r.provider === "claude-code").hint).toBe("尚未授权");
  expect(rows.find(r => r.provider === "codex").windows).toHaveLength(1);
  expect(JSON.stringify(rows)).not.toContain("private");
});

it("刷新中先交付已有读数，失败时保留旧额度，Claude 仅查询缓存", async () => {
  const calls = [], rows = [];
  let release;
  const pending = new Promise(resolve => { release = resolve; });
  const load = readMenu(async (method, path) => {
    calls.push([method, path]);
    if (path === "/v1/usage/providers") return { providers: [{ provider: "glm", configured: true }] };
    if (path === "/v1/usage/antigravity/refresh") { await pending; throw new Error("offline"); }
    return { ...sample(), snapshot: { observedAt: Date.now(), windows: [window(300, 90)] } };
  }, true, row => rows.push(row));
  await new Promise(resolve => setImmediate(resolve));
  expect(rows.some(row => row.provider === "codex")).toBe(true);
  expect(rows.filter(row => row.provider === "antigravity")).toHaveLength(1);
  release();
  await load;
  expect(rows.filter(row => row.provider === "antigravity").at(-1)).toMatchObject({
    freshUntil: 0, windows: [{ value: "10%" }],
  });
  expect(calls.filter(([verb]) => verb === "POST").map(([, path]) => path).sort()).toEqual([
    "/v1/usage/antigravity/refresh", "/v1/usage/codex/refresh", "/v1/usage/glm/refresh",
  ]);
});

it("从单个 API 来源进入刷新只查该平台，已移除的密钥也不会继续查询", async () => {
  const calls = [];
  let configured = true;
  const exchange = async (method, path) => {
    calls.push([method,path]);
    if (path === "/v1/usage/providers") return { providers:[
      {provider:"deepseek",configured}, {provider:"openrouter",configured:true},
    ] };
    return { status:"idle",snapshot:null };
  };
  const run = () => readMenu(exchange, true, ()=>{}, new AbortController().signal, "deepseek");
  await run();
  expect(calls).toEqual([["GET","/v1/usage/providers"],["GET","/v1/usage/deepseek"],["POST","/v1/usage/deepseek/refresh"]]);
  configured = false;
  calls.length = 0;
  await run();
  expect(calls).toEqual([["GET","/v1/usage/providers"]]);
});

it("先显示缓存，两个本地 CLI 串行刷新，关闭菜单取消尚未开始的查询", async () => {
  for (const close of [true, false]) {
    const abort = new AbortController();
    const rows = [];
    const started = [];
    let active = 0;
    let peak = 0;
    await readMenu(async (method, path) => {
      if (path.endsWith("/providers")) return { providers: [] };
      if (method === "POST") {
        started.push(path);
        peak = Math.max(peak, ++active);
        await new Promise(resolve => setTimeout(resolve, 5));
        if (close) abort.abort();
        active--;
      }
      return sample(window(300, method === "POST" ? 82 : 64));
    }, true, row => rows.push(row), abort.signal);
    expect(peak).toBe(1);
    expect(started).toHaveLength(close ? 1 : 2);
    expect(new Set(rows.slice(0, 3).map(row => row.provider)).size).toBe(3);
    expect(rows).toHaveLength(close ? 3 : 5);
  }
});
