import { afterEach, expect, it, vi } from "vitest";
import { SessionObservations } from "../src/session-observations.js";

const sourceId = "00000000-0000-4000-8000-000000000001";
const rows = (phase = "waiting_input", sequence = 1) => [
  { sessionId: "session-A", projectName: "project-A", phase, sequence, observedAt: 1000 },
  { sessionId: "session-B", projectName: "project-B", phase: "completed", sequence: 3, observedAt: 1000 },
];
const report = (reportSequence = 1, sessions = rows()) => ({ sourceId, reportSequence, profileId: "web", connected: true, truncated: false, sessions });
const feeds: SessionObservations[] = [];
afterEach(() => { for (const feed of feeds.splice(0)) feed.close(); vi.useRealTimers(); });
function setup() {
  let now = 1000;
  const active = new Set(["owner", "other"]);
  const publish = vi.fn();
  const onWaitingInput = vi.fn();
  const onWaitingCleared = vi.fn();
  const onCompleted = vi.fn();
  const feed = new SessionObservations({ active: (client) => active.has(client), publish, onWaitingInput, onWaitingCleared, onCompleted, now: () => now });
  feeds.push(feed);
  return { feed, active, publish, onWaitingInput, onWaitingCleared, onCompleted, advance: (ms: number) => { now += ms; } };
}

it("A 等待与 B 完成分别保留，完整 ID 和项目目录名可定位", () => {
  const { feed } = setup();
  feed.report("owner", report());
  const source = feed.snapshot()[0]!;
  expect(source.connected).toBe(true);
  expect(source.sessions.map((row) => [row.sessionId, row.phase])).toEqual([["session-A", "waiting_input"], ["session-B", "completed"]]);
  expect(source.sessions[0]!.projectName).toBe("project-A");
});

it("父目录提示只进入看板快照，两种上报都拒绝完整路径和控制字符", () => {
  const { feed, publish } = setup();
  const event = { host: "codex", sessionId: "session-A", projectName: "app", phase: "waiting_input" };
  for (const projectParent of ["C:/private", "folder\\app", "../parent", "..", "line\nbreak", " ", "a".repeat(65)]) {
    expect(() => feed.reportEvent("owner", { ...event, projectParent })).toThrow("observation_report_invalid");
    expect(() => feed.report("owner", { ...report(), sessions: [{ ...rows()[0]!, projectParent }] })).toThrow("observation_report_invalid");
  }
  feed.reportEvent("owner", { ...event, projectParent: "work" });
  feed.report("other", { ...report(), sessions: [{ ...rows()[0]!, projectParent: "实验" }] });
  expect(feed.snapshot().flatMap((source) => source.sessions.map((row) => row.projectParent))).toEqual(["work", "实验"]);
  expect(feed.briefing().waiting.every((row) => !Object.hasOwn(row, "projectParent"))).toBe(true);
  expect(JSON.stringify(publish.mock.calls)).not.toContain("projectParent");
});

it("失联保留最后事实，重复报告不续租，新报告可恢复", () => {
  const { feed, advance } = setup();
  feed.report("owner", report());
  advance(14000);
  feed.report("owner", report());
  advance(1001);
  expect(feed.snapshot()[0]!.connected).toBe(false);
  expect(feed.snapshot()[0]!.sessions[0]!.phase).toBe("waiting_input");
  feed.report("owner", report(2));
  expect(feed.snapshot()[0]!.connected).toBe(true);
});

it("dsh 心跳断续只恢复原待答，不重复招手；离线期间的新等待仍提示", () => {
  const { feed, advance, onWaitingInput, onWaitingCleared } = setup();
  feed.report("owner", report());
  const selection = feed.snapshot()[0]!.sessions[0]!.selectionId;
  advance(15_001);
  feed.report("owner", report(2));
  expect(onWaitingCleared).toHaveBeenCalledOnce();
  expect(feed.aggregatePetState()).toBe("waiting_input");
  expect(feed.briefing().waiting).toHaveLength(1);
  expect(feed.snapshot()[0]!.sessions[0]!.selectionId).not.toBe(selection);
  expect(onWaitingInput).toHaveBeenCalledOnce();
  feed.report("owner", { ...report(3), connected: false });
  feed.report("owner", report(4, rows("waiting_input", 4)));
  expect(onWaitingInput).toHaveBeenCalledTimes(2);
  feed.report("owner", report(5, rows("working", 5)));
  feed.report("owner", report(6, rows("waiting_input", 6)));
  expect(onWaitingInput).toHaveBeenCalledTimes(3);
});

it.each(["acknowledge", "dismiss"] as const)("dsh 断连前的 %s 不应遮住失联期间开始的下一次等待", action => {
  const { feed, advance, onWaitingInput } = setup();
  feed.report("owner", report(1, rows("waiting_input", 9)));
  const first = feed.snapshot()[0]!.sessions[0]!;
  feed[action]({ clientId: "owner", sourceId, sessionId: first.sessionId, host: "dsh",
    sequence: first.sequence, selectionId: first.selectionId });
  advance(16_000);
  feed.report("owner", report(2, rows("waiting_input", 9)));
  expect(onWaitingInput).toHaveBeenCalledOnce();
  advance(16_000);
  feed.report("owner", report(3, rows("waiting_input", 13)));
  expect(feed.snapshot()[0]?.sessions[0]).toMatchObject({ sessionId: "session-A", sequence: 13 });
  expect(feed.snapshot()[0]?.sessions[0]?.acknowledged).toBeUndefined();
  expect(feed.briefing().waiting).toHaveLength(1);
  expect(onWaitingInput).toHaveBeenCalledTimes(2);
});

