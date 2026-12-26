import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { AgentUsageView } from "@maneki-pet/core";
import { CompanionBubble } from "./companion-bubble.js";
import { UsageAlerts } from "./usage-alerts.js";

const interval = 600_000;
const now = 1_800_000_000_000;

function view(usedPercent = 90, resetsAt: number | null = now + interval * 3): AgentUsageView {
  return { status: "ready", snapshot: { observedAt: Date.now(), windows: [
    { durationMinutes: 300, usedPercent, resetsAt },
  ] } };
}

function setup(read = vi.fn(async () => view())) {
  const values = new Map<string, string>();
  const storage = {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); },
  };
  const options = { storage, read, show: vi.fn(() => true), hide: vi.fn() };
  return { ...options, alerts: new UsageAlerts("codex", options) };
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(now);
});
afterEach(() => vi.useRealTimers());

it("默认关闭，开启后每 10 分钟最多查询一次，已显示窗口在桌宠重启后仍去重", async () => {
  const fixture = setup();
  const { alerts, read, show } = fixture;
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(interval);
  expect(read).not.toHaveBeenCalled();

  alerts.setEnabled(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(read).toHaveBeenCalledTimes(1);
  expect(show).toHaveBeenCalledTimes(1);
  alerts.setAvailable(false);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(interval - 1);
  expect(read).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1);
  expect(read).toHaveBeenCalledTimes(2);
  expect(show).toHaveBeenCalledTimes(1);
  alerts.setAvailable(false);

  const restarted = new UsageAlerts("codex", fixture);
  expect(restarted.isEnabled()).toBe(true);
  restarted.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(show).toHaveBeenCalledTimes(1);
  read.mockImplementation(async () => view(93, now + interval * 5));
  await vi.advanceTimersByTimeAsync(interval);
  expect(show).toHaveBeenCalledTimes(2);
});

it.each([1440, 10_080, 43_200])("OpenRouter %i 分钟限额没有重置时刻时跨重启只提醒一次，恢复后可再次告急", async durationMinutes => {
  let usedPercent = 97;
  let revision = "2026-12-26T01:00:00.000Z";
  let fresh = true;
  const fixture = setup(vi.fn(async (): Promise<AgentUsageView> => ({
    status: "ready", configUpdatedAt: revision, snapshot: {
      observedAt: Date.now() - (fresh ? 0 : 180_000),
      windows: [{ durationMinutes, usedPercent, resetsAt: null, label: "密钥剩余额度", valueText: "fixture-amount" }],
    },
  })));
  const first = new UsageAlerts("openrouter", fixture);
  first.setEnabled(true);
  first.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  first.setAvailable(false);
  expect(fixture.show).toHaveBeenCalledOnce();
  const stored = fixture.storage.getItem("maneki.openrouterUsageAlerts.shown");
  expect(stored).toBeTruthy();
  expect(stored).not.toContain("fixture-amount");
  vi.setSystemTime(now + 13 * 60 * 60_000);
  const next = new UsageAlerts("openrouter", fixture);
  next.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(fixture.show).toHaveBeenCalledOnce();
  fresh = false;
  usedPercent = 10;
  await vi.advanceTimersByTimeAsync(interval);
  fresh = true;
  usedPercent = 90;
  await vi.advanceTimersByTimeAsync(interval);
  expect(fixture.show).toHaveBeenCalledOnce();
  usedPercent = 89;
  await vi.advanceTimersByTimeAsync(interval);
  next.setAvailable(false);
  usedPercent = 98;
  const recovered = new UsageAlerts("openrouter", fixture);
  recovered.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(fixture.show).toHaveBeenCalledTimes(2);
  revision = "2026-12-27T12:00:00.000Z";
  await vi.advanceTimersByTimeAsync(interval);
  expect(fixture.show).toHaveBeenCalledTimes(3);
});

it("手动恢复只解除对应的周期去重，忽略旧读数与无效时间，重启后再次告急", async () => {
  const key = "2026-12-26T01:00:00.000Z:密钥剩余额度:period-1440";
  const fixture = setup(vi.fn(async (): Promise<AgentUsageView> => ({
    status: "ready", configUpdatedAt: "2026-12-26T01:00:00.000Z", snapshot: { observedAt: Date.now(),
      windows: [{ durationMinutes: 1440, usedPercent: 95, resetsAt: null, label: "密钥剩余额度" }] },
  })));
  const alerts = new UsageAlerts("openrouter", fixture);
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  const receipts = () => JSON.parse(fixture.storage.getItem("maneki.openrouterUsageAlerts.shown")!);
  expect(receipts()).toEqual([[key, null]]);
  for (const time of [now - 1, now + 1, NaN, Infinity]) alerts.recover(key, time);
  alerts.recover("another:" + key, now);
  expect(receipts()).toEqual([[key, null]]);
  await vi.advanceTimersByTimeAsync(500);
  alerts.recover(key, Date.now());
  expect(receipts()).toEqual([]);
  expect(fixture.show).toHaveBeenCalledOnce();
  alerts.setAvailable(false);
  const restarted = new UsageAlerts("openrouter", fixture);
  restarted.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(fixture.show).toHaveBeenCalledTimes(2);
});

