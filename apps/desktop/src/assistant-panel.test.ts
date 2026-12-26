import type { AgentUsageView, RoutineView } from "@maneki-pet/core";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createAssistantSession } from "./assistant-session.js";
import { createAssistantPanel } from "./assistant-panel.js";
import { assistantText as t } from "./assistant-text.js";
import { createMotionPicker } from "./pet-motion.js";
import { createPetWardrobe, preferredPackOrder, petPortrait } from "./pet-wardrobe.js";
import { AssistantClientError } from "./assistant-client.js";
import { createUsageSummary, usageSummary } from "./usage-summary.js";
import { createSessionOverview } from "./session-overview.js";
import { waitingTarget } from "./session-return.js";
import { RuntimeEventHub } from "./runtime-events.js";
import { connectEvents, getDnd } from "./runtime-client.js";

const { call, local, credential, invokeNative } = vi.hoisted(() => ({
  call: vi.fn(), local: vi.fn(), credential: vi.fn(), invokeNative: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()), invoke: invokeNative,
}));
vi.mock("./assistant-client.js", async (original) => ({
  ...(await original<typeof import("./assistant-client.js")>()),
  assistantToken: credential, assistantCall: call, localCall: local,
  readUsage: (token: string, provider: string, refresh: boolean, signal?: AbortSignal) => local(token,
    provider !== "claude-code" && refresh ? `/usage/${provider}/refresh` : `/usage/${provider}`,
    undefined, provider !== "claude-code" && refresh ? "POST" : "GET", { signal }),
  listUsageProviders: async (token: string, signal?: AbortSignal) => {
    const res = await local(token, "/usage/providers", undefined, "GET", { signal }) as { providers?: unknown[] } | undefined;
    return Array.isArray(res?.providers) ? res.providers : [];
  },
  saveUsageProviderConfig: async (token: string, provider: string, patch: unknown) => {
    const res = await local(token, `/usage/${provider}/config`, patch, "PUT") as { config: unknown };
    return res.config;
  },
  deleteUsageProviderConfig: async (token: string, provider: string) => {
    const res = await local(token, `/usage/${provider}/config`, undefined, "DELETE") as { config: unknown };
    return res.config;
  },
}));
vi.mock("./runtime-client.js", () => ({
  connectEvents: vi.fn(),
  getDnd: vi.fn(async () => false),
  ensureRuntime: async () => true,
}));

class PanelNode extends EventTarget {
  children: PanelNode[] = [];
  dataset: Record<string, string> = {};
  textContent = "";
  value = "";
  hidden = false;
  className = "";
  attributes: Record<string, string> = {};

  append(...children: PanelNode[]) { this.children.push(...children); }
  insertBefore(child: PanelNode, before: PanelNode | null) { this.children.splice(before ? this.children.indexOf(before) : this.children.length, 0, child); }
  replaceChildren(...children: PanelNode[]) { this.children = children; }
  replaceChild(child: PanelNode, old: PanelNode) { this.children.splice(this.children.indexOf(old), 1, child); }
  removeChild(child: PanelNode) { this.children.splice(this.children.indexOf(child), 1); }
  setAttribute(key: string, value: string) { this.attributes[key] = value; }
  get firstElementChild() { return this.children[0]; }
  contains(node: PanelNode) { return this.all().includes(node); }
  focus() { Object.assign(document, { activeElement: this }); }
  requestSubmit() { this.dispatchEvent(new Event("submit", { cancelable: true })); }
  all(): PanelNode[] { return [this, ...this.children.flatMap((child) => child.all())]; }
}

const snapshot = { todos: [], reminders: [], settings: { version: 2, timeZone: "Asia/Shanghai" } };
const companion = { onEvent: vi.fn(), onReady: vi.fn(), onDisconnected: vi.fn(), say: vi.fn() };
function pendingResult() {
  let resolve!: (value: unknown) => void;
  const promise = new Promise<unknown>(finish => { resolve = finish; });
  return { promise, resolve };
}
function setup(alerts?: Parameters<typeof createAssistantPanel>[6]) {
  const host = new PanelNode();
  const close = vi.fn();
  const panel = createAssistantPanel(
    host as unknown as HTMLElement, close, () => undefined,
    new PanelNode() as unknown as HTMLElement, companion, undefined, alerts,
  );
  const byClass = (name: string) => host.all().find(node => node.className === name)!;
  return { host, panel, close, byClass };
}

beforeEach(() => {
  vi.mocked(connectEvents).mockResolvedValue(() => undefined);
  vi.stubGlobal("document", { createElement: () => new PanelNode() });
  vi.stubGlobal("Option", PanelNode);
  credential.mockResolvedValue("local-token");
  call.mockResolvedValue(snapshot);
  local.mockResolvedValue({ clients: [] });
  invokeNative.mockResolvedValue(undefined);
});
afterEach(() => {
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

it("右键用量跳过已重置窗口，只把收集后五分钟内的可用数据标为实时", () => {
  const now = Date.now();
  const snapshot = {
    observedAt: now,
    windows: [
      { usedPercent: 99, durationMinutes: 120, resetsAt: now },
      { usedPercent: 90.5, durationMinutes: 300, resetsAt: now + 1000 },
      { usedPercent: 75, durationMinutes: 10080, resetsAt: null },
    ],
  };
  const view = { status: "ready", snapshot } as const;
  expect(usageSummary(view, now)).toMatchObject({
    state: "low", amount: "5 小时窗口 · 剩余 9.5%", expires: now + 1000,
  });
  expect(usageSummary(view, now + 1000)).toMatchObject({
    state: "current", amount: "7 天窗口 · 剩余 25%", expires: now + 300_000,
  });
  for (const at of [now - 1, now + 300_000]) {
    expect(usageSummary(view, at)?.state).toBe("old");
  }
  expect(usageSummary({ snapshot, status: "unavailable" }, now)?.state).toBe("old");
  expect(usageSummary({ status: "ready", snapshot: { ...snapshot, windows: snapshot.windows.slice(0, 1) } }, now)?.state).toBe("old");
});

it("速览先显示有效窗口中余量最低的一项，点击只切换当前来源，重开回到最少余量", async () => {
  const now = Date.now();
  const read = vi.fn(async (): Promise<AgentUsageView> => ({
    plan: "Pro", status: "ready", snapshot: { observedAt: now, windows: [
      { durationMinutes: 300, usedPercent: 10, resetsAt: now + 50_000 },
      { durationMinutes: 10_080, usedPercent: 92, resetsAt: now + 70_000 },
      { durationMinutes: 43_200, usedPercent: 62, resetsAt: null },
      { durationMinutes: 60, usedPercent: 100, resetsAt: now - 1 },
    ] },
  }));
  const details = vi.fn(), refresh = vi.fn();
  const summary = createUsageSummary({ access: async () => "test", read, refresh, clients: vi.fn(), details, back: vi.fn() });
  const root = summary.root as unknown as PanelNode;
  const row = (i = 1) => root.children[i]!;
  const cycle = () => row().all().find(n => n.className === "usage-cycle")!;
  const text = (i = 1) => row(i).all().map(n => n.textContent).join(" ");
  try {
    await summary.open();
    expect(text()).toMatch(/Pro.*周.*8%/);
    expect(row().dataset.usage).toBe("low");
    for (const expected of [/月.*38%/, /5h.*90%/, /周.*8%/]) {
      cycle().dispatchEvent(new Event("click"));
      expect(text()).toMatch(expected);
      expect(text(2)).toMatch(/周.*8%/);
    }
    expect(details).not.toHaveBeenCalled();
    expect(read).toHaveBeenCalledTimes(3);
    expect(refresh).not.toHaveBeenCalled();
    cycle().dispatchEvent(new Event("click"));
    await summary.open();
    expect(text()).toMatch(/周.*8%/);
    row().all().find(n => n.className === "usage-options")!.dispatchEvent(new Event("click"));
    expect(details).toHaveBeenCalledWith("codex");
  } finally { summary.close(); }
});

function antigravityMenu(snapshot: NonNullable<AgentUsageView["snapshot"]>) {
  const data: AgentUsageView = { status: "ready", snapshot };
  const read = async (_token: string, provider: string): Promise<AgentUsageView> => provider === "antigravity"
    ? data : { status: "idle", snapshot: null };
  const menu = createUsageSummary({ access: async () => "test", read, clients: async () => [], details: vi.fn(), back: vi.fn() });
  const row = (menu.root as unknown as PanelNode).all().find(n => n.dataset.provider === "antigravity")!;
  return { data, menu, row };
}

it("Antigravity 速览将模型池与周期分开，切换时保留完整无障碍名称和重置时间", async () => {
  const now = Date.now();
  const windows = [
    { label: "Gemini · 5 小时", durationMinutes: 300, usedPercent: 20, resetsAt: now + 50_000 },
    { label: "第三方模型 · 每周", durationMinutes: 10_080, usedPercent: 90, resetsAt: now + 70_000 },
  ];
  const { menu, row } = antigravityMenu({ observedAt: now, windows });
  try {
    await menu.open();
    const cycle = row.all().find(n => n.className === "usage-cycle")!;
    const visible = () => cycle.all().map(n => n.textContent).join(" ");
    expect(visible()).toMatch(/周.*10%.*第三方模型 · .*重置/);
    expect(visible()).not.toContain("每周");
    expect(cycle.attributes["aria-label"]).toContain("第三方模型 · 每周");
    cycle.dispatchEvent(new Event("click"));
    expect(visible()).toMatch(/5h.*80%.*Gemini · .*重置/);
    expect(visible()).not.toContain("5 小时");
    expect(cycle.attributes["aria-label"]).toContain("Gemini · 5 小时");
  } finally { menu.close(); }
});

it("未提供套餐时轮换序号让出副行，长模型池名和重置时间分别布局", async () => {
  const now = Date.now();
  const pool = "Coding Group A / Extended Models";
  const windows = [
    { label: pool + " · 每周", durationMinutes: 10_080, usedPercent: 79, resetsAt: now + 4 * 86_400_000 },
    { label: pool + " · 5 小时", durationMinutes: 300, usedPercent: 20, resetsAt: null },
  ];
  const { menu, row, data } = antigravityMenu({ observedAt: now, windows });
  const part = (parent: PanelNode, name: string) => parent.all().find(n => n.className === name);
  try {
    await menu.open();
    const headline = part(row, "usage-label")!;
    const foot = part(row, "usage-foot")!;
    expect(part(headline, "usage-position")?.textContent).toBe("1/2 ⇄");
    expect(part(foot, "usage-position")).toBeUndefined();
    expect(part(foot, "usage-note")?.textContent).toContain(pool);
    expect(part(foot, "usage-reset")?.textContent).toMatch(/\d+\/\d+ \d\d:\d\d 重置/);
    part(row, "usage-cycle")!.dispatchEvent(new Event("click"));
    expect(part(headline, "usage-position")?.textContent).toBe("2/2 ⇄");
    expect(part(foot, "usage-reset")?.textContent).toBe(t.usageResetUnknown);
    data.plan = "Premium";
    await menu.open();
    expect(part(headline, "usage-position")).toBeUndefined();
    expect(part(headline, "usage-plan")?.textContent).toBe(data.plan);
    expect(part(foot, "usage-position")?.textContent).toBe("1/2 ⇄");
    expect(row.all().filter(n => n.className === "usage-position")).toHaveLength(1);
  } finally { menu.close(); }
});

it("只精简和当前周期一致的 Antigravity 后缀，不截断其他标签或改写读数", () => {
  const now = Date.now();
  const note = (label: string, durationMinutes: number | null, provider: "antigravity" | "codex" = "antigravity") =>
    usageSummary({ status: "ready", snapshot: { observedAt: now, windows: [
      { label, durationMinutes, usedPercent: 50, resetsAt: null },
    ] } }, now, undefined, provider)?.note;
  expect(note("自选 · 优先 · 每月", 43_200)).toBe("自选 · 优先");
  expect(note("自选 · 每周", 300)).toBe("自选 · 每周");
  expect(note("自选 · 每周", null)).toBe("自选 · 每周");
  expect(note("自选 · 每周", 10_080, "codex")).toBe("自选 · 每周");
  expect(note("每周", 10_080)).toBe("每周");
});

it("无目标余额与不限额消费不显示假百分比，月限额保留周期与原币值", () => {
  const now = Date.now();
  const value = (provider: "openrouter" | "deepseek", label: string, durationMinutes: number | null) =>
    usageSummary({ status: "ready", ...(provider === "deepseek" && { balanceTargetConfigured: false }),
      snapshot: { observedAt: now, windows: [{ durationMinutes, usedPercent: 100,
        resetsAt: null, label, valueText: "$4.00" }] } }, now, undefined, provider)!;
  for (const view of [value("deepseek", "账户余额", null), value("openrouter", "累计已用（无限额密钥）", null)]) {
    expect(view.amount).not.toContain("%");
    expect(view.remainingPercent).toBeUndefined();
    expect(view.state).toBe("current");
  }
  expect(value("openrouter", "密钥剩余额度", 43_200)).toMatchObject({ period: "月", value: "$4.00", remainingPercent: 0 });
});

it("只对已配置且缺失或过期的拉取型来源补读，关闭中止刷新且不会保留上一账号套餐", async () => {
  const delayed = pendingResult();
  const refresh = vi.fn(async (_token: string, provider: string, _signal: AbortSignal) =>
    provider === "codex" ? await delayed.promise as AgentUsageView : { status: "unavailable" as const, snapshot: null });
  const read = vi.fn(async (): Promise<AgentUsageView> => ({ status: "idle", snapshot: null }));
  const summary = createUsageSummary({ access: async () => "test", read, refresh, clients: async () => [],
    providers: async () => [{ provider: "glm", configured: true }, { provider: "deepseek", configured: false }],
    details: vi.fn(), back: vi.fn() });
  const loading = summary.open();
  await vi.waitFor(() => expect(refresh).toHaveBeenCalledTimes(3));
  expect(refresh.mock.calls.map(c => c[1]).sort()).toEqual(["antigravity", "codex", "glm"]);
  summary.close();
  expect(refresh.mock.calls.every(c => c[2].aborted)).toBe(true);
  delayed.resolve({ status: "ready", plan: "Pro", snapshot: { observedAt: Date.now(), windows: [
    { durationMinutes: 300, usedPercent: 98, resetsAt: null },
  ] } });
  await loading;
  const root = summary.root as unknown as PanelNode;
  expect(root.hidden).toBe(true);
  expect(root.all().map(n => n.textContent).join(" ")).not.toContain("Pro");
});

it("缓存采集后只有 5h 重置时也补读，同次读取中仍展示有效周额度", async () => {
  const now = Date.now();
  const pending = pendingResult();
  const read = vi.fn(async (): Promise<AgentUsageView> => ({ status: "ready", snapshot: {
    observedAt: now - 2000, windows: [
      { durationMinutes: 300, usedPercent: 99, resetsAt: now - 1000 },
      { durationMinutes: 10080, usedPercent: 55, resetsAt: null },
    ],
  } }));
  const refresh = vi.fn(async (): Promise<AgentUsageView> => await pending.promise as AgentUsageView);
  const summary = createUsageSummary({ access: async () => "cached", read, refresh, clients: vi.fn(), details: vi.fn(), back: vi.fn() });
  const line = () => (summary.root as unknown as PanelNode).children[1]!.all().map(n => n.textContent).join(" ");
  try {
    const opening = summary.open();
    await vi.waitFor(() => expect(refresh).toHaveBeenCalledTimes(2));
    expect(line()).toMatch(/周.*45%/);
    pending.resolve({ status: "ready", snapshot: { observedAt: now, windows: [
      { durationMinutes: 300, usedPercent: 67, resetsAt: now + 10_000 },
      { durationMinutes: 10_080, usedPercent: 55, resetsAt: null },
    ] } });
    await opening;
    expect(line()).toMatch(/5h.*33%/);
    expect(line()).toContain("1/2");
  } finally { summary.close(); }
});

it("所有窗口在采集时就已过期，速览重开不反复刷新，仍可手动更新", async () => {
  const now = Date.now();
  const read = vi.fn(async (): Promise<AgentUsageView> => ({ status: "ready", snapshot: {
    observedAt: now, windows: [{ durationMinutes: 300, usedPercent: 98, resetsAt: now - 10 }],
  } }));
  const refresh = vi.fn(read);
  const summary = createUsageSummary({ access: async () => "cached", read, refresh, clients: vi.fn(), details: vi.fn(), back: vi.fn() });
  try {
    await summary.open();
    await summary.open();
    expect(refresh).not.toHaveBeenCalled();
    expect((summary.root as unknown as PanelNode).all().map(n => n.textContent).join(" ")).toContain("上次");
    await summary.open(true);
    expect(refresh).toHaveBeenCalledTimes(2);
  } finally { summary.close(); }
});

it("速览无助手凭证时只提供本机配对入口，刷新不会配对，主动选择后才读取", async () => {
  const pair = vi.fn(async () => {});
  const access = vi.fn(async () => {
    if (!pair.mock.calls.length) throw new AssistantClientError("assistant_credential_pairing_required");
    return "paired";
  });
  const read = vi.fn(async (): Promise<AgentUsageView> => ({ status: "idle", snapshot: null }));
  const summary = createUsageSummary({ access, pair, read, clients: async () => [], details: vi.fn(), back: vi.fn() });
  const root = summary.root as unknown as PanelNode;
  try {
    await summary.open();
    await summary.open(true);
    expect(pair).not.toHaveBeenCalled();
    expect(read).not.toHaveBeenCalled();
    const action = root.all().find(n => n.className === "usage-pair")!;
    expect(action).toBeDefined();
    expect(action.hidden).toBe(false);
    expect(root.children.slice(1).filter(n => n.dataset.provider && !n.hidden)).toHaveLength(0);
    action.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(read).toHaveBeenCalledTimes(3));
    expect(pair).toHaveBeenCalledOnce();
    expect(action.hidden).toBe(true);
  } finally { summary.close(); }
});

it.each([
  ["usage", "/usage/providers"], ["codex-usage", "/usage/codex"], ["codex-usage", "/usage/codex/refresh"],
  ["claude-usage", "/clients"],
] as const)("收起 %s 实际中止 %s，迟到后不继续读", async (target, path) => {
  const pending = pendingResult();
  const { panel } = setup();
  local.mockImplementation(async (_token, url) => url === path ? pending.promise : { status: "idle", snapshot: null });
  try {
    const opening = panel.open(target);
    const signal = () => local.mock.calls.find(([, url]) => url === path)?.[4]?.signal;
    await vi.waitFor(() => expect(local.mock.calls.some(([, url]) => url === path)).toBe(true));
    expect(signal()).toBeInstanceOf(AbortSignal);
    const before = local.mock.calls.length;
    panel.close();
    expect(signal()?.aborted).toBe(true);
    pending.resolve({ status: "idle", snapshot: null, clients: [], providers: [] });
    await opening;
    expect(local).toHaveBeenCalledTimes(before);
  } finally { panel.dispose(); }
});

it.each(["codex-usage", "usage"] as const)("等待配对时关闭 %s，即使配对成功也不启动隐藏的读取", async target => {
  const pending = pendingResult();
  credential.mockReturnValue(pending.promise);
  const { panel } = setup();
  try {
    const opening = panel.open(target);
    await vi.waitFor(() => expect(credential).toHaveBeenCalledOnce());
    panel.close();
    pending.resolve("paired");
    await opening;
    expect(local).not.toHaveBeenCalled();
  } finally { panel.dispose(); }
});

it("从来源明细进入总览时焦点回到对应来源，避免当前按钮隐藏后丢失键盘操作", async () => {
  const { host, panel } = setup();
  local.mockResolvedValue({ status: "idle", snapshot: null });
  try {
    await panel.open("codex-usage");
    const overview = host.all().find(n => n.textContent === t.usageOverview)!;
    overview.focus();
    overview.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(document.activeElement).toHaveProperty("textContent", "Codex"));
    expect(overview.hidden).toBe(true);
  } finally { panel.dispose(); }
});

