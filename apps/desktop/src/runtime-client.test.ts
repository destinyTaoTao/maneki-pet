import { afterEach, expect, it, vi } from "vitest";

const native = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke }));
vi.mock("@tauri-apps/api/event", () => ({ listen: native.listen }));

import { connectEvents, ensureRuntime, getDnd, setDnd, synchronizeRuntimeState, syncRuntimeDnd, watchTrayDnd } from "./runtime-client";

afterEach(() => { vi.useRealTimers(); vi.unstubAllGlobals(); vi.resetAllMocks(); });

it("连接后临时读失败或快照无效时退避，收到有效快照后停止", async () => {
  vi.useFakeTimers();
  const read = vi.fn().mockRejectedValueOnce(new Error("temporary unavailable"))
    .mockResolvedValueOnce(null).mockResolvedValue("idle");
  const apply = vi.fn((value: unknown) => value === "idle");
  const sync = synchronizeRuntimeState(read, apply, () => true);
  await vi.advanceTimersByTimeAsync(499);
  expect(read).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(1001);
  await sync;
  expect(apply.mock.calls).toEqual([[null], ["idle"]]);
  expect(read).toHaveBeenCalledTimes(3);
  expect(vi.getTimerCount()).toBe(0);
});

it("新事件或断线后丢弃旧快照，并且不会再发下一次请求", async () => {
  let resolve!: (value: string) => void;
  const read = vi.fn(() => new Promise<string>(done => { resolve = done; }));
  const apply = vi.fn(() => true);
  let current = true;
  const sync = synchronizeRuntimeState(read, apply, () => current);
  current = false;
  resolve("waiting_input");
  await sync;
  expect(read).toHaveBeenCalledOnce();
  expect(apply).not.toHaveBeenCalled();
});

it("桌宠和助理并发唤醒只做一轮健康检查和启动，就绪后再次唤醒重新探测", async () => {
  vi.useFakeTimers();
  const fetcher = vi.fn()
    .mockRejectedValueOnce(new Error("offline"))
    .mockResolvedValueOnce(new Response("{}", { status: 503 }))
    .mockImplementation(async () => new Response("{}"));
  vi.stubGlobal("fetch", fetcher);
  const pet = ensureRuntime();
  const assistant = ensureRuntime();
  await vi.advanceTimersByTimeAsync(100);
  const duringStartup = ensureRuntime();
  await vi.advanceTimersByTimeAsync(400);
  expect(await Promise.all([pet, assistant, duringStartup])).toEqual([true, true, true]);
  expect(fetcher).toHaveBeenCalledTimes(3);
  expect(native.invoke.mock.calls).toEqual([["spawn_runtime"]]);
  expect(await ensureRuntime()).toBe(true);
  expect(fetcher).toHaveBeenCalledTimes(4);
  expect(native.invoke).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
});

it("共享启动超时后停止轮询，下次唤醒可以重新启动", async () => {
  vi.useFakeTimers();
  const fetcher = vi.fn().mockRejectedValue(new Error("offline"));
  vi.stubGlobal("fetch", fetcher);
  const callers = Promise.all([ensureRuntime(), ensureRuntime()]);
  await vi.advanceTimersByTimeAsync(10_000);
  expect(await callers).toEqual([false, false]);
  expect(native.invoke).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
  fetcher.mockRejectedValueOnce(new Error("offline")).mockResolvedValue(new Response("{}"));
  expect(await ensureRuntime()).toBe(true);
  expect(native.invoke).toHaveBeenCalledTimes(2);
});

it("缺安装的 native 启动错误原样传给所有调用方，只在修复后主动重试时重新启动", async () => {
  const fetcher = vi.fn().mockImplementation(async () => new Response("{}", { status: 503 }));
  vi.stubGlobal("fetch", fetcher);
  native.invoke.mockRejectedValue(new Error("Runtime 安装文件缺失，请重新安装小招"));
  await Promise.all([
    expect(ensureRuntime()).rejects.toThrow(/安装文件缺失/),
    expect(ensureRuntime()).rejects.toThrow(/安装文件缺失/),
  ]);
  expect(native.invoke).toHaveBeenCalledOnce();
  native.invoke.mockResolvedValue(undefined);
  fetcher.mockResolvedValueOnce(new Response("{}", { status: 503 })).mockResolvedValue(new Response("{}"));
  expect(await ensureRuntime()).toBe(true);
  expect(native.invoke).toHaveBeenCalledTimes(2);
});