const marked = (sequence: number, waitStartSequence: number) => [
  { ...rows("waiting_input", sequence)[0]!, waitStartSequence },
];

it.each(["acknowledge", "dismiss"] as const)("dsh 同轮部分响应保留 %s，合并掉中间工作态的新一轮独立招手", action => {
  const { feed, advance, onWaitingInput } = setup();
  feed.report("owner", report(1, marked(9, 9)));
  const first = feed.snapshot()[0]!.sessions[0]!;
  feed[action]({ clientId: "owner", sourceId, sessionId: first.sessionId, host: "dsh",
    sequence: first.sequence, selectionId: first.selectionId });
  feed.report("owner", report(2, marked(11, 9)));
  if (action === "acknowledge") expect(feed.snapshot()[0]?.sessions[0]).toMatchObject({ acknowledged: true, selectionId: first.selectionId });
  else expect(feed.snapshot()[0]?.sessions).toHaveLength(0);
  advance(16_000);
  feed.report("owner", report(3, marked(12, 9)));
  expect(onWaitingInput).toHaveBeenCalledOnce();
  feed.report("owner", report(4, marked(14, 13)));
  expect(feed.snapshot()[0]?.sessions[0]?.acknowledged).toBeUndefined();
  expect(feed.briefing().waiting).toHaveLength(1);
  expect(onWaitingInput).toHaveBeenCalledTimes(2);
});

it("时钟大幅回拨时只复用已受理的 dsh 原样心跳，不阻塞另一会话的新问题", () => {
  const { feed, advance, onWaitingInput } = setup();
  advance(120_000);
  const b = { ...rows()[1]!, observedAt: 121_000, focusHint: { pid: 1234 } };
  feed.report("owner", report(1, [{ ...marked(9, 9)[0]!, observedAt: 121_000 }, b]));
  const first = feed.snapshot()[0]!.sessions[0]!;
  feed.acknowledge({ clientId: "owner", sourceId, host: "dsh", sessionId: first.sessionId,
    sequence: first.sequence, selectionId: first.selectionId });
  advance(-120_000);
  const next = marked(13, 13)[0]!;
  for (const changed of [
    { ...b, sequence: 4 }, { ...b, phase: "working" }, { ...b, sessionId: "another" },
    { ...b, observedAt: b.observedAt + 1 }, { ...b, projectName: "new" }, { ...b, focusHint: { pid: 5678 } },
  ]) expect(() => feed.report("owner", report(2, [next, changed]))).toThrow("observation_report_invalid");
  expect(() => feed.report("other", report(2, [b]))).toThrow("observation_report_invalid");
  expect(() => feed.report("owner", { ...report(2, [b]), sourceId: "00000000-0000-4000-8000-000000000002" }))
    .toThrow("observation_report_invalid");
  feed.report("owner", report(2, [next, b]));
  const [current, prior] = feed.snapshot()[0]!.sessions;
  expect(current?.selectionId).not.toBe(first.selectionId);
  expect(current?.acknowledged).toBeUndefined();
  expect(prior).toMatchObject({ sessionId: b.sessionId, observedAt: b.observedAt, focusPidAt: 121_000 });
  expect(onWaitingInput).toHaveBeenCalledTimes(2);
  feed.report("owner", { ...report(3, [next, b]), connected: false });
  const offline = feed.snapshot()[0]!;
  expect(offline.connected).toBe(false);
  expect(offline.sessions[1]).not.toHaveProperty("focusHint");
  expect(offline.sessions[1]).not.toHaveProperty("focusPidAt");
});

it("时钟回拨仍按同一 dsh 来源的事件序号判断换轮和解除等待", () => {
  const { feed, onWaitingInput } = setup();
  feed.report("owner", report(1, marked(9, 9)));
  const first = feed.snapshot()[0]!.sessions[0]!;
  feed.dismiss({ clientId: "owner", sourceId, sessionId: first.sessionId, host: "dsh",
    sequence: first.sequence, selectionId: first.selectionId });
  feed.report("owner", report(2, [{ ...marked(13, 13)[0]!, observedAt: 999 }]));
  expect(feed.briefing().waiting).toHaveLength(1);
  expect(onWaitingInput).toHaveBeenCalledTimes(2);
  feed.report("owner", report(3, [{ ...rows("working", 14)[0]!, observedAt: 998 }]));
  expect(feed.snapshot()[0]?.sessions[0]?.phase).toBe("working");
  expect(() => feed.report("owner", report(4, marked(13, 13)))).toThrow();
});