it("按需并行查看额度，收起后中止读取，旧结果不能覆盖新授权状态", async () => {
  const delayed = pendingResult();
  const access = vi.fn(async () => "test");
  const read = vi.fn(async (_token: string, provider: string, _signal: AbortSignal): Promise<AgentUsageView> =>
    provider === "codex" ? { status: "idle", snapshot: null } : await delayed.promise as AgentUsageView);
  const clients = vi.fn(async () => [
    { name: "claude-code-usage", clientId: "one", scopes: ["observe"], revokedAt: "2026-01-01" },
    { name: "claude-code-usage", clientId: "two", scopes: ["express"], revokedAt: null },
  ]);
  const details = vi.fn();
  const summary = createUsageSummary({ access, read, clients, details, back: vi.fn() });
  const root = summary.root as unknown as PanelNode;
  const text = () => root.all().map(node => node.textContent).join(" ");
  expect(access).not.toHaveBeenCalled();
  const first = summary.open();
  await vi.waitFor(() => expect(text()).toContain(t.briefNone));
  expect(read.mock.calls.map(call => call[1])).toEqual(["codex", "claude-code", "antigravity"]);
  expect(text()).toContain(t.briefLoading);
  summary.close();
  expect(read.mock.calls[1]![2].aborted).toBe(true);
  expect(root.hidden).toBe(true);
  read.mockResolvedValue({ status: "idle", snapshot: null });
  await summary.open();
  expect(text()).toContain(t.briefReporter.revoked);
  delayed.resolve({ status: "unavailable", snapshot: null });
  await first;
  expect(text()).toContain(t.briefReporter.revoked);
  expect(clients).toHaveBeenCalledTimes(1);
  root.children[2]!.all().find(n => n.className === "usage-cycle")!.dispatchEvent(new Event("click"));
  expect(details).toHaveBeenCalledWith("claude-code");
  summary.close();
  expect(text()).not.toContain(t.briefReporter.revoked);
});

it("用量变旧后仍在重置点切换到有效窗口，月窗口计时不溢出，不额外请求", async () => {
  vi.useFakeTimers();
  try {
    const now = Date.now();
    const read = vi.fn(async (): Promise<AgentUsageView> => ({ status: "ready", snapshot: {
      observedAt: now, windows: [
        { usedPercent: 94, durationMinutes: 300, resetsAt: now + 360_000 },
        { usedPercent: 32, durationMinutes: 43_200, resetsAt: now + 30 * 86_400_000 },
      ],
    } }));
    const summary = createUsageSummary({ access: async () => "test", read, clients: vi.fn(), details: vi.fn(), back: vi.fn() });
    const row = (summary.root as unknown as PanelNode).all().find(n => n.dataset.provider === "codex")!;
    const label = () => row.all().find(n => n.className === "usage-cycle")!.attributes["aria-label"];
    await summary.open();
    expect(label()).toContain("剩余 6%");
    vi.advanceTimersByTime(300_000);
    expect(label()).toContain(t.briefOld);
    expect(label()).toContain(t.briefSwitch(1, 2));
    vi.advanceTimersByTime(60_000);
    expect(label()).toContain("剩余 68%");
    expect(label()).toContain(t.briefOld);
    expect(label()).not.toContain("点击切换");
    expect(vi.getTimerCount()).toBe(3);
    vi.advanceTimersByTime(30 * 86_400_000 - 360_000);
    expect(label()).toContain(t.briefResetPassed);
    expect(vi.getTimerCount()).toBe(0);
    expect(read).toHaveBeenCalledTimes(3);
    summary.close();
  } finally { vi.useRealTimers(); }
});

it("展开中跨过重置点会退为上次用量，不额外请求，关闭后释放到期检查", async () => {
  vi.useFakeTimers();
  try {
    const now = Date.now();
    const read = vi.fn(async (): Promise<AgentUsageView> => ({ status: "ready", snapshot: {
      observedAt: now, windows: [{ usedPercent: 94, durationMinutes: 300, resetsAt: now + 1000 }],
    } }));
    const summary = createUsageSummary({ access: async () => "test", read, clients: vi.fn(), details: vi.fn(), back: vi.fn() });
    const states = () => (summary.root as unknown as PanelNode).children
      .slice(1).filter(node => !node.hidden).map(node => node.dataset.usage);
    await summary.open();
    expect(states()).toEqual(["low", "low", "low"]);
    vi.advanceTimersByTime(1000);
    expect(states()).toEqual(["old", "old", "old"]);
    expect(read).toHaveBeenCalledTimes(3);
    await summary.open();
    summary.close();
    expect(vi.getTimerCount()).toBe(0);
  } finally { vi.useRealTimers(); }
});

it("用量速览与总览看板支持自定义排序并同步持久化", async () => {
  let savedOrder = ["codex", "claude-code", "antigravity", "kimi-code", "glm", "deepseek", "openrouter"] as const;
  let current = [...savedOrder];
  const order = {
    current: () => current,
    setOrder(next: readonly string[]) { current = [...next] as typeof current; },
  };
  const read = vi.fn(async (): Promise<AgentUsageView> => ({ status: "idle", snapshot: null }));
  const details = vi.fn();
  const summary = createUsageSummary({
    access: async () => "test",
    read,
    clients: async () => [],
    order,
    details,
    back: vi.fn(),
  });
  const root = summary.root as unknown as PanelNode;
  await summary.open();
  const visibleIds = () => root.children.slice(1).filter(n => !n.hidden).map(n => n.dataset.provider);
  expect(visibleIds()).toEqual(["codex", "claude-code", "antigravity"]);

  // 开启排序后将 Antigravity 上移两位到首位，排序模式下点行不跳转明细。
  const sortBtn = root.all().find(n => n.className === "usage-summary-sort")!;
  sortBtn.dispatchEvent(new Event("click"));
  expect(root.dataset.sorting).toBe("true");
  root.children[3]!.all().find(n => n.className === "usage-cycle")!.dispatchEvent(new Event("click"));
  expect(details).not.toHaveBeenCalled();

  const moveAntigravityUp = () => root.all().find(n => n.attributes["aria-label"] === t.usageMoveUp("Antigravity"))!;
  moveAntigravityUp().dispatchEvent(new Event("click"));
  expect(visibleIds()).toEqual(["codex", "antigravity", "claude-code"]);
  moveAntigravityUp().dispatchEvent(new Event("click"));
  expect(visibleIds()).toEqual(["antigravity", "codex", "claude-code"]);
  expect(current.slice(0, 3)).toEqual(["antigravity", "codex", "claude-code"]);

  // 退出排序后点击首行进入 Antigravity 明细。
  sortBtn.dispatchEvent(new Event("click"));
  expect(root.dataset.sorting).toBe("false");
  root.children[1]!.all().find(n => n.className === "usage-cycle")!.dispatchEvent(new Event("click"));
  expect(details).toHaveBeenCalledWith("antigravity");

  // 用量管理读取同一自定义顺序，调整后同步回速览。
  local.mockResolvedValue({ status: "idle", snapshot: null });
  const host = new PanelNode();
  const panel = createAssistantPanel(
    host as unknown as HTMLElement,
    () => undefined,
    () => undefined,
    new PanelNode() as unknown as HTMLElement,
    companion,
    undefined,
    undefined,
    undefined,
    { wardrobe: new PanelNode() as unknown as HTMLElement, stopPreview: vi.fn(), usageOrder: order },
  );
  await panel.open("usage");
  const stack = host.all().find(n => n.className === "usage-cards-stack")!;
  const overviewOrder = () => stack.children.filter(n => !n.hidden).map(n => n.dataset.provider);
  expect(overviewOrder()).toEqual(["antigravity", "codex", "claude-code"]);
  const panelSort = host.all().find(n => n.className === "usage-sort-toggle")!;
  panelSort.dispatchEvent(new Event("click"));
  host.all().find(n => n.attributes["aria-label"] === t.usageMoveUp("Codex"))!.dispatchEvent(new Event("click"));
  expect(overviewOrder()).toEqual(["codex", "antigravity", "claude-code"]);
  summary.syncOrder();
  expect(visibleIds()).toEqual(["codex", "antigravity", "claude-code"]);
  panel.close();
  summary.close();
});

it.each([true, false])("天气刷新失败后以城市本地日期核对缓存，仍属当天 %s", async sameDay => {
  const place = { id: 300, name: "青城", country: "示例", region: "星洲" };
  const forecast = { date: "2026-11-14", updatedAt: Date.now(), low: 3, high: 12, code: 61, precipitation: 70 };
  let view: RoutineView = { version: 1, hourly: false, morning: false, frequency: "often", breakMinutes: 0, place, forecast };
  let reads = 0;
  call.mockImplementation(async (_token, path) => {
    if (path === "/routine") { reads++; return view; }
    if (path === "/weather/refresh") {
      if (!sameDay) view = { ...view, forecast: null };
      throw new AssistantClientError("weather_unavailable");
    }
    return snapshot;
  });
  const { panel, host } = setup();
  const node = (cls: string) => host.all().find(n => n.className === cls)!;
  const click = (name: string) => host.all().find(n => n.textContent === name)!.dispatchEvent(new Event("click"));
  try {
    await panel.open("settings");
    click("日常");
    click("天气");
    await vi.waitFor(() => expect(node("routine-forecast").textContent).toContain("3–12°C"));
    const before = reads;
    click("刷新天气");
    await vi.waitFor(() => expect(reads).toBe(before + 1));
    await vi.waitFor(() => expect(node("routine-status").textContent).toContain("30 秒"));
    expect(node("routine-forecast").textContent).toContain(sameDay ? forecast.date : "还没有今天的预报");
    if (sameDay) expect(node("routine-forecast").textContent).toContain("上次");
    else expect(node("routine-forecast").textContent).not.toContain("3–12°C");
    expect(call.mock.calls.filter(([, path]) => path === "/weather/refresh")).toHaveLength(1);
  } finally { panel.dispose(); }
});

it("日常按用途只展开一组，离开天气即取消搜索并清除候选和搜索词", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  vi.stubGlobal("navigator", { userAgent: "Windows" });
  const host = new PanelNode();
  const panel = createAssistantPanel(host as unknown as HTMLElement, vi.fn(), vi.fn(), new PanelNode() as unknown as HTMLElement,
    companion, undefined, undefined, undefined, { travel: { current: () => "roam", setMode: vi.fn() },
      wardrobe: new PanelNode() as unknown as HTMLElement, stopPreview: vi.fn() });
  const node = (cls: string) => host.all().find(n => n.className === cls)!;
  const searching = pendingResult();
  const prefs = { version: 2, hourly: false, morning: false, frequency: "often", breakMinutes: 0, place: null, forecast: null };
  call.mockImplementation(async (_token, path) => path === "/routine" ? prefs :
    path === "/weather/search" ? searching.promise : snapshot);
  try {
    await panel.open("settings");
    host.all().find(n => n.textContent === "日常")!.dispatchEvent(new Event("click"));
    const tabs = node("routine-sections").children;
    const selected = () => host.all().filter(n => n.dataset.routinePage && !n.hidden).map(n => n.dataset.routinePage);
    expect(tabs.map(n => n.textContent)).toEqual(["游走", "陪伴", "休息", "天气"]);
    expect(selected()).toEqual(["motion"]);
    for (const [index, key] of ["motion", "companion", "breaks", "weather"].entries()) {
      tabs[index]!.dispatchEvent(new Event("click"));
      expect(tabs[index]!.attributes["aria-pressed"]).toBe("true");
      expect(selected()).toEqual([key]);
    }
    await vi.waitFor(() => expect(node("routine-query")).toHaveProperty("disabled", false));
    expect(call.mock.calls.filter(([, path]) => path.startsWith("/weather/"))).toHaveLength(0);
    node("routine-query").value = "示例";
    node("routine-search").dispatchEvent(new Event("submit", { cancelable: true }));
    await vi.waitFor(() => expect(call.mock.calls.some(([, path]) => path === "/weather/search")).toBe(true));
    const signal = call.mock.calls.find(([, path]) => path === "/weather/search")![4].signal;
    tabs[1]!.dispatchEvent(new Event("click"));
    expect(signal.aborted).toBe(true);
    searching.resolve([{ id: 100, name: "旧城市" }]);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(node("routine-query").value).toBe("");
    expect(node("routine-results").children).toHaveLength(0);
    expect(selected()).toEqual(["companion"]);
    panel.backOrClose();
    host.all().find(n => n.textContent === "日常")!.dispatchEvent(new Event("click"));
    expect(selected()).toEqual(["motion"]);
  } finally { searching.resolve([]); panel.dispose(); }
});

it("离开日常设置会中止未完成的读取", async () => {
  const { host, panel } = setup();
  const request = pendingResult();
  call.mockImplementation(async (_token, path) => path === "/routine" ? request.promise : snapshot);
  try {
    await panel.open("settings");
    host.all().find(n => n.textContent === "日常")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(call.mock.calls.some(([, path]) => path === "/routine")).toBe(true));
    const signal = call.mock.calls.find(([, path]) => path === "/routine")?.[4]?.signal;
    expect(signal?.aborted).toBe(false);
    panel.close();
    expect(signal.aborted).toBe(true);
  } finally { request.resolve({}); panel.dispose(); }
});

it("日常设置仅打开时读取，选择后才请求该城市预报，关闭后清空显示", async () => {
  const place = { id: 300, name: "青城", country: "示例", region: "星洲" };
  const forecast = { date: "2026-11-14", updatedAt: Date.now(), low: 3, high: 12, code: 61, precipitation: 70 };
  let view: RoutineView = { version: 0, hourly: false, morning: false, frequency: "often", breakMinutes: 0, place: null, forecast: null };
  call.mockImplementation(async (_token, path, body) => {
    if (path === "/routine") {
      if (body) {
        expect(body.version).toBe(view.version);
        view = { ...view, version: view.version + 1,
          ...(body.frequency && { frequency: body.frequency }),
          ...("placeId" in body && { place: body.placeId === 300 ? place : null, forecast: null }),
        };
        panel.notify("routine.changed");
      }
      return view;
    }
    if (path === "/weather/search") return [place];
    if (path === "/weather/refresh") return view = { ...view, forecast };
    return snapshot;
  });
  const { panel, host } = setup();
  const node = (cls: string) => host.all().find(n => n.className === cls)!;
  const click = (name: string) => host.all().find(n => n.textContent === name)!.dispatchEvent(new Event("click"));
  try {
    await panel.open("settings");
    expect(call.mock.calls.some(([, path]) => path === "/routine")).toBe(false);
    click("日常");
    expect(host.dataset.settingsPage).toBe("routine");
    const freqGroup = () => host.all().find(n => n.className.includes("routine-frequency"))!;
    const freqBtn = (val: string) => freqGroup().children.find(n => n.dataset.value === val)!;
    await vi.waitFor(() => expect(freqBtn("often")).toHaveProperty("disabled", false));
    expect(freqBtn("often").attributes["aria-pressed"]).toBe("true");
    freqBtn("quiet").dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(freqBtn("quiet").attributes["aria-pressed"]).toBe("true"));
    expect(view.frequency).toBe("quiet");
    click("天气");
    node("routine-query").value = "青城";
    expect(call.mock.calls.some(([, path]) => path.startsWith("/weather/"))).toBe(false);
    node("routine-search").dispatchEvent(new Event("submit", { cancelable: true }));
    await vi.waitFor(() => expect(node("routine-results").children).toHaveLength(1));
    expect(call.mock.calls.some(([, path]) => path === "/weather/refresh")).toBe(false);
    node("routine-results").children[0]!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(node("routine-forecast").textContent).toContain("3–12°C"));
    expect(call.mock.calls.find(([, path]) => path === "/weather/refresh")?.[2]).toEqual({ version: 2 });
    click("关闭天气");
    await vi.waitFor(() => expect(node("routine-forecast").textContent).toBe(""));
    expect(view.place).toBeNull();
    expect(node("routine-query").value).toBe("");
    click(t.settingsBack);
    expect(host.dataset.settingsPage).toBe("home");
    expect(document.activeElement).toBe(host.all().find(n => n.textContent === "日常"));
  } finally { panel.dispose(); }
});

it("旧 Runtime 无日常接口时禁用联网按钮，不影响原有设置和守夜", async () => {
  call.mockImplementation(async (_token, path) => {
    if (path === "/routine") throw new AssistantClientError("not_found", 404);
    return snapshot;
  });
  const { panel, host } = setup();
  try {
    await panel.open("settings");
    host.all().find(n => n.textContent === "日常")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(host.all().some(n => n.textContent.includes("请更新小招后台"))).toBe(true));
    expect(host.all().find(n => n.className === "routine-query")).toHaveProperty("disabled", true);
    await panel.open("sessions");
    expect(host.dataset.tab).toBe("sessions");
    expect(call.mock.calls.some(([, path]) => path.startsWith("/weather/"))).toBe(false);
  } finally { panel.dispose(); }
});

it("三套形象按偏好加载不改变位置，旧形象和未知值回退到星夜小招", async () => {
  const ids = ["starlight-neko", "momo-monkey", "taro-dragon"];
  for (const old of [null, "mikan-cat", "xiaozhao-default", "xiaozhao-white", "xiaozhao-black", "cloud-kitten", "mint-test", "invalid"]) {
    expect(preferredPackOrder(old)).toEqual(ids);
  }
  expect(preferredPackOrder("taro-dragon")).toEqual(["taro-dragon", "starlight-neko", "momo-monkey"]);
  expect(ids.map(petPortrait)).toEqual(["/variants/starlight.png", "/variants/monkey.png", "/variants/dragon.png"]);
  expect(petPortrait("mikan-cat")).toBe("/variants/starlight.png");
  const host = new PanelNode();
  const wardrobe = createPetWardrobe(id => wardrobe.select(id, id));
  const panel = createAssistantPanel(
    host as unknown as HTMLElement, vi.fn(), vi.fn(), new PanelNode() as unknown as HTMLElement,
    companion, undefined, undefined, undefined, { wardrobe: wardrobe.root, stopPreview: vi.fn() },
  );
  try {
    await panel.open("settings");
    for (const id of preferredPackOrder("taro-dragon")) wardrobe.add(id, id);
    const home = host.all().find(n => n.className === "pet-preferences")!;
    const buttons = home.all().filter(n => n.dataset.variant);
    expect(buttons.map(n => n.attributes["aria-label"])).toEqual(ids);
    for (const choice of buttons) {
      choice.dispatchEvent(new Event("click"));
      expect(buttons.filter(n => n.attributes["aria-pressed"] === "true")).toEqual([choice]);
    }
    expect(local).not.toHaveBeenCalledWith("local-token", "/clients");
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", expect.anything());
  } finally { panel.dispose(); }
});

it("Windows 的动作页可直接启用自由漫游，日常页与它同步，单独试播不更改偏好", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  vi.stubGlobal("navigator", { userAgent: "Windows" });
  const host = new PanelNode();
  const play = vi.fn();
  const picker = createMotionPicker(vi.fn(), vi.fn(), play);
  const actions = Array.from({ length: 16 }, (_, i) => ({ id: "choice" + i }));
  picker.update({ actions: [...actions, ...["walk", "run", "skip", "scout"].map(id => ({ id }))] });
  const current = vi.fn<() => "off" | "roam">(() => "off");
  const setMode = vi.fn(() => current.mockReturnValue("roam"));
  const panel = createAssistantPanel(host as unknown as HTMLElement, vi.fn(), vi.fn(), picker.root,
    companion, undefined, undefined, undefined, { travel: { current, setMode },
      wardrobe: new PanelNode() as unknown as HTMLElement, stopPreview: picker.stop });
  try {
    await panel.open("settings");
    const click = (name: string) => host.all().find(n => n.textContent === name)!.dispatchEvent(new Event("click"));
    click("动作");
    click("出游");
    for (const label of ["散步", "小跑", "蹦跳", "远眺"]) click(label);
    expect(play.mock.calls).toEqual([["walk"], ["run"], ["skip"], ["scout"]]);
    expect(setMode).not.toHaveBeenCalled();
    const choices = host.all().filter(n => n.attributes["aria-label"] === "桌面游走");
    expect(choices).toHaveLength(2);
    const first = choices[0]!;
    expect(first.children.map(n => n.dataset.value)).toEqual(["off", "roam", "bounce", "patrol", "peek", "perch"]);
    first.children.find(n => n.dataset.value === "roam")!.dispatchEvent(new Event("click"));
    expect(setMode).toHaveBeenCalledExactlyOnceWith("roam");
    expect(choices[1]!.children.find(n => n.dataset.value === "roam")!.attributes["aria-pressed"]).toBe("true");
    current.mockReturnValue("off");
    panel.syncMotionPreference();
    expect(choices.map(g => g.children.find(n => n.attributes["aria-pressed"] === "true")?.dataset.value)).toEqual(["off", "off"]);

    const back = host.all().find(n => n.className === "settings-back")!;
    expect(back.textContent).toBe(t.settingsBack);
    click(t.settingsBack);
    expect(host.dataset.settingsPage).toBe("home");
    click("连接");
    expect(host.dataset.settingsPage).toBe("connections");
    expect(back.hidden).toBe(false);
    panel.backOrClose();
    expect(host.dataset.settingsPage).toBe("home");
  } finally { picker.stop(); panel.dispose(); }
});