it("手动刷新已恢复时撤销被其他气泡阻塞的旧告急重试", async () => {
  const fixture = setup(vi.fn(async (): Promise<AgentUsageView> => ({
    status: "ready", snapshot: { observedAt: now, windows: [
      { durationMinutes: 1440, usedPercent: 95, resetsAt: null, label: "密钥剩余额度" },
    ] },
  })));
  fixture.show.mockReturnValueOnce(false);
  const alerts = new UsageAlerts("openrouter", fixture);
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(1000);
  alerts.recover("密钥剩余额度:period-1440", Date.now());
  await vi.advanceTimersByTimeAsync(6500);
  expect(fixture.show).toHaveBeenCalledOnce();
});

it("DeepSeek 只有显式目标余额才参与告急，无周期余额保留十二小时冷却", async () => {
  let configured = false;
  const fixture = setup(vi.fn(async (): Promise<AgentUsageView> => ({
    status: "ready", balanceTargetConfigured: configured,
    snapshot: { observedAt: Date.now(), windows: [
      { durationMinutes: null, usedPercent: 96, resetsAt: null, valueText: "¥4.00" },
    ] },
  })));
  const alerts = new UsageAlerts("deepseek", fixture);
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(fixture.show).not.toHaveBeenCalled();
  configured = true;
  await vi.advanceTimersByTimeAsync(interval * 72);
  expect(fixture.show).toHaveBeenCalledOnce();
  await vi.advanceTimersByTimeAsync(interval);
  expect(fixture.show).toHaveBeenCalledTimes(2);
});

it("丢弃切换到勿扰、隐藏或有待答后才返回的读数", async () => {
  let resolveRead!: (value: AgentUsageView) => void;
  const pending = new Promise<AgentUsageView>(resolve => { resolveRead = resolve; });
  const { alerts, read, hide, show } = setup(vi.fn(() => pending));
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(read).toHaveBeenCalledOnce();
  alerts.setAvailable(false);
  expect(hide).toHaveBeenCalled();
  alerts.setAvailable(true);
  resolveRead(view());
  await vi.advanceTimersByTimeAsync(0);
  expect(show).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(interval);
  expect(show).not.toHaveBeenCalled();
});

it("仅用新鲜、未重置且确实达到阈值的成功读数，显示失败可以再试", async () => {
  const read = vi.fn<() => Promise<AgentUsageView>>()
    .mockImplementationOnce(async () => view(89.99))
    .mockImplementationOnce(async () => view(90, null))
    .mockImplementationOnce(async () => view(95, Date.now()))
    .mockImplementationOnce(async () => ({ ...view(95, now + 10 * interval), status: "unavailable" }))
    .mockImplementationOnce(async () => {
      const data = view(100, now + 10 * interval);
      data.snapshot!.observedAt -= 120001;
      return data;
    })
    .mockImplementation(async () => view(99, now + 10 * interval));
  const { alerts, show } = setup(read);
  show.mockReturnValueOnce(false);
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(4 * interval);
  expect(show).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(3 * interval);
  expect(show).toHaveBeenCalledTimes(2);
});

it("系统时钟回拨不延后下次检查", async () => {
  const { alerts, read } = setup();
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  vi.setSystemTime(now - 60 * interval);
  await vi.advanceTimersByTimeAsync(interval);
  expect(read).toHaveBeenCalledTimes(2);
});

it("气泡被占用时从原快照重试一次，不重新查询 Codex", async () => {
  const { alerts, read, show } = setup();
  show.mockReturnValueOnce(false);
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(show).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(6_500);
  expect(show).toHaveBeenCalledTimes(2);
  expect(read).toHaveBeenCalledOnce();
});

it("进入勿扰或已有待答时取消气泡重试", async () => {
  const { alerts, show } = setup();
  show.mockReturnValueOnce(false);
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  alerts.setAvailable(false);
  await vi.advanceTimersByTimeAsync(6_500);
  expect(show).toHaveBeenCalledOnce();
});

it("Claude 与 Codex 的开关和窗口去重独立，Claude 每 30 秒读取一次", async () => {
  const fixture = setup();
  fixture.alerts.setEnabled(true);
  fixture.alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(fixture.show).toHaveBeenCalledTimes(1);

  const claude = new UsageAlerts("claude-code", fixture);
  expect(claude.isEnabled()).toBe(false);
  claude.setEnabled(true);
  claude.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(fixture.show).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(29_999);
  expect(fixture.read).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(1);
  expect(fixture.read).toHaveBeenCalledTimes(3);
  expect(fixture.show).toHaveBeenCalledTimes(2);
});