it("dsh 同轮断续不重复招手，直接切换等待先清旧提示并替换选择标识", () => {
  const { feed, advance, onWaitingInput, onWaitingCleared } = setup();
  feed.report("owner", report(1, marked(0, 0)));
  const initial = feed.snapshot()[0]!.sessions[0]!.selectionId;
  expect(initial).toBeTruthy();
  expect(onWaitingInput.mock.calls[0]![0].selectionId).toBe(initial);
  expect(feed.briefing().waiting[0]).not.toHaveProperty("selectionId");
  advance(16_000);
  feed.report("owner", report(2, marked(2, 0)));
  expect(onWaitingInput).toHaveBeenCalledOnce();
  const selection = feed.snapshot()[0]!.sessions[0]!.selectionId;
  feed.report("owner", report(3, marked(4, 4)));
  expect(feed.snapshot()[0]!.sessions[0]!.selectionId).not.toBe(selection);
  expect(onWaitingCleared).toHaveBeenCalledTimes(2);
  expect(onWaitingInput).toHaveBeenCalledTimes(2);
  expect(onWaitingInput.mock.calls[1]![0].selectionId).toBe(feed.snapshot()[0]!.sessions[0]!.selectionId);
  expect(onWaitingInput.mock.calls[1]![0].selectionId).not.toBe(initial);
  expect(onWaitingCleared.mock.invocationCallOrder[1]).toBeLessThan(onWaitingInput.mock.invocationCallOrder[1]!);
});

it("等待起点只允许 dsh 等待快照带入，不能晚于本条序号或在同序号重写", () => {
  const { feed } = setup();
  for (const marker of [-1, 0.5, 5]) {
    expect(() => feed.report("owner", report(1, marked(4, marker)))).toThrow("observation_report_invalid");
  }
  expect(() => feed.report("owner", { ...report(1, marked(4, 2)), host: "codex" })).toThrow("observation_report_invalid");
  expect(() => feed.report("owner", report(1, [{ ...marked(4, 2)[0]!, phase: "working" }]))).toThrow("observation_report_invalid");
  feed.report("owner", report(1, marked(4, 2)));
  expect(() => feed.report("owner", report(2, marked(4, 4)))).toThrow("observation_sequence_conflict");
});

it("首次收到离线快照不招手，相同记录首次上线才提示", () => {
  const { feed, onWaitingInput } = setup();
  feed.report("owner", { ...report(), connected: false });
  expect(onWaitingInput).not.toHaveBeenCalled();
  feed.report("owner", report(2));
  expect(onWaitingInput).toHaveBeenCalledOnce();
});

it("只在存在在线租约时检查过期，最后一个来源离线、过期或撤销后停止唤醒", () => {
  vi.useFakeTimers();
  const { feed, advance, onWaitingCleared } = setup();
  feed.report("owner", { ...report(), connected: false });
  expect(vi.getTimerCount()).toBe(0);
  feed.report("owner", report(2));
  feed.report("other", report());
  expect(vi.getTimerCount()).toBe(1);
  feed.report("other", { ...report(2), connected: false });
  expect(vi.getTimerCount()).toBe(1);
  advance(15_001);
  vi.advanceTimersByTime(1_000);
  expect(onWaitingCleared).toHaveBeenCalledTimes(2);
  expect(vi.getTimerCount()).toBe(0);
  expect(feed.snapshot()).toHaveLength(2);
  feed.reportEvent("owner", { host: "codex", sessionId: "new", projectName: "demo", phase: "working" });
  expect(vi.getTimerCount()).toBe(1);
  feed.revokeClient("owner");
  expect(vi.getTimerCount()).toBe(0);
});

it("倒退或同序号变更整批拒绝，来源相同的不同客户端仍隔离", () => {
  const { feed } = setup();
  feed.report("owner", report());
  expect(() => feed.report("owner", report(2, rows("working")))).toThrow();
  expect(feed.snapshot()[0]!.sessions[0]!.phase).toBe("waiting_input");
  feed.report("other", report(1, rows("failed")));
  expect(feed.snapshot()).toHaveLength(2);
});

it("显式离线和凭证撤销均失联，超量和正文等未知字段不进入快照", () => {
  const { feed, active } = setup();
  expect(() => feed.report("owner", { ...report(), prompt: "private" })).toThrow();
  expect(() => feed.report("owner", report(1, Array.from({ length: 65 }, (_, i) => ({ ...rows()[0]!, sessionId: `session-${i}` }))))).toThrow();
  feed.report("owner", report());
  feed.report("owner", { ...report(2), connected: false });
  expect(feed.snapshot()[0]!.connected).toBe(false);
  feed.report("owner", report(3));
  active.delete("owner");
  expect(feed.snapshot()[0]!.connected).toBe(false);
});

it("来源满额时拒绝新增在线来源，过期后只回收失联来源", () => {
  const { feed, advance } = setup();
  const source = (index: number) => `00000000-0000-4000-8000-${String(index).padStart(12, "0")}`;
  for (let index = 0; index < 64; index++) feed.report("owner", { ...report(), sourceId: source(index) });
  expect(() => feed.report("owner", { ...report(), sourceId: source(64) })).toThrow("observation_source_limit");
  expect(feed.snapshot()).toHaveLength(64);
  advance(15001);
  feed.report("owner", { ...report(), sourceId: source(64) });
  expect(feed.snapshot()).toHaveLength(64);
  expect(feed.snapshot().filter((item) => item.connected).map((item) => item.sourceId)).toEqual([source(64)]);
});