it("同一动作在两位新信使下使用匹配画面的名称，保留原动作 ID", () => {
  for (const id of ["momo-monkey", "taro-dragon", "starlight-neko"]) {
    const action = vi.fn();
    const picker = createMotionPicker(vi.fn(), vi.fn(), action);
    picker.update({ id, actions: [{ id: "knead" }] });
    const label = id === "starlight-neko" ? "两爪踩奶" : "小拳轻推";
    const choice = (picker.root as unknown as PanelNode).all().find(n => n.textContent === label)!;
    choice.dispatchEvent(new Event("click"));
    expect(action).toHaveBeenCalledWith("knead");
    picker.stop();
  }
});

it("动作菜单只提供当前角色的动作，真实会话打断后预览不会再改写状态", () => {
  vi.useFakeTimers();
  try {
    const display = vi.fn(), restore = vi.fn(), play = vi.fn();
    const picker = createMotionPicker(display, restore, play);
    picker.update({ actions: [{ id: "wave" }] });
    const choice = (label: string) => (picker.root as unknown as PanelNode).all().find(n => n.textContent === label);
    expect(choice("invalid")).toBeUndefined();
    expect(picker.active).toBe(false);
    choice("招手")!.dispatchEvent(new Event("click"));
    expect(play).toHaveBeenCalledWith("wave");
    picker.stop(false);
    picker.update({ actions: [{ id: "finger-heart" }] });
    expect(choice("招手")).toBeUndefined();
    expect(play).toHaveBeenCalledOnce();
    choice("思考")!.dispatchEvent(new Event("click"));
    expect(display).toHaveBeenCalledWith("thinking");
    picker.stop(false);
    vi.advanceTimersByTime(3100);
    expect(restore).not.toHaveBeenCalled();
  } finally { vi.useRealTimers(); }
});

it("动作直接点播，状态预览自动还原，收到真实事件后不再触发过期回调", () => {
  vi.useFakeTimers();
  try {
    const display = vi.fn(), restore = vi.fn(), play = vi.fn();
    const picker = createMotionPicker(display, restore, play);
    picker.update({ actions: [{ id: "wave", clips: ["wave"], priority: 1, interruptible: true }] });
    const click = (text: string) => (picker.root as unknown as PanelNode).all()
      .find(node => node.textContent === text)!.dispatchEvent(new Event("click"));
    click("睡觉");
    expect(display).toHaveBeenCalledWith("sleeping");
    vi.advanceTimersByTime(2999);
    expect(restore).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(restore).toHaveBeenCalledOnce();
    click("思考");
    click("招手");
    expect(play).toHaveBeenCalledWith("wave");
    expect(restore).toHaveBeenCalledTimes(2);
    click("睡觉");
    picker.stop(false);
    vi.runAllTimers();
    expect(restore).toHaveBeenCalledTimes(2);
  } finally { vi.useRealTimers(); }
});

it("每组最多八个动作，翻组和离开时立即停止预览", () => {
  const restore = vi.fn();
  const picker = createMotionPicker(vi.fn(), restore, vi.fn());
  picker.update({ actions: Array.from({ length: 16 }, (_, i) =>
    ({ id: "test-" + i, clips: ["wave"], priority: 1, interruptible: true })) });
  const root = picker.root as unknown as PanelNode;
  const visible = () => root.children.filter(node => node.className === "motion-choices" && !node.hidden);
  const click = (text: string) => root.all().find(node => node.textContent === text)!.dispatchEvent(new Event("click"));
  expect(visible()).toHaveLength(1);
  expect(visible()[0]!.children).toHaveLength(8);
  click("test-0");
  expect(picker.active).toBe(true);
  click("玩耍");
  expect(restore).toHaveBeenCalledOnce();
  expect(visible()).toHaveLength(1);
  expect(visible()[0]!.children[0]!.textContent).toBe("test-8");
  click("状态");
  click("睡觉");
  picker.stop();
  expect(restore).toHaveBeenCalledTimes(2);
  expect(picker.active).toBe(false);
});

it("本地设置立即展开，后台配对完成时不重新打开已收起窗口或读取隐藏数据", async () => {
  const pending = pendingResult();
  credential.mockReturnValue(pending.promise);
  const { host, panel } = setup();
  try {
    const opening = panel.open("settings");
    expect(host.hidden).toBe(false);
    expect(host.dataset.settingsPage).toBe("home");
    panel.close();
    pending.resolve("local-token");
    await opening;
    expect(host.hidden).toBe(true);
    expect(call).not.toHaveBeenCalled();
    expect(getDnd).not.toHaveBeenCalled();
    await panel.open("settings");
    expect(call).toHaveBeenCalledOnce();
    expect(getDnd).toHaveBeenCalledOnce();
  } finally { panel.dispose(); }
});

it("用量明细跨过倒计时分钟边界时只重绘，关闭释放计时器", async () => {
  vi.useFakeTimers();
  const now = Date.now();
  const { host, panel } = setup();
  local.mockResolvedValue({ status: "ready", snapshot: { observedAt: now,
    windows: [{ durationMinutes: 300, usedPercent: 20, resetsAt: now + 61_000 }] } });
  const countdown = () => host.all().find(n => n.textContent.includes("分钟后重置"))?.textContent;
  try {
    await panel.open("codex-usage");
    expect(countdown()).toContain("2 分钟后重置");
    await vi.advanceTimersByTimeAsync(1000);
    expect(countdown()).toContain("1 分钟后重置");
    expect(local).toHaveBeenCalledTimes(2);
    panel.close();
    expect(vi.getTimerCount()).toBe(0);
  } finally { panel.dispose(); vi.useRealTimers(); }
});

it("未设目标余额时明细与速览展示金额，不把默认刻度当成告急阈值", async () => {
  const { host, panel } = setup();
  const now = Date.now();
  const view: AgentUsageView = { status: "ready", balanceTargetConfigured: false, snapshot: { observedAt: now, windows: [
    { durationMinutes: null, usedPercent: 96, resetsAt: null, label: "账户余额", valueText: "¥4.00" },
  ] } };
  local.mockImplementation(async (_token, path) => path === "/usage/providers"
    ? { providers: [{ provider: "deepseek", configured: true }] } : view);
  try {
    await panel.open("deepseek-usage");
    const card = host.all().find(n => n.dataset.provider === "deepseek")!;
    expect(card.all().some(n => n.textContent === "¥4.00")).toBe(true);
    expect(card.all().some(n => n.dataset.usage === "low" || n.dataset.state === "low")).toBe(false);
    expect(usageSummary(view, now)).toMatchObject({ state: "current" });
  } finally { panel.dispose(); }
});

it("主动打开用量后才查询，刷新失败保留上次读数，返回时交给快捷菜单恢复速览", async () => {
  // 周窗口在上次采集后刚刚重置。仍有 5h 数据时也应尝试更新，失败要保留原读数。
  const observedAt = Date.now() - 65_000;
  const data = { observedAt, windows: [
    { durationMinutes: 300, usedPercent: 82.5, resetsAt: observedAt + 120_000 },
    { durationMinutes: 10_080, usedPercent: 100, resetsAt: observedAt + 60_000 },
  ] };
  local.mockImplementation(async (_token, path, _body, method) => {
    if (path === "/usage/providers" && method === "GET") return { providers: [] };
    if (path === "/usage/codex" && method === "GET") return { status: "ready", snapshot: data };
    if (path === "/usage/claude-code" && method === "GET") return { status: "unavailable", snapshot: null };
    if (path === "/usage/antigravity" && method === "GET") return { status: "idle", snapshot: null };
    if (path === "/usage/antigravity/refresh" && method === "POST") return { status: "unavailable", reason: "not_installed", snapshot: null };
    if (path === "/usage/codex/refresh" && method === "POST") throw new Error("disconnected");
    throw new Error(`unexpected request ${path}`);
  });
  const { host, panel, close } = setup();
  const find = (label: string) => host.all().find((node) => node.textContent === label);
  try {
    await panel.open();
    expect(local).not.toHaveBeenCalled();

    await panel.open("usage");
    await vi.waitFor(() => expect(host.all().some((node) => node.textContent.includes("显示上次读取的额度"))).toBe(true));
    expect(host.dataset.tab).toBe("usage");
    expect(find("5 小时窗口")).toBeDefined();
    expect(find("剩余 17.5%")).toBeDefined();
    expect(find("7 天窗口")).toBeDefined();
    expect(find("剩余 0%")).toBeDefined();
    expect(find("已到重置时间，刷新查看最新额度。")).toBeDefined();

    find(t.backToQuotas)!.dispatchEvent(new Event("click"));
    expect(close).toHaveBeenCalledOnce();
    panel.close();

    await panel.open("usage");
    expect(local.mock.calls.map(([, path]) => path)).toEqual([
      "/usage/providers", "/usage/codex", "/usage/claude-code", "/usage/antigravity",
      "/usage/codex/refresh", "/usage/antigravity/refresh",
      "/usage/providers", "/usage/codex", "/usage/claude-code", "/usage/antigravity",
      "/usage/codex/refresh", "/usage/antigravity/refresh",
    ]);
  } finally {
    panel.dispose();
  }
});

it("用量管理不重复刷新刚读过的来源，主动刷新才重新读取", async () => {
  const { host, panel } = setup();
  const sample = { status: "ready", snapshot: { observedAt: Date.now(), windows: [
    { durationMinutes: 300, usedPercent: 76, resetsAt: Date.now() + 60_000 },
  ] } };
  local.mockImplementation(async (_token, path) => path === "/usage/providers" ?
    { providers: [{ provider: "glm", configured: true }] } : sample);
  const refreshes = () => local.mock.calls.map(([, path]) => path).filter(path => path.endsWith("/refresh")).sort();
  try {
    await panel.open("usage");
    expect(refreshes()).toEqual([]);
    host.all().find(n => n.className === "panel-reload")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(refreshes()).toEqual(["/usage/antigravity/refresh", "/usage/codex/refresh", "/usage/glm/refresh"]));
  } finally { panel.dispose(); }
});

it("额度总览分开渲染三个本机来源，切换明细复用读数，手动刷新只查当前来源", async () => {
  const codex = pendingResult();
  const ready = (usedPercent: number) => ({ status: "ready", snapshot: { observedAt: Date.now(), windows: [
    { durationMinutes: 300, usedPercent, resetsAt: Date.now() + 60_000 },
  ] } });
  local.mockImplementation(async (_token, path) => {
    if (path === "/usage/providers") return { providers: [] };
    if (path === "/usage/claude-code") return ready(92);
    if (path === "/usage/antigravity") return { status: "idle", snapshot: null };
    if (path === "/usage/antigravity/refresh") return {
      status: "ready", plan: "Google AI Pro", sourceTag: "agy CLI",
      snapshot: { observedAt: Date.now(), windows: [{ durationMinutes: 300, usedPercent: 20, resetsAt: Date.now() + 60_000, label: "Gemini · 5 小时" }] },
    };
    if (path === "/usage/codex") return { status: "idle", snapshot: null };
    return codex.promise;
  });
  const { host, panel } = setup();
  const find = (text: string) => host.all().find(node => node.textContent === text)!;
  const sections = () => host.all().filter(node => node.className === "agent-usage" && !node.hidden);
  try {
    const opening = panel.open("usage");
    await vi.waitFor(() => expect(find("剩余 8%")).toBeDefined());
    expect(find("总览").attributes["aria-pressed"]).toBe("true");
    expect(find("总览").hidden).toBe(true);
    expect(sections().map(node => node.attributes["aria-label"])).toEqual(["Codex", "Claude Code", "Antigravity"]);
    expect(find("正在读取 Codex 额度…")).toBeDefined();
    expect(sections()[1]?.contains(find("额度告急"))).toBe(true);
    expect(sections()[2]?.contains(find("Gemini · 5 小时"))).toBe(true);
    expect(sections()[2]?.contains(find("Google AI Pro"))).toBe(true);
    codex.resolve(ready(33));
    await opening;
    expect(sections()[0]?.contains(find("剩余 67%"))).toBe(true);
    host.all().find(node => node.textContent === "Claude Code" && node.attributes["aria-pressed"] === "false")!.dispatchEvent(new Event("click"));
    expect(sections().map(node => node.attributes["aria-label"])).toEqual(["Claude Code"]);
    const beforeRefresh = local.mock.calls.length;
    find("刷新额度").dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(local.mock.calls.slice(beforeRefresh).map(([, path]) => path)).toContain("/usage/claude-code"));
    expect(local.mock.calls.at(-1)?.[1]).toBe("/usage/claude-code");
    panel.close();
    const beforeCodex = local.mock.calls.length;
    await panel.open("codex-usage");
    expect(sections().map(node => node.attributes["aria-label"])).toEqual(["Codex"]);
    expect(local.mock.calls.slice(beforeCodex).map(([, path]) => path)).toEqual(["/usage/codex", "/usage/codex/refresh"]);
  } finally { panel.dispose(); }
});

it("总览仅提供接入引导，在 Claude 明细中显示命令，离开后不再发起 Codex 刷新", async () => {
  const codex = pendingResult();
  local.mockImplementation(async (_token, path) => path === "/usage/providers" ? { providers: [] }
    : path === "/usage/codex" ? codex.promise
    : path === "/clients" ? { clients: [] } : { status: "idle", snapshot: null });
  const { host, panel } = setup();
  try {
    const opening = panel.open("usage");
    const claudeCard = host.all().find(node => node.dataset.provider === "claude-code")!;
    const details = claudeCard.all().find(node => node.textContent === "查看接入方式")!;
    const setupPanel = claudeCard.all().find(node => node.className === "agent-usage-setup")!;
    await vi.waitFor(() => expect(details.hidden).toBe(false));
    expect(setupPanel.hidden).toBe(true);
    details.dispatchEvent(new Event("click"));
    expect(details.hidden).toBe(true);
    expect(setupPanel.hidden).toBe(false);
    expect(document.activeElement).toHaveProperty("textContent", t.usageOverview);
    codex.resolve({ status: "idle", snapshot: null });
    await opening;
    expect(local.mock.calls.map(([, path]) => path)).not.toContain("/usage/codex/refresh");
    expect(local.mock.calls.map(([, path]) => path)).toContain("/clients");
  } finally { panel.dispose(); }
});

it("用量管理默认只显示已启用的来源，按需添加，返回时恢复触发按钮", async () => {
  const { host, panel, close, byClass } = setup();
  local.mockImplementation(async (_token, path) => {
    if (path === "/usage/providers") return { providers: [{ provider: "kimi-code", configured: false }] };
    return { status: "idle", snapshot: null };
  });
  const click = (node: PanelNode) => node.dispatchEvent(new Event("click"));
  try {
    await panel.open("usage");
    const add = byClass("usage-add-toggle");
    const extra = byClass("usage-more-providers");
    const chip = host.all().find(node => node.textContent === "+ Kimi Code")!;
    expect(extra.hidden).toBe(true);
    expect(add.hidden).toBe(false);
    expect(add.attributes["aria-expanded"]).toBe("false");
    click(add);
    expect(extra.hidden).toBe(false);
    expect(add.attributes["aria-expanded"]).toBe("true");
    expect(local.mock.calls.some(([, path]) => path.startsWith("/usage/kimi-code"))).toBe(false);
    panel.backOrClose();
    expect(extra.hidden).toBe(true);
    expect(document.activeElement).toBe(add);
    expect(close).not.toHaveBeenCalled();
    click(add);
    click(chip);
    await vi.waitFor(() => expect(byClass("usage-panel-root").dataset.usageView).toBe("kimi-code"));
    panel.backOrClose();
    await vi.waitFor(() => expect(document.activeElement).toBe(chip));
    expect(extra.hidden).toBe(false);
    click(byClass("usage-sort-toggle"));
    expect(extra.hidden).toBe(true);
    expect(add.hidden).toBe(true);
    panel.close();
    await panel.open("usage");
    expect(add.hidden).toBe(false);
    expect(extra.hidden).toBe(true);
  } finally { panel.dispose(); }
});

it("支持通过官方 API 密钥配置更多订阅平台，保存后自动刷新并在总览可见", async () => {
  let kimiConfigured = false;
  local.mockImplementation(async (_token, path, body, method) => {
    if (path === "/usage/providers") {
      return { providers: [{ provider: "kimi-code", configured: kimiConfigured, ...(kimiConfigured ? { region: "cn" } : {}) }] };
    }
    if (path === "/usage/kimi-code/config" && method === "PUT") {
      expect(body).toEqual({ apiKey: "sk-kimi-12345678", region: "cn" });
      kimiConfigured = true;
      return { config: { provider: "kimi-code", configured: true, region: "cn" } };
    }
    if (path === "/usage/kimi-code/config" && method === "DELETE") {
      kimiConfigured = false;
      return { config: { provider: "kimi-code", configured: false } };
    }
    if (path === "/usage/kimi-code" || path === "/usage/kimi-code/refresh") {
      return kimiConfigured
        ? { status: "ready", plan: "Pro", sourceTag: "kimi.com", snapshot: { observedAt: Date.now(), windows: [{ durationMinutes: 300, usedPercent: 30, resetsAt: Date.now() + 60_000 }] } }
        : { status: "idle", reason: "not_configured", snapshot: null };
    }
    if (path === "/clients") return { clients: [] };
    return { status: "idle", snapshot: null };
  });
  const { host, panel } = setup();
  try {
    await panel.open("usage");
    const addKimi = host.all().find(node => node.textContent === "+ Kimi Code")!;
    expect(addKimi.hidden).toBe(false);
    addKimi.dispatchEvent(new Event("click"));
    const kimiCard = host.all().find(node => node.dataset.provider === "kimi-code")!;
    await vi.waitFor(() => expect(kimiCard.hidden).toBe(false));
    const form = kimiCard.all().find(node => node.className === "usage-api-config")!;
    expect(form.hidden).toBe(false);
    const keyInput = form.all().find(node => (node as unknown as { type?: string }).type === "password")!;
    keyInput.value = "sk-kimi-12345678";
    form.all().find(node => node.textContent === "国内站")!.dispatchEvent(new Event("click"));
    form.requestSubmit();
    await vi.waitFor(() => expect(kimiCard.all().some(node => node.textContent === "剩余 70%")).toBe(true));
    expect(kimiCard.all().some(node => node.textContent === "Pro")).toBe(true);
    expect(keyInput.value).toBe("");
  } finally { panel.dispose(); }
});

it.each(["PUT", "DELETE"])("收起用量面板时等待 %s 完成，清除密钥输入且不发起后台读取", async method => {
  const pending = pendingResult();
  const { host, panel } = setup();
  local.mockImplementation(async (_token, path, _body, verb) => {
    if (path === "/usage/providers") return { providers: [{ provider: "kimi-code", configured: true }] };
    if (path === "/usage/kimi-code/config" && verb === method) return pending.promise;
    return { status: "idle", snapshot: null };
  });
  try {
    await panel.open("kimi-code-usage");
    const card = host.all().find(node => node.dataset.provider === "kimi-code")!;
    card.all().find(node => node.textContent === t.usageEditConfig)!.dispatchEvent(new Event("click"));
    const form = card.all().find(node => node.className === "usage-api-config")!;
    const input = form.all().find(node => (node as unknown as { type?: string }).type === "password")!;
    local.mockClear();
    input.value = "test-key-value";
    if (method === "PUT") form.requestSubmit();
    else form.all().find(node => node.textContent === t.usageClearConfig)!.dispatchEvent(new Event("click"));
    panel.close();
    let idle = false;
    const finished = panel.waitIdle().then(() => { idle = true; });
    await vi.waitFor(() => expect(local).toHaveBeenCalledWith("local-token", "/usage/kimi-code/config", method === "PUT" ? expect.any(Object) : undefined, method));
    expect(idle).toBe(false);
    expect(input.value).toBe("");
    pending.resolve({ config: { provider: "kimi-code", configured: method === "PUT" } });
    await finished;
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(local.mock.calls.map(([, path]) => path)).toEqual(["/usage/kimi-code/config"]);
  } finally { panel.dispose(); }
});

