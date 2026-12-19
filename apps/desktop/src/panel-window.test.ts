import { afterEach, expect, it, vi } from "vitest";
import { createPanelWindow } from "./panel-window.js";
import type { FromPanel, PanelSettings, ToPanel } from "./panel-protocol.js";
import { AssistantClientError } from "./assistant-client.js";

const settings: PanelSettings = {
  selected: null, packs: [], failed: [], enabled: { codex: false, "claude-code": false, music: false },
  musicUnavailable: false, companion: null, runtime: { state: "", dnd: "", limits: "" },
};
const draft = {
  command: "明天再说",
  todo: { title: "", notes: "", deadline: "" }, reminder: { body: "", time: "", link: "" },
};
async function settle() {
  for (let i = 0; i < 8; i++) await Promise.resolve();
}
function fixture() {
  const owner = {
    settings: vi.fn(() => settings),
    access: vi.fn(async () => {}), say: vi.fn(async () => {}),
    motion: vi.fn(), choose: vi.fn(), preview: vi.fn(), restore: vi.fn(), setting: vi.fn(),
    shown: vi.fn(), preparing: vi.fn(), closed: vi.fn(), fallback: vi.fn(), unavailable: vi.fn(),
  };
  const listeners = new Map<number, (message: FromPanel) => void>();
  const port = {
    create: vi.fn(async (id: number, receive: (message: FromPanel) => void) => {
      listeners.set(id, receive);
      return true;
    }),
    send: vi.fn(async (_id: number, _message: ToPanel) => {}),
    destroy: vi.fn(async (_id: number) => {}),
  };
  const window = createPanelWindow(owner, port);
  const emit = (message: FromPanel, id = 1) => listeners.get(id)!(message);
  return { owner, port, window, emit };
}

afterEach(() => vi.useRealTimers());

it("注册先到时等待原生完成，冷启动的多次打开合并成最新目标", async () => {
  const { window, emit, port, owner } = fixture();
  expect(window.open({ target: "sessions" })).toBe(true);
  emit({ kind: "ready" });
  window.open({ target: "command" });
  expect(port.send).not.toHaveBeenCalled();
  await settle();
  emit({ kind: "ready" });
  expect(port.create).toHaveBeenCalledOnce();
  expect(port.send.mock.calls).toEqual([[1, { kind: "init", request: { target: "command" }, settings }]]);
  emit({ kind: "shown", compact: false });
  window.open({ target: "settings" });
  expect(port.send).toHaveBeenLastCalledWith(1, { kind: "open", request: { target: "settings" }, revision: 1 });
  emit({ kind: "shown", compact: true });
  expect(window.compact).toBe(true);
  expect(owner.shown).toHaveBeenLastCalledWith(true);
  window.back();
  expect(port.send).toHaveBeenLastCalledWith(1, { kind: "back" });
});

it("关闭期间等待草稿，销毁后才重开，迟到的旧窗口消息无效", async () => {
  const { window, emit, port, owner } = fixture();
  window.open({ target: "command" });
  await settle();
  emit({ kind: "ready" });
  emit({ kind: "shown", compact: false });
  window.close();
  window.close();
  expect(port.send.mock.calls.filter(([,m]) => m.kind === "close")).toHaveLength(1);
  emit({ kind: "closing", revision: 0 });
  window.open({ target: "settings" });
  emit({ kind: "closed", draft });
  expect(port.destroy).toHaveBeenCalledWith(1);
  expect(port.create).toHaveBeenCalledOnce();
  window.open({ target: "agenda" });
  emit({ kind: "destroyed" });
  expect(port.create).toHaveBeenCalledTimes(2);
  expect(owner.closed).not.toHaveBeenCalled();
  emit({ kind: "ready" }, 2);
  await settle();
  expect(port.send).toHaveBeenLastCalledWith(2, { kind: "init", request: { target: "agenda" }, settings, draft });
  emit({ kind: "shown", compact: false }, 2);
  emit({ kind: "destroyed" });
  emit({ kind: "choose", pack: "taro-dragon" });
  expect(owner.choose).not.toHaveBeenCalled();
  expect(window.active).toBe(true);
  emit({ kind: "destroyed" }, 2);
  expect(window.active).toBe(false);
  expect(owner.closed).toHaveBeenCalledOnce();
});

it("取消创建时先等原生确认，迟到的 ready 不会展示窗口", async () => {
  const { window, emit, port, owner } = fixture();
  window.open({ target: "settings" });
  window.close();
  expect(port.destroy).not.toHaveBeenCalled();
  emit({ kind: "ready" });
  await settle();
  expect(port.send).not.toHaveBeenCalled();
  expect(port.destroy).toHaveBeenCalledWith(1);
  emit({ kind: "destroyed" });
  expect(owner.fallback).not.toHaveBeenCalled();
  expect(owner.closed).toHaveBeenCalledOnce();
  expect(owner.preparing.mock.calls).toEqual([[true], [false]]);
});