it("勿扰写入被撤销或拒绝时明确失败，不能返回成功", async () => {
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response(JSON.stringify({ error: "revoked" }), { status: 401 })));
  await expect(setDnd("client", true)).rejects.toThrow(/401/);
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response(JSON.stringify({ error: "forbidden" }), { status: 403 })));
  await expect(getDnd("client")).rejects.toThrow(/403/);
});

it("快捷开关写入的响应晚于另一个入口的勿扰事件时，以最后确认的状态为准", async () => {
  let respond!: (value: Response) => void;
  vi.stubGlobal("fetch", vi.fn().mockReturnValue(new Promise<Response>(resolve => { respond = resolve; })));
  native.invoke.mockResolvedValue(undefined);
  const enabling = setDnd("client", true);
  await syncRuntimeDnd(true);
  await syncRuntimeDnd(false);
  respond(new Response(JSON.stringify({ enabled: true })));
  await expect(enabling).resolves.toBe(false);
});

it("托盘提交失败后回滚到已确认状态，并向界面报告错误", async () => {
  const fetcher = vi.fn()
    .mockResolvedValueOnce(new Response(JSON.stringify({ enabled: false })))
    .mockResolvedValueOnce(new Response(JSON.stringify({ error: "forbidden" }), { status: 403 }));
  vi.stubGlobal("fetch", fetcher);
  expect(await getDnd("client")).toBe(false);
  let click: (event: { payload: boolean }) => void = () => undefined;
  native.listen.mockImplementation(async (_name, handler) => { click = handler; return () => undefined; });
  native.invoke.mockResolvedValue(undefined);
  const onError = vi.fn();
  await watchTrayDnd("client", onError);
  click({ payload: true });
  await expect.poll(() => onError.mock.calls.length).toBe(1);
  expect(native.invoke).toHaveBeenCalledWith("sync_tray_dnd", { enabled: false });
});

it("共享事件直接更新回滚基线，旧读取和失败写入不能覆盖新状态", async () => {
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response(JSON.stringify({ enabled: false }))));
  await getDnd("client");
  let finishRead: (response: Response) => void = () => undefined;
  vi.stubGlobal("fetch", vi.fn().mockReturnValue(new Promise<Response>((resolve) => { finishRead = resolve; })));
  const oldRead = getDnd("client");
  native.invoke.mockResolvedValue(undefined);
  await syncRuntimeDnd(true);
  finishRead(new Response(JSON.stringify({ enabled: false })));
  expect(await oldRead).toBe(true);
  let click: (event: { payload: boolean }) => void = () => undefined;
  native.listen.mockImplementation(async (_name, handler) => { click = handler; return () => undefined; });
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response(JSON.stringify({ error: "revoked" }), { status: 401 })));
  const onError = vi.fn();
  await watchTrayDnd("client", onError);
  click({ payload: false });
  await expect.poll(() => onError.mock.calls.length).toBe(1);
  expect(native.invoke).toHaveBeenLastCalledWith("sync_tray_dnd", { enabled: true });
});

async function eventFixture() {
  vi.useFakeTimers();
  const sockets: Socket[] = [];
  class Socket extends EventTarget {
    send = vi.fn();
    // close 事件独立派发，用于模拟底层连接延迟关闭。
    close = vi.fn();
    constructor() { super(); sockets.push(this); }
    message(data: unknown) {
      this.dispatchEvent(new MessageEvent("message", { data: JSON.stringify(data) }));
    }
    authenticate(id: string) {
      this.dispatchEvent(new Event("open"));
      this.message({ type: "ready", connectionId: id, runtimeEpoch: id });
    }
  }
  const fetcher = vi.fn(async () => new Response(JSON.stringify({ ticket: "ticket-" + sockets.length })));
  vi.stubGlobal("WebSocket", Socket);
  vi.stubGlobal("fetch", fetcher);
  const ready = vi.fn(), state = vi.fn(), event = vi.fn();
  const stop = await connectEvents("fixture", event, state, ready);
  await vi.advanceTimersByTimeAsync(0);
  return { sockets, fetcher, ready, state, event, stop };
}