it("删除 API 配置后，迟到的上一轮读取不能恢复旧账户信息", async () => {
  const reading = pendingResult();
  const { host, panel } = setup();
  local.mockImplementation(async (_token, path) => {
    if (path === "/usage/providers") return { providers: [{ provider: "glm", configured: true }] };
    if (path === "/usage/glm/config") return { config: { provider: "glm", configured: false } };
    if (path === "/usage/glm/refresh") return reading.promise;
    return { status: "idle", snapshot: null };
  });
  try {
    const opening = panel.open("glm-usage");
    await vi.waitFor(() => expect(local.mock.calls.some(([, path]) => path === "/usage/glm/refresh")).toBe(true));
    const card = host.all().find(n => n.dataset.provider === "glm")!;
    card.all().find(n => n.textContent === t.usageEditConfig)!.dispatchEvent(new Event("click"));
    card.all().find(n => n.textContent === t.usageClearConfig)!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(card.all().some(n => n.textContent === t.usageConfigCleared)).toBe(true));
    reading.resolve({ status: "ready", plan: "old-account", snapshot: { observedAt: Date.now(),
      windows: [{ durationMinutes: 300, usedPercent: 98, resetsAt: Date.now() + 60_000 }] } });
    await opening;
    expect(card.all().some(n => n.textContent === "old-account")).toBe(false);
    expect(card.all().some(n => n.textContent === t.usageApiNotConfigured)).toBe(true);
  } finally { panel.dispose(); }
});

it.each(["打开", "刷新"])("总览与刷新重叠，%s先返回都只展示最新配置的卡片", async first => {
  const openingList = pendingResult();
  const refreshList = pendingResult();
  const { host, panel } = setup();
  let lists = 0;
  local.mockImplementation(async (_token, path) => {
    if (path === "/usage/providers") return ++lists === 1 ? openingList.promise : refreshList.promise;
    return { status: "idle", snapshot: null };
  });
  const visible = (source: string) => host.all().some(n => n.dataset.provider === source && !n.hidden);
  const reload = () => host.all().find(n => n.className === "panel-reload")!.dispatchEvent(new Event("click"));
  const old = () => openingList.resolve({ providers: [{ provider: "glm", configured: true }] });
  const latest = () => refreshList.resolve({ providers: [{ provider: "openrouter", configured: true }] });
  try {
    const opening = panel.open("usage");
    await vi.waitFor(() => expect(lists).toBe(1));
    reload();
    await vi.waitFor(() => expect(lists).toBe(2));
    if (first === "打开") { old(); await opening; latest(); }
    else { latest(); await new Promise(resolve => setTimeout(resolve, 0)); old(); }
    await opening;
    await vi.waitFor(() => expect(visible("openrouter")).toBe(true));
    expect(visible("glm")).toBe(false);
    expect(local.mock.calls.filter(([, path]) => path === "/usage/openrouter/refresh")).toHaveLength(1);
    expect(local.mock.calls.some(([, path]) => path === "/usage/glm")).toBe(false);
  } finally { panel.dispose(); }
});

it.each(["换来源", "换账号"])("明细刷新期间回到总览，%s后卡片和读数随新配置更新", async change => {
  const refreshList = pendingResult();
  const { host, panel } = setup();
  let lists = 0, readings = 0;
  local.mockImplementation(async (_token, path) => {
    if (path === "/usage/providers") return ++lists === 1
      ? { providers: [{ provider: "glm", configured: true, updatedAt: "2026-12-26T01:00:00.000Z" }] }
      : refreshList.promise;
    if (path === "/usage/glm/refresh") return { status: "ready", plan: ++readings === 1 ? "old-plan" : "new-plan",
      snapshot: { observedAt: Date.now(), windows: [{ durationMinutes: 300, usedPercent: 40, resetsAt: Date.now() + 60000 }] } };
    return { status: "idle", snapshot: null };
  });
  const visible = (source: string) => host.all().some(n => n.dataset.provider === source && !n.hidden);
  try {
    await panel.open("glm-usage");
    expect(readings).toBe(1);
    host.all().find(n => n.className === "panel-reload")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(lists).toBe(2));
    host.all().find(n => n.textContent === t.usageOverview)!.dispatchEvent(new Event("click"));
    refreshList.resolve({ providers: [
      { provider: "glm", configured: change === "换账号", updatedAt: "2026-12-26T02:00:00.000Z" },
      { provider: "openrouter", configured: change === "换来源" },
    ] });
    if (change === "换来源") {
      await vi.waitFor(() => expect(visible("openrouter")).toBe(true));
      expect(visible("glm")).toBe(false);
      expect(readings).toBe(1);
    } else {
      await vi.waitFor(() => expect(host.all().some(n => n.textContent === "new-plan")).toBe(true));
      expect(host.all().some(n => n.textContent === "old-plan")).toBe(false);
      expect(readings).toBe(2);
    }
    expect(lists).toBe(2);
  } finally { panel.dispose(); }
});

function submitGlmChange(card: PanelNode, method: string) {
  if (method === "PUT") {
    const form = card.all().find(n => n.className === "usage-api-config")!;
    form.all().find(n => (n as unknown as { type?: string }).type === "password")!.value = "fixture-key";
    form.requestSubmit();
  } else {
    card.all().find(n => n.textContent === t.usageEditConfig)!.dispatchEvent(new Event("click"));
    card.all().find(n => n.textContent === t.usageClearConfig)!.dispatchEvent(new Event("click"));
  }
}

it.each([
  ["PUT", "返回"], ["DELETE", "返回"], ["PUT", "收起"], ["DELETE", "写入失败"],
] as const)("提交 %s 后%s，速览只等待已提交的来源配置，本机行立即可见", async (method, action) => {
  const { host, panel } = setup();
  const pending = pendingResult();
  let configured = method === "DELETE";
  local.mockImplementation(async (_token, path, _body, verb) => {
    if (path === "/usage/providers") return { providers: [{ provider: "glm", configured }] };
    if (path === "/usage/glm/config" && verb === method) {
      await pending.promise;
      if (action === "写入失败") throw new Error("write failed");
      configured = method === "PUT";
      return { config: { provider: "glm", configured } };
    }
    return { status: "idle", snapshot: null };
  });
  const providers = vi.fn(async () => [{ provider: "glm" as const, configured }]);
  const read = vi.fn(async (): Promise<AgentUsageView> => ({ status: "idle", snapshot: null }));
  const summary = createUsageSummary({
    access: async () => "test", read, providers, waitForWrites: panel.waitForUsageWrites,
    clients: async () => [], details: vi.fn(), back: vi.fn(),
  });
  try {
    await panel.open("glm-usage");
    const card = host.all().find(n => n.dataset.provider === "glm")!;
    submitGlmChange(card, method);
    await vi.waitFor(() => expect(local.mock.calls.some(([, path]) => path === "/usage/glm/config")).toBe(true));
    panel.close();
    const opening = summary.open();
    await vi.waitFor(() => expect(read.mock.calls.length).toBeGreaterThanOrEqual(3));
    expect(read).toHaveBeenCalledTimes(3);
    expect(providers).not.toHaveBeenCalled();
    if (action === "收起") summary.close();
    pending.resolve(undefined);
    await opening;
    const shown = (summary.root as unknown as PanelNode).children.find(row => row.dataset.provider === "glm")!;
    expect(providers).toHaveBeenCalledTimes(action === "收起" ? 0 : 1);
    expect(shown.hidden).toBe(action === "收起" || !configured);
    expect(read).toHaveBeenCalledTimes(shown.hidden ? 3 : 4);
  } finally { pending.resolve(undefined); summary.close(); panel.dispose(); }
});

it.each(["PUT", "DELETE"])("明细提交 %s 后立即切到总览，完成时同步卡片可见性", async method => {
  const pending = pendingResult();
  const { host, panel } = setup();
  local.mockImplementation(async (_token, path, _body, verb) => {
    if (path === "/usage/providers") return { providers: [{ provider: "glm", configured: method === "DELETE" }] };
    if (path === "/usage/glm/config" && verb === method) return pending.promise;
    return { status: "idle", snapshot: null };
  });
  try {
    await panel.open("glm-usage");
    const card = host.all().find(n => n.dataset.provider === "glm")!;
    submitGlmChange(card, method);
    await vi.waitFor(() => expect(local.mock.calls.some(([, path]) => path === "/usage/glm/config")).toBe(true));
    host.all().find(n => n.textContent === t.usageOverview)!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(card.hidden).toBe(method === "PUT"));
    pending.resolve({ config: { provider: "glm", configured: method === "PUT" } });
    await vi.waitFor(() => expect(card.hidden).toBe(method === "DELETE"));
    expect(local.mock.calls.filter(([, path]) => path === "/usage/glm/refresh")).toHaveLength(1);
  } finally { panel.dispose(); }
});

it.each([
  ["usage", false], ["openrouter-usage", false], ["usage", true], ["openrouter-usage", true],
] as const)("保存期间关闭重开 %s，旧读取失败=%s，写入成功后仍能取得全部配置", async (target, staleFailure) => {
  const pending = pendingResult(), list = pendingResult();
  let reads = 0;
  const { host, panel } = setup();
  const oldList = { providers: [{ provider: "openrouter", configured: true }] };
  const after = { provider: "glm", configured: true };
  local.mockImplementation(async (_token, path) => {
    if (path === "/usage/providers") {
      reads++;
      if (reads === 1) return { providers: [] };
      if (reads === 2) {
        const result = await list.promise;
        if (staleFailure) throw new Error("superseded");
        return result;
      }
      return { providers: [...oldList.providers, after] };
    }
    if (path === "/usage/glm/config") return pending.promise;
    return { status: "idle", snapshot: null };
  });
  const card = (key: string) => host.all().find(n => n.dataset.provider === key)!;
  try {
    await panel.open("glm-usage");
    const form = card("glm").all().find(n => n.className === "usage-api-config")!;
    form.all().find(n => (n as unknown as { type?: string }).type === "password")!.value = "fixture-key";
    form.requestSubmit();
    await vi.waitFor(() => expect(local.mock.calls.some(([, path]) => path === "/usage/glm/config")).toBe(true));
    panel.close();
    const reopening = panel.open(target);
    await vi.waitFor(() => expect(reads).toBe(2));
    pending.resolve({ config: after });
    await panel.waitIdle();
    await new Promise(resolve => setTimeout(resolve, 0));
    list.resolve(oldList);
    await reopening;
    expect(card("openrouter").hidden).toBe(false);
    expect(local.mock.calls.some(([, path]) => path === "/usage/openrouter")).toBe(true);
    expect(card("glm").hidden).toBe(target === "openrouter-usage");
    if (target === "openrouter-usage") expect(local.mock.calls.some(([, path]) => path === "/usage/glm/refresh")).toBe(false);
  } finally { list.resolve(oldList); pending.resolve({ config: after }); panel.dispose(); }
});

it("来源配置暂不可读时不引导覆盖密钥，重试成功后才显示真实状态", async () => {
  const { host, panel, byClass } = setup();
  let fail = true;
  local.mockImplementation(async (_token, path) => {
    if (path === "/usage/providers") {
      if (fail) throw new AssistantClientError("runtime_unavailable");
      return { providers: [{ provider: "glm", configured: true }] };
    }
    return { status: "idle", snapshot: null };
  });
  try {
    await panel.open("usage");
    expect(byClass("usage-more-providers").hidden).toBe(true);
    expect(host.all().some(n => !n.hidden && n.textContent === t.briefSourcesFailed)).toBe(true);
    panel.close();
    await panel.open("glm-usage");
    const card = host.all().find(n => n.dataset.provider === "glm")!;
    const child = (cls: string) => card.all().find(n => n.className === cls)!;
    expect(child("usage-api-config").hidden).toBe(true);
    expect(child("usage-config-toggle").hidden).toBe(true);
    expect(child("agent-usage-status").textContent).toBe(t.briefSourcesFailed);
    expect(local.mock.calls.some(([, path]) => path.startsWith("/usage/glm"))).toBe(false);
    fail = false;
    byClass("panel-reload").dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(child("usage-config-toggle").textContent).toBe(t.usageEditConfig));
    expect(child("usage-config-toggle").hidden).toBe(false);
  } finally { panel.dispose(); }
});

it("手动刷新 OpenRouter 高于告急阈值，只同步新鲜的周期去重键与时间", async () => {
  const recover = vi.fn();
  const { panel } = setup({ openrouter: { isEnabled: () => true, setEnabled: vi.fn(), recover } });
  const observedAt = Date.now();
  const configUpdatedAt = "2026-12-26T01:00:00.000Z";
  local.mockImplementation(async (_token, path) => {
    if (path === "/usage/providers") return { providers: [{ provider: "openrouter", configured: true }] };
    return { status: "ready", configUpdatedAt, sourceTag: "private-label", snapshot: {
      observedAt: path.endsWith("/refresh") ? observedAt : observedAt - 180_000, windows: [
        { durationMinutes: 1440, resetsAt: null, usedPercent: 89.96, label: "密钥剩余额度", valueText: "private-amount" },
      ],
    } };
  });
  try {
    await panel.open("openrouter-usage");
    expect(recover.mock.calls).toEqual([[configUpdatedAt + ":密钥剩余额度:period-1440", observedAt]]);
  } finally { panel.dispose(); }
});

it("关闭后迟到的配置列表不再启动用量采集", async () => {
  const list = pendingResult();
  const { panel } = setup();
  local.mockImplementation(async (_token, path) => path === "/usage/providers" ? list.promise : { status: "idle", snapshot: null });
  try {
    const opening = panel.open("usage");
    await vi.waitFor(() => expect(local).toHaveBeenCalledOnce());
    panel.close();
    list.resolve({ providers: [{ provider: "glm", configured: true }] });
    await opening;
    expect(local).toHaveBeenCalledOnce();
  } finally { panel.dispose(); }
});

it("撤销后重新打开 Claude 额度，旧请求迟到也不能恢复上轮告急读数", async () => {
  const first = pendingResult();
  local.mockImplementationOnce(() => first.promise)
    .mockResolvedValueOnce({ status: "idle", snapshot: null })
    .mockResolvedValueOnce({ clients: [{ name: "claude-code-usage", scopes: ["observe"], revokedAt: "2026-12-12" }] });
  const { host, panel } = setup();
  try {
    const old = panel.open("claude-usage");
    await vi.waitFor(() => expect(local).toHaveBeenCalledTimes(1));
    panel.close();
    const next = panel.open("claude-usage");
    await vi.waitFor(() => expect(local).toHaveBeenCalledTimes(3));
    await next;
    first.resolve({ status: "ready", snapshot: { observedAt: Date.now(), windows: [
      { durationMinutes: 300, usedPercent: 99, resetsAt: Date.now() + 60_000 },
    ] } });
    await old;
    expect(host.all().some(node => node.textContent.includes("授权已撤销"))).toBe(true);
    expect(host.all().some(node => node.dataset.usage === "low")).toBe(false);
  } finally { panel.dispose(); }
});

it("Claude 用量入口只读取本机快照，切换 Codex 后按需刷新", async () => {
  local.mockResolvedValue({ status: "ready", snapshot: { observedAt: Date.now(), windows: [
    { durationMinutes: 300, usedPercent: 93, resetsAt: Date.now() + 60_000 },
  ] } });
  const { host, panel } = setup();
  try {
    await panel.open("claude-usage");
    expect(host.dataset.tab).toBe("usage");
    expect(local.mock.calls.map(([, path]) => path)).toEqual(["/usage/claude-code"]);
    const providerButton = (name: string) => host.all().find(node => node.textContent === name &&
      node.attributes["aria-pressed"] !== undefined);
    expect(providerButton("Claude Code")?.attributes["aria-pressed"]).toBe("true");
    expect(host.all().find(node => node.textContent === "剩余 7%")).toBeDefined();

    providerButton("Codex")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(local.mock.calls.map(([, path]) => path)).toEqual([
      "/usage/claude-code", "/usage/codex", "/usage/codex/refresh",
    ]));
  } finally {
    panel.dispose();
  }
});

it.each([
  { clients: [{ name: "claude-code", scopes: ["observe"] }], hint: "尚未授权" },
  { clients: [{ name: "claude-code-usage", scopes: ["observe"], revokedAt: "2026-01-01" }], hint: "授权已撤销" },
  { clients: [{ name: "claude-code-usage", scopes: ["observe"], revokedAt: "2026-01-01" },
    { name: "claude-code-usage", scopes: ["observe"], revokedAt: null }], hint: "正在等状态栏上报" },
])("Claude 无读数时检查独立额度授权，提示 $hint", async ({ clients, hint }) => {
  local.mockImplementation(async (_, path) => path === "/clients" ? { clients } : { status: "idle", snapshot: null });
  const writeText = vi.fn();
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const { host, panel } = setup();
  try {
    await panel.open("claude-usage");
    expect(local.mock.calls.map(([, path]) => path)).toEqual(["/usage/claude-code", "/clients"]);
    expect(host.all().some(node => node.textContent.includes(hint))).toBe(true);
    expect(writeText).not.toHaveBeenCalled();
    host.all().find(node => node.textContent === "复制命令")!.dispatchEvent(new Event("click"));
    expect(writeText).toHaveBeenCalledWith(".\\maneki.cmd setup-claude-usage");
  } finally { panel.dispose(); }
});

it("读取失败不误报未授权，也不引导重复安装", async () => {
  local.mockRejectedValue(new Error("offline"));
  const { host, panel } = setup();
  try {
    await panel.open("claude-usage");
    expect(host.all().some(node => node.textContent.includes("未能读取本机用量"))).toBe(true);
    expect(host.all().find(node => node.className === "agent-usage-setup")?.hidden).toBe(true);
  } finally { panel.dispose(); }
});

it("过期和重置的窗口均不会标为额度告急", async () => {
  vi.useFakeTimers();
  const now = Date.now();
  local.mockResolvedValue({ status: "ready", snapshot: { observedAt: now, windows: [
    { durationMinutes: 300, usedPercent: 90, resetsAt: now + 1_000 },
    { durationMinutes: 10080, usedPercent: 91, resetsAt: now + 600_000 },
  ] } });
  const { host, panel } = setup();
  const states = () => host.all().flatMap(node => node.dataset.usage ?? []);
  try {
    await panel.open("claude-usage");
    expect(states()).toEqual(["low", "low"]);
    await vi.advanceTimersByTimeAsync(1000);
    expect(states()).toEqual(["previous", "low"]);
    await vi.advanceTimersByTimeAsync(299_000);
    expect(states()).toEqual(["previous", "previous"]);
  } finally { panel.dispose(); vi.useRealTimers(); }
});

it("已看见保留宿主等待，复制相同局部 ID 时包含来源", async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const session = { sessionId: "1", phase: "waiting_input", projectName: "repo", observedAt: 42, sequence: 3, selectionId: "fixture-epoch" };
  const observations = ["alpha", "beta"].map((sourceId) => ({
    host: "custom", clientId: "client", sourceId, profileId: "profile", connected: true, sessions: [session],
  }));
  let seen = false;
  call.mockImplementation(async () => ({ ...snapshot, observations: observations.map((source) => ({
    ...source, sessions: [{ ...session, acknowledged: seen && source.sourceId === "alpha" }],
  })) }));
  local.mockImplementation(async (_token, path) => { if (path === "/observations/ack") seen = true; });
  const { host, panel } = setup();
  const cards = () => host.all().filter((node) => node.dataset.phase === "waiting_input");
  try {
    await panel.open();
    const ack = cards()[0]!.all().find(node => node.textContent === t.acknowledgeWait)!;
    ack.focus();
    ack.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(cards()[1]!.all().some(node => node.textContent === t.acknowledgedWait)).toBe(true));
    expect(cards()[0]!.all().some(node => node.textContent === t.acknowledgeWait)).toBe(true);
    expect(cards()[1]!.contains(document.activeElement as unknown as PanelNode)).toBe(true);
    expect(local).toHaveBeenCalledWith("local-token", "/observations/ack",
      { clientId: "client", sourceId: "alpha", host: "custom", sessionId: "1", sequence: 3, selectionId: "fixture-epoch" });
    expect(cards()).toHaveLength(2);
    cards()[0]!.all().find((node) => node.textContent === "复制定位信息")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(writeText).toHaveBeenCalledWith("外部来源 / repo / 1 / profile / client / beta"));
  } finally { panel.dispose(); }
});

it("只在用户打开面板时授予首次个人数据权限", async () => {
  credential.mockRejectedValueOnce(new AssistantClientError("assistant_credential_pairing_required"));
  const { panel } = setup();
  try {
    await panel.reuse();
    expect(call).not.toHaveBeenCalled();
    await panel.open();
    expect(credential.mock.calls).toEqual([[false], [true]]);
    expect(call).toHaveBeenCalledWith("local-token", "/snapshot", undefined, "GET", { signal: expect.any(AbortSignal) });
  } finally { panel.dispose(); }
});

