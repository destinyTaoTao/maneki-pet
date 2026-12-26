import { describe, expect, it } from "vitest";
import { DshSessionObserver } from "../src/index.js";

describe("DshSessionObserver", () => {
  it("用第一次等待的序号标识整轮，并发提问部分应答保留起点，解除和换轮后更新", () => {
    const observer = new DshSessionObserver();
    const emit = (seq: number, type: string, data: Record<string, unknown>) =>
      observer.process({ sessionId: "a", event: { seq, type, data } });
    expect(emit(0, "approval/asked", { id: "a", turn: 1 })?.waitStartSequence).toBe(0);
    expect(emit(1, "tool/call", { name: "ask_user_question", callId: "b" })?.waitStartSequence).toBe(0);
    expect(emit(2, "approval/decided", { id: "a" })?.waitStartSequence).toBe(0);
    expect(emit(3, "tool/result", { message: { toolCallId: "b" } })).not.toHaveProperty("waitStartSequence");
    expect(emit(4, "approval/asked", { id: "c" })?.waitStartSequence).toBe(4);
    expect(emit(5, "approval/asked", { turn: 2 })?.waitStartSequence).toBe(5);
    observer.release("a");
    expect(emit(0, "approval/asked", {})?.waitStartSequence).toBe(0);
  });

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

  it("提问和授权各自匹配，最后一项响应后才解除等待，不读取问答正文", () => {
    const observer = new DshSessionObserver();
    let seq = 0;
    const emit = (type: string, data: Record<string, unknown>, sessionId = "main") =>
      observer.process({ sessionId, event: { seq: seq++, type, data } })?.phase;
    const result = (toolCallId: string, turn = 1) => ({
      turn, message: { toolCallId, get content() { throw new Error("不得读取回答"); } },
    });
    expect(emit("turn/start", { turn: 1 })).toBe("working");
    expect(emit("tool/call", { turn: 1, name: "ask_user_question", callId: "a" })).toBe("waiting_input");
    expect(emit("tool/call", { turn: 1, name: "ask_user_question", callId: "b" })).toBe("waiting_input");
    expect(emit("approval/asked", { id: "b" })).toBe("waiting_input");
    expect(emit("tool/call", { turn: 1, name: "read" })).toBe("waiting_input");
    expect(emit("tool/result", result("a"), "other")).toBeUndefined();
    expect(emit("tool/result", result("a", 0))).toBeUndefined();
    expect(emit("tool/result", result("x"))).toBeUndefined();
    expect(emit("tool/result", result("b"))).toBe("waiting_input");
    expect(emit("approval/decided", { id: "missing" })).toBeUndefined();
    expect(emit("approval/decided", { id: "b" })).toBe("waiting_input");
    expect(emit("tool/result", result("a"))).toBe("working");
    expect(emit("tool/result", result("a"))).toBeUndefined();
  });

  it("会话结束和释放后丢弃旧的等待，同一会话 ID 可重新从序号零开始", () => {
    const observer = new DshSessionObserver();
    const emit = (seq: number, type: string, data: Record<string, unknown>) =>
      observer.process({ sessionId: "main", event: { seq, type, data } })?.phase;
    expect(emit(0, "turn/start", { turn: 1 })).toBe("working");
    expect(emit(1, "approval/asked", { id: "a" })).toBe("waiting_input");
    expect(emit(2, "turn/end", { turn: 1, reason: { kind: "aborted" } })).toBe("cancelled");
    expect(emit(3, "approval/decided", { id: "a" })).toBeUndefined();
    expect(emit(3, "approval/asked", { id: "stale" })).toBeUndefined();
    expect(emit(4, "turn/start", { turn: 2 })).toBe("working");
    expect(emit(5, "approval/asked", { id: "b" })).toBe("waiting_input");
    observer.release("main");
    expect(emit(0, "turn/start", { turn: 1 })).toBe("working");
    expect(emit(1, "approval/decided", { id: "b" })).toBeUndefined();
  });
});
