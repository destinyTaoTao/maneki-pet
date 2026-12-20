import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  fetchApiProviderUsage,
  parseDeepSeekUsage,
  parseGlmUsage,
  parseKimiCodeUsage,
  parseOpenRouterUsage,
} from "../src/api-usage-providers.js";
import { UsageConfigStore } from "../src/usage-config.js";
import { startRuntime } from "../src/runtime.js";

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

  it("Runtime HTTP 接口严格鉴权，支持 Antigravity 与多平台配置、刷新及删除清理", async () => {
    const dir = tempDir();
    const runtime = await startRuntime({
      configDir: dir,
      port: 0,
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