it("把等待中的宿主置顶并按纯文本显示摘要", async () => {
  call.mockResolvedValue({
    ...snapshot,
    observations: [
      { host: "dsh", connected: true, sessions: [{ phase: "working", projectName: "后台项目", observedAt: 2000 }] },
      { host: "codex", connected: true, sessions: [{ phase: "waiting_input", projectName: "等待项目", summary: "<img>", observedAt: 1000 }] },
    ],
  });
  const { host, panel } = setup();
  try {
    await panel.open();
    const cards = host.all().filter((node) => node.dataset.phase);
    expect(cards.map((card) => card.children[0]?.textContent)).toEqual(["Codex", "dsh"]);
    expect(cards[0]?.children.some((node) => node.textContent === "<img>")).toBe(true);
  } finally { panel.dispose(); }
});

it("按状态与宿主分组时只统计当前列表，保留各组顺序和展开项，不重读快照", async () => {
  const row = (phase: string, observedAt: number) => ({
    sessionId: String(observedAt), projectName: "river", phase, observedAt,
  });
  call.mockResolvedValue({ ...snapshot, observations: [
    { host: "codex", sourceId: "a", connected: true, sessions: [row("waiting_input", 5), row("completed", 4)] },
    { host: "dsh", sourceId: "b", connected: true, sessions: [row("thinking", 7), row("waiting_input", 2)] },
    { host: "codex", sourceId: "c", connected: false, sessions: [row("working", 8)] },
  ] });
  const { host, panel } = setup();
  try {
    await panel.open();
    const labels = () => host.all().filter(node => node.className === "session-group").map(node => node.textContent);
    const phases = () => host.all().filter(node => node.dataset.phase).map(node => node.dataset.phase);
    expect(labels()).toEqual(["待回应 · 2", "进行中 · 1", "其余在线 · 1", "离线 · 1"]);
    const calls = call.mock.calls.length;
    const actions = () => host.all().filter(node => node.className === "session-actions");
    const more = actions()[1]!.children.at(-1)! as PanelNode & { open: boolean };
    more.open = true;
    const byHost = host.all().find(node => node.textContent === "按宿主")!;
    byHost.focus();
    byHost.dispatchEvent(new Event("click"));
    expect(document.activeElement).toBe(byHost);
    expect(byHost.attributes["aria-pressed"]).toBe("true");
    expect(labels()).toEqual(["Codex · 3", "dsh · 2"]);
    expect(phases()).toEqual(["waiting_input", "completed", "offline", "waiting_input", "thinking"]);
    expect(actions()[3]!.children.at(-1)).toHaveProperty("open", true);
    host.all().find(node => node.textContent === "按状态")!.dispatchEvent(new Event("click"));
    expect(phases()).toEqual(["waiting_input", "waiting_input", "thinking", "completed", "offline"]);
    expect(call).toHaveBeenCalledTimes(calls);
  } finally { panel.dispose(); }
});

it("结束和离线的 Codex 条目只给复制入口，不发起切窗", async () => {
  const session = { sessionId: "019deabc-0000-7000-abcd-000000000000", projectName: "project", observedAt: 123 };
  call.mockResolvedValue({ ...snapshot, observations: [
    { host: "codex", sourceId: "a", connected: true, sessions: [{ ...session, phase: "completed" }] },
    { host: "codex", sourceId: "b", connected: false, sessions: [{ ...session, phase: "waiting_input" }] },
  ] });
  invokeNative.mockResolvedValue(true);
  const { host, panel } = setup();
  try {
    await panel.open();
    const primary = host.all().filter(node => node.className === "session-primary");
    expect(primary.map(node => node.textContent)).toEqual([t.copyLocation, t.copyLocation]);
  } finally { panel.dispose(); }
});

it("大量已完成和离线记录不会挤走活跃会话，统计按截断前的快照计算", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  const row = (phase: string, observedAt: number) => ({ sessionId: String(observedAt), phase, observedAt, projectName: "sample" });
  call.mockResolvedValue({ ...snapshot, observations: [
    { connected: false, sessions: [row("waiting_input", 99)] },
    { connected: true, sessions: [
      ...Array.from({ length: 20 }, (_, i) => row("completed", 10 + i)),
      row("working", 2), row("thinking", 3), row("waiting_input", 1),
    ] },
  ] });
  const { host, panel } = setup();
  try {
    await panel.open();
    const phases = host.all().filter(node => node.dataset.phase).map(node => node.dataset.phase);
    expect(phases).toHaveLength(20);
    expect(host.all().filter(node => node.className === "session-group").map(node => node.textContent))
      .toEqual(["待回应 · 1", "进行中 · 2", "其余在线 · 17"]);
    expect(phases.slice(0, 4)).toEqual(["waiting_input", "thinking", "working", "completed"]);
    expect(host.all().some(node => node.textContent === "1 个待回应 · 2 个进行中 · 共 24 个会话")).toBe(true);
    host.all().find(node => node.textContent === "管理连接")!.dispatchEvent(new Event("click"));
    expect(host.dataset.tab).toBe("settings");
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", expect.anything());
  } finally { panel.dispose(); }
});

it.each([
  ["primary", "Ctrl+Alt+M"],
  ["alternate", "Ctrl+Alt+Shift+M"],
  ["unavailable", "快捷键不可用"],
  ["unsupported", ""],
  ["future", ""],
])("看板只提示实际生效的宿主快捷键 · %s", async (registered, expected) => {
  invokeNative.mockImplementation(async command => command === "session_hotkey" ? registered : false);
  call.mockResolvedValue({ ...snapshot, observations: [{
    host: "dsh", clientId: "client", sourceId: "hook", connected: true,
    sessions: [{ sessionId: "s1", projectName: "river", phase: "waiting_input", observedAt: 10 }],
  }] });
  const { host, panel } = setup();
  try {
    await panel.open();
    const hint = host.all().find(node => node.className === "session-hotkey")!;
    expect(hint.hidden).toBe(!expected);
    expect(hint.textContent).toBe(expected);
    expect(invokeNative.mock.calls.filter(([name]) => name === "session_hotkey")).toHaveLength(1);
  } finally { panel.dispose(); }
});

it("切窗前重读轮次，新等待替换旧卡片时不切宿主也不确认", async () => {
  invokeNative.mockImplementation(async command => command === "can_focus_host_window");
  const reply = (selectionId: string) => ({ ...snapshot, observations: [{
    host: "claude-code", clientId: "client", sourceId: "hook", connected: true,
    sessions: [{ sessionId: "s1", selectionId, projectName: "river", phase: "waiting_input",
      observedAt: 10, focusHint: { app: "vscode", pid: 123 } }],
  }] });
  call.mockResolvedValue(reply("previous"));
  const { host, panel } = setup();
  try {
    await panel.open();
    const primary = host.all().find(node => node.className === "session-primary")!;
    expect(primary.textContent).toBe(t.focusHostWindow);
    call.mockResolvedValue(reply("replacement"));
    primary.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(host.all().some(node => node.textContent === t.sessionChanged)).toBe(true));
    expect(invokeNative).not.toHaveBeenCalledWith("focus_host_window", expect.anything());
    expect(local).not.toHaveBeenCalledWith("local-token", "/observations/ack", expect.anything());
  } finally { panel.dispose(); }
});

it("未看见的待答排在较新的已看见项前，先排序再截断，显式定位仍锁定所选轮次", async () => {
  const { panel, host } = setup();
  const row = (id: string, observedAt: number, acknowledged: boolean) => ({
    sessionId: id, selectionId: "round-" + id, projectName: id, phase: "waiting_input", observedAt, acknowledged,
  });
  const waits = Array.from({ length: 20 }, (_, i) => row("seen-" + i, 100 + i, true));
  const source = { clientId: "client", sourceId: "local", host: "dsh" };
  const data = { ...snapshot, observations: [{ ...source, connected: true, sessions: [
    ...waits, row("unseen-old", 1, false), row("unseen-new", 2, false),
  ] }] };
  call.mockResolvedValue(data);
  const cards = () => host.all().filter(node => node.dataset.phase);
  const projects = () => cards().map(card => card.all().find(n => n.className === "session-project")?.textContent);
  try {
    await panel.open();
    expect(cards()).toHaveLength(20);
    expect(projects().slice(0, 3)).toEqual(["unseen-new", "unseen-old", "seen-19"]);
    expect(host.all().some(n => n.textContent === t.sessionCounts(22, 0, 22))).toBe(true);
    expect(host.all().filter(n => n.className === "session-group").map(n => n.textContent)).toEqual(["待回应 · 20"]);
    const options = { codexAvailable: false, hostFocusAvailable: true };
    invokeNative.mockResolvedValue(true);
    expect(await panel.focusLatestActionable(options)).toMatchObject({
      focused: true, target: { sessionId: "unseen-new", selectionId: "round-unseen-new" },
    });
    const selected = { ...source, sessionId: "seen-0", selectionId: "round-seen-0" };
    await panel.open("sessions", selected);
    expect(cards()[0]?.dataset.selected).toBe("true");
    expect(projects()[0]).toBe("seen-0");
    expect(await panel.returnIfCurrent(selected, () => true, options)).toBe(true);
    expect(invokeNative).toHaveBeenLastCalledWith("focus_host_window", { request: { host: "dsh", projectName: "seen-0" } });
    data.observations[0]!.sessions = waits;
    expect((await panel.focusLatestActionable(options)).target?.sessionId).toBe("seen-19");
  } finally { panel.dispose(); }
});

it("快捷键在同一优先级使用最新在线待答，读取过程中断线或取消不切窗", async () => {
  const row = { projectName: "river", observedAt: 3, focusPidAt: 1, focusHint: { app: "vscode", pid: 123 } };
  const result = { ...snapshot, observations: [
    { clientId: "c", sourceId: "other", host: "cursor", connected: false,
      sessions: [{ ...row, sessionId: "offline", phase: "waiting_input", observedAt: 99 }] },
    { clientId: "c", sourceId: "hook", host: "claude-code", connected: true,
      sessions: [{ ...row, sessionId: "working", phase: "working", observedAt: 6 },
        { ...row, sessionId: "latest", phase: "waiting_input", selectionId: "round" }] },
  ] };
  const { panel } = setup();
  const options = { codexAvailable: false, hostFocusAvailable: true };
  try {
    call.mockResolvedValue(result);
    invokeNative.mockResolvedValue(true);
    expect(await panel.focusLatestActionable(options)).toMatchObject({
      focused: true, target: { sourceId: "hook", sessionId: "latest", selectionId: "round" },
    });
    expect(invokeNative).toHaveBeenLastCalledWith("focus_host_window",
      { request: { host: "claude-code", projectName: "river", app: "vscode", pid: 123, focusPidAt: 1 } });
    call.mockImplementationOnce(async () => { panel.notify("disconnected"); return result; });
    expect((await panel.focusLatestActionable(options)).focused).toBe(false);
    expect((await panel.focusLatestActionable(options, () => false)).focused).toBe(false);
    expect(invokeNative.mock.calls.filter(([name]) => name === "focus_host_window")).toHaveLength(1);
  } finally { panel.dispose(); }
});

it("只有可定位的 Codex 卡片在点击后交给宿主，保留等待状态", async () => {
  const id = "019deabc-0000-7000-abcd-000000000000";
  const sessions = (sessionId: string) => [{ sessionId, projectName: "project", phase: "waiting_input", observedAt: 123 }];
  call.mockResolvedValue({ ...snapshot, observations: [
    { host: "codex", connected: true, sessions: [...sessions(id), ...sessions("local-1")] },
    { host: "custom", connected: true, sessions: sessions(id) },
  ] });
  invokeNative.mockImplementation(async (command) => command === "can_return_to_codex");
  const { host, panel } = setup();
  try {
    await panel.open();
    const links = host.all().filter((node) => node.textContent === "回到 Codex 会话");
    expect(links).toHaveLength(1);
    expect(invokeNative).not.toHaveBeenCalledWith("return_to_codex", expect.anything());
    links[0]!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(invokeNative).toHaveBeenCalledWith("return_to_codex", { sessionId: id }));
    expect(local).not.toHaveBeenCalledWith("local-token", "/observations/ack", expect.anything());
  } finally { panel.dispose(); }
});

it("同宿主同名项目显示不同会话短标识，复制保留完整会话 ID", async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const sessions = [
    { sessionId: "fixture-session-aaaaaaaa", projectName: "同名项目", phase: "waiting_input", observedAt: 3000 },
    { sessionId: "fixture-session-bbbbbbbb", projectName: "同名项目", phase: "waiting_input", observedAt: 2000 },
    { sessionId: "fixture-session-cccccccc", projectName: "其他项目", phase: "working", observedAt: 1000 },
    { sessionId: "first-dddddddd", projectName: "末尾冲突", phase: "working", observedAt: 900 },
    { sessionId: "second-dddddddd", projectName: "末尾冲突", phase: "working", observedAt: 800 },
  ];
  call.mockResolvedValue({ ...snapshot, observations: [{ host: "dsh", connected: true, sessions }] });
  const { host, panel } = setup();
  try {
    await panel.open();
    const cards = host.all().filter((node) => node.dataset.phase);
    expect(cards[0]!.children.map((node) => node.textContent)).toContain("会话 …aaaaaaaa");
    expect(cards[1]!.children.map((node) => node.textContent)).toContain("会话 …bbbbbbbb");
    expect(cards[2]!.children.some((node) => node.textContent.includes("cccccccc"))).toBe(false);
    expect(cards[3]!.children.map((node) => node.textContent)).toContain("会话 first-dddddddd");
    expect(cards[4]!.children.map((node) => node.textContent)).toContain("会话 second-dddddddd");
    cards[1]!.all().find((node) => node.textContent === "复制定位信息")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(writeText).toHaveBeenCalledWith("dsh / 同名项目 / fixture-session-bbbbbbbb"));
  } finally { panel.dispose(); }
});

it("同名项目优先显示父目录，同一父目录仍显示会话 ID", async () => {
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const sessions = [
    ["same-dir-11111111", "同名", "work"],
    ["same-dir-22222222", "同名", "work"],
    ["other-dir-33333333", "同名", "实验"],
    ["legacy-id-44444444", "同名", undefined],
    ["different-55555555", "独立项目", "work"],
  ].map(([sessionId, projectName, projectParent], index) => ({
    sessionId, projectName, projectParent, phase: "working", observedAt: 1000 - index,
  }));
  call.mockResolvedValue({ ...snapshot, observations: [{ host: "dsh", connected: true, sessions }] });
  const { host, panel } = setup();
  try {
    await panel.open();
    const cards = host.all().filter((node) => node.dataset.phase);
    expect(cards.map((card) => card.children[1]?.textContent))
      .toEqual(["work/同名", "work/同名", "实验/同名", "同名", "独立项目"]);
    expect(cards.map((card) => card.children.find((node) => node.textContent.startsWith("会话 "))?.textContent))
      .toEqual(["会话 …11111111", "会话 …22222222", undefined, "会话 …44444444", undefined]);
    cards[2]!.all().find((node) => node.textContent === "复制定位信息")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(writeText).toHaveBeenCalledWith("dsh / 实验/同名 / other-dir-33333333"));
  } finally { panel.dispose(); }
});

it.each([{ observations: [] }, { observations: [{ sessions: [] }] }])("空看板可直接打开连接子页 %#", async ({ observations }) => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  call.mockResolvedValue({ ...snapshot, observations });
  const { host, panel } = setup();
  try {
    await panel.open();
    host.all().find((node) => node.textContent === "查看连接")!.dispatchEvent(new Event("click"));
    expect(host.dataset.tab).toBe("settings");
    expect(host.all().find((node) => node.className === "pet-connections")?.hidden).toBe(false);
    expect(host.all().find((node) => node.textContent === "连接")?.attributes["aria-pressed"]).toBe("true");
    expect(host.dataset.settingsPage).toBe("connections");
    panel.backOrClose();
    expect(host.dataset.tab).toBe("sessions");
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", expect.anything());
  } finally { panel.dispose(); }
});

it("设置页只显示外部授权并可撤销对应客户端", async () => {
  local.mockImplementation(async (_token, path) => path === "/clients" ? {
    clients: [
      { clientId: "internal", name: "desktop-assistant", scopes: ["desktop", "express"] },
      { clientId: "shell", name: "desktop-shell", scopes: ["express", "notify", "settings"] },
      { clientId: "external", name: "orca", scopes: ["briefing"] },
    ],
  } : { revoked: "external" });
  const { host, panel } = setup();
  try {
    await panel.open("settings");
    expect(local).not.toHaveBeenCalledWith("local-token", "/clients");
    expect(host.dataset.settingsPage).toBe("home");
    host.all().find(node => node.textContent === "连接")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(host.all().some(node => node.attributes["aria-label"] === "撤销授权 orca")).toBe(true));
    expect(host.all().some((node) => ["desktop-assistant", "desktop-shell"].includes(node.textContent))).toBe(false);
    host.all().find((node) => node.attributes["aria-label"] === "撤销授权 orca")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(local).toHaveBeenCalledWith("local-token", "/clients/revoke", { clientId: "external" }));
  } finally { panel.dispose(); }
});

it("设置页按用户点击配置指定宿主并复制命名 Bot 的 MCP 配置", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  const writeText = vi.fn().mockResolvedValue(undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const config = '{"command":"maneki-runtime.exe","args":["bundle.mjs","mcp"],"env":{"MANEKI_TOKEN_FILE":"fixture.json"}}';
  const empty = { configured: false, installedEvents: 0, totalEvents: 7, legacyPreToolUse: false, mode: null, lastDrop: null };
  let codexInstalled = false;
  let pluginInstalled = false;
  invokeNative.mockImplementation(async (command, args) => {
    if (command === "bot_mcp_config") return config;
    if (command === "watchdog_status") {
      if (args.host === "opencode") return {
        ...empty, configured: pluginInstalled, totalEvents: 1, installedEvents: Number(pluginInstalled),
        mode: pluginInstalled ? "plugin" : null,
      };
      if (args.host === "claude-code") return { ...empty, totalEvents: 8 };
      return codexInstalled ? { ...empty, configured: true, installedEvents: 7, mode: "mcp" } : empty;
    }
    if (args?.host === "opencode") pluginInstalled = command === "setup_watchdog";
    if (args?.host === "codex") codexInstalled = command === "setup_watchdog";
    return undefined;
  });
  const { host, panel } = setup();
  const find = (label: string) => host.all().find((node) => node.textContent === label || node.attributes["aria-label"] === label)!;
  const click = (label: string) => find(label).dispatchEvent(new Event("click"));
  try {
    await panel.open("settings");
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", expect.anything());
    const section = (name: string) => host.all().find(node => node.className === name)!;
    expect(section("pet-preferences").hidden).toBe(false);
    expect(section("assistant-appearance").hidden).toBe(true);
    expect(section("pet-connections").hidden).toBe(true);
    expect(invokeNative).not.toHaveBeenCalledWith("watchdog_status", expect.anything());
    click("动作");
    expect(host.dataset.settingsPage).toBe("wardrobe");
    expect(section("settings-categories").hidden).toBe(true);
    expect(section("assistant-appearance").hidden).toBe(false);
    expect(section("pet-preferences").hidden).toBe(true);
    click("返回常用设置");
    expect(section("pet-preferences").hidden).toBe(false);
    expect(host.dataset.settingsPage).toBe("home");
    click("连接");
    expect(host.dataset.settingsPage).toBe("connections");
    expect(section("pet-connections").hidden).toBe(false);
    await vi.waitFor(() => expect(find("接入 Codex")).toHaveProperty("disabled", false));
    click("接入 Codex");
    click("接入 Claude Code");
    await vi.waitFor(() => expect(host.all().some((node) => node.textContent.includes("/hooks"))).toBe(true));
    const receipt = host.all().find(node => node.className === "assistant-notice")!;
    expect(receipt.textContent).toContain("/hooks");
    expect(receipt.dataset.tone).toBe("info");
    expect(invokeNative).toHaveBeenCalledWith("setup_watchdog", { host: "codex" });
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", { host: "claude-code" });
    await vi.waitFor(() => expect(find("接入 Claude Code")).toHaveProperty("disabled", false));
    expect(find("已配置 7/7 · MCP 模式")).toBeDefined();
    expect(invokeNative.mock.calls.filter(([cmd]) => cmd === "watchdog_status").map(([, args]) => args.host))
      .toEqual(["codex", "claude-code", "gemini-cli", "copilot-cli", "cursor", "opencode", "codex"]);
    expect(find("更新 Codex 配置")).toBeDefined();
    click("移除 Codex 托管 Hook");
    await vi.waitFor(() => expect(find("接入 Codex")).toHaveProperty("disabled", false));
    expect(invokeNative).toHaveBeenCalledWith("uninstall_watchdog", { host: "codex" });
    expect(find("移除 Codex 托管 Hook").hidden).toBe(true);
    click("接入 Claude Code");
    await vi.waitFor(() => expect(find("复制 Bot MCP 配置")).toHaveProperty("disabled", false));
    expect(invokeNative).toHaveBeenCalledWith("setup_watchdog", { host: "claude-code" });
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", { host: "gemini-cli" });
    click("接入 Gemini CLI");
    await vi.waitFor(() => expect(find("复制 Bot MCP 配置")).toHaveProperty("disabled", false));
    expect(invokeNative).toHaveBeenCalledWith("setup_watchdog", { host: "gemini-cli" });
    expect(host.all().some(node => node.textContent.includes("请重启终端会话"))).toBe(true);
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", { host: "copilot-cli" });
    click("接入 GitHub Copilot CLI");
    await vi.waitFor(() => expect(find("复制 Bot MCP 配置")).toHaveProperty("disabled", false));
    expect(invokeNative).toHaveBeenCalledWith("setup_watchdog", { host: "copilot-cli" });
    expect(host.all().some(node => node.textContent.includes("请重启 CLI"))).toBe(true);

    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", { host: "cursor" });
    click("接入 Cursor");
    await vi.waitFor(() => expect(find("接入 OpenCode")).toHaveProperty("disabled", false));
    expect(invokeNative).toHaveBeenCalledWith("setup_watchdog", { host: "cursor" });
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", { host: "opencode" });
    click("接入 OpenCode");
    await vi.waitFor(() => expect(find("更新 OpenCode 配置")).toHaveProperty("disabled", false));
    expect(find("已配置只读插件")).toBeDefined();
    expect(find("移除 OpenCode 插件").hidden).toBe(false);
    click("移除 OpenCode 插件");
    await vi.waitFor(() => expect(find("接入 OpenCode")).toHaveProperty("disabled", false));
    expect(invokeNative).toHaveBeenCalledWith("uninstall_watchdog", { host: "opencode" });
    expect(find("移除 OpenCode 插件").hidden).toBe(true);

    const name = find("Bot 客户端名称").children[0]!;
    name.value = "../invalid";
    click("复制 Bot MCP 配置");
    await vi.waitFor(() => expect(host.all().some((node) => node.textContent.includes("最多 48 字符"))).toBe(true));
    expect(invokeNative).not.toHaveBeenCalledWith("bot_mcp_config", expect.anything());
    await vi.waitFor(() => expect(find("复制 Bot MCP 配置")).toHaveProperty("disabled", false));
    name.value = "local-bot";
    click("复制 Bot MCP 配置");
    await vi.waitFor(() => expect(writeText).toHaveBeenCalledWith(config));
    expect(invokeNative).toHaveBeenCalledWith("bot_mcp_config", { name: "local-bot" });
  } finally { panel.dispose(); }
});