it("简报保留同来源 ID 的不同上报方，区分空闲、未观测、撤销和租约届满，读取不发布事件", () => {
  const { feed, advance, active, publish } = setup();
  const empty = { waiting: [], activeCount: 0, onlineSources: 0, offlineSources: 0, partialSessions: false };
  expect(feed.briefing()).toEqual(empty);
  feed.report("owner", report(1, rows("working")));
  expect(feed.briefing()).toEqual({ ...empty, activeCount: 1, onlineSources: 1 });
  feed.report("owner", { ...report(2, rows("waiting_input", 2)), truncated: true });
  feed.report("other", report());
  const both = feed.briefing();
  expect(both).toMatchObject({ onlineSources: 2, offlineSources: 0, partialSessions: true });
  expect(both.waiting.map(row => [row.clientId, row.sourceId, row.sessionId])).toEqual([
    ["owner", sourceId, "session-A"], ["other", sourceId, "session-A"],
  ]);
  publish.mockClear();
  active.delete("owner");
  expect(feed.briefing()).toMatchObject({ onlineSources: 1, offlineSources: 1, partialSessions: false, waiting: [{ clientId: "other" }] });
  advance(15000);
  expect(feed.briefing()).toEqual({ ...empty, offlineSources: 2 });
  expect(publish).not.toHaveBeenCalled();
});

it("v2 增量事件模式无需 15 秒心跳，支持多宿主与长租约", () => {
  const { feed, advance } = setup();
  feed.reportEvent("owner", {
    host: "claude-code",
    sessionId: "c1",
    projectName: "maneki-pet",
    phase: "waiting_input",
    summary: "确认执行\n测试",
  });
  feed.reportEvent("owner", {
    host: "codex",
    sessionId: "x1",
    projectName: "backend",
    phase: "working",
  });
  // 经过 5 分钟仍在线（远超旧版 15 秒心跳限制）
  advance(5 * 60_000);
  const briefing = feed.briefing();
  expect(briefing.waiting).toHaveLength(1);
  expect(briefing.waiting[0]).toMatchObject({ host: "claude-code", projectName: "maneki-pet", summary: "确认执行 测试" });
  expect(briefing.activeCount).toBe(1);
  expect(feed.aggregatePetState()).toBe("waiting_input");

  // Claude 完成后回落为 Codex 的 working
  feed.reportEvent("owner", {
    host: "claude-code",
    sessionId: "c1",
    projectName: "maneki-pet",
    phase: "completed",
  });
  expect(feed.aggregatePetState()).toBe("working");

  // 超过 30 分钟无更新后自动过期清理
  advance(31 * 60_000);
  expect(feed.snapshot()).toHaveLength(0);
  expect(feed.aggregatePetState()).toBeNull();
});

it("跨来源仅取最近八条等待观测，截断只取决于在线数据", () => {
  const { feed } = setup();
  const sessions = Array.from({ length: 8 }, (_, i) => ({
    ...rows()[0]!, sessionId: `session-${i}`, observedAt: i + 1,
  }));
  feed.report("owner", report(1, sessions));
  expect(feed.briefing().partialSessions).toBe(false);
  feed.report("other", report(1, [{ ...sessions[0]!, observedAt: 9 }]));
  const result = feed.briefing();
  expect(result.waiting.map(row => row.observedAt)).toEqual([9, 8, 7, 6, 5, 4, 3, 2]);
  expect(result.partialSessions).toBe(true);
  feed.report("other", { ...report(2, []), connected: false, truncated: true });
  expect(feed.briefing()).toMatchObject({ partialSessions: false, onlineSources: 1, offlineSources: 1 });
});

it("事件等待持续八小时，工作状态仍在三十分钟过期", () => {
  const { feed, advance } = setup();
  feed.reportEvent("owner", { host: "codex", sessionId: "wait", projectName: "alpha", phase: "waiting_input" });
  feed.reportEvent("owner", { host: "codex", sessionId: "work", projectName: "beta", phase: "working" });
  advance(30 * 60_000 + 1);
  expect(feed.aggregatePetState()).toBe("waiting_input");
  expect(feed.briefing()).toMatchObject({ onlineSources: 1, activeCount: 0, waiting: [{ sessionId: "wait" }] });
  expect(feed.snapshot()[0]?.sessions.map((row) => row.sessionId)).toEqual(["wait"]);
  advance(7.5 * 60 * 60_000);
  expect(feed.aggregatePetState()).toBeNull();
  expect(feed.snapshot()).toEqual([]);
});

it("不同客户端、宿主的局部会话 ID 都独立通知", () => {
  const { feed, onWaitingInput } = setup();
  const dsh = { host: "dsh", sessionId: "session-A", projectName: "project-A", phase: "waiting_input" };
  feed.report("owner", report());
  feed.report("owner", report(2));
  feed.reportEvent("other", dsh);
  feed.reportEvent("other", { ...dsh, host: "codex", projectName: "other-project" });
  feed.reportEvent("other", { ...dsh, host: "codex", projectName: "other-project" });
  expect(onWaitingInput.mock.calls.map(([event]) => [event.host, event.sessionId, event.waitingCount]))
    .toEqual([["dsh", "session-A", 1], ["dsh", "session-A", 2], ["codex", "session-A", 3]]);
});

