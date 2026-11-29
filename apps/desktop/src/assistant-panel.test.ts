import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { createAssistantPanel } from "./assistant-panel.js";
import { AssistantClientError } from "./assistant-client.js";

const { call, local, credential } = vi.hoisted(() => ({
  call: vi.fn(), local: vi.fn(), credential: vi.fn(),
}));
vi.mock("./assistant-client.js", async (original) => ({
  ...(await original<typeof import("./assistant-client.js")>()),
  assistantToken: credential, assistantCall: call, localCall: local,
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
  focus() {}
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
});
afterEach(() => {
  vi.resetAllMocks();
  vi.unstubAllGlobals();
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
    await panel.open(undefined, "settings");
    expect(host.all().some((node) => ["desktop-assistant", "desktop-shell"].includes(node.textContent))).toBe(false);
    host.all().find((node) => node.attributes["aria-label"] === "撤销授权 orca")!.dispatchEvent(new Event("click"));
    await vi.waitFor(() => expect(local).toHaveBeenCalledWith("local-token", "/clients/revoke", { clientId: "external" }));
  } finally { panel.dispose(); }
});

it("快捷指令展示实际回复并刷新待办与提醒", async () => {
  call.mockImplementation(async (_token, path) => path === "/chat" ? { reply: { text: "已记录待办" } } : snapshot);
  const { host, panel } = setup();
  try {
    await panel.open("待办：买牛奶");
    await vi.waitFor(() => expect(host.all().some((node) => node.textContent === "已记录待办")).toBe(true));
    expect(call).toHaveBeenCalledWith("local-token", "/chat", expect.objectContaining({ text: "待办：买牛奶", requestId: expect.any(String) }));
  } finally { panel.dispose(); }
});