it.each(["未配置", "配置过时", "检查失败"])("保留凭证但%s时不误报等待上报", async status => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  invokeNative.mockImplementation(async cmd => {
    if (cmd !== "watchdog_status") return;
    if (status === "检查失败") throw new Error("failed");
    const stale = status === "配置过时";
    return { configured: stale, staleManaged: stale, installedEvents: stale ? 4 : 0, totalEvents: 4 };
  });
  local.mockResolvedValue({ clients: [{ name: "codex-watchdog", clientId: "watch", scopes: ["observe"], revokedAt: null }] });
  const { host, panel } = setup();
  try {
    await panel.open("settings");
    host.all().find(n => n.textContent === t.connections)!.dispatchEvent(new Event("click"));
    const codex = host.all().find(n => n.className === "host-connection")!;
    await vi.waitFor(() => expect(codex.firstElementChild!.children.at(-1)?.textContent).toBe(
      status === "未配置" ? t.notConfigured : status === "配置过时" ? t.hostNeedsReview : t.hostCheckFailed));
    expect(codex.all().find(n => n.className === "host-proof")?.textContent).toBe("已授权 · 暂无上报");
  } finally { panel.dispose(); }
});

it("连接入口只列出折叠的宿主和真实状态，返回时收起详情", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  invokeNative.mockImplementation(async cmd => cmd === "watchdog_status" ?
    { configured: true, installedEvents: 4, totalEvents: 4 } : undefined);
  local.mockResolvedValue({ clients: [{ name: "codex-watchdog", clientId: "watch", scopes: ["observe"], revokedAt: null }] });
  const { host, panel } = setup();
  try {
    await panel.open("settings");
    host.all().find(n => n.textContent === t.connections)!.dispatchEvent(new Event("click"));
    const rows = host.all().filter(n => n.className === "host-connection");
    expect(rows.length).toBeGreaterThan(5);
    for (const row of rows) {
      expect(row.attributes.name).toBe("pet-hosts");
      expect(row.firstElementChild?.className).toBe("host-summary");
    }
    const codex = rows[0]!;
    const state = () => codex.firstElementChild!.children.at(-1)?.textContent;
    await vi.waitFor(() => expect(state()).toBe(t.watchReport.pending));
    Object.assign(codex, { open: true });
    call.mockResolvedValue({ ...snapshot, observations: [
      { host: "codex", clientId: "watch", sourceId: "test", connected: true, sessions: [] },
    ] });
    host.all().find(n => n.textContent === t.reload)!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(state()).toBe(t.watchReport.connected));
    panel.backOrClose();
    expect(codex).toHaveProperty("open", false);
    expect(invokeNative.mock.calls.some(([command]) => command === "setup_watchdog" || command === "uninstall_watchdog")).toBe(false);
  } finally { panel.dispose(); }
});

it("dsh 入口以实际快照区分连接和失联，展开指引不会修改宿主配置", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  const source = { host: "dsh", clientId: "dsh-client", profileId: "desktop", sourceId: "desktop", connected: true, sessions: [] };
  call.mockResolvedValue({ ...snapshot, observations: [source] });
  invokeNative.mockImplementation(async cmd => cmd === "watchdog_status"
    ? { configured: false, installedEvents: 0, totalEvents: 4 } : undefined);
  const { host, panel } = setup();
  const find = (label: string) => host.all().find(node => node.textContent === label)!;
  try {
    await panel.open();
    find("查看连接").dispatchEvent(new Event("click"));
    const guide = find("接入说明");
    expect(guide.attributes["aria-label"]).toBe("dsh 接入说明");
    expect(find("已收到上报").dataset.state).toBe("connected");
    guide.dispatchEvent(new Event("click"));
    expect(guide.attributes["aria-expanded"]).toBe("true");
    const pairing = host.all().find(node => node.textContent.includes("/maneki pair"))!;
    expect(pairing.hidden).toBe(true);
    call.mockResolvedValue({ ...snapshot, observations: [{ ...source, connected: false }] });
    find("重新读取").dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(find("上报已中断").dataset.state).toBe("offline"));
    expect(pairing.hidden).toBe(false);
    expect(invokeNative.mock.calls.every(([command]) => command !== "setup_watchdog" && command !== "uninstall_watchdog")).toBe(true);
  } finally { panel.dispose(); }
});

function holdFirstHostChecks() {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  const gate = pendingResult();
  const calls: string[] = [];
  invokeNative.mockImplementation(async (command, args) => {
    if (command !== "watchdog_status") return;
    calls.push(args.host);
    if (calls.length <= 2) return gate.promise;
    return { configured: false, installedEvents: 0, totalEvents: 4 };
  });
  return { gate, calls };
}

it.each(["收起", "返回进度", "返回常用设置"])("离开连接页（%s）后不再启动排队的 CLI，重进时重新检查", async exit => {
  const { gate, calls } = holdFirstHostChecks();
  const { host, panel } = setup();
  const click = (text: string) => host.all().find(node => node.textContent === text)!.dispatchEvent(new Event("click"));
  try {
    const fromBoard = exit === "返回进度";
    await panel.open(fromBoard ? "sessions" : "settings");
    click(fromBoard ? "查看连接" : "连接");
    await vi.waitFor(() => expect(calls).toHaveLength(2));
    if (exit === "收起") panel.close();
    else panel.backOrClose();
    gate.resolve({ configured: true, installedEvents: 7, totalEvents: 7, mode: "mcp" });
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(calls).toEqual(["codex", "claude-code"]);
    expect(host.all().some(node => node.textContent.includes("已配置 7/7"))).toBe(false);
    if (exit === "收起") await panel.open("settings");
    click(fromBoard ? "查看连接" : "连接");
    await vi.waitFor(() => expect(calls).toHaveLength(8));
    expect(calls.slice(2)).toEqual(["codex", "claude-code", "gemini-cli", "copilot-cli", "cursor", "opencode"]);
  } finally { panel.dispose(); }
});

it("接入 Codex 期间收起不撤销操作，隐藏时不补查，重进可见最新配置", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  const saving = pendingResult();
  let configured = false;
  invokeNative.mockImplementation(async (command, args) => {
    if (command === "setup_watchdog") {
      await saving.promise;
      configured = true;
    }
    if (command === "watchdog_status") {
      const ready = args.host === "codex" && configured;
      return { configured: ready, installedEvents: ready ? 7 : 0, totalEvents: 7, mode: "command" };
    }
    return undefined;
  });
  const { host, panel } = setup();
  const find = (label: string) => host.all().find(node => node.attributes["aria-label"] === label || node.textContent === label)!;
  const click = (label: string) => find(label).dispatchEvent(new Event("click"));
  try {
    await panel.open("settings");
    click("连接");
    await vi.waitFor(() => expect(find("接入 Codex")).toHaveProperty("disabled", false));
    click("接入 Codex");
    expect(invokeNative).toHaveBeenCalledWith("setup_watchdog", { host: "codex" });
    panel.close();
    invokeNative.mockClear();
    local.mockClear();
    saving.resolve(undefined);
    await vi.waitFor(() => expect(configured).toBe(true));
    expect(host.all().find(n => n.className === "assistant-notice")?.textContent).toBe("");
    expect(invokeNative).not.toHaveBeenCalledWith("watchdog_status", expect.anything());
    expect(local).not.toHaveBeenCalled();
    await panel.open("settings");
    click("连接");
    await vi.waitFor(() => expect(find("更新 Codex 配置")).toHaveProperty("disabled", false));
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", expect.anything());
  } finally { panel.dispose(); }
});

it("重复刷新接入页时最多并行检查两个宿主，旧结果不覆盖新状态", async () => {
  const { gate, calls } = holdFirstHostChecks();
  const { host, panel } = setup();
  const click = (text: string) => host.all().find(node => node.textContent === text)!.dispatchEvent(new Event("click"));
  try {
    await panel.open();
    click("查看连接");
    await vi.waitFor(() => expect(calls).toHaveLength(2));
    click("重新读取");
    click("重新读取");
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(calls).toEqual(["codex", "claude-code"]);
    gate.resolve({ configured: true, installedEvents: 7, totalEvents: 7, mode: "mcp" });
    await vi.waitFor(() => expect(calls).toHaveLength(8));
    expect(calls.slice(2)).toEqual(["codex", "claude-code", "gemini-cli", "copilot-cli", "cursor", "opencode"]);
    expect(host.all().some(node => node.textContent.includes("已配置 7/7"))).toBe(false);
  } finally { panel.dispose(); }
});

it("从看板按需识别宿主，探测失败不影响手动接入，旧结果不覆盖新的识别", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  const stale = pendingResult();
  let reads = 0;
  invokeNative.mockImplementation(async command => {
    if (command === "watchdog_status") return { configured: false, installedEvents: 0, totalEvents: 4 };
    if (command !== "detect_watchdog_hosts") return;
    if (++reads === 1) return stale.promise;
    if (reads === 2) return { codex: "settings", "claude-code": "command", "gemini-cli": "unknown", "copilot-cli": "command", cursor: "command", opencode: "settings" };
    throw new Error("unavailable");
  });
  const { host, panel } = setup();
  const find = (text: string) => host.all().find(node => node.textContent === text || node.attributes["aria-label"] === text)!;
  const hints = () => host.all().filter(n => n.className === "host-detection").map(n => n.textContent);
  try {
    await panel.open();
    expect(reads).toBe(0);
    find("查看连接").dispatchEvent(new Event("click"));
    expect(invokeNative).toHaveBeenCalledWith("detect_watchdog_hosts");
    await vi.waitFor(() => expect(find("接入 Codex")).toHaveProperty("disabled", false));
    find("重新读取").dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(hints()).toEqual(["发现配置文件", "发现本机命令", "未确认安装", "发现本机命令", "发现本机命令", "发现配置文件"]));
    stale.resolve({ codex: "command" });
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(hints()[0]).toBe("发现配置文件");
    find("重新读取").dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(hints()).toEqual(Array(6).fill("未确认安装")));
    expect(find("接入 GitHub Copilot CLI")).toHaveProperty("disabled", false);
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", expect.anything());
    host.all().find(node => node.textContent === "返回进度" && node.className === "settings-back")!.dispatchEvent(new Event("click"));
    expect(host.dataset.tab).toBe("sessions");
    expect(document.activeElement).toBe(find("查看连接"));
  } finally { panel.dispose(); }
});

it("发现命令、配置、授权和相同客户端实际上报分别判断，刷新失败时不沿用授权结果", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  invokeNative.mockImplementation(async command => {
    if (command === "watchdog_status") return { configured: true, installedEvents: 4, totalEvents: 4, mode: "command" };
    if (command === "detect_watchdog_hosts") return { codex: "command" };
    return undefined;
  });
  const client = { name: "codex-watchdog", clientId: "watch", scopes: ["observe"], revokedAt: null };
  const reports = (clientId: string, connected = true) => ({ ...snapshot, observations: [
    { host: "codex", clientId, sourceId: "test", connected, sessions: [] },
  ] });
  local.mockResolvedValue({ clients: [client] });
  const { host, panel } = setup();
  const click = (label: string) => host.all().find(node => node.textContent === label)!.dispatchEvent(new Event("click"));
  const line = () => host.all().find(node => node.className === "host-proof")!.textContent;
  const expectLine = (expected: string) => vi.waitFor(() => expect(line()).toBe(expected));
  try {
    await panel.open();
    click(t.openConnections);
    await expectLine("已授权 · 等待上报");
    expect(host.all().some(n => n.textContent === t.hostDetected.command)).toBe(true);
    expect(host.all().some(n => n.textContent.includes("已配置 4/4"))).toBe(true);
    call.mockResolvedValue(reports("other"));
    click(t.reload);
    await expectLine("已授权 · 仅其他来源上报");
    call.mockResolvedValue(reports("watch"));
    click(t.reload);
    await expectLine("已授权 · 已收到上报");
    call.mockResolvedValue(reports("watch", false));
    click(t.reload);
    await expectLine("已授权 · 上报已中断");
    call.mockResolvedValue(snapshot);
    local.mockResolvedValue({ clients: [{ ...client, revokedAt: "2026-12-01" }, { ...client, scopes: ["express"] }] });
    click(t.reload);
    await expectLine("授权已撤销 · 暂无上报");
    local.mockRejectedValue(new AssistantClientError("runtime_unavailable"));
    click(t.reload);
    await expectLine("授权状态未知 · 暂无上报");
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", expect.anything());
    panel.close();
    expect(line()).toBe("");
  } finally { panel.dispose(); }
});

it("独立展示宿主的读取错误、部分配置和丢弃原因", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  invokeNative.mockImplementation(async (command, args) => {
    if (command !== "watchdog_status") return;
    if (args.host === "codex") throw "watchdog_status_failed";
    if (args.host === "copilot-cli") return {
      configured: false, installedEvents: 0, totalEvents: 4, legacyPreToolUse: false, mode: null, staleManaged: true,
    };
    return {
      configured: false, installedEvents: 1, totalEvents: 8, legacyPreToolUse: true, mode: "command",
      lastDrop: { at: "2026-01-01T00:00:00.000Z", reason: "invalid_input" },
    };
  });
  const { host, panel } = setup();
  try {
    await panel.open();
    host.all().find((node) => node.textContent === "查看连接")!.dispatchEvent(new Event("click"));
    const find = (text: string) => host.all().find((node) => node.textContent.includes(text) || node.attributes["aria-label"] === text);
    await vi.waitFor(() => expect(find("旧版前置 Hook")).toBeDefined());
    expect(find("部分配置 1/8")).toBeDefined();
    expect(find("输入格式无效")).toBeDefined();
    expect(find("无法读取接入配置")).toBeDefined();
    expect(find("接入 Codex")).toHaveProperty("disabled", true);
    expect(find("移除 Claude Code 托管 Hook")?.hidden).toBe(false);
    expect(find("托管命令已失效或重复")).toBeDefined();
    expect(find("移除 GitHub Copilot CLI 托管 Hook")?.hidden).toBe(false);
  } finally { panel.dispose(); }
});

it("设置子菜单配对前可进入动作，首次连接完成不切换页面或抢焦点", async () => {
  const host = new PanelNode();
  const gate = pendingResult();
  const requestAccess = vi.fn(async () => { await gate.promise; });
  const parent = vi.fn();
  const panel = createAssistantPanel(
    host as unknown as HTMLElement, vi.fn(), vi.fn(), new PanelNode() as unknown as HTMLElement,
    companion, undefined, undefined, undefined,
    { wardrobe: new PanelNode() as unknown as HTMLElement, stopPreview: vi.fn(), parent },
    { requestAccess },
  );
  try {
    const opened = panel.open("settings");
    expect(host.dataset.settingsPage).toBe("home");
    expect(parent).not.toHaveBeenCalled();
    const preferences = host.all().find(n => n.className === "pet-preferences")!;
    const categories = host.all().find(n => n.className === "settings-categories")!;
    const actions = categories.all().find(n => n.textContent === t.wardrobe)!;
    actions.dispatchEvent(new Event("click"));
    const back = host.all().find(n => n.className === "settings-back")!;
    expect(host.dataset.settingsPage).toBe("wardrobe");
    expect(categories.hidden).toBe(true);
    expect(document.activeElement).toBe(back);
    gate.resolve(undefined);
    await opened;
    expect(document.activeElement).toBe(back);
    expect(host.dataset.settingsPage).toBe("wardrobe");
    back.dispatchEvent(new Event("click"));
    expect(preferences.hidden).toBe(false);
    expect(categories.hidden).toBe(false);
    expect(document.activeElement).toBe(actions);
    expect(parent).not.toHaveBeenCalled();
    back.dispatchEvent(new Event("click"));
    expect(parent).toHaveBeenCalledOnce();
    expect(connectEvents).not.toHaveBeenCalled();
  } finally { panel.dispose(); }
});

it("子菜单只复用授权和变化通知，不另开事件流，不重复触发气泡", async () => {
  const host = new PanelNode();
  const requestAccess = vi.fn(async () => undefined);
  const gate = pendingResult();
  const panel = createAssistantPanel(
    host as unknown as HTMLElement, vi.fn(), vi.fn(), new PanelNode() as unknown as HTMLElement,
    companion, undefined, undefined, undefined, undefined, { requestAccess },
  );
  try {
    await panel.open();
    expect(requestAccess).toHaveBeenCalledOnce();
    expect(credential).toHaveBeenCalledWith(false);
    expect(connectEvents).not.toHaveBeenCalled();
    call.mockReturnValueOnce(gate.promise);
    panel.notify("assistant.observations_changed");
    const signal = call.mock.calls.at(-1)![4].signal;
    expect(signal.aborted).toBe(false);
    panel.notify("disconnected");
    expect(signal.aborted).toBe(true);
    panel.notify("connected");
    await vi.waitFor(() => expect(call).toHaveBeenCalledTimes(3));
    gate.resolve(snapshot);
    panel.close();
    panel.notify("assistant.changed");
    expect(call).toHaveBeenCalledTimes(3);
    expect(companion.onEvent).not.toHaveBeenCalled();
    expect(connectEvents).not.toHaveBeenCalled();
  } finally { panel.dispose(); }
});