it("忽略只影响选定观测，同阶段心跳不恢复，阶段变化后重新显示", () => {
  const { feed, onWaitingInput } = setup();
  feed.report("owner", report());
  const selection = { clientId: "owner", sourceId, host: "dsh", sessionId: "session-A", sequence: 1 };
  expect(() => feed.dismiss({ ...selection, sequence: 0 })).toThrow("observation_changed");
  feed.dismiss(selection);
  feed.report("owner", report(2));
  expect(feed.briefing().waiting).toEqual([]);
  expect(feed.snapshot()[0]?.sessions.map((row) => row.sessionId)).toEqual(["session-B"]);
  feed.report("owner", report(3, rows("working", 2)));
  feed.report("owner", report(4, rows("waiting_input", 3)));
  expect(onWaitingInput).toHaveBeenCalledTimes(2);
  expect(feed.briefing().waiting).toHaveLength(1);
});

const uuidSession = "11111111-1111-4111-8111-111111111111";
const wait = { host: "dsh", profileId: "web", sessionId: uuidSession, projectName: "project", phase: "waiting_input" };
const selection = { clientId: "owner", sourceId: "hook-dsh", host: "dsh", sessionId: uuidSession, sequence: 1 };

it("规范会话在快照与事件间合并，确认后仍可见，下一轮等待重新提醒", () => {
  const { feed, onWaitingInput, onWaitingCleared, advance } = setup();
  feed.report("owner", report(1, [{ ...rows()[0]!, sessionId: uuidSession }]));
  advance(1);
  feed.reportEvent("owner", wait);
  expect(feed.snapshot().flatMap(source => source.sessions)).toHaveLength(1);
  expect(feed.briefing().waiting).toMatchObject([{ sourceId: "hook-dsh" }]);
  expect(onWaitingInput).toHaveBeenCalledTimes(1);
  const { waitingId } = onWaitingInput.mock.calls[0]![0];
  const current = { ...selection, selectionId: feed.snapshot().flatMap(source => source.sessions)[0]!.selectionId };
  expect(() => feed.acknowledge({ ...current, sourceId })).toThrow("observation_changed");
  expect(() => feed.acknowledge({ ...current, sequence: 0 })).toThrow("observation_changed");
  feed.acknowledge(current);
  feed.acknowledge(current);
  expect(feed.snapshot().flatMap(source => source.sessions)).toMatchObject([{ acknowledged: true }]);
  expect(feed.briefing().waiting).toHaveLength(1);
  expect(feed.aggregatePetState()).toBe("waiting_input");
  expect(onWaitingCleared.mock.calls).toEqual([[{ waitingId, clientId: "owner", sourceId: "hook-dsh",
    host: "dsh", sessionId: uuidSession, waitingCount: 1 }]]);
  feed.reportEvent("owner", wait);
  expect(onWaitingInput).toHaveBeenCalledTimes(1);
  feed.reportEvent("owner", { ...wait, phase: "working" });
  expect(feed.briefing()).toMatchObject({ activeCount: 1, waiting: [] });
  expect(onWaitingCleared.mock.lastCall?.[0]).toMatchObject({ waitingId, waitingCount: 0 });
  feed.reportEvent("owner", wait);
  expect(feed.snapshot().flatMap(source => source.sessions)[0]).not.toHaveProperty("acknowledged");
  expect(onWaitingInput.mock.calls[1]?.[0]).toMatchObject({ waitingId, waitingCount: 1 });
});

it("仅同客户端、profile 和受支持宿主的规范 UUID 可跨来源合并", () => {
  const { feed, onWaitingInput } = setup();
  for (const host of ["claude-code", "codex", "dsh", "custom", "orca", "zcode"]) {
    for (const sourceId of ["a", "b"]) {
      feed.reportEvent("owner", { ...wait, host, sourceId, sessionId: "local-1" });
      feed.reportEvent("owner", { ...wait, host, sourceId });
    }
  }
  feed.reportEvent("other", wait);
  feed.reportEvent("owner", { ...wait, sourceId: "another", profileId: "other" });
  expect(feed.snapshot().flatMap(source => source.sessions)).toHaveLength(23);
  expect(onWaitingInput).toHaveBeenCalledTimes(23);
  expect(new Set(onWaitingInput.mock.calls.map(([notice]) => notice.waitingId)).size).toBe(23);
  expect(onWaitingInput.mock.lastCall?.[0].waitingCount).toBe(23);
});