it("连接就绪后不常驻轮询，断开仅通知一次，重连重新取票且丢弃旧连接消息", async () => {
  const { sockets, fetcher, ready, state, event, stop } = await eventFixture();
  const first = sockets[0]!;
  first.authenticate("first");
  expect(first.send).toHaveBeenCalledWith(JSON.stringify({ type: "auth", ticket: "ticket-0" }));
  await vi.advanceTimersByTimeAsync(0);
  expect(vi.getTimerCount()).toBe(0);
  first.dispatchEvent(new Event("close"));
  first.message({ type: "event", event: { kind: "stale" } });
  await vi.advanceTimersByTimeAsync(2999);
  expect(fetcher).toHaveBeenCalledOnce();
  expect(state.mock.calls).toEqual([[true], [false]]);
  await vi.advanceTimersByTimeAsync(1);
  const second = sockets[1]!;
  second.authenticate("second");
  expect(second.send).toHaveBeenCalledWith(JSON.stringify({ type: "auth", ticket: "ticket-1" }));
  first.dispatchEvent(new Event("close"));
  second.message({ type: "event", event: { kind: "current" } });
  expect(event.mock.calls).toEqual([[{ kind: "current" }]]);
  expect(ready).toHaveBeenCalledTimes(2);
  stop();
  stop();
  second.dispatchEvent(new Event("close"));
  expect(second.close).toHaveBeenCalledOnce();
  expect(state.mock.calls).toEqual([[true], [false], [true]]);
  expect(vi.getTimerCount()).toBe(0);
});

it("过期鉴权连接的迟到 ready 不能登记展示实例，结束订阅会取消重试", async () => {
  const { sockets, fetcher, ready, state, stop } = await eventFixture();
  const stale = sockets[0]!;
  stale.dispatchEvent(new Event("open"));
  await vi.advanceTimersByTimeAsync(4001);
  stale.message({ type: "ready", connectionId: "old", runtimeEpoch: "old" });
  stale.dispatchEvent(new Event("close"));
  expect(ready).not.toHaveBeenCalled();
  expect(stale.close).toHaveBeenCalledOnce();
  expect(state.mock.calls).toEqual([[false]]);
  stop();
  expect(vi.getTimerCount()).toBe(0);
  await vi.advanceTimersByTimeAsync(5000);
  expect(fetcher).toHaveBeenCalledOnce();
});

it("鉴权报错后迟到的关闭不影响新连接，鉴权中结束订阅清掉超时", async () => {
  const { sockets, fetcher, ready, state, stop } = await eventFixture();
  sockets[0]!.dispatchEvent(new Event("error"));
  await vi.advanceTimersByTimeAsync(3000);
  expect(fetcher).toHaveBeenCalledTimes(2);
  sockets[0]!.dispatchEvent(new Event("close"));
  stop();
  sockets[1]!.authenticate("late");
  expect(sockets[1]!.close).toHaveBeenCalledOnce();
  expect(ready).not.toHaveBeenCalled();
  expect(state.mock.calls).toEqual([[false]]);
  expect(vi.getTimerCount()).toBe(0);
});

it("取票被拒或票据无效时不打开连接，退避后重新取票", async () => {
  const { sockets, fetcher, state, stop } = await eventFixture();
  sockets[0]!.authenticate("first");
  fetcher.mockResolvedValueOnce(new Response('{"ticket":"ignored"}', { status: 403 }))
    .mockResolvedValueOnce(new Response('{"ticket":""}'));
  sockets[0]!.dispatchEvent(new Event("close"));
  await vi.advanceTimersByTimeAsync(6000);
  expect(sockets).toHaveLength(1);
  expect(fetcher).toHaveBeenCalledTimes(3);
  // 重试期间不反复清空面板，也不每三秒从头播放空闲动画。
  expect(state.mock.calls).toEqual([[true], [false]]);
  await vi.advanceTimersByTimeAsync(3000);
  sockets[1]!.authenticate("second");
  expect(state.mock.calls).toEqual([[true], [false], [true]]);
  expect(vi.getTimerCount()).toBe(0);
  sockets[1]!.dispatchEvent(new Event("close"));
  expect(state.mock.calls).toEqual([[true], [false], [true], [false]]);
  stop();
});

it("取票中结束订阅会中止请求，不再发起连接或重试", async () => {
  vi.useFakeTimers();
  const aborted = vi.fn(), state = vi.fn(), socket = vi.fn();
  vi.stubGlobal("WebSocket", socket);
  vi.stubGlobal("fetch", (_url: string, init: RequestInit) => new Promise((_resolve, reject) => {
    init.signal!.addEventListener("abort", () => { aborted(); reject(new Error("stopped")); });
  }));
  const stop = await connectEvents("fixture", vi.fn(), state);
  stop();
  await vi.advanceTimersByTimeAsync(0);
  expect(aborted).toHaveBeenCalledOnce();
  expect(socket).not.toHaveBeenCalled();
  expect(state).not.toHaveBeenCalled();
  expect(vi.getTimerCount()).toBe(0);
});
