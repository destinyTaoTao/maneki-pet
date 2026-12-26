import { mkdirSync, mkdtempSync, readdirSync, renameSync, rmdirSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  fetchApiProviderUsage,
  MultiProviderUsageManager,
  parseDeepSeekUsage,
  parseGlmUsage,
  parseKimiCodeUsage,
  parseOpenRouterUsage,
} from "../src/api-usage-providers.js";
import { UsageConfigStore } from "../src/usage-config.js";
import { startFetchCompatibleRuntime } from "./fetch-compatible-runtime.js";

const dirs: string[] = [];
function tempDir() {
  const dir = mkdtempSync(join(tmpdir(), "maneki-usage-test-"));
  dirs.push(dir);
  return dir;
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("官方多平台订阅额度解析与安全配置", () => {
  it("重启时时钟回拨一毫秒，换账号依然取消旧请求并分配不同的配置版本", async () => {
    const time = 1_700_000_000_000;
    const clock = vi.spyOn(Date, "now").mockReturnValue(time);
    const dir = tempDir();
    const signals: AbortSignal[] = [];
    let manager: MultiProviderUsageManager | undefined;
    try {
      const old = new UsageConfigStore(dir).setConfig("glm", { apiKey: "fixture-old" });
      clock.mockReturnValue(time - 1);
      manager = new MultiProviderUsageManager(dir, { fetchApiUsage: async (_provider, _config, signal) => {
        signals.push(signal);
        return { windows: [{ durationMinutes: 300, usedPercent: 85, resetsAt: null }] };
      } });
      const pending = manager.refreshApi("glm");
      const changed = manager.updateConfig("glm", { apiKey: "fixture-new" });
      expect(changed.updatedAt).not.toBe(old.updatedAt);
      expect(signals[0]?.aborted).toBe(true);
      expect((await pending).snapshot).toBeNull();
      expect(manager.currentApi("glm").snapshot).toBeNull();
      expect((await manager.refreshApi("glm")).configUpdatedAt).toBe(changed.updatedAt);
      expect(signals).toHaveLength(2);
    } finally { manager?.close(); clock.mockRestore(); }
  });

  it("重启前保存过的版本不会在删除后重新配置或后续连续写入时复用", () => {
    const time = 1_700_000_000_000;
    const clock = vi.spyOn(Date, "now").mockReturnValue(time);
    try {
      const dir = tempDir();
      const old = new UsageConfigStore(dir).setConfig("glm", { apiKey: "fixture-old" });
      clock.mockReturnValue(time - 2);
      const current = new UsageConfigStore(dir);
      current.deleteConfig("glm");
      const added = current.setConfig("glm", { apiKey: "fixture-new" });
      const changed = current.setConfig("glm", { apiKey: "fixture-next" });
      expect(new Set([old.updatedAt, added.updatedAt, changed.updatedAt]).size).toBe(3);
    } finally { clock.mockRestore(); }
  });

  it("空补丁和等价配置保留版本、在途请求和缓存，改变目标余额才更新版本", async () => {
    const fetchApiUsage = vi.fn(async () => ({ windows: [{ durationMinutes: null, usedPercent: 91, resetsAt: null }] }));
    const manager = new MultiProviderUsageManager(tempDir(), { fetchApiUsage });
    try {
      const configured = manager.updateConfig("deepseek", { apiKey: "fixture-key", targetBalance: 50 });
      const current = manager.refreshApi("deepseek");
      expect(manager.updateConfig("deepseek", {})).toEqual(configured);
      expect(manager.refreshApi("deepseek")).toBe(current);
      const ready = await current;
      expect(manager.updateConfig("deepseek", { apiKey: " fixture-key ", targetBalance: 50.001 })).toEqual(configured);
      expect(manager.currentApi("deepseek")).toEqual(ready);
      expect(fetchApiUsage).toHaveBeenCalledOnce();
      expect(manager.updateConfig("deepseek", { targetBalance: 51 }).updatedAt).not.toBe(configured.updatedAt);
      expect(manager.currentApi("deepseek").snapshot).toBeNull();
    } finally { manager.close(); }
  });

  it.each([10.04, 10, 9.96])("API 余额 %f%% 在告急阈值附近保留未舍入的比例", remaining => {
    const openrouter = parseOpenRouterUsage({ data: { limit: 100, limit_remaining: remaining, limit_reset: "weekly" } });
    const deepseek = parseDeepSeekUsage({ is_available: true, balance_infos: [{ total_balance: remaining }] }, 100);
    for (const result of [openrouter, deepseek]) {
      expect(result.windows[0]?.usedPercent).toBeCloseTo(100 - remaining, 6);
      expect(result.windows[0]!.usedPercent >= 90).toBe(remaining <= 10);
    }
  });

  it.each([401, 403, 429, 500])("官方端点 %i 取消失败正文，区域回退共享超时信号", async status => {
    const cancelled = vi.fn();
    const signals: Array<RequestInit["signal"]> = [];
    const fetcher = async (_url: string, init: RequestInit) => {
      signals.push(init.signal);
      return new Response(new ReadableStream({ cancel: cancelled }), { status });
    };
    const result = await fetchApiProviderUsage("glm", { apiKey: "fixture-value", updatedAt: "", region: "auto" },
      new AbortController().signal, fetcher);
    const auth = status === 401 || status === 403;
    expect(result.reason).toBe(auth ? "invalid_key" : status === 429 ? "rate_limited" : "network_error");
    expect(cancelled).toHaveBeenCalledTimes(auth ? 2 : 1);
    expect(signals).toHaveLength(auth ? 2 : 1);
    expect(signals[0]).toBeInstanceOf(AbortSignal);
    if (auth) expect(signals[1]).toBe(signals[0]);
  });

  it("配置变更中断第一个区域后不把已撤回的密钥送到第二个端点", async () => {
    const controller = new AbortController();
    const fetcher = vi.fn(async () => {
      controller.abort();
      return new Response("{}", { status: 401 });
    });
    await fetchApiProviderUsage("kimi-code", { apiKey: "test-value", updatedAt: "", region: "auto" }, controller.signal, fetcher);
    expect(fetcher).toHaveBeenCalledOnce();
  });

  it("配置替换失败时保留旧密钥和缓存，不遗留临时文件，删除失败可以重试", async () => {
    const dir = tempDir();
    const path = join(dir, "usage-providers.json");
    const backup = join(dir, "original");
    const manager = new MultiProviderUsageManager(dir, { fetchApiUsage: async () => ({
      windows: [{ durationMinutes: 300, usedPercent: 22, resetsAt: null }],
    }) });
    try {
      const saved = manager.updateConfig("deepseek", { apiKey: "fixture-old-key", targetBalance: 40 });
      const view = await manager.refreshApi("deepseek");
      renameSync(path, backup);
      mkdirSync(path); // 真实文件系统拒绝以文件替换目录。
      expect(() => manager.updateConfig("deepseek", { apiKey: "fixture-new-key", targetBalance: 70 }))
        .toThrow("usage_config_write_failed");
      expect(() => manager.deleteConfig("deepseek")).toThrow("usage_config_write_failed");
      expect(manager.listConfigs()).toContainEqual(saved);
      expect(manager.currentApi("deepseek")).toEqual(view);
      expect(readdirSync(dir).sort()).toEqual(["original", "usage-providers.json"]);
      rmdirSync(path);
      renameSync(backup, path);
      manager.updateConfig("deepseek", { targetBalance: 50 });
      expect(new UsageConfigStore(dir).getSecret("deepseek")?.apiKey).toBe("fixture-old-key");
      expect(manager.deleteConfig("deepseek").configured).toBe(false);
      expect(new UsageConfigStore(dir).getSecret("deepseek")).toBeUndefined();
    } finally { manager.close(); }
  });

  it("配置 PUT 和 DELETE 磁盘失败只返回固定 503，不回显文件路径或密钥", async () => {
    const dir = tempDir();
    const runtime = await startFetchCompatibleRuntime({ configDir: dir });
    try {
      const configure = (method: "PUT" | "DELETE") => fetch(`http://127.0.0.1:${runtime.port}/v1/usage/glm/config`, {
        method, headers: { authorization: `Bearer ${runtime.rootToken}`, "content-type": "application/json" },
        ...(method === "PUT" ? { body: JSON.stringify({ apiKey: "test-value-private" }) } : {}),
      });
      const saved = await configure("PUT");
      expect(saved.status).toBe(200);
      await saved.body?.cancel();
      const path = join(dir, "usage-providers.json");
      renameSync(path, join(dir, "backup"));
      mkdirSync(path);
      for (const method of ["PUT", "DELETE"] as const) {
        const response = await configure(method);
        expect(response.status).toBe(503);
        expect(response.headers.get("cache-control")).toBe("no-store");
        expect(await response.json()).toEqual({ error: "usage_config_write_failed" });
      }
    } finally { await runtime.stop(); }
  });

  it.each(["替换", "删除后重配"] as const)("%s 后立即独立刷新，旧响应不得写回、泄露读数或解除新请求合并", async mode => {
    type Reading = { windows: { durationMinutes: number; usedPercent: number; resetsAt: null }[] };
    const pending: Array<{ signal: AbortSignal; finish(value: Reading): void }> = [];
    const manager = new MultiProviderUsageManager(tempDir(), {
      fetchApiUsage: (_provider, _config, signal) => new Promise<Reading>(finish => pending.push({ signal, finish })),
    });
    const reading = (usedPercent: number) => ({ windows: [{ durationMinutes: 300, usedPercent, resetsAt: null }] });
    try {
      manager.updateConfig("glm", { apiKey: "fixture-old-key" });
      const old = manager.refreshApi("glm");
      if (mode === "删除后重配") manager.deleteConfig("glm");
      const current = manager.updateConfig("glm", { apiKey: "fixture-new-key" });
      const active = manager.refreshApi("glm");
      expect(pending).toHaveLength(2);
      expect(pending[0]!.signal.aborted).toBe(true);
      expect(pending[1]!.signal.aborted).toBe(false);
      pending[0]!.finish(reading(99));
      expect((await old).snapshot).toBeNull();
      expect(manager.currentApi("glm").snapshot).toBeNull();
      expect(manager.refreshApi("glm")).toBe(active);
      pending[1]!.finish(reading(31));
      expect(await active).toMatchObject({ status: "ready", configUpdatedAt: current.updatedAt, snapshot: { windows: [{ usedPercent: 31 }] } });
      expect(manager.currentApi("glm")).toEqual(await active);
    } finally { manager.close(); }
  });

  it("旧请求失败不能覆盖新读数，删除后迟到结果不重新填入缓存", async () => {
    let rejectOld!: (reason: Error) => void;
    let release!: () => void;
    const success = { windows: [{ durationMinutes: 300, usedPercent: 28, resetsAt: null }] };
    const reader = vi.fn().mockImplementationOnce(() => new Promise((_, reject) => { rejectOld = reject; }))
      .mockResolvedValueOnce(success)
      .mockImplementationOnce(() => new Promise(resolve => { release = () => resolve(success); }));
    const manager = new MultiProviderUsageManager(tempDir(), { fetchApiUsage: reader });
    try {
      manager.updateConfig("glm", { apiKey: "fixture-old-key" });
      const old = manager.refreshApi("glm");
      manager.updateConfig("glm", { apiKey: "fixture-new-key" });
      const current = manager.refreshApi("glm");
      expect(reader).toHaveBeenCalledTimes(2);
      const ready = await current;
      rejectOld(new Error("late failure"));
      expect((await old).snapshot).toBeNull();
      expect(manager.currentApi("glm")).toEqual(ready);
      manager.updateConfig("glm", { region: "cn" });
      const late = manager.refreshApi("glm");
      manager.deleteConfig("glm");
      release();
      expect((await late).snapshot).toBeNull();
      expect(manager.currentApi("glm")).toEqual({ status: "idle", reason: "not_configured", snapshot: null });
    } finally { manager.close(); }
  });

  it("解析 Kimi Code、智谱 GLM、DeepSeek 与 OpenRouter 官方返回结构", () => {
    const kimi = parseKimiCodeUsage({
      user: { membership: { level: "LEVEL_ADVANCED" } },
      usage: { limit: "100", remaining: "60", resetTime: "2026-12-25T00:00:00Z" },
      limits: [{
        window: { duration: 300, timeUnit: "TIME_UNIT_MINUTE" },
        detail: { limit: "100", used: "25", remaining: "75", resetTime: "2026-12-20T15:00:00Z" },
      }],
    }, "kimi.com");
    expect(kimi.plan).toBe("Advanced");
    expect(kimi.windows).toEqual([
      { durationMinutes: 300, usedPercent: 25, resetsAt: Date.parse("2026-12-20T15:00:00Z") },
      { durationMinutes: null, label: "周期总额度", usedPercent: 40, resetsAt: Date.parse("2026-12-25T00:00:00Z") },
    ]);

    const glm = parseGlmUsage({
      code: 200,
      data: {
        level: "pro",
        limits: [
          { type: "TOKENS_LIMIT", unit: 3, percentage: 16, nextResetTime: 1_900_000_000_000 },
          { type: "TOKENS_LIMIT", unit: 6, percentage: 4, nextResetTime: 1_900_500_000_000 },
          { type: "TIME_LIMIT", percentage: 20, currentValue: 10, usage: 50, nextResetTime: null },
        ],
      },
    }, "bigmodel.cn");
    expect(glm.plan).toBe("Pro");
    expect(glm.windows).toEqual([
      { durationMinutes: 300, usedPercent: 16, resetsAt: 1_900_000_000_000, label: "5 小时 Token 额度" },
      { durationMinutes: 10_080, usedPercent: 4, resetsAt: 1_900_500_000_000, label: "每周 Token 额度" },
      { durationMinutes: null, usedPercent: 20, resetsAt: null, label: "工具调用额度", detail: "已用 10 / 50" },
    ]);

    const deepseek = parseDeepSeekUsage({
      is_available: true,
      balance_infos: [{ currency: "CNY", total_balance: "35.50", granted_balance: "10.00", topped_up_balance: "25.50" }],
    }, 100);
    expect(deepseek.windows[0]).toMatchObject({
      label: "账户余额",
      valueText: "¥35.50",
      usedPercent: 64.5,
      detail: "充值 ¥25.50 · 赠金 ¥10.00",
    });

    const openrouter = parseOpenRouterUsage({
      data: { label: "work-key", usage: 12.5, limit: 50, limit_remaining: 37.5, usage_daily: 1.2, usage_monthly: 8.4, limit_reset: "monthly" },
    });
    expect(openrouter.sourceTag).toBe("work-key");
    expect(openrouter.windows[0]).toMatchObject({
      durationMinutes: 43_200,
      usedPercent: 25,
      label: "密钥剩余额度",
      valueText: "$37.50 / $50.00",
      detail: "今日 $1.20 · 本月 $8.40",
    });
  });

  it("Kimi Code 与 GLM 在 auto 区域遇到 401 时自动回退海外官方端点，不随重定向泄露密钥", async () => {
    const calls: string[] = [];
    const fetchMock = vi.fn(async (url: string, init: RequestInit) => {
      calls.push(url);
      expect(init.redirect).toBe("error");
      if (url.includes("api.kimi.com")) return new Response("{}", { status: 401 });
      return new Response(JSON.stringify({
        limits: [{ window: { duration: 300, timeUnit: "TIME_UNIT_MINUTE" }, detail: { limit: 100, used: 10 } }],
      }), { status: 200, headers: { "content-type": "application/json" } });
    });
    const res = await fetchApiProviderUsage(
      "kimi-code",
      { apiKey: "sk-kimi-secret-key", region: "auto", updatedAt: new Date().toISOString() },
      new AbortController().signal,
      fetchMock,
    );
    expect(calls).toEqual([
      "https://api.kimi.com/coding/v1/usages",
      "https://api.kimi.ai/coding/v1/usages",
    ]);
    expect(res.sourceTag).toBe("kimi.ai");
    expect(res.windows[0]?.usedPercent).toBe(10);
  });

  it("UsageConfigStore 持久化配置且摘要绝不暴露明文 API 密钥", () => {
    const dir = tempDir();
    const store = new UsageConfigStore(dir);
    expect(store.listSummaries().every((item) => !item.configured)).toBe(true);
    const saved = store.setConfig("deepseek", { apiKey: "sk-deepseek-1234567890", targetBalance: 50 });
    expect(saved).toMatchObject({ provider: "deepseek", configured: true, targetBalance: 50 });
    expect("apiKey" in saved).toBe(false);

    // 仅改目标余额保留既有密钥。
    const updated = store.setConfig("deepseek", { targetBalance: 200 });
    expect(updated.targetBalance).toBe(200);
    expect(store.getSecret("deepseek")?.apiKey).toBe("sk-deepseek-1234567890");

    // 重新从磁盘加载保持一致。
    const reloaded = new UsageConfigStore(dir);
    expect(reloaded.getSecret("deepseek")?.apiKey).toBe("sk-deepseek-1234567890");
    expect(reloaded.deleteConfig("deepseek").configured).toBe(false);
    expect(reloaded.getSecret("deepseek")).toBeUndefined();
  });

  it("DeepSeek 进度环默认值不冒充已设告警目标，更新及清除目标随读数生效", async () => {
    const dir = tempDir();
    const manager = new MultiProviderUsageManager(dir, { fetchApiUsage: async () => ({
      windows: [{ durationMinutes: null, usedPercent: 91, resetsAt: null, valueText: "¥9.00" }],
    }) });
    try {
      const initial = manager.updateConfig("deepseek", { apiKey: "fixture-key-value" });
      expect(await manager.refreshApi("deepseek")).toMatchObject({ balanceTargetConfigured: false, configUpdatedAt: initial.updatedAt });
      const changed = manager.updateConfig("deepseek", { targetBalance: 0.004 });
      expect(changed.updatedAt).not.toBe(initial.updatedAt);
      expect(new UsageConfigStore(dir).summary("deepseek").targetBalance).toBe(0.004);
      expect(await manager.refreshApi("deepseek")).toMatchObject({ balanceTargetConfigured: true, configUpdatedAt: changed.updatedAt });
      manager.updateConfig("deepseek", { targetBalance: null });
      expect(await manager.refreshApi("deepseek")).toMatchObject({ balanceTargetConfigured: false });
    } finally { manager.close(); }
  });

  it("Runtime HTTP 接口严格鉴权，支持 Antigravity 与多平台配置、刷新及删除清理", async () => {
    const dir = tempDir();
    const runtime = await startFetchCompatibleRuntime({
      configDir: dir,
      readAntigravityUsage: async () => ({
        plan: "Google AI Ultra",
        sourceTag: "agy CLI",
        windows: [{ durationMinutes: 300, usedPercent: 18, resetsAt: 1_950_000_000_000, label: "Gemini · 5 小时" }],
      }),
      fetchApiUsage: async (provider, config) => ({
        ...(provider === "kimi-code" ? { plan: "Pro" } : {}),
        sourceTag: config.region ?? "api",
        windows: [{ durationMinutes: 300, usedPercent: 55, resetsAt: 1_950_000_000_000 }],
      }),
    });
    try {
      const base = `http://127.0.0.1:${runtime.port}`;
      const pair = async (name: string, scopes: string) => {
        const res = await fetch(`${base}/v1/pair`, {
          method: "POST",
          headers: { authorization: `Bearer ${runtime.rootToken}`, "content-type": "application/json" },
          body: JSON.stringify({ name, scopes }),
        });
        return await res.json() as { token: string };
      };
      const desktop = await pair("desktop-usage", "desktop");
      const observer = await pair("obs-only", "observe");

      // 非 desktop 权限被拒绝。
      expect((await fetch(`${base}/v1/usage/providers`, { headers: { authorization: `Bearer ${observer.token}` } })).status).toBe(403);
      expect((await fetch(`${base}/v1/usage/antigravity`, { headers: { authorization: `Bearer ${observer.token}` } })).status).toBe(403);

      // Antigravity 读取与刷新。
      const agyIdle = await fetch(`${base}/v1/usage/antigravity`, { headers: { authorization: `Bearer ${desktop.token}` } });
      expect(agyIdle.status).toBe(200);
      expect(agyIdle.headers.get("cache-control")).toBe("no-store");
      expect(await agyIdle.json()).toEqual({ status: "idle", snapshot: null });

      const agyReady = await (await fetch(`${base}/v1/usage/antigravity/refresh`, {
        method: "POST",
        headers: { authorization: `Bearer ${desktop.token}` },
      })).json();
      expect(agyReady).toMatchObject({
        status: "ready",
        plan: "Google AI Ultra",
        snapshot: { windows: [{ usedPercent: 18, label: "Gemini · 5 小时" }] },
      });

      // Kimi Code 未配置时返回 not_configured，不联网。
      const unconfigured = await (await fetch(`${base}/v1/usage/kimi-code`, {
        headers: { authorization: `Bearer ${desktop.token}` },
      })).json();
      expect(unconfigured).toEqual({ status: "idle", reason: "not_configured", snapshot: null });

      // 拒绝未知配置字段。
      const badField = await fetch(`${base}/v1/usage/kimi-code/config`, {
        method: "PUT",
        headers: { authorization: `Bearer ${desktop.token}`, "content-type": "application/json" },
        body: JSON.stringify({ apiKey: "sk-kimi-12345678", baseUrl: "https://evil.example" }),
      });
      expect(badField.status).toBe(400);

      // 保存配置并刷新，响应不包含明文密钥。
      const saveRes = await fetch(`${base}/v1/usage/kimi-code/config`, {
        method: "PUT",
        headers: { authorization: `Bearer ${desktop.token}`, "content-type": "application/json" },
        body: JSON.stringify({ apiKey: "sk-kimi-secret-12345", region: "cn" }),
      });
      expect(saveRes.status).toBe(200);
      const saveText = await saveRes.text();
      expect(saveText).not.toContain("sk-kimi-secret-12345");
      expect(JSON.parse(saveText).config).toMatchObject({ provider: "kimi-code", configured: true, region: "cn" });

      const kimiRefreshed = await (await fetch(`${base}/v1/usage/kimi-code/refresh`, {
        method: "POST",
        headers: { authorization: `Bearer ${desktop.token}` },
      })).json();
      expect(kimiRefreshed).toMatchObject({ status: "ready", plan: "Pro", snapshot: { windows: [{ usedPercent: 55 }] } });

      // 删除配置立即清除内存快照。
      const delRes = await fetch(`${base}/v1/usage/kimi-code/config`, {
        method: "DELETE",
        headers: { authorization: `Bearer ${desktop.token}` },
      });
      expect(delRes.status).toBe(200);
      const afterDel = await (await fetch(`${base}/v1/usage/kimi-code`, {
        headers: { authorization: `Bearer ${desktop.token}` },
      })).json();
      expect(afterDel).toEqual({ status: "idle", reason: "not_configured", snapshot: null });
    } finally {
      await runtime.stop();
    }
  });
});