it("新的终态清除旧等待，终态租约到期后旧副本也不重新招手", () => {
  const { feed, onWaitingInput, onWaitingCleared, advance } = setup();
  feed.reportEvent("owner", { ...wait, sourceId: "a" });
  advance(20);
  feed.reportEvent("owner", { ...wait, sourceId: "b", phase: "completed" });
  expect(onWaitingCleared.mock.calls[0]?.[0]).toMatchObject({ waitingCount: 0, waitingId: onWaitingInput.mock.calls[0]?.[0].waitingId });
  advance(11 * 60_000);
  expect(feed.snapshot().flatMap(source => source.sessions)).toEqual([]);
  expect(feed.briefing().waiting).toEqual([]);
  expect(feed.aggregatePetState()).toBeNull();
  expect(onWaitingInput).toHaveBeenCalledTimes(1);
  feed.reportEvent("owner", { ...wait, sourceId: "a" });
  expect(feed.briefing().waiting).toHaveLength(1);
  expect(onWaitingInput).toHaveBeenCalledTimes(2);
});

it("快照下线、事件到期、撤销与关闭分别清除待提示", () => {
  const { feed, onWaitingInput, onWaitingCleared, advance } = setup();
  feed.report("owner", report());
  feed.reportEvent("owner", wait);
  advance(15_000);
  feed.snapshot();
  expect(onWaitingCleared.mock.calls[0]?.[0]).toMatchObject({ sourceId, waitingCount: 1 });
  advance(8 * 60 * 60_000);
  feed.snapshot();
  expect(onWaitingCleared.mock.calls[1]?.[0]).toMatchObject({ sourceId: "hook-dsh", waitingCount: 0 });
  feed.reportEvent("other", wait);
  feed.revokeClient("other");
  feed.reportEvent("owner", wait);
  feed.close();
  expect(onWaitingCleared.mock.calls.map(([n]) => n.waitingId)).toEqual(onWaitingInput.mock.calls.map(([n]) => n.waitingId));
});

it("项目显示名在两种入口均拒绝 C0、DEL 和 C1，包括首尾控制字符", () => {
  const { feed } = setup();
  for (const projectName of ["a\x00b", "a\tb", "a\x7f", "\x81b", "a\r", "\nb", "  ", "bad/path"]) {
    expect(() => feed.reportEvent("owner", { ...wait, projectName })).toThrow("observation_report_invalid");
    expect(() => feed.report("owner", report(1, [{ ...rows()[0]!, projectName }]))).toThrow("observation_report_invalid");
  }
});

it("Claude SessionEnd 保留本来源已确认的终态，仍清除正在等待的会话", () => {
  const { feed, advance, onWaitingCleared } = setup();
  for (const phase of ["completed", "failed", "cancelled"]) {
    const end = { ...wait, sessionId: phase, host: "claude-code", phase: "cancelled", summary: "会话已结束" };
    const before = feed.reportEvent("owner", { ...end, phase, summary: "宿主结果" });
    advance(1);
    expect(feed.reportEvent("owner", { ...end, eventKind: "session_ended" })).toEqual(before);
  }
  feed.reportEvent("owner", { ...wait, host: "claude-code" });
  feed.reportEvent("owner", { ...wait, host: "claude-code", phase: "cancelled", eventKind: "session_ended" });
  expect(onWaitingCleared).toHaveBeenCalledTimes(1);
});

it("Codex 退出不等于完成，保留已知终态并撤掉未回应的等待", () => {
  const { feed, advance, onWaitingCleared, onCompleted } = setup();
  const closing = { ...wait, host: "codex", phase: "cancelled", eventKind: "session_ended", summary: "会话已结束" };
  for (const phase of ["completed", "failed", "cancelled"]) {
    const before = feed.reportEvent("owner", { ...wait, host: "codex", sessionId: phase, phase, summary: "原有终态" });
    advance(1);
    expect(feed.reportEvent("owner", { ...closing, sessionId: phase })).toEqual(before);
  }
  feed.reportEvent("owner", { ...wait, host: "codex" });
  expect(feed.reportEvent("owner", closing).phase).toBe("cancelled");
  expect(onWaitingCleared).toHaveBeenCalledTimes(1);
  expect(onCompleted.mock.calls).toEqual([["codex", 1]]);
});

it("同一批只汇总本次进入完成态的可见会话，首次快照和重复上报不庆祝", () => {
  const { feed, onCompleted } = setup();
  const before = rows().map(item => ({ ...item, phase: "working" }));
  const after = before.map(item => ({ ...item, phase: "completed", sequence: item.sequence + 1 }));
  feed.report("owner", report(1, before));
  feed.report("owner", report(2, after));
  feed.report("owner", report(3, after));
  expect(onCompleted.mock.calls).toEqual([["dsh", 2]]);
});

it("Copilot CLI 的 Stop 和 SessionEnd 只庆祝一次，关闭保留终态，来源隔离", () => {
  const { feed, advance, onCompleted, onWaitingInput } = setup();
  const event = { ...wait, host: "copilot-cli", sourceId: "a", phase: "working" };
  const end = { ...event, eventKind: "session_ended", phase: "cancelled" };
  feed.reportEvent("owner", event);
  feed.reportEvent("owner", { ...event, phase: "completed" });
  advance(20);
  const completed = feed.reportEvent("owner", { ...event, phase: "completed" });
  expect(feed.reportEvent("owner", end)).toEqual(completed);
  expect(feed.reportEvent("owner", { ...end, sourceId: "b" }).phase).toBe("cancelled");
  expect(feed.snapshot().flatMap(source => source.sessions)).toHaveLength(2);
  feed.reportEvent("owner", event);
  const failed = feed.reportEvent("owner", { ...event, phase: "failed" });
  expect(feed.reportEvent("owner", end)).toEqual(failed);
  expect(onCompleted).toHaveBeenCalledTimes(1);
  expect(onCompleted).toHaveBeenCalledWith("copilot-cli", 1);
  expect(onWaitingInput).not.toHaveBeenCalled();
  expect(() => feed.reportEvent("owner", { ...end, phase: "working" })).toThrow("observation_report_invalid");
  expect(() => feed.reportEvent("owner", { ...end, host: "cursor" })).toThrow("observation_report_invalid");
});

