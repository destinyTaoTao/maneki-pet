import { afterEach, expect, it, vi } from "vitest";
import { WaitingNotices } from "./waiting-notices.js";

afterEach(() => vi.useRealTimers());
const event = (key: string, count: number, cleared = false) => ({
  kind: cleared ? "observations.waiting_cleared" : "observations.waiting",
  eventId: "notice-" + key, occurredAt: "", payload: { waitingId: key, waitingCount: count },
});

it("提醒或手动气泡占用时保留可撤销待答，空闲后只补发仍有效的最新一条", () => {
  vi.useFakeTimers();
  const show = vi.fn(() => false);
  const notices = new WaitingNotices(show, vi.fn());
  notices.receive(event("A", 1));
  notices.receive(event("B", 2));
  notices.receive(event("B", 1, true));
  vi.advanceTimersByTime(6000);
  show.mockReturnValue(true);
  notices.resumePending();
  notices.resumePending();
  expect(show).toHaveBeenLastCalledWith(event("A", 1), 1);
  expect(show.mock.results.filter(result => result.value)).toHaveLength(1);
});

it("被挡住的待答在断线、勿扰、已处理或缺少可撤销标识时不补发", () => {
  const show = vi.fn(() => false);
  const notices = new WaitingNotices(show, vi.fn());
  notices.receive(event("A", 1));
  notices.clear();
  notices.receive(event("B", 1));
  notices.receive(event("B", 0, true));
  notices.receive({ ...event("old", 1), payload: { waitingCount: 1 } });
  show.mockClear();
  notices.resumePending();
  expect(show).not.toHaveBeenCalled();
});

it("撤回已解决的等待，并保留同一合并窗口内仍在等待的来源", () => {
  vi.useFakeTimers();
  const show = vi.fn(() => true), dismiss = vi.fn();
  const notices = new WaitingNotices(show, dismiss);
  notices.receive(event("A", 1));
  notices.receive(event("B", 2));
  notices.receive(event("C", 3));
  notices.receive(event("C", 2, true));
  expect(dismiss).not.toHaveBeenCalled();
  vi.advanceTimersByTime(901);
  expect(show.mock.calls).toHaveLength(2);
  expect(show).toHaveBeenLastCalledWith(event("B", 2), 2);
  notices.receive(event("A", 1, true));
  expect(dismiss).not.toHaveBeenCalled();
  notices.receive(event("B", 0, true));
  expect(dismiss).toHaveBeenCalledExactlyOnceWith("notice-B");
});

it("断线或开启勿扰清除已展示与延时提示", () => {
  vi.useFakeTimers();
  const show = vi.fn(() => true), dismiss = vi.fn();
  const notices = new WaitingNotices(show, dismiss);
  notices.receive(event("A", 1));
  notices.receive(event("B", 2));
  notices.clear();
  vi.advanceTimersByTime(901);
  expect(show).toHaveBeenCalledTimes(1);
  expect(dismiss).toHaveBeenCalledExactlyOnceWith("notice-A");
});

it("旧等待事件缺少数量和标识时仍可打开看板", () => {
  const show = vi.fn(() => true);
  const notices = new WaitingNotices(show, vi.fn());
  const legacy = { kind: "observations.waiting", eventId: "old", occurredAt: "", payload: { host: "dsh", projectName: "项目" } };
  notices.receive(legacy);
  expect(show).toHaveBeenCalledWith(legacy, 1);
});

it("阅读中原位增减其他待答计数，清除最后一条不重复招手或更换目标", () => {
  vi.useFakeTimers();
  const show = vi.fn(() => true), dismiss = vi.fn(), updateCount = vi.fn();
  const notices = new WaitingNotices(show, dismiss, updateCount);
  notices.receive(event("A", 1));
  notices.setReading(true);
  notices.receive(event("B", 2));
  notices.receive(event("B", 1, true));
  notices.setReading(false);
  vi.advanceTimersByTime(1000);
  expect(updateCount.mock.calls).toEqual([[2], [1]]);
  expect(show).toHaveBeenCalledOnce();
  expect(dismiss).not.toHaveBeenCalled();
  notices.receive(event("A", 0, true));
  expect(dismiss).toHaveBeenCalledExactlyOnceWith("notice-A");
});

it("同一待答重复到达不会再招手，解除后下一轮仍然提示", () => {
  vi.useFakeTimers();
  const show = vi.fn(() => true);
  const notices = new WaitingNotices(show, vi.fn());
  notices.receive(event("A", 1));
  vi.advanceTimersByTime(1200);
  notices.receive({ ...event("A", 1), eventId: "retry" });
  expect(show).toHaveBeenCalledOnce();
  notices.receive(event("A", 0, true));
  notices.receive({ ...event("A", 1), eventId: "new" });
  vi.advanceTimersByTime(1200);
  expect(show).toHaveBeenCalledTimes(2);
  expect(show).toHaveBeenLastCalledWith(expect.objectContaining({ eventId: "new" }), 1);
});

it("上一轮可见行的迟到回执不撤下同会话的新一轮待答", () => {
  const show = vi.fn(() => false);
  const notices = new WaitingNotices(show, vi.fn());
  const target = {clientId:"cli", sourceId:"A", host:"dsh", sessionId:"one", phase:"waiting_input"} as const;
  const next = event("next", 1);
  notices.receive({...next,payload:{...next.payload,...target,selectionId:"new"}});
  notices.presented([{...target,selectionId:"old"}, target]);
  show.mockReturnValue(true);
  notices.resumePending();
  expect(show).toHaveBeenCalledTimes(2);
});

it("概览只消化实际显示的同来源待答，其余同名会话仍可提示", () => {
  const show = vi.fn(() => false);
  const notices = new WaitingNotices(show, vi.fn());
  const target = { clientId: "cli", sourceId: "A", host: "dsh", sessionId: "local", phase: "waiting_input" } as const;
  for (const key of ["B", "A"]) {
    const next = event(key, 2);
    notices.receive({ ...next, payload: { ...next.payload, ...target, sourceId: key } });
  }
  notices.presented([target, { ...target, sourceId: "B", phase: "working" }]);
  show.mockReturnValue(true);
  notices.resumePending();
  expect(show).toHaveBeenLastCalledWith(expect.objectContaining({ eventId: "notice-B" }), 2);
});

it("正在读的气泡不会换成另一个会话；移开后仅展示仍有效的新等待", () => {
  vi.useFakeTimers();
  const show = vi.fn(() => true), dismiss = vi.fn();
  const notices = new WaitingNotices(show, dismiss);
  notices.receive(event("A", 1));
  notices.receive(event("B", 2));
  notices.setReading(true);
  notices.receive(event("C", 3));
  notices.receive(event("C", 2, true));
  vi.advanceTimersByTime(9000);
  expect(show).toHaveBeenCalledTimes(1);
  notices.receive(event("A", 1, true));
  expect(dismiss).toHaveBeenCalledWith("notice-A");
  notices.setReading(false);
  vi.advanceTimersByTime(901);
  expect(show).toHaveBeenLastCalledWith(event("B", 2), 1);
});