it("进度不再嵌入分段导航和接入向导，不挂载个人待办提醒表单与快捷指令输入框", async () => {
  const { host, panel } = setup();
  try {
    await panel.open("sessions");
    const views = host.all().filter(n => n.dataset.view).map(n => n.dataset.view);
    expect(views).toEqual([]);
    expect(host.dataset.tab).toBe("sessions");
    expect(host.all().some(n => n.className === "session-empty-hosts")).toBe(false);
    expect(host.all().some(n => n.textContent === t.startWatching)).toBe(true);
    expect(host.all().some(n => n.textContent === t.backToMenu)).toBe(true);
    expect(invokeNative).not.toHaveBeenCalledWith("watchdog_status", expect.anything());
    expect(host.all().some(n => n.className === "assistant-command")).toBe(false);
    expect(host.all().some(n => n.className === "assistant-agenda")).toBe(false);
  } finally { panel.dispose(); }
});

it("守夜提醒记录默认折叠，逐条显示合并通知、区分受理和失败，只有主动重试才提交带版本的操作", async () => {
  const { host, panel } = setup();
  const reminders = Array.from({ length: 6 }, (_, i) => ({
    id: "id-" + i, version: 3, remindAt: 1_800_000_000_000, timeZone: "Asia/Shanghai", latestDelivery: true,
    status: "accepted", message: "<em>提醒 " + i + "</em>",
  }));
  call.mockResolvedValue({ ...snapshot, reminders: [
    ...reminders,
    { ...reminders[0], id: "failed", latestDelivery: false, message: "失败记录", status: "failed", code: "notifications_blocked" },
    { ...reminders[0], id: "later", latestDelivery: false, message: "尚未发送", status: "pending" },
  ] });
  try {
    await panel.open("sessions");
    const history = host.all().find(n => n.className === "reminder-history")!;
    expect(history?.hidden).toBe(false);
    expect(history.firstElementChild?.textContent).toContain("提醒记录");
    expect(history.all().some(n => n.textContent.includes("<em>"))).toBe(false);
    Object.assign(history, { open: true });
    history.dispatchEvent(new Event("toggle"));
    const lines = history.all().map(n => n.textContent);
    expect(lines).toContain("<em>提醒 5</em>");
    expect(lines).not.toContain("尚未发送");
    expect(lines.join(" ")).toContain("系统已受理");
    expect(lines.join(" ")).toContain("系统通知已关闭");
    const retry = history.all().filter(n => n.textContent === "重新投递");
    expect(retry).toHaveLength(1);
    expect(call.mock.calls.some(([, path]) => path === "/mutations")).toBe(false);
    retry[0]!.dispatchEvent(new Event("click"));
    await panel.waitIdle();
    expect(call).toHaveBeenCalledWith("local-token", "/mutations", {
      requestId: expect.any(String), action: "reminder.retry", id: "failed", version: 3,
    });
    panel.close();
    expect(history.all().some(n => n.textContent.includes("<em>"))).toBe(false);
  } finally { panel.dispose(); }
});

it("收起时等待已提交的偏好操作结束后再完成 waitIdle", async () => {
  const { host, panel } = setup();
  const pending = pendingResult();
  try {
    await panel.open("settings");
    call.mockImplementation(async (_token, path) => path === "/settings" ? pending.promise : snapshot);
    const murmurSwitch = host.all().find(n => n.attributes["aria-label"] === t.companionEnabled)!;
    (murmurSwitch as unknown as { checked: boolean }).checked = true;
    murmurSwitch.dispatchEvent(new Event("change"));
    panel.close();
    let done = false;
    const waiting = panel.waitIdle().then(() => { done = true; });
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith("local-token", "/settings"));
    expect(done).toBe(false);
    pending.resolve({ version: 2, timeZone: "Asia/Shanghai" });
    await waiting;
    expect(done).toBe(true);
  } finally { panel.dispose(); }
});

it("从待答看板切到设置时，迟到的空快照不会抢回焦点或显示旧提示", async () => {
  const target = { host: "codex", clientId: "test", sourceId: "old", sessionId: "019deabc-0000-7000-abcd-000000000000" };
  const pending = pendingResult();
  call.mockReturnValueOnce(pending.promise);
  const { host, panel } = setup();
  try {
    const opening = panel.open("sessions", target, "跳转失败");
    await vi.waitFor(() => expect(call).toHaveBeenCalledWith("local-token", "/snapshot", undefined, "GET", { signal: expect.any(AbortSignal) }));
    panel.close();
    const switching = panel.open("settings");
    const control = host.all().find(node => node.attributes["aria-label"] === "勿扰")!;
    control.focus();
    pending.resolve(snapshot);
    await Promise.all([opening, switching]);
    expect(host.dataset.settingsPage).toBe("home");
    expect(document.activeElement).toBe(control);
    expect(host.all().find(node => node.className === "assistant-notice")?.textContent).toBe("");
  } finally { panel.dispose(); }
});

it("气泡定位精确到来源，过期待答不再跳转，同名会话仍可查看", async () => {
  const target = { host: "codex", clientId: "test", sourceId: "older", sessionId: "019deabc-0000-7000-abcd-000000000000" };
  let waiting = true;
  call.mockImplementation(async () => ({ ...snapshot, observations: ["newer", "older"].map(sourceId => ({
    ...target, sourceId, connected: true, sessions: [{ ...target, projectName: "项目", observedAt: sourceId === "newer" ? 12 : 1,
      phase: sourceId === "older" && !waiting ? "completed" : "waiting_input" }],
  })) }));
  invokeNative.mockImplementation(async command => command === "can_return_to_codex");
  const { host, panel } = setup();
  try {
    await panel.open("sessions", target);
    const first = host.all().find(node => node.dataset.phase)!;
    expect(first.dataset.selected).toBe("true");
    expect(first.all().find(node => node.className === "session-primary")).toBe(document.activeElement);
    expect(host.all().some(node => node.textContent === "其他会话（1）")).toBe(true);
    expect(await panel.returnIfCurrent({ ...target, host: "custom" })).toBe(false);
    expect(await panel.returnIfCurrent(target, () => false)).toBe(false);
    expect(await panel.returnIfCurrent(target)).toBe(true);
    waiting = false;
    expect(await panel.returnIfCurrent(target)).toBe(false);
    expect(invokeNative.mock.calls.filter(([command]) => command === "return_to_codex")).toHaveLength(1);
    await panel.open("sessions", target);
    expect(host.all().some(node => node.textContent.includes("已无这条待答"))).toBe(true);
    expect(host.all().some(node => node.dataset.selected === "true")).toBe(false);
  } finally { panel.dispose(); }
});

const codexTarget = {
  host: "codex", clientId: "client", sourceId: "codex-local", sessionId: "019deabc-0000-7000-abcd-000000000000",
  phase: "working", selectionId: "round-1",
} as const;
const sessionData = (phase = "working") => ({
  ...snapshot, observations: [{ ...codexTarget, connected: true, sessions: [
    { ...codexTarget, phase, projectName: "项目", observedAt: 100 },
  ] }],
});
const pushChange = () => vi.mocked(connectEvents).mock.calls[0]![1]({
  kind: "assistant.observations_changed", eventId: "change", occurredAt: "", payload: {},
});

it("主窗不用创建表单即可接收提醒、定位会话，并在断线时撤销正在进行的切窗", async () => {
  const dom = vi.spyOn(document, "createElement");
  const reminder = vi.fn(), change = vi.fn();
  const session = createAssistantSession(undefined, companion, reminder, change);
  try {
    await session.reuse();
    expect(credential).toHaveBeenCalledWith(false);
    expect(dom).not.toHaveBeenCalled();
    const [, onEvent, onState] = vi.mocked(connectEvents).mock.calls[0]!;
    onEvent({ kind: "assistant.reminder", eventId: "reminder", occurredAt: "", payload: { body: "喝水" } });
    expect(reminder).toHaveBeenCalledWith("喝水");
    const pending = pendingResult();
    call.mockReturnValueOnce(pending.promise);
    const attempt = session.returnIfCurrent(codexTarget);
    await vi.waitFor(() => expect(call).toHaveBeenCalled());
    onState?.(false);
    expect(change).toHaveBeenCalledWith("disconnected");
    pending.resolve(sessionData());
    expect(await attempt).toBe(false);
    expect(invokeNative).not.toHaveBeenCalled();
    expect(connectEvents).toHaveBeenCalledOnce();
  } finally { session.dispose(); dom.mockRestore(); }
});

it("概览按需读取并定位进行中的精确会话，选择已过期或校验途中有新事件不跳转", async () => {
  call.mockResolvedValue(sessionData());
  const { host, panel } = setup();
  try {
    await panel.reuse();
    expect(call).not.toHaveBeenCalled();
    const controller = new AbortController();
    expect(await panel.readSessions(controller.signal)).toHaveLength(1);
    expect(call).toHaveBeenLastCalledWith("local-token", "/snapshot?view=sessions", undefined, "GET", { signal: controller.signal });
    await panel.open("sessions", codexTarget);
    expect(host.all().some(node => node.dataset.selected === "true")).toBe(true);
    expect(await panel.returnIfCurrent({ ...codexTarget, selectionId: "other" })).toBe(false);
    const pending = pendingResult();
    call.mockReturnValueOnce(pending.promise);
    const attempt = panel.returnIfCurrent(codexTarget);
    await vi.waitFor(() => expect(call.mock.results.at(-1)?.value).toBe(pending.promise));
    pushChange();
    pending.resolve(sessionData());
    expect(await attempt).toBe(false);
    expect(invokeNative).not.toHaveBeenCalledWith("return_to_codex", expect.anything());
  } finally { panel.dispose(); }
});

it("已取消的概览不触发配对，定位期间离开也不再读取会话", async () => {
  const pairing = pendingResult();
  const { panel } = setup();
  try {
    const aborted = new AbortController();
    aborted.abort();
    await expect(panel.readSessions(aborted.signal)).rejects.toMatchObject({ name: "AbortError" });
    expect(credential).not.toHaveBeenCalled();
    credential.mockReturnValueOnce(pairing.promise);
    let current = true;
    const attempt = panel.returnIfCurrent(codexTarget, () => current);
    await vi.waitFor(() => expect(credential).toHaveBeenCalledOnce());
    current = false;
    pairing.resolve("local-token");
    expect(await attempt).toBe(false);
    expect(call).not.toHaveBeenCalled();
    expect(invokeNative).not.toHaveBeenCalledWith("return_to_codex", expect.anything());
  } finally { pairing.resolve("local-token"); panel.dispose(); }
});

it("待答结束后撤下切窗提示，不跟随旧卡片滚动，也不把旧气泡定位到同会话下一轮", async () => {
  const target = { host: "dsh", clientId: "first", sourceId: "source", sessionId: "one" };
  const current = { sessionId: "one", selectionId: "first", phase: "waiting_input", projectName: "repo", observedAt: 1 };
  const next = { sessionId: "two", selectionId: "second", phase: "waiting_input", projectName: "repo", observedAt: 2 };
  invokeNative.mockImplementation(async command => command === "can_focus_host_window");
  call.mockImplementation(async () => structuredClone({ ...snapshot, observations: [{
    ...target, connected: true, sessions: [current, next],
  }] }));
  const { host, panel } = setup();
  const cards = () => host.all().filter(node => node.dataset.phase);
  const failure = t.errors.host_focus_failed;
  try {
    await panel.open("sessions", target, failure);
    expect(cards()[0]?.dataset.selected).toBe("true");
    expect(cards()[0]!.all().find(node => node.textContent === t.copyLocation)).toBe(document.activeElement);
    expect(host.all().some(node => node.textContent === failure)).toBe(true);
    Object.assign(current, { phase: "completed", selectionId: "finished" });
    pushChange();
    await vi.waitFor(() => expect(cards().map(card => card.dataset.phase)).toEqual(["waiting_input", "completed"]));
    expect(host.all().some(node => node.textContent === failure)).toBe(false);
    expect(host.all().find(node => node.textContent === t.sessionCounts(1, 0, 2))).toBe(document.activeElement);
    Object.assign(current, { phase: "waiting_input", selectionId: "again" });
    pushChange();
    await vi.waitFor(() => expect(cards()[1]?.dataset.phase).toBe("waiting_input"));
    expect(cards().some(node => node.dataset.selected)).toBe(false);
    expect(host.all().some(node => node.textContent === t.waitingUpdated)).toBe(true);
    expect(host.all().some(node => node.textContent === t.waitingGone)).toBe(false);
    expect(target).not.toHaveProperty("selectionId");
  } finally { panel.dispose(); }
});

it.each(["拒绝", "异常"])("旧版气泡在首次快照锁定当轮，宿主切窗%s后不定位下一轮", async failure => {
  const target = { host: "dsh", clientId: "first", sourceId: "source", sessionId: "one" };
  const data = (selectionId: string) => ({ ...snapshot, observations: [{
    ...target, connected: true, sessions: [{ sessionId: "one", selectionId, phase: "waiting_input",
      projectName: "repo", observedAt: 1 }],
  }] });
  const session = createAssistantSession(undefined, companion, vi.fn(), vi.fn());
  const { host, panel } = setup();
  try {
    call.mockResolvedValue(data("first"));
    if (failure === "异常") invokeNative.mockRejectedValueOnce(new Error("unavailable"));
    else invokeNative.mockResolvedValueOnce(false);
    const options = { codexAvailable: false, hostFocusAvailable: true };
    const result = await session.focusSession(options, () => true, target);
    expect(invokeNative).toHaveBeenCalledWith("focus_host_window", expect.anything());
    expect(result).toEqual({ focused: false, target: { ...target, selectionId: "first" } });
    expect(target).not.toHaveProperty("selectionId");
    call.mockResolvedValue(data("second"));
    await panel.open("sessions", result.target, t.errors.host_focus_failed);
    expect(host.all().some(node => node.dataset.selected === "true")).toBe(false);
    expect(host.all().some(node => node.textContent === t.waitingUpdated)).toBe(true);
    call.mockResolvedValue({ ...snapshot, observations: [] });
    expect((await session.focusSession(options, () => true, target)).target).toBeUndefined();
    expect((await session.focusSession(options, () => true, result.target)).target).toEqual(result.target);
  } finally { panel.dispose(); session.dispose(); }
});

it("旧气泡在第一次读取快照前已换轮，不切窗、不定位新问题，仍提供新卡片", async () => {
  const event = { ...codexTarget, selectionId: "30d24245-9bde-43fb-9899-638c6a2674ec" };
  const { host, panel } = setup();
  try {
    call.mockResolvedValue(sessionData("waiting_input"));
    const target = waitingTarget(event)!;
    expect(await panel.returnIfCurrent(target)).toBe(false);
    expect(invokeNative.mock.calls.some(([command]) => command === "return_to_codex")).toBe(false);
    await panel.open("sessions", target, t.errors.session_return_failed);
    expect(host.all().some(node => node.dataset.selected === "true")).toBe(false);
    expect(host.all().some(node => node.textContent === t.errors.session_return_failed)).toBe(false);
    expect(host.all().some(node => node.textContent === t.waitingUpdated)).toBe(true);
    expect(host.all().some(node => node.textContent === t.acknowledgeWait)).toBe(true);
  } finally { panel.dispose(); }
});

it("过时的气泡打开时只提示待答已结束，不再显示旧切窗错误", async () => {
  invokeNative.mockImplementation(async command => command === "can_focus_host_window");
  const { host, panel } = setup();
  try {
    call.mockResolvedValue(sessionData("completed"));
    await panel.open("sessions", { ...codexTarget, phase: "waiting_input" }, t.errors.host_focus_failed);
    expect(host.all().some(node => node.textContent === t.waitingGone)).toBe(true);
    expect(host.all().some(node => node.textContent === t.errors.host_focus_failed)).toBe(false);
  } finally { panel.dispose(); }
});

it.each([false, true])("看板的其他会话更新不中断待答操作，换轮次后使用新选择标识（定位 %s）", async selected => {
  const target = { ...codexTarget, phase: "waiting_input" } as const;
  const data = sessionData("waiting_input");
  Object.assign(data.observations[0]!.sessions[0]!, { projectParent: "开发" });
  const other = { sessionId: "b", projectName: "项目", projectParent: "设计", phase: "working", observedAt: 110 };
  const dsh = { host: "dsh", sourceId: "dsh", clientId: "second", connected: true, sessions: [other] };
  call.mockImplementation(async () => structuredClone({ ...data, observations: [...data.observations, dsh] }));
  invokeNative.mockImplementation(async command => command === "can_return_to_codex");
  const { host, panel } = setup();
  const cards = () => host.all().filter(n => n.dataset.phase);
  const ack = () => cards()[0]!.all().find(n => n.textContent === "我看到了")!;
  try {
    await panel.open("sessions", selected ? target : undefined);
    const held = ack();
    held.focus();
    other.phase = "thinking";
    pushChange();
    await vi.waitFor(() => expect(cards()[1]?.dataset.phase).toBe("thinking"));
    expect(ack()).toBe(held);
    expect(document.activeElement).toBe(held);
    const project = () => cards()[0]!.all().find(n => n.className === "session-project")!.textContent;
    expect(project()).toBe("开发/项目");
    dsh.sessions = [];
    pushChange();
    await vi.waitFor(() => expect(project()).toBe("项目"));
    expect(ack()).toBe(held);
    const menu = () => cards()[0]!.all().find(n => n.firstElementChild?.textContent === t.moreActions)!;
    Object.assign(menu(), { open: true });
    const writeText = vi.fn().mockResolvedValue(undefined);
    vi.stubGlobal("navigator", { clipboard: { writeText } });
    cards()[0]!.all().find(n => n.textContent === "复制定位信息")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(writeText).toHaveBeenCalledWith(`Codex / 项目 / ${target.sessionId}`));
    Object.assign(data.observations[0]!.sessions[0]!, { selectionId: "round-2", sequence: 2 });
    pushChange();
    await vi.waitFor(() => expect(ack()).not.toBe(held));
    expect(cards()[0]!.dataset.selected).toBeUndefined();
    expect(menu()).toHaveProperty("open", false);
    expect(document.activeElement).toBe(host.all().find(n => n.textContent === t.sessionCounts(1, 0, 1)));
    ack().dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(local).toHaveBeenCalledWith("local-token", "/observations/ack",
      expect.objectContaining({ sessionId: target.sessionId, selectionId: "round-2", sequence: 2 })));
  } finally { panel.dispose(); }
});

const firstSessionPhase = (host: PanelNode) => host.all().find(n => n.dataset.phase)?.dataset.phase;

it.each([["ack", t.acknowledgeWait], ["dismiss", t.dismissObservation]])("看板执行 %s 后只复核会话", async (action, label) => {
  const { host, panel } = setup();
  call.mockResolvedValueOnce(sessionData("waiting_input")).mockResolvedValueOnce({ observations: [] });
  try {
    await panel.open("sessions");
    host.all().find(n => n.textContent === label)!.dispatchEvent(new Event("click"));
    await panel.waitIdle();
    expect(local).toHaveBeenCalledWith("local-token", `/observations/${action}`, expect.objectContaining({ selectionId: "round-1" }));
    expect(call.mock.calls.map(args => args[1])).toEqual(["/snapshot", "/snapshot?view=sessions"]);
    expect(firstSessionPhase(host)).toBeUndefined();
  } finally { panel.dispose(); }
});

it("合并会话变更期间首次读取失败，排队重试也用完整快照", async () => {
  const { host, panel } = setup();
  call.mockResolvedValueOnce(sessionData()).mockRejectedValueOnce(new AssistantClientError("runtime_unavailable"))
    .mockResolvedValueOnce(sessionData("completed"));
  try {
    await panel.open("sessions");
    pushChange();
    pushChange();
    await vi.waitFor(() => expect(firstSessionPhase(host)).toBe("completed"));
    expect(call.mock.calls.map(args => args[1])).toEqual(["/snapshot", "/snapshot?view=sessions", "/snapshot"]);
  } finally { panel.dispose(); }
});