it("主窗打开发出后才收到副窗更早的关闭通知时，新请求不会丢失", async () => {
  const { window, emit, port } = fixture();
  window.open({ target: "sessions" });
  emit({ kind: "ready" });
  await settle();
  emit({ kind: "shown", compact: false });
  window.open({ target: "command" });
  emit({ kind: "closing", revision: 0 });
  emit({ kind: "closed", draft });
  emit({ kind: "destroyed" });
  emit({ kind: "ready" }, 2);
  await settle();
  expect(port.send).toHaveBeenLastCalledWith(2, { kind: "init", request: { target: "command" }, settings, draft });
  emit({ kind: "shown", compact: false }, 2);
});

it("没有副窗能力或创建失败时立即切回单窗，本次运行只保留一份表单", async () => {
  for (const failure of [true, false]) {
    const { window, port, owner } = fixture();
    if (failure) port.create.mockRejectedValueOnce(new Error("failed"));
    else port.create.mockResolvedValueOnce(false);
    window.open({ target: "command" });
    await settle();
    expect(owner.fallback).toHaveBeenCalledWith({ target: "command" }, undefined);
    expect(window.active).toBe(false);
    expect(window.open({ target: "sessions" })).toBe(false);
    expect(port.create).toHaveBeenCalledOnce();
    expect(port.destroy).not.toHaveBeenCalled();
  }
});

it("窗口启动超时先回收后降级，已展示的窗口不再受启动超时影响", async () => {
  vi.useFakeTimers();
  for (const shown of [false, true]) {
    const { window, port, owner, emit } = fixture();
    window.open({ target: "sessions" });
    await settle();
    if (shown) {
      emit({ kind: "ready" });
      emit({ kind: "shown", compact: false });
    }
    await vi.advanceTimersByTimeAsync(8500);
    expect(port.destroy).toHaveBeenCalledTimes(shown ? 0 : 1);
    expect(owner.fallback).not.toHaveBeenCalled();
    if (!shown) {
      emit({ kind: "destroyed" });
      expect(owner.fallback).toHaveBeenCalledOnce();
    }
  }
});

it("授权结果只返回状态，手动气泡只发送错误码，关闭后隔离迟到的回复", async () => {
  const { window, emit, port, owner } = fixture();
  window.open({ target: "sessions" });
  await settle();
  emit({ kind: "ready" });
  emit({ kind: "shown", compact: false });
  owner.say.mockRejectedValueOnce(new AssistantClientError("companion_display_busy"));
  emit({ kind: "access", call: 2 });
  emit({ kind: "say", call: 3 });
  await settle();
  expect(port.send.mock.calls.slice(-2)).toEqual([
    [1, { kind: "result", call: 2 }],
    [1, { kind: "result", call: 3, error: "companion_display_busy" }],
  ]);
  emit({ kind: "say", call: 4 });
  emit({ kind: "destroyed" });
  await settle();
  expect(port.send).toHaveBeenCalledTimes(3);
});

it("显示确认到达前快速切换游走选项，显示后只应用最后一次有效选择", async () => {
  const { window, emit, owner } = fixture();
  window.open({ target: "settings" });
  emit({ kind: "ready" });
  await settle();
  emit({ kind: "motion", mode: "patrol" });
  emit({ kind: "motion", mode: "roam" });
  emit({ kind: "motion", mode: "fake" } as unknown as FromPanel);
  expect(owner.motion).not.toHaveBeenCalled();
  emit({ kind: "shown", compact: false });
  emit({ kind: "shown", compact: false });
  expect(owner.motion).toHaveBeenCalledExactlyOnceWith("roam");
});

it("初始化前和未显示就关闭的副窗都不能留下待应用的游走偏好", async () => {
  const { window, emit, owner } = fixture();
  window.open({ target: "settings" });
  emit({ kind: "motion", mode: "roam" });
  emit({ kind: "shown", compact: false });
  emit({ kind: "ready" });
  await settle();
  emit({ kind: "motion", mode: "patrol" });
  emit({ kind: "closing", revision: 0 });
  emit({ kind: "shown", compact: false });
  emit({ kind: "closed", draft });
  emit({ kind: "destroyed" });
  window.open({ target: "settings" });
  emit({ kind: "ready" }, 2);
  await settle();
  emit({ kind: "shown", compact: false }, 2);
  expect(owner.motion).not.toHaveBeenCalled();
});

it("副窗只能选择六种本地游走模式，浏览器传入的坐标和非法枚举不会转交", async () => {
  const { window, emit, owner } = fixture();
  window.open({ target: "settings" });
  emit({ kind: "ready" });
  await settle();
  emit({ kind: "shown", compact: false });
  emit({ kind: "motion", mode: "unrestricted", x: 1000 } as unknown as FromPanel);
  expect(owner.motion).not.toHaveBeenCalled();
  emit({ kind: "motion", mode: "peek" });
  expect(owner.motion).toHaveBeenCalledExactlyOnceWith("peek");
  emit({ kind: "motion", mode: "roam", x: 200, y: 300 } as FromPanel);
  expect(owner.motion).toHaveBeenLastCalledWith("roam");
  emit({ kind: "closing", revision: 0 });
  emit({ kind: "motion", mode: "patrol" });
  expect(owner.motion).toHaveBeenCalledTimes(2);
});
