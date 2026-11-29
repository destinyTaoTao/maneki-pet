import { describe, expect, it } from "vitest";
import { DshSessionObserver } from "../src/index.js";

describe("DshSessionObserver", () => {
  it("映射会话事件并过滤乱序与已结束轮次的旧事件", () => {
    const observer = new DshSessionObserver();
    expect(observer.process({ sessionId: "s1", event: { seq: 1, type: "turn/start", data: { turn: 0 } } }, 100)?.phase).toBe("working");
    expect(observer.process({ sessionId: "s1", event: { seq: 2, type: "step/start", data: { turn: 0 } } }, 101)?.phase).toBe("thinking");
    expect(observer.process({ sessionId: "s1", event: { seq: 3, type: "approval/asked", data: { turn: 0 } } }, 102)?.phase).toBe("waiting_input");
    expect(observer.process({ sessionId: "s1", event: { seq: 4, type: "approval/decided", data: { turn: 0 } } }, 103)?.phase).toBe("working");
    expect(observer.process({ sessionId: "s1", event: { seq: 5, type: "turn/end", data: { turn: 0, reason: { kind: "completed" } } } }, 104)?.phase).toBe("completed");
    // 旧序号和已结算轮次的迟到事件均忽略
    expect(observer.process({ sessionId: "s1", event: { seq: 5, type: "step/start", data: { turn: 0 } } }, 105)).toBeUndefined();
    expect(observer.process({ sessionId: "s1", event: { seq: 6, type: "step/start", data: { turn: 0 } } }, 106)).toBeUndefined();
    // 下一轮新事件恢复工作态
    expect(observer.process({ sessionId: "s1", event: { seq: 7, type: "turn/start", data: { turn: 1 } } }, 107)?.phase).toBe("working");
    expect(observer.process({ sessionId: "s1", event: { seq: 8, type: "turn/end", data: { turn: 1, reason: { kind: "aborted" } } } }, 108)?.phase).toBe("cancelled");
  });

  it("ask_user_question 与 blocked 映射为 waiting_input", () => {
    const observer = new DshSessionObserver();
    expect(observer.process({ sessionId: "s2", event: { seq: 1, type: "tool/call", data: { name: "ask_user_question" } } })?.phase).toBe("waiting_input");
    expect(observer.process({ sessionId: "s2", event: { seq: 2, type: "turn/end", data: { turn: 0, reason: { kind: "blocked" } } } })?.phase).toBe("waiting_input");
  });
});