it("观察事件只刷新会话，兼容旧端完整响应，不覆盖展开的提醒或残留上次上报", async () => {
  const { host, panel } = setup();
  const reminder = {
    id: "older", version: 2, status: "failed", message: "待重试的提醒", remindAt: 1_800_000_000_000, timeZone: "UTC",
  };
  call.mockResolvedValueOnce({ ...sessionData(), reminders: [reminder], observationReport: { host: "codex", receivedAt: 100 } });
  const report = () => host.all().some(n => n.textContent.startsWith(t.lastObservation));
  try {
    await panel.open("sessions");
    expect(report()).toBe(true);
    const history = host.all().find(n => n.className === "reminder-history")!;
    Object.assign(history, { open: true });
    history.dispatchEvent(new Event("toggle"));
    const retry = history.all().find(n => n.textContent === t.reminderRetry)!;
    retry.focus();
    // 旧 Runtime 忽略 view，仍返回包含个人字段的完整快照。
    call.mockResolvedValueOnce(sessionData("waiting_input"));
    pushChange();
    await vi.waitFor(() => expect(firstSessionPhase(host)).toBe("waiting_input"));
    expect(call.mock.calls.at(-1)?.[1]).toBe("/snapshot?view=sessions");
    expect(report()).toBe(false);
    expect(history.hidden).toBe(false);
    expect(history.contains(retry)).toBe(true);
    expect(document.activeElement).toBe(retry);
    call.mockResolvedValueOnce({ observations: [], observationReport: { host: "dsh", receivedAt: 200 } });
    pushChange();
    await vi.waitFor(() => expect(report()).toBe(true));
    expect(firstSessionPhase(host)).toBeUndefined();
    expect(history.contains(retry)).toBe(true);
  } finally { panel.dispose(); }
});

it("会话刷新途中更新个人数据会补读完整快照，读取失败后下次变化也恢复完整数据", async () => {
  const { host, panel } = setup();
  const partial = pendingResult(), full = pendingResult();
  const restored = { ...sessionData("completed"), reminders: [
    { id: "new", version: 1, status: "accepted", message: "新投递", remindAt: 1_800_000_000_000, timeZone: "UTC" },
  ] };
  call.mockResolvedValueOnce(sessionData()).mockReturnValueOnce(partial.promise).mockReturnValueOnce(full.promise);
  try {
    await panel.open("sessions");
    const history = host.all().find(n => n.className === "reminder-history")!;
    pushChange();
    panel.notify("assistant.changed");
    pushChange();
    partial.resolve({ observations: sessionData("waiting_input").observations });
    await vi.waitFor(() => expect(call).toHaveBeenCalledTimes(3));
    expect(call.mock.calls.map(args => args[1])).toEqual(["/snapshot", "/snapshot?view=sessions", "/snapshot"]);
    expect(firstSessionPhase(host)).toBe("working");
    full.resolve(restored);
    await vi.waitFor(() => expect(firstSessionPhase(host)).toBe("completed"));
    expect(history.hidden).toBe(false);
    call.mockRejectedValueOnce(new AssistantClientError("runtime_unavailable"));
    pushChange();
    await vi.waitFor(() => expect(history.hidden).toBe(true));
    call.mockResolvedValueOnce(restored);
    pushChange();
    await vi.waitFor(() => expect(firstSessionPhase(host)).toBe("completed"));
    expect(call.mock.calls.at(-1)?.[1]).toBe("/snapshot");
    expect(history.hidden).toBe(false);
  } finally { partial.resolve(snapshot); full.resolve(snapshot); panel.dispose(); }
});

it("看板刷新合并快照，迟到的待答或断线前的请求不会抢焦点或恢复旧卡片", async () => {
  const { host, panel } = setup();
  const stale = pendingResult(), current = pendingResult(), dropped = pendingResult();
  const cards = () => host.all().filter(node => node.dataset.phase);
  call.mockReturnValueOnce(stale.promise).mockReturnValueOnce(current.promise).mockReturnValueOnce(dropped.promise);
  try {
    const opening = panel.open("sessions", codexTarget);
    await vi.waitFor(() => expect(call).toHaveBeenCalledOnce());
    pushChange();
    stale.resolve(sessionData("waiting_input"));
    await vi.waitFor(() => expect(call).toHaveBeenCalledTimes(2));
    expect(cards()).toHaveLength(0);
    const reload = host.all().find(node => node.className === "panel-reload")!;
    reload.focus();
    current.resolve(sessionData());
    await opening;
    expect(document.activeElement).toBe(reload);
    expect(cards()[0]?.dataset.phase).toBe("working");
    pushChange();
    const connection = vi.mocked(connectEvents).mock.calls[0]![2]!;
    connection(false);
    dropped.resolve(sessionData("waiting_input"));
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(cards()).toHaveLength(0);
    expect(host.all().some(n => n.textContent.includes("会话更新已中断"))).toBe(true);
    call.mockResolvedValue(sessionData("completed"));
    connection(true);
    await vi.waitFor(() => expect(cards()[0]?.dataset.phase).toBe("completed"));
    expect(document.activeElement).toBe(reload);
  } finally { panel.dispose(); }
});

it("断线时废弃挂起的看板读取，重连不用等待旧请求超时", async () => {
  const stale = pendingResult();
  call.mockReturnValueOnce(stale.promise).mockResolvedValue(sessionData());
  const { host, panel } = setup();
  try {
    const opening = panel.open();
    await vi.waitFor(() => expect(call).toHaveBeenCalledOnce());
    const connection = vi.mocked(connectEvents).mock.calls[0]![2]!;
    connection(false);
    connection(true);
    await vi.waitFor(() => expect(firstSessionPhase(host)).toBe("working"));
    expect(call.mock.calls[0]![4].signal.aborted).toBe(true);
    stale.resolve(sessionData("waiting_input"));
    await opening;
    expect(firstSessionPhase(host)).toBe("working");
  } finally { stale.resolve(snapshot); panel.dispose(); }
});

it("后台会话进度更新只刷新会话卡片，收起后清空展示节点", async () => {
  const { host, panel } = setup();
  try {
    await panel.open("sessions");
    call.mockResolvedValue(sessionData());
    pushChange();
    await vi.waitFor(() => expect(host.all().some(n => n.dataset.phase === "working")).toBe(true));
    panel.close();
    expect(host.all().some(n => n.dataset.phase)).toBe(false);
  } finally { panel.dispose(); }
});

it("首次配对升级共享连接时保留正在打开的概览，确认任务结束后才收起", async () => {
  const snapshot = pendingResult();
  const read = vi.fn().mockReturnValue(snapshot.promise);
  const focusPet = vi.fn();
  const overview = createSessionOverview({
    read, canReturn: () => true, openBoard: vi.fn(), locate: vi.fn(), presented: vi.fn(), onToggle: vi.fn(), focusPet,
  });
  overview.setEntry("working", true);
  overview.open();
  const signal = read.mock.calls[0]![0] as AbortSignal;
  overview.setEntry(undefined, true);
  expect(overview.root.hidden).toBe(false);
  expect(overview.entry.hidden).toBe(true);
  expect(signal.aborted).toBe(false);
  expect(focusPet).not.toHaveBeenCalled();
  overview.setEntry("working", true);
  snapshot.resolve(sessionData().observations);
  const root = overview.root as unknown as PanelNode;
  await vi.waitFor(() => expect(root.all().some(n => n.className === "overview-session")).toBe(true));
  overview.setEntry("idle", true);
  expect(overview.root.hidden).toBe(true);
  expect(overview.entry.hidden).toBe(true);
  expect(focusPet).toHaveBeenCalledOnce();
});

it("概览关闭即停止读取；重开不接收上次响应，等待解除后焦点回到收起按钮", async () => {
  const stale = pendingResult();
  const focusPet = vi.fn();
  const read = vi.fn().mockReturnValueOnce(stale.promise).mockResolvedValue(sessionData().observations);
  const overview = createSessionOverview({
    read, canReturn: () => true, openBoard: vi.fn(), locate: vi.fn(), presented: vi.fn(), onToggle: vi.fn(), focusPet,
  });
  const root = overview.root as unknown as PanelNode;
  const rows = () => root.all().filter(node => node.className === "overview-session");
  overview.setEntry("working", true);
  await overview.refresh();
  expect(read).not.toHaveBeenCalled();
  overview.open();
  expect(overview.initialFocusAt).toEqual(expect.any(Number));
  overview.close(true);
  expect(overview.initialFocusAt).toBeUndefined();
  expect(read.mock.calls[0]![0].aborted).toBe(true);
  expect(document.activeElement).toBe(overview.entry);
  overview.open();
  const openedAt = overview.initialFocusAt;
  await vi.waitFor(() => expect(rows()).toHaveLength(1));
  expect(overview.initialFocusAt).toBe(openedAt);
  rows()[0]!.focus();
  expect(overview.initialFocusAt).toBeUndefined();
  stale.resolve(sessionData("waiting_input").observations);
  await stale.promise;
  expect(rows()[0]!.dataset.phase).toBe("working");
  const focused = rows()[0]!;
  await overview.refresh();
  expect(overview.initialFocusAt).toBeUndefined();
  expect(rows()[0]).toBe(focused);
  expect(document.activeElement).toBe(focused);
  read.mockResolvedValueOnce([]);
  await overview.refresh();
  expect(rows()).toHaveLength(0);
  expect(document.activeElement?.className).toBe("overview-close");
  overview.close(true);
  expect(focusPet).toHaveBeenCalledOnce();
  overview.setEntry("working", true);
  expect(overview.entry.hidden).toBe(true);
  read.mockClear();
  await overview.refresh();
  expect(overview.entry.hidden).toBe(false);
  expect(read).not.toHaveBeenCalled();
});

it("按住待答时其他会话更新或退出仍可一次定位，同一位置换了目标则废弃旧按钮", async () => {
  const codex = sessionData("waiting_input").observations[0]!;
  const other = { sessionId: "b", phase: "working", projectName: "项目", projectParent: "设计", observedAt: 110 };
  const dsh = { host: "dsh", clientId: "dsh", sourceId: "local", connected: true, sessions: [other] };
  const locate = vi.fn();
  const overview = createSessionOverview({
    read: vi.fn().mockResolvedValue([codex, dsh]), canReturn: () => true, openBoard: vi.fn(),
    locate, presented: vi.fn(), onToggle: vi.fn(),
  });
  const rows = () => (overview.root as unknown as PanelNode).all().filter(n => n.className === "overview-session");
  overview.open();
  await vi.waitFor(() => expect(rows()).toHaveLength(2));
  const held = rows()[0]!;
  held.focus();
  other.phase = "thinking";
  await overview.refresh();
  expect(rows()[0]).toBe(held);
  expect(rows()[1]!.dataset.phase).toBe("thinking");
  expect(document.activeElement).toBe(held);
  dsh.sessions = [];
  await overview.refresh();
  expect(rows()).toHaveLength(1);
  expect(rows()[0]).toBe(held);
  held.dispatchEvent(new Event("click"));
  expect(locate).toHaveBeenCalledExactlyOnceWith({ ...codexTarget, phase: "waiting_input" });
  Object.assign(codex.sessions[0]!, { selectionId: "round-2" });
  await overview.refresh();
  expect(rows()[0]).not.toBe(held);
  expect(document.activeElement?.className).toBe("overview-close");
  overview.close();
});

it("跨宿主同名项目显示各自的父目录，宿主能区分时不再拼接会话标识", async () => {
  const observations = ["codex", "dsh"].map((host, index) => ({
    host, clientId: host, sourceId: host, connected: true, sessions: [{
      sessionId: "a", phase: "waiting_input", projectName: "小铺",
      projectParent: index ? "设计" : "开发", observedAt: 100 - index,
    }],
  }));
  const overview = createSessionOverview({
    read: vi.fn().mockResolvedValue(observations), canReturn: () => false, openBoard: vi.fn(),
    locate: vi.fn(), presented: vi.fn(), onToggle: vi.fn(),
  });
  overview.open();
  const root = overview.root as unknown as PanelNode;
  await vi.waitFor(() => expect(root.all().filter(n => n.className === "overview-session")
    .map(n => n.children.map(child => child.textContent))).toEqual([
      ["Codex", "开发/小铺", "待答"], ["dsh", "设计/小铺", "待答"],
    ]));
  overview.close();
});

it.each([false, true])("同名项目只在父目录末尾有区别，按实际溢出省略共同前缀（溢出 %s）", async overflow => {
  const common = "交易履约平台专项";
  const sessions = ["甲", "乙"].map((suffix, index) => ({
    sessionId: String(index), projectName: "小铺", projectParent: common + suffix,
    phase: "working", observedAt: 99 - index,
  }));
  vi.stubGlobal("document", {
    createElement: () => Object.assign(new PanelNode(), { clientWidth: 120, scrollWidth: overflow ? 156 : 120 }),
  });
  const overview = createSessionOverview({
    read: vi.fn().mockResolvedValue([{ host: "codex", clientId: "cl", sourceId: "desktop", connected: true, sessions }]),
    canReturn: () => false, openBoard: vi.fn(), locate: vi.fn(), presented: vi.fn(), onToggle: vi.fn(),
  });
  overview.open();
  const root = overview.root as unknown as PanelNode;
  const rows = () => root.all().filter(n => n.className === "overview-session");
  await vi.waitFor(() => expect(rows()).toHaveLength(2));
  const prefix = overflow ? "…专项" : common;
  expect(rows().map(row => row.children[1]!.textContent)).toEqual([prefix + "甲/小铺", prefix + "乙/小铺"]);
  expect(rows()[0]!.attributes["aria-label"]).toContain(common + "甲/小铺");
  overview.close();
});

it("概览只显示在线优先项，同名同 ID 的不同客户端仍可区分并精确定位", async () => {
  const waiting = { sessionId: "same-id", projectName: "小铺", projectParent: "开发", phase: "waiting_input", observedAt: 99 };
  const source = { host: "dsh", sourceId: "local", profileId: "web", connected: true };
  const observations = [
    { ...source, clientId: "first-client", sessions: [waiting, { ...waiting, sessionId: "busy", phase: "working" }] },
    { ...source, clientId: "other-client", sessions: [{ ...waiting, acknowledged: true, observedAt: 200 }] },
    { ...source, clientId: "gone", connected: false, sessions: [{ ...waiting, observedAt: 500 }] },
    { ...source, clientId: "done", truncated: true, sessions: [{ ...waiting, phase: "completed" }] },
  ];
  const locate = vi.fn();
  const overview = createSessionOverview({
    read: vi.fn().mockResolvedValue(observations), canReturn: () => false, openBoard: vi.fn(),
    locate, presented: vi.fn(), onToggle: vi.fn(),
  });
  overview.open();
  const all = () => (overview.root as unknown as PanelNode).all();
  await vi.waitFor(() => expect(all().some(node => node.textContent === "2 项待答 · 1 项进行中")).toBe(true));
  expect(all().some(node => node.textContent === "另 3+ 项")).toBe(true);
  const rows = all().filter(node => node.className === "overview-session");
  expect(rows).toHaveLength(2);
  expect(rows[0]!.children[2]!.textContent).not.toBe(rows[1]!.children[2]!.textContent);
  expect(rows[1]!.children.at(-1)!.textContent).toContain("待答");
  expect(rows[0]!.attributes["aria-label"]).not.toContain("已看");
  expect(rows[1]!.attributes["aria-label"]).toContain("待答 · 已看");
  expect(rows[1]!.children.at(-1)!.children[0]?.textContent).toBe("已看");
  rows[1]!.dispatchEvent(new Event("click"));
  expect(locate).toHaveBeenCalledWith({ host: "dsh", sourceId: "local", clientId: "other-client",
    sessionId: "same-id", phase: "waiting_input" });
  overview.close();
});

it("设置切走或关闭时中止勿扰和连接读取，迟到错误不覆盖新页", async () => {
  const dnd = pendingResult(), clients = pendingResult();
  vi.mocked(getDnd).mockImplementationOnce(async () => {
    await dnd.promise;
    throw new Error("old settings read");
  });
  local.mockImplementation(async (_token, path) => path === "/clients" ? clients.promise : {});
  const { host, panel } = setup();
  try {
    const opening = panel.open("settings");
    await vi.waitFor(() => expect(getDnd).toHaveBeenCalled());
    const signal = vi.mocked(getDnd).mock.calls.at(-1)?.[1];
    expect(signal?.aborted).toBe(false);
    host.all().find(n => n.textContent === t.connections)!.dispatchEvent(new Event("click"));
    expect(signal?.aborted).toBe(true);
    const other = local.mock.calls.find(([, path]) => path === "/clients")?.[4]?.signal;
    expect(other?.aborted).toBe(false);
    dnd.resolve(false);
    await opening;
    expect(host.all().find(n => n.className === "assistant-notice")?.textContent).toBe("");
    panel.close();
    expect(other.aborted).toBe(true);
    clients.resolve({ clients: [{ name: "old-client", scopes: ["observe"] }] });
    await panel.waitIdle();
    expect(host.all().some(n => n.textContent === "old-client")).toBe(false);
  } finally { dnd.resolve(false); clients.resolve({ clients: [] }); panel.dispose(); }
});

it.each(["列表缺项", "读取失败"])("用量收起不留读数，重开来源%s时不沿用旧账户", async reason => {
  const { host, panel } = setup();
  let lists = 0;
  local.mockImplementation(async (_token, path) => {
    if (path === "/usage/providers") {
      if (++lists === 1) return { providers: [{ provider: "glm", configured: true }] };
      if (reason === "读取失败") throw new Error("no sources");
      return { providers: [] };
    }
    if (path === "/usage/glm/refresh") return { status: "ready", plan: "old-plan",
      snapshot: { observedAt: Date.now(), windows: [{ durationMinutes: 300, usedPercent: 42, resetsAt: null }] } };
    return { status: "idle", snapshot: null };
  });
  try {
    await panel.open("glm-usage");
    expect(host.all().some(n => n.textContent === "old-plan")).toBe(true);
    panel.close();
    expect(host.all().some(n => n.textContent === "old-plan" || n.textContent === "剩余 58%")).toBe(false);
    local.mockClear();
    await panel.open("usage");
    expect(local.mock.calls.some(([, path]) => path.startsWith("/usage/glm"))).toBe(false);
    expect(host.all().some(n => n.dataset.provider === "glm" && !n.hidden)).toBe(false);
  } finally { panel.dispose(); }
});

it("收起面板时清空已配对客户端卡片并折叠连接说明，避免隐藏树滞留节点", async () => {
  local.mockImplementation(async (_token, path) => {
    if (path === "/clients") {
      return { clients: [{ clientId: "c-1", name: "orca-bot", scopes: ["express", "briefing"], revokedAt: null }] };
    }
    return {};
  });
  const { host, panel } = setup();
  try {
    await panel.open("settings");
    host.all().find(n => n.textContent === "连接")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(host.all().some(n => n.textContent === "orca-bot")).toBe(true));
    const guide = host.all().find(n => n.attributes["aria-controls"] === "dsh-guide")!;
    guide.dispatchEvent(new Event("click"));
    expect(guide.attributes["aria-expanded"]).toBe("true");
    panel.close();
    expect(host.all().some(n => n.textContent === "orca-bot")).toBe(false);
    expect(guide.attributes["aria-expanded"]).toBe("false");
  } finally { panel.dispose(); }
});

it("助手凭证具备 desktop 与 express 权限时升级共享事件中心为单连接，旧窄权限凭证自动回退独立连接", async () => {
  const stopHub = vi.fn();
  const hubConnect = vi.fn().mockResolvedValue(stopHub);
  const hub = new RuntimeEventHub(hubConnect);
  local.mockImplementation(async (_token, path) => {
    if (path === "/identity") return { scopes: ["desktop", "assistant", "settings", "express", "briefing"] };
    return { clients: [] };
  });
  const host = new PanelNode();
  const panel = createAssistantPanel(
    host as unknown as HTMLElement, () => undefined, () => undefined,
    new PanelNode() as unknown as HTMLElement, companion, undefined, undefined, undefined, undefined, hub,
  );
  try {
    await hub.attach("desktop-token", "desktop");
    await panel.reuse();
    expect(hub.tier).toBe("assistant");
    expect(hubConnect).toHaveBeenCalledTimes(2);
    expect(stopHub).toHaveBeenCalledOnce();
    expect(connectEvents).not.toHaveBeenCalled();
  } finally {
    panel.dispose();
    hub.dispose();
  }

  vi.mocked(connectEvents).mockClear();
  const legacyHubConnect = vi.fn().mockResolvedValue(vi.fn());
  const legacyHub = new RuntimeEventHub(legacyHubConnect);
  local.mockImplementation(async (_token, path) => {
    if (path === "/identity") return { scopes: ["assistant", "settings"] };
    return { clients: [] };
  });
  const legacyPanel = createAssistantPanel(
    new PanelNode() as unknown as HTMLElement, () => undefined, () => undefined,
    new PanelNode() as unknown as HTMLElement, companion, undefined, undefined, undefined, undefined, legacyHub,
  );
  try {
    await legacyHub.attach("desktop-token", "desktop");
    await legacyPanel.reuse();
    expect(legacyHub.tier).toBe("desktop");
    expect(connectEvents).toHaveBeenCalledOnce();
  } finally {
    legacyPanel.dispose();
    legacyHub.dispose();
  }
});