it("dsh 的未知目录与已知目录可混合上报，事件和其他宿主仍拒绝空目录名", () => {
  const { feed } = setup();
  const mixed = [{ ...rows()[0]!, projectName: "" }, rows()[1]!];
  feed.report("owner", report(1, mixed));
  expect(feed.snapshot()[0]?.sessions.map(row => row.projectName)).toEqual(["", "project-B"]);
  expect(feed.briefing().waiting[0]?.projectName).toBe("");
  expect(() => feed.report("other", { ...report(1, mixed), host: "codex" })).toThrow("observation_report_invalid");
  expect(() => feed.reportEvent("owner", { ...wait, projectName: "" })).toThrow("observation_report_invalid");
});

it("选择标识跨观察生命周期及 Runtime 重启更新，拒绝同序号的陈旧确认和忽略", () => {
  const { feed, advance } = setup();
  feed.reportEvent("owner", wait);
  const first = { ...selection, selectionId: feed.snapshot()[0]!.sessions[0]!.selectionId };
  expect(first.selectionId).toEqual(expect.any(String));
  expect(() => feed.acknowledge(selection)).toThrow("observation_report_invalid");
  advance(8 * 60 * 60_000);
  feed.reportEvent("owner", wait);
  const row = feed.snapshot()[0]!.sessions[0]!;
  expect(row.sequence).toBe(first.sequence);
  expect(row.selectionId).not.toBe(first.selectionId);
  expect(() => feed.acknowledge(first)).toThrow("observation_changed");
  expect(() => feed.dismiss(first)).toThrow("observation_changed");
  const ack = { ...selection, selectionId: row.selectionId };
  feed.acknowledge(ack);
  const restarted = setup().feed;
  restarted.reportEvent("owner", wait);
  expect(() => restarted.acknowledge(ack)).toThrow("observation_changed");
  restarted.dismiss(selection);
  expect(restarted.briefing().waiting).toEqual([]);
});

it("快照移除再加入同序号会话时签发新标识，连续心跳保留标识", () => {
  const { feed } = setup();
  feed.report("owner", report());
  const first = feed.snapshot()[0]!.sessions[0]!;
  feed.report("owner", report(2));
  expect(feed.snapshot()[0]!.sessions[0]!.selectionId).toBe(first.selectionId);
  feed.report("owner", report(3, []));
  feed.report("owner", report(4));
  expect(feed.snapshot()[0]!.sessions[0]!.selectionId).not.toBe(first.selectionId);
});

it.each(["a", "b"])("已过展示租约的终态仍撤回旧等待，来自来源 %s", sourceId => {
  const { feed, advance, onWaitingInput, onWaitingCleared, onCompleted } = setup();
  feed.reportEvent("owner", { ...wait, sourceId: "a", observedAt: 1000 });
  advance(20 * 60_000);
  feed.reportEvent("owner", { ...wait, sourceId, phase: "completed", observedAt: 900 });
  expect(feed.briefing().waiting).toHaveLength(1);
  feed.reportEvent("owner", { ...wait, sourceId, phase: "completed", observedAt: 2000 });
  expect(feed.briefing().waiting).toEqual([]);
  expect(feed.snapshot().flatMap(s => s.sessions)).toEqual([]);
  feed.reportEvent("owner", { ...wait, sourceId: "a", observedAt: 1500 });
  expect(feed.aggregatePetState()).toBeNull();
  expect(onWaitingCleared).toHaveBeenCalledTimes(1);
  expect(onCompleted).not.toHaveBeenCalled();
  expect(onWaitingInput).toHaveBeenCalledTimes(1);
  feed.reportEvent("owner", { ...wait, sourceId: "a" });
  expect(feed.briefing().waiting).toHaveLength(1);
  expect(onWaitingInput).toHaveBeenCalledTimes(2);
});

it("Claude SessionEnd 依据跨来源的最新状态决定保留终态或结束活动", () => {
  const { feed, advance } = setup();
  const claude = { ...wait, host: "claude-code" };
  const end = { ...claude, sourceId: "b", phase: "cancelled", eventKind: "session_ended" };
  feed.reportEvent("owner", { ...claude, sourceId: "a", phase: "failed" });
  advance(1);
  expect(feed.reportEvent("owner", end).phase).toBe("failed");
  feed.reportEvent("owner", { ...claude, sourceId: "b", phase: "completed" });
  advance(1);
  feed.reportEvent("owner", { ...claude, sourceId: "a" });
  advance(1);
  expect(feed.reportEvent("owner", end).phase).toBe("cancelled");
  expect(feed.snapshot().flatMap(s => s.sessions)).toMatchObject([{ phase: "cancelled" }]);
});