it("同一来源的告急窗口合并并分别去重，已展示窗口不掩盖随后到来的新窗口", async () => {
  const first = { durationMinutes: 300, usedPercent: 93, resetsAt: now + interval * 3 };
  const second = { durationMinutes: 10080, usedPercent: 98, resetsAt: now + interval * 5 };
  const windows = [first, second];
  const { alerts, read, show } = setup(vi.fn(async () => ({
    status: "ready" as const, snapshot: { observedAt: Date.now(), windows },
  })));
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(show).toHaveBeenCalledOnce();
  expect(show).toHaveBeenCalledWith({ provider: "codex", windows: [second, first], expiresAt: now + 120_000 });
  await vi.advanceTimersByTimeAsync(interval);
  expect(show).toHaveBeenCalledOnce();
  windows[0] = { ...first, resetsAt: now + interval * 4 };
  await vi.advanceTimersByTimeAsync(interval);
  expect(show).toHaveBeenCalledTimes(2);
  expect(show).toHaveBeenLastCalledWith(expect.objectContaining({ windows: [windows[0]] }));
  expect(read).toHaveBeenCalledTimes(3);
});

it.each(["重置", "过期"])("额度气泡到达最近%s时间即撤下，已无展示时间的窗口不入去重", async reason => {
  const render = vi.fn();
  const bubble = new CompanionBubble({ render, playAction: vi.fn(), restoreLatest: vi.fn() });
  const expiresAt = now + 1_000;
  const current = view(96, reason === "重置" ? expiresAt : now + interval);
  if (reason === "过期") current.snapshot!.observedAt = expiresAt - 120_000;
  const options = setup(vi.fn(async () => current));
  const alerts = new UsageAlerts("codex", {
    ...options,
    show: notice => bubble.showUsage("active", notice, vi.fn()),
  });
  alerts.setEnabled(true);
  alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(999);
  expect(render.mock.lastCall?.[0]?.mode).toBe("usage");
  await vi.advanceTimersByTimeAsync(1);
  expect(render.mock.lastCall?.[0]).toBeNull();
  const expired = setup(vi.fn(async () => current));
  expired.alerts.setEnabled(true);
  expired.alerts.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  expect(expired.show).not.toHaveBeenCalled();
  expect(expired.storage.getItem("maneki.codexUsageAlerts.shown")).toBeNull();
  bubble.dispose();
});

it("两个来源近同时到达共用一条气泡，不延长时限、不额外读取，点击打开总览", async () => {
  const render = vi.fn(), open = vi.fn();
  const bubble = new CompanionBubble({ render, playAction: vi.fn(), restoreLatest: vi.fn() });
  const options = setup(vi.fn(async () => view(95)));
  const codex = new UsageAlerts("codex", {
    ...options,
    show: notice => bubble.showUsage("codex", notice, open),
    hide: () => bubble.dropUsage("codex"),
  });
  const claude = new UsageAlerts("claude-code", {
    ...options,
    show: notice => bubble.showUsage("claude", notice, open),
    hide: () => bubble.dropUsage("claude-code"),
  });
  codex.setEnabled(true);
  codex.setAvailable(true);
  await vi.advanceTimersByTimeAsync(750);
  const original = render.mock.lastCall?.[0];
  expect(original?.text).toContain("Codex");
  claude.setEnabled(true);
  claude.setAvailable(true);
  await vi.advanceTimersByTimeAsync(0);
  const combined = render.mock.lastCall?.[0];
  expect(combined?.text).toContain("Codex");
  expect(combined?.text).toContain("Claude Code");
  expect(render.mock.calls.some(([value]) => value === null)).toBe(false);
  original?.openUsage();
  expect(open).not.toHaveBeenCalled();
  combined?.openUsage();
  expect(open).toHaveBeenCalledWith("overview");
  await vi.advanceTimersByTimeAsync(5249);
  expect(bubble.showingUsage).toBe(true);
  await vi.advanceTimersByTimeAsync(1);
  expect(bubble.showingUsage).toBe(false);
  expect(render.mock.lastCall?.[0]).toBeNull();
  await vi.advanceTimersByTimeAsync(7000);
  expect(options.read).toHaveBeenCalledTimes(2);
  expect(options.storage.getItem("maneki.codexUsageAlerts.shown")).toBeTruthy();
  expect(options.storage.getItem("maneki.claudeCodeUsageAlerts.shown")).toBeTruthy();
  bubble.dispose();
});
