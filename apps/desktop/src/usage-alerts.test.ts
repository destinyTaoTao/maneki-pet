import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { AgentUsageView } from "@maneki-pet/core";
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
