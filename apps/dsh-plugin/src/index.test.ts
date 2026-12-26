import { afterEach, expect, it, vi } from "vitest";
import { apply, type DshPluginContext, type DshSession } from "./index.js";
import { controlAssistant } from "./assistant-control.js";
import type { DshSessionEvent } from "@maneki-pet/adapter-dsh";
vi.mock("./assistant-control.js", () => ({ controlAssistant: vi.fn() }));

type Command = Parameters<DshPluginContext["commands"]["register"]>[0];
let dispose: (() => Promise<void>) | undefined;
let command: Command | undefined;
let sessionListener: ((session: DshSession, event: DshSessionEvent["event"]) => void) | undefined;
let sessionDisposed: ((session: DshSession) => void) | undefined;
const unregister = vi.fn();
const removeEvents = vi.fn();
const context: DshPluginContext = {
  commands: { register: (definition) => { command = definition; return unregister; } },
  on: (event, listener) => {
    if (event === "dispose") dispose = listener as () => Promise<void>;
    else if (event === "session/disposed") sessionDisposed = listener as NonNullable<typeof sessionDisposed>;
    else sessionListener = listener as NonNullable<typeof sessionListener>;
    return removeEvents;
  },
};
afterEach(async () => {
  await dispose?.();
  dispose = undefined;
  sessionDisposed = undefined;
  sessionListener = undefined;
  command = undefined;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

it("仅 observe 的现代连接直接上报会话，无独立表情租约，跳过子代理并释放离场会话", async () => {
  const snapshots: Array<{ connected: boolean; sessions: Array<{ sessionId: string; phase: string }> }> = [];
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn(async (url, options) => {
    if (String(url).endsWith("/expressions/state")) return new Response(null, { status: 403 });
    snapshots.push(JSON.parse(options.body));
    return new Response(null, { status: 202 });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(snapshots).toHaveLength(1));
  const main = { id: "main", header: { parentSession: "legacy-fork" } };
  const child = { id: "child", header: { origin: "subagent", parentSession: "main" } };
  const ask = { seq: 0, type: "tool/call", data: { name: "ask_user_question", callId: "q", turn: 1 } };
  sessionListener!(child, ask);
  sessionListener!(main, ask);
  sessionListener!(child, { seq: 1, type: "tool/result", data: { message: { toolCallId: "q" }, turn: 1 } });
  sessionDisposed!(child);
  await vi.waitFor(() => expect(snapshots.at(-1)?.sessions).toMatchObject([{ sessionId: "main", phase: "waiting_input" }]));
  sessionDisposed!(main);
  await vi.waitFor(() => expect(snapshots.at(-1)?.sessions).toEqual([]));
  sessionListener!(main, { seq: 0, type: "turn/start", data: { turn: 1 } });
  sessionListener!(main, { seq: 1, type: "turn/end", data: { turn: 1, reason: { kind: "completed" } } });
  await vi.waitFor(() => expect(snapshots.at(-1)?.sessions[0]?.phase).toBe("completed"));
  await dispose!(); dispose = undefined;
  expect(snapshots.at(-1)?.connected).toBe(false);
  expect(vi.mocked(fetch).mock.calls.every(([url]) => String(url).endsWith("/observations/sessions"))).toBe(true);
  expect(removeEvents).toHaveBeenCalledTimes(2);
});

it("旧会话仍在途时快速重开，即使移除快照失败也要先确认移除，并持续更新其他会话", async () => {
  const snapshots: Array<string[]> = [];
  let release!: (response: Response) => void;
  const held = new Promise<Response>(resolve => { release = resolve; });
  const log = vi.spyOn(console, "error").mockImplementation(() => undefined);
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn(async (_url, options) => {
    const rows: Array<{ sessionId: string; sequence: number }> = JSON.parse(options.body).sessions;
    snapshots.push(rows.map(r => r.sessionId + r.sequence));
    if (snapshots.length === 3) return held;
    return new Response(null, { status: snapshots.length === 4 ? 503 : 202 });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(snapshots).toHaveLength(1));
  const emit = (id: string, seq: number) => sessionListener!({ id }, { seq, type: "step/start", data: { turn: 1 } });
  emit("B", 2);
  await vi.waitFor(() => expect(snapshots).toHaveLength(2));
  emit("A", 9);
  await vi.waitFor(() => expect(snapshots).toHaveLength(3));
  sessionDisposed!({ id: "A" });
  emit("A", 0);
  emit("B", 3);
  release(new Response(null, { status: 202 }));
  await vi.waitFor(() => expect(log).toHaveBeenCalled());
  expect(snapshots[3]).toEqual(["B3"]);
  emit("B", 4);
  await vi.waitFor(() => expect(snapshots.slice(4)).toEqual([["B4"], ["B4", "A0"]]));
});

it("解除旧等待的快照遇到 503 后，首个成功上报的新等待仍携带已协商的起点", async () => {
  const starts: Array<number | undefined> = [];
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn(async (_url, options) => {
    const row = JSON.parse(options.body).sessions[0];
    if (row) starts.push(row.waitStartSequence);
    return row?.phase === "working" ? new Response(null, { status: 503 })
      : new Response(null, { status: 202, headers: { "x-maneki-wait-start": "1" } });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledOnce());
  const session = { id: "A" };
  sessionListener!(session, { seq: 9, type: "approval/asked", data: { id: "a" } });
  await vi.waitFor(() => expect(starts).toEqual([9]));
  sessionListener!(session, { seq: 10, type: "approval/decided", data: { id: "a" } });
  await vi.waitFor(() => expect(starts).toEqual([9, undefined]));
  sessionListener!(session, { seq: 13, type: "approval/asked", data: { id: "b" } });
  await vi.waitFor(() => expect(starts).toEqual([9, undefined, 13]));
});

it("原始快照也返回 400 时保留协商，另一会话恢复后首个成功快照带上新问题起点", async () => {
  vi.spyOn(console, "error").mockImplementation(() => undefined);
  const starts: Array<number | undefined> = [];
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn(async (_url, options) => {
    const { sessions } = JSON.parse(options.body);
    const a = sessions.find((row: { sessionId: string }) => row.sessionId === "A");
    const b = sessions.find((row: { sessionId: string }) => row.sessionId === "B");
    if (a?.phase === "waiting_input") starts.push(a.waitStartSequence);
    if (a?.sequence === 13 && b?.sequence === 1) return new Response(null, { status: 400 });
    return new Response(null, { status: 202, headers: { "x-maneki-wait-start": "1" } });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledOnce());
  sessionListener!({ id: "B" }, { seq: 1, type: "turn/start", data: { turn: 0 } });
  sessionListener!({ id: "A" }, { seq: 9, type: "approval/asked", data: { id: "first" } });
  await vi.waitFor(() => expect(starts).toEqual([9]));
  sessionListener!({ id: "A" }, { seq: 10, type: "approval/decided", data: { id: "first" } });
  sessionListener!({ id: "A" }, { seq: 13, type: "approval/asked", data: { id: "next" } });
  await vi.waitFor(() => expect(starts).toEqual([9, 13, undefined]));
  sessionListener!({ id: "B" }, { seq: 2, type: "step/start", data: { turn: 0 } });
  await vi.waitFor(() => expect(starts).toHaveLength(4));
  expect(starts[3]).toBe(13);
});

it("协商后才传等待起点，运行时降级拒绝新字段时用原始会话重试", async () => {
  const starts: Array<number | undefined> = [];
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn(async (_url, options) => {
    const row = JSON.parse(options.body).sessions[0];
    if (row) starts.push(row.waitStartSequence);
    return new Response(null, { status: starts.length === 3 ? 400 : 202,
      headers: starts.length === 1 || starts.length === 2 ? { "x-maneki-wait-start": "1" } : {} });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledOnce());
  const ask = (seq: number) => sessionListener!({ id: "A" }, { seq, type: "approval/asked", data: { id: String(seq) } });
  ask(0);
  await vi.waitFor(() => expect(starts).toEqual([undefined]));
  ask(1);
  await vi.waitFor(() => expect(starts).toEqual([undefined, 0]));
  ask(2);
  await vi.waitFor(() => expect(starts).toEqual([undefined, 0, 0, undefined]));
  ask(3);
  await vi.waitFor(() => expect(starts).toEqual([undefined, 0, 0, undefined, undefined]));
});

it("旧 express 凭证只维持兼容表情，恢复快照时撤回活动租约，后续不再发送表情", async () => {
  const log = vi.spyOn(console, "error").mockImplementation(() => undefined);
  const states: string[] = [];
  const snapshots: boolean[] = [];
  let supported = false;
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn(async (url, options) => {
    if (String(url).endsWith("/observations/sessions")) {
      if (!supported) return new Response(null, { status: 403 });
      snapshots.push(JSON.parse(options.body).connected);
    } else states.push(JSON.parse(options.body).state);
    return new Response(null, { status: 202 });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(states).toEqual(["idle"]));
  sessionListener!({ id: "s" }, { seq: 0, type: "approval/asked", data: { id: "q" } });
  await vi.waitFor(() => expect(states).toEqual(["idle", "waiting_input"]));
  expect(log).toHaveBeenCalledWith(expect.stringContaining("observe"));
  supported = true;
  sessionListener!({ id: "s" }, { seq: 1, type: "approval/decided", data: { id: "q" } });
  await vi.waitFor(() => expect(states).toEqual(["idle", "waiting_input", "idle"]));
  sessionListener!({ id: "s" }, { seq: 2, type: "turn/end", data: { turn: 0, reason: { kind: "completed" } } });
  await vi.waitFor(() => expect(snapshots).toEqual([true, true]));
  await dispose!(); dispose = undefined;
  expect(snapshots).toEqual([true, true, false]);
  expect(states).toEqual(["idle", "waiting_input", "idle"]);
});

it("新版宿主以 Cordis effect 卸载观察插件，立即将来源标为离线", async () => {
  let release: (() => Promise<void>) | undefined;
  const connected: boolean[] = [];
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn(async (url, options) => {
    if (String(url).endsWith("/observations/sessions")) connected.push(JSON.parse(options.body).connected);
    return new Response(null, { status: 202 });
  }));
  await apply({ ...context, effect(setup) { release = setup(); } }, { showOnConnect: false });
  await vi.waitFor(() => expect(connected).toEqual([true]));
  expect(dispose).toBeUndefined();
  await release!();
  expect(connected).toEqual([true, false]);
  expect(unregister).toHaveBeenCalledOnce();
});

it("首连失败不影响 dsh；只有人类配对命令启用观察，不把 token 写入命令结果", async () => {
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(new Response(null, { status: 202 })));
  const log = vi.spyOn(console, "error").mockImplementation(() => undefined);
  vi.mocked(controlAssistant).mockRejectedValueOnce(new Error("请执行 /maneki pair")).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  await apply(context, { profileId: "work", showOnConnect: false });
  await vi.waitFor(() => expect(log).toHaveBeenCalled());
  expect(command?.recordInput).toBe(false);
  const result = await command!.handler({ rawInput: " pair", signal: new AbortController().signal });
  expect(result.kind).toBe("success");
  expect(result.text).not.toContain("client-test-token");
  expect(controlAssistant).toHaveBeenCalledWith("pair", "work", expect.any(AbortSignal));
  await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
  expect(JSON.stringify(vi.mocked(fetch).mock.calls)).not.toContain("root-token");
});

it("上报保留 A 等待与 B 终态，定位只包含两级目录名，卸载标记来源失联", async () => {
  const reports: Array<{ connected: boolean; sessions: Array<{ sessionId: string; phase: string; projectName: string; projectParent?: string }> }> = [];
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn().mockImplementation(async (url, options) => {
    if (String(url).endsWith("/observations/sessions")) reports.push(JSON.parse(options.body));
    return new Response(null, { status: 202 });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(reports.length).toBeGreaterThan(0));
  const emit = (id: string, seq: number, type: string, data: Record<string, unknown>) =>
    sessionListener!({ id, header: { cwd: `C:\\private-ancestor\\workspace\\project-${id}` } }, { seq, type, data });
  emit("A", 0, "turn/start", { turn: 1 });
  emit("A", 1, "tool/call", { turn: 1, name: "ask_user_question" });
  emit("B", 0, "turn/start", { turn: 1 });
  emit("B", 1, "turn/end", { turn: 1, reason: { kind: "completed" } });
  await vi.waitFor(() => expect(reports.at(-1)?.sessions.map((row) => row.phase)).toEqual(["waiting_input", "completed"]));
  expect(reports.at(-1)?.sessions[0]?.projectName).toBe("project-A");
  expect(reports.at(-1)?.sessions[0]?.projectParent).toBe("workspace");
  expect(JSON.stringify(reports)).not.toContain("private-ancestor");
  sessionListener!({ id: "C" }, { seq: 0, type: "turn/start", data: { turn: 1 } });
  await vi.waitFor(() => expect(reports.at(-1)?.sessions.find((row) => row.sessionId === "C")?.projectName).toBe(""));
  emit("B", 1, "step/start", { turn: 1 });
  await dispose!(); dispose = undefined;
  expect(reports.at(-1)?.connected).toBe(false);
  expect(reports.at(-1)?.sessions.map((row) => row.phase)).toEqual(["waiting_input", "completed", "working"]);
});

it("旧 Runtime 拒绝父目录字段时降级，升级后恢复父目录", async () => {
  const hints: Array<string | undefined> = [];
  let supportsParents = false;
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn().mockImplementation(async (url, options) => {
    const row = String(url).endsWith("/observations/sessions") ? JSON.parse(options.body).sessions[0] : undefined;
    if (row) hints.push(row.projectParent);
    return new Response(null, {
      status: row?.projectParent && !supportsParents ? 400 : 202,
      headers: supportsParents ? { "x-maneki-project-parent": "1" } : {},
    });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledWith(expect.stringContaining("/observations/sessions"), expect.anything()));
  const session = { id: "A", header: { cwd: "C:\\workspace\\project-A" } };
  sessionListener!(session, { seq: 0, type: "turn/start", data: { turn: 1 } });
  await vi.waitFor(() => expect(hints).toEqual(["workspace", undefined]));
  sessionListener!(session, { seq: 1, type: "step/start", data: { turn: 1 } });
  await vi.waitFor(() => expect(hints).toEqual(["workspace", undefined, undefined]));
  supportsParents = true;
  sessionListener!(session, { seq: 2, type: "tool/call", data: { turn: 1, name: "read" } });
  await vi.waitFor(() => expect(hints).toEqual(["workspace", undefined, undefined, undefined]));
  sessionListener!(session, { seq: 3, type: "step/start", data: { turn: 1 } });
  await vi.waitFor(() => expect(hints.at(-1)).toBe("workspace"));
});

it("容量满时淘汰最早完成的 B，保留先启动但最近才完成的 A", async () => {
  const snapshots: Array<{ sessions: Array<{ sessionId: string; phase: string }> }> = [];
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn().mockImplementation(async (url, options) => {
    if (String(url).endsWith("/observations/sessions")) snapshots.push(JSON.parse(options.body));
    return new Response(null, { status: 202 });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(snapshots.length).toBeGreaterThan(0));
  const emit = (id: string, seq: number, type: string, data: Record<string, unknown>) => sessionListener!({ id }, { seq, type, data });
  emit("A", 0, "turn/start", { turn: 1 });
  emit("B", 0, "turn/start", { turn: 1 });
  emit("B", 1, "turn/end", { turn: 1, reason: { kind: "completed" } });
  await new Promise((resolve) => setTimeout(resolve, 20));
  emit("A", 1, "turn/end", { turn: 1, reason: { kind: "completed" } });
  for (let index = 0; index < 63; index++) emit(`new-${index}`, 0, "turn/start", { turn: 1 });
  await vi.waitFor(() => {
    expect(snapshots.at(-1)?.sessions).toHaveLength(64);
    expect(snapshots.at(-1)?.sessions.some((row) => row.sessionId === "A")).toBe(true);
    expect(snapshots.at(-1)?.sessions.some((row) => row.sessionId === "B")).toBe(false);
  });
});

it("旧 Runtime 缺少会话路由时仍发送原表情，并提示版本能力", async () => {
  const log = vi.spyOn(console, "error").mockImplementation(() => undefined);
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  const urls: string[] = [];
  vi.stubGlobal("fetch", vi.fn().mockImplementation(async (url) => {
    urls.push(String(url));
    return new Response(null, { status: String(url).endsWith("/observations/sessions") ? 404 : 202 });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(log).toHaveBeenCalledWith(expect.stringContaining("状态表情继续联动")));
  expect(urls.some((url) => url.endsWith("/expressions/state"))).toBe(true);
});

it.each(["quit", "dispose"])("%s 中断在途上报并丢弃排队的心跳", async (action) => {
  const connected: boolean[] = [];
  let inFlight: AbortSignal | undefined;
  vi.mocked(controlAssistant).mockResolvedValueOnce({ state: "ready", token: "client-test-token-that-is-long-enough" })
    .mockResolvedValue({ state: "stopped" });
  vi.stubGlobal("fetch", vi.fn(async (_url, options) => {
    connected.push(JSON.parse(options.body).connected);
    if (!connected.at(-1)) return new Response(null, { status: 202 });
    inFlight = options.signal;
    return new Promise<Response>((_, reject) => {
      inFlight!.addEventListener("abort", () => reject(new Error("cancelled")), { once: true });
    });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(inFlight).toBeDefined());
  await new Promise<void>(resolve => setImmediate(resolve));
  sessionListener!({ id: "s" }, { seq: 0, type: "turn/start", data: { turn: 1 } });
  if (action === "quit") {
    const result = await command!.handler({ rawInput: "quit", signal: new AbortController().signal });
    expect(result.kind).toBe("success");
    expect(inFlight?.aborted).toBe(true);
  }
  await dispose!(); dispose = undefined;
  expect(inFlight?.aborted).toBe(true);
  expect(connected).toEqual(action === "quit" ? [true] : [true, false]);
});

it("凭证撤销时不回退到表情端点，恢复时只报告一次联动已恢复", async () => {
  const log = vi.spyOn(console, "error").mockImplementation(() => undefined);
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn().mockResolvedValueOnce(new Response(null, { status: 401 }))
    .mockResolvedValue(new Response(null, { status: 202 })));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(log).toHaveBeenCalledWith(expect.stringContaining("凭证失效")));
  sessionListener!({ id: "s" }, { seq: 0, type: "turn/start", data: { turn: 1 } });
  await vi.waitFor(() => expect(log).toHaveBeenCalledWith(expect.stringContaining("已恢复")));
  expect(log).toHaveBeenCalledTimes(2);
  expect(vi.mocked(fetch).mock.calls.every(([url]) => String(url).endsWith("/observations/sessions"))).toBe(true);
});

it("明确退出后不会自动重启 Runtime，卸载释放命令与事件订阅", async () => {
  vi.stubGlobal("fetch", vi.fn().mockImplementation(() => Promise.resolve(new Response(null, { status: 202 }))));
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(controlAssistant).toHaveBeenCalledTimes(1));
  await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
  vi.mocked(controlAssistant).mockResolvedValue({ state: "stopped" });
  const result = await command!.handler({ rawInput: "quit", signal: new AbortController().signal });
  expect(result.text).toContain("外部 dsh 任务可能继续");
  expect(controlAssistant).toHaveBeenCalledTimes(2);
  await dispose!(); dispose = undefined;
  expect(unregister).toHaveBeenCalledOnce();
  expect(removeEvents).toHaveBeenCalled();
  expect(controlAssistant).toHaveBeenCalledTimes(2);
});

it("人类 assistant 命令仅唤起原生面板，不向 dsh 返回个人凭证",async()=>{
  vi.mocked(controlAssistant).mockResolvedValue({state:"ready",token:"observer-client-token-that-is-long-enough"});
  vi.stubGlobal("fetch",vi.fn().mockResolvedValue(new Response(null,{status:202})));
  await apply(context,{showOnConnect:false});await vi.waitFor(()=>expect(fetch).toHaveBeenCalled());
  await new Promise<void>(resolve=>setImmediate(resolve));
  const result=await command!.handler({rawInput:"assistant",signal:new AbortController().signal});
  expect(controlAssistant).toHaveBeenLastCalledWith("assistant","web",expect.any(AbortSignal));expect(result.kind).toBe("success");expect(result.text).not.toContain("token");
});

it("非法命令、profile 与已取消请求不能到达管理入口", async () => {
  await expect(apply(context, { profileId: "../root" })).rejects.toThrow("profileId");
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn().mockImplementation(() => Promise.resolve(new Response(null, { status: 202 }))));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(fetch).toHaveBeenCalled());
  expect((await command!.handler({ rawInput: "exec rm", signal: new AbortController().signal })).kind).toBe("error");
  expect((await command!.handler({ rawInput: "pair", signal: AbortSignal.abort() })).kind).toBe("error");
  expect(controlAssistant).toHaveBeenCalledTimes(1);
});

it.runIf(process.platform === "win32")("仅在 Runtime 声明能力后提供 Windows 宿主线索，回退时保留会话", async () => {
  const reports: Array<{ phase: string; focusHint?: { pid: number; app: string }; projectParent?: string }> = [];
  let supported = true;
  vi.mocked(controlAssistant).mockResolvedValue({ state: "ready", token: "client-test-token-that-is-long-enough" });
  vi.stubGlobal("fetch", vi.fn().mockImplementation(async (url, options) => {
    const row = String(url).endsWith("/observations/sessions") ? JSON.parse(options.body).sessions[0] : undefined;
    if (row) reports.push(row);
    return new Response(null, {
      status: row?.focusHint && !supported ? 400 : 202,
      headers: supported ? { "x-maneki-focus-hint": "1" } : { "x-maneki-project-parent": "1" },
    });
  }));
  await apply(context, { showOnConnect: false });
  await vi.waitFor(() => expect(fetch).toHaveBeenCalledWith(expect.stringContaining("/observations/sessions"), expect.anything()));
  const session = { id: "A", header: { cwd: "C:\\workspace\\project-A" } };
  sessionListener!(session, { seq: 0, type: "turn/start", data: { turn: 1 } });
  await vi.waitFor(() => expect(reports).toHaveLength(1));
  expect(reports[0]?.focusHint).toEqual({ pid: process.pid, app: expect.any(String) });
  supported = false;
  sessionListener!(session, { seq: 1, type: "step/start", data: { turn: 1 } });
  await vi.waitFor(() => expect(reports).toHaveLength(3));
  expect(reports[1]?.focusHint?.pid).toBe(process.pid);
  expect(reports[2]?.focusHint).toBeUndefined();
  expect(reports[2]?.phase).toBe(reports[1]?.phase);
  sessionListener!(session, { seq: 2, type: "tool/call", data: { turn: 1, name: "read" } });
  await vi.waitFor(() => expect(reports).toHaveLength(4));
  expect(reports.at(-1)?.focusHint).toBeUndefined();
  expect(reports.at(-1)?.projectParent).toBe("workspace");
});
