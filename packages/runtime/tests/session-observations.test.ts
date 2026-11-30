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
  const feed = new SessionObservations({ active: (client) => active.has(client), publish, onWaitingInput, now: () => now });
  feeds.push(feed);
  return { feed, active, publish, onWaitingInput, advance: (ms: number) => { now += ms; } };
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

it("快照和 Hook 的新等待独立通知，同宿主和会话合并", () => {
  const { feed, onWaitingInput } = setup();
  const dsh = { host: "dsh", sessionId: "session-A", projectName: "project-A", phase: "waiting_input" };
  feed.report("owner", report());
  feed.report("owner", report(2));
  feed.reportEvent("other", dsh);
  feed.reportEvent("other", { ...dsh, host: "codex", projectName: "other-project" });
  feed.reportEvent("other", { ...dsh, host: "codex", projectName: "other-project" });
  expect(onWaitingInput.mock.calls.map(([event]) => [event.host, event.sessionId, event.waitingCount]))
    .toEqual([["dsh", "session-A", 1], ["codex", "session-A", 2]]);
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