it("展示摘要不会改变取消语义，关停标记受宿主和阶段约束且不进入输出", () => {
  const { feed } = setup();
  const claude = { ...wait, host: "claude-code" };
  feed.reportEvent("owner", { ...claude, phase: "failed" });
  const cancelled = feed.reportEvent("owner", { ...claude, phase: "cancelled", summary: "会话已结束" });
  expect(cancelled.phase).toBe("cancelled");
  const end = { ...claude, phase: "cancelled", eventKind: "session_ended" };
  for (const invalid of [
    ...["dsh", "opencode", "zcode", "orca", "custom"].map(host => ({ ...end, host })),
    { ...end, phase: "failed" }, { ...end, host: "codex", phase: "completed" }, { ...end, eventKind: "other" },
  ]) {
    expect(() => feed.reportEvent("owner", invalid)).toThrow("observation_report_invalid");
  }
  feed.reportEvent("owner", claude);
  expect(feed.reportEvent("owner", end)).not.toHaveProperty("eventKind");
  expect(feed.snapshot()[0]?.sessions[0]).not.toHaveProperty("eventKind");
});

it("内存态 focusHint 校验严格、跨事件沿用且不暴露给外部简报", () => {
  const { feed, advance } = setup();
  const base = { ...wait, host: "claude-code" as const };
  for (const bad of [
    {},
    { pid: 0 },
    { pid: -1 },
    { pid: 1.5 },
    { app: "chrome" },
    { pid: 123, extra: "nope" },
    "windows-terminal",
  ]) {
    expect(() => feed.reportEvent("owner", { ...base, focusHint: bad })).toThrow("observation_report_invalid");
  }
  feed.reportEvent("owner", { ...base, focusHint: { pid: 4321, app: "windows-terminal" } });
  expect(feed.snapshot()[0]?.sessions[0]?.focusHint).toEqual({ pid: 4321, app: "windows-terminal" });
  expect(feed.briefing().waiting[0]).not.toHaveProperty("focusHint");

  advance(10);
  feed.reportEvent("owner", { ...base, phase: "working", summary: "执行工具中" });
  expect(feed.snapshot()[0]?.sessions[0]?.focusHint).toEqual({ pid: 4321, app: "windows-terminal" });
});

it("PID 时间不能由上报指定，继承线索时不随新事件漂移，且不进入简报", () => {
  const { feed, advance } = setup();
  const base = { ...wait, host: "claude-code", focusHint: { pid: 123 } };
  expect(() => feed.reportEvent("owner", { ...base, focusPidAt: 1999 })).toThrow("observation_report_invalid");
  feed.reportEvent("owner", { ...base, observedAt: 950 });
  expect(feed.snapshot()[0]?.sessions[0]?.focusPidAt).toBe(950);
  advance(500);
  feed.reportEvent("owner", { ...base, focusHint: { app: "vscode" } });
  expect(feed.snapshot()[0]?.sessions[0]?.focusPidAt).toBe(950);
  expect(feed.briefing().waiting[0]).not.toHaveProperty("focusPidAt");
  feed.reportEvent("owner", { ...base, observedAt: 1800, focusHint: { pid: 456 } });
  expect(feed.snapshot()[0]?.sessions[0]?.focusPidAt).toBe(1500);
});

it("dsh 完整快照也只接受 PID，观测时间由 Runtime 限制", () => {
  const { feed } = setup();
  const sessions = [{ ...rows()[0]!, focusHint: { pid: 987 }, observedAt: 1200 }];
  expect(() => feed.report("owner", { ...report(), sessions: [{ ...sessions[0], focusPidAt: 2000 }] }))
    .toThrow("observation_report_invalid");
  feed.report("owner", { ...report(), sessions });
  expect(feed.snapshot()[0]?.sessions[0]).toMatchObject({ focusHint: { pid: 987 }, focusPidAt: 1000 });
});

it.each(["timeout", "disconnect"])("dsh %s 清除所有进程线索，保留离线记录，重连不恢复旧 PID", (mode) => {
  const { feed, advance } = setup();
  const sessions = rows().map(r => ({ ...r, focusHint: { pid: 987, app: "dsh" } }));
  feed.report("owner", report(1, sessions));
  const before = feed.snapshot()[0]!;
  expect(before.sessions[0]?.focusHint?.pid).toBe(987);
  if (mode === "timeout") advance(15_001);
  else feed.report("owner", { ...report(2, sessions), connected: false });
  const offline = feed.snapshot()[0]!;
  expect(offline.connected).toBe(false);
  expect(offline.sessions.map(r => [r.sessionId, r.phase, r.projectName]))
    .toEqual(before.sessions.map(r => [r.sessionId, r.phase, r.projectName]));
  for (const row of offline.sessions) {
    expect(row).not.toHaveProperty("focusHint");
    expect(row).not.toHaveProperty("focusPidAt");
  }
  feed.report("owner", report(3));
  expect(feed.snapshot()[0]!.sessions[0]).not.toHaveProperty("focusHint");
});
