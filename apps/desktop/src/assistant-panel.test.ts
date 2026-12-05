import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createAssistantPanel } from "./assistant-panel.js";
import { AssistantClientError } from "./assistant-client.js";

const { call, local, credential, invokeNative } = vi.hoisted(() => ({
  call: vi.fn(), local: vi.fn(), credential: vi.fn(), invokeNative: vi.fn(),
}));
vi.mock("@tauri-apps/api/core", async (original) => ({
  ...(await original<typeof import("@tauri-apps/api/core")>()), invoke: invokeNative,
}));
vi.mock("./assistant-client.js", async (original) => ({
  ...(await original<typeof import("./assistant-client.js")>()),
  assistantToken: credential, assistantCall: call, localCall: local,
  readUsage: (token: string, provider: string, refresh: boolean) => local(token,
    refresh ? `/usage/${provider}/refresh` : `/usage/${provider}`, undefined, refresh ? "POST" : "GET"),
}));
vi.mock("./runtime-client.js", () => ({
  connectEvents: async () => () => undefined,
  getDnd: async () => false,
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
  replaceChildren(...children: PanelNode[]) { this.children = children; }
  setAttribute(key: string, value: string) { this.attributes[key] = value; }
  get firstElementChild() { return this.children[0]; }
  contains(node: PanelNode) { return this.all().includes(node); }
  focus() { Object.assign(document, { activeElement: this }); }
  requestSubmit() { this.dispatchEvent(new Event("submit", { cancelable: true })); }
  all(): PanelNode[] { return [this, ...this.children.flatMap((child) => child.all())]; }
}

const snapshot = { todos: [], reminders: [], settings: { version: 2, timeZone: "Asia/Shanghai" } };
const companion = { onEvent: vi.fn(), onReady: vi.fn(), onDisconnected: vi.fn(), say: vi.fn() };
function setup() {
  const host = new PanelNode();
  const panel = createAssistantPanel(
    host as unknown as HTMLElement, () => undefined, () => undefined,
    new PanelNode() as unknown as HTMLElement, companion,
  );
  return { host, panel };
}

beforeEach(() => {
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

it("主动打开用量后才查询，刷新失败保留上次读数并可返回守夜", async () => {
  const observedAt = Date.now();
  const data = { observedAt, windows: [
    { durationMinutes: 300, usedPercent: 82.5, resetsAt: observedAt + 60_000 },
    { durationMinutes: 10_080, usedPercent: 100, resetsAt: observedAt - 60_000 },
  ] };
  local.mockImplementation(async (_token, path, _body, method) => {
    if (path === "/usage/codex" && method === "GET") return { status: "ready", snapshot: data };
    if (path === "/usage/codex/refresh" && method === "POST") throw new Error("disconnected");
    throw new Error(`unexpected request ${path}`);
  });
  const { host, panel } = setup();
  const find = (label: string) => host.all().find((node) => node.textContent === label);
  try {
    await panel.open();
    expect(local).not.toHaveBeenCalled();

    find("查看用量")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(host.all().some((node) => node.textContent.includes("显示上次读取的额度"))).toBe(true));
    expect(host.dataset.tab).toBe("usage");
    expect(find("5 小时窗口")).toBeDefined();
    expect(find("剩余 17.5%")).toBeDefined();
    expect(find("7 天窗口")).toBeDefined();
    expect(find("剩余 0%")).toBeDefined();
    expect(find("已到重置时间，刷新查看最新额度。")).toBeDefined();

    find("返回守夜")!.dispatchEvent(new Event("click"));
    expect(host.dataset.tab).toBe("sessions");
    expect(document.activeElement).toBe(find("查看用量"));

    await panel.open("usage");
    expect(local.mock.calls.map(([, path]) => path)).toEqual([
      "/usage/codex", "/usage/codex/refresh", "/usage/codex", "/usage/codex/refresh",
    ]);
  } finally {
    panel.dispose();
  }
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
    cards()[0]!.all().find((node) => node.textContent === "我看到了")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(cards()[0]!.all().some((node) => node.textContent.includes("宿主仍在等待"))).toBe(true));
    expect(local).toHaveBeenCalledWith("local-token", "/observations/ack",
      { clientId: "client", sourceId: "alpha", host: "custom", sessionId: "1", sequence: 3, selectionId: "fixture-epoch" });
    expect(cards()).toHaveLength(2);
    cards()[1]!.all().find((node) => node.textContent === "复制定位信息")!.dispatchEvent(new Event("click"));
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
    expect(call).toHaveBeenCalledWith("local-token", "/snapshot");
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
    host.all().find((node) => node.textContent === "前往接入宿主")!.dispatchEvent(new Event("click"));
    expect(host.dataset.tab).toBe("settings");
    expect(host.all().find((node) => node.className === "pet-connections")?.hidden).toBe(false);
    expect(host.all().find((node) => node.textContent === "连接")?.attributes["aria-pressed"]).toBe("true");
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
    host.all().find(node => node.textContent === "高级设置")!.dispatchEvent(new Event("click"));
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
  invokeNative.mockImplementation(async (command, args) => {
    if (command === "bot_mcp_config") return config;
    if (command === "watchdog_status") {
      if (args.host === "claude-code") return { ...empty, totalEvents: 8 };
      return codexInstalled ? { ...empty, configured: true, installedEvents: 7, mode: "mcp" } : empty;
    }
    if (args?.host === "codex") codexInstalled = command === "setup_watchdog";
    return undefined;
  });
  const { host, panel } = setup();
  const find = (label: string) => host.all().find((node) => node.textContent === label)!;
  const click = (label: string) => find(label).dispatchEvent(new Event("click"));
  try {
    await panel.open("settings");
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", expect.anything());
    const section = (name: string) => host.all().find(node => node.className === name)!;
    expect(section("pet-preferences").hidden).toBe(false);
    expect(section("assistant-appearance").hidden).toBe(true);
    expect(section("pet-connections").hidden).toBe(true);
    expect(invokeNative).not.toHaveBeenCalledWith("watchdog_status", expect.anything());
    click("高级设置");
    expect(section("assistant-appearance").hidden).toBe(false);
    expect(section("pet-preferences").hidden).toBe(true);
    click("返回常用设置");
    expect(section("pet-preferences").hidden).toBe(false);
    click("高级设置");
    click("连接");
    expect(section("pet-connections").hidden).toBe(false);
    await vi.waitFor(() => expect(find("接入 Codex")).toHaveProperty("disabled", false));
    click("接入 Codex");
    click("接入 Claude Code");
    await vi.waitFor(() => expect(host.all().some((node) => node.textContent.includes("/hooks"))).toBe(true));
    expect(invokeNative).toHaveBeenCalledWith("setup_watchdog", { host: "codex" });
    expect(invokeNative).not.toHaveBeenCalledWith("setup_watchdog", { host: "claude-code" });
    await vi.waitFor(() => expect(find("接入 Claude Code")).toHaveProperty("disabled", false));
    expect(find("已配置 7/7 · MCP 模式")).toBeDefined();
    expect(find("更新 Codex 配置")).toBeDefined();
    click("移除 Codex 托管 Hook");
    await vi.waitFor(() => expect(find("接入 Codex")).toHaveProperty("disabled", false));
    expect(invokeNative).toHaveBeenCalledWith("uninstall_watchdog", { host: "codex" });
    expect(find("移除 Codex 托管 Hook").hidden).toBe(true);
    click("接入 Claude Code");
    await vi.waitFor(() => expect(find("复制 Bot MCP 配置")).toHaveProperty("disabled", false));
    expect(invokeNative).toHaveBeenCalledWith("setup_watchdog", { host: "claude-code" });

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

it("独立展示宿主的读取错误、部分配置和丢弃原因", async () => {
  vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
  invokeNative.mockImplementation(async (command, args) => {
    if (command !== "watchdog_status") return;
    if (args.host === "codex") throw "watchdog_status_failed";
    return {
      configured: false, installedEvents: 1, totalEvents: 8, legacyPreToolUse: true, mode: "command",
      lastDrop: { at: "2026-01-01T00:00:00.000Z", reason: "invalid_input" },
    };
  });
  const { host, panel } = setup();
  try {
    await panel.open();
    host.all().find((node) => node.textContent === "前往接入宿主")!.dispatchEvent(new Event("click"));
    const find = (text: string) => host.all().find((node) => node.textContent.includes(text));
    await vi.waitFor(() => expect(find("旧版前置 Hook")).toBeDefined());
    expect(find("部分配置 1/8")).toBeDefined();
    expect(find("输入格式无效")).toBeDefined();
    expect(find("无法读取 Hook 配置")).toBeDefined();
    expect(find("接入 Codex")).toHaveProperty("disabled", true);
    expect(find("移除 Claude Code 托管 Hook")?.hidden).toBe(false);
  } finally { panel.dispose(); }
});

it("从快捷菜单进入时聚焦输入，收起后再开仍保留未提交的草稿", async () => {
  const { panel } = setup();
  try {
    await panel.open("command");
    const input = document.activeElement as HTMLInputElement;
    expect(input.placeholder).toBe("哪个会话在等我");
    input.value = "明天提醒我";
    panel.close();
    await panel.open("command");
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe("明天提醒我");
    expect(call.mock.calls.some(([, path]) => path === "/chat")).toBe(false);
  } finally { panel.dispose(); }
});

it("快捷指令展示实际回复并刷新待办与提醒", async () => {
  call.mockImplementation(async (_token, path) => path === "/chat" ? { reply: { text: "已记录待办" } } : snapshot);
  const { host, panel } = setup();
  try {
    await panel.open("command");
    (document.activeElement as HTMLInputElement).value = "待办：买牛奶";
    host.all().find((node) => node.className === "assistant-command")!.requestSubmit();
    await vi.waitFor(() => expect(host.all().some((node) => node.textContent === "已记录待办")).toBe(true));
    expect(call).toHaveBeenCalledWith("local-token", "/chat", expect.objectContaining({ text: "待办：买牛奶", requestId: expect.any(String) }));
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
    expect(await panel.returnIfWaiting({ ...target, host: "custom" })).toBe(false);
    expect(await panel.returnIfWaiting(target)).toBe(true);
    waiting = false;
    expect(await panel.returnIfWaiting(target)).toBe(false);
    expect(invokeNative.mock.calls.filter(([command]) => command === "return_to_codex")).toHaveLength(1);
    await panel.open("sessions", target);
    expect(host.all().some(node => node.textContent.includes("已无这条待答"))).toBe(true);
    expect(host.all().some(node => node.dataset.selected === "true")).toBe(false);
  } finally { panel.dispose(); }
});
