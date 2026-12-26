import type { SessionPhase } from "@maneki-pet/core";

/** dsh session/event 观察事件边界；不包含 prompt 或工具输出。 */
export interface DshSessionEvent {
  sessionId: string;
  event: { seq: number; type: string; data: Record<string, unknown> };
}

export interface DshObservedUpdate {
  sessionId: string;
  phase: SessionPhase;
  sequence: number;
  waitStartSequence?: number;
  observedAt: number;
}

interface Position {
  sequence: number;
  waitStartSequence?: number;
  turn: number | undefined;
  settledTurn: number;
  waiting: Set<string>;
}

/** 轻量只读 dsh 事件观察器：按单调序号与已结束 turn 水位过滤乱序或重复事件。 */
export class DshSessionObserver {
  private readonly positions = new Map<string, Position>();

  process(entry: DshSessionEvent, now: number = Date.now()): DshObservedUpdate | undefined {
    const { sessionId, event } = entry;
    if (typeof sessionId !== "string" || !/^[A-Za-z0-9_.:-]{1,160}$/.test(sessionId) ||
        !Number.isSafeInteger(event.seq) || event.seq < 0 || !event.data) return undefined;
    const rawTurn = event.data.turn;
    const turn = typeof rawTurn === "number" && Number.isSafeInteger(rawTurn) && rawTurn >= 0 ? rawTurn : undefined;
    const end = event.type === "turn/end";
    if ((event.type === "turn/start" || end || rawTurn !== undefined) && turn === undefined) return undefined;
    const previous = this.positions.get(sessionId);
    if (previous) {
      if (event.seq <= previous.sequence) return undefined;
      // approval/* 没有 turn，不能让迟到的授权事件复活已结算轮次。
      if (turn === undefined && previous.turn === previous.settledTurn) return undefined;
      if (turn !== undefined && (turn <= previous.settledTurn || turn < (previous.turn ?? 0))) return undefined;
    }
    const newTurn = turn !== undefined && previous?.turn !== undefined && turn > previous.turn;
    const waiting = newTurn || !previous ? new Set<string>() : previous.waiting;
    const phase = mapPhase(event, waiting);
    if (!phase) return undefined;
    if (end) waiting.clear();
    const currentPhase = waiting.size ? "waiting_input" : phase;
    const start = currentPhase === "waiting_input"
      ? { waitStartSequence: newTurn ? event.seq : previous?.waitStartSequence ?? event.seq }
      : {};
    this.positions.delete(sessionId);
    this.positions.set(sessionId, {
      sequence: event.seq,
      ...start,
      turn: turn ?? previous?.turn,
      settledTurn: (end ? turn : previous?.settledTurn) ?? -1,
      waiting,
    });
    if (this.positions.size > 128) {
      this.positions.delete(this.positions.keys().next().value!);
    }
    return { sessionId, phase: currentPhase, sequence: event.seq, observedAt: now, ...start };
  }

  release(sessionId: string): void {
    this.positions.delete(sessionId);
  }

  clear(): void {
    this.positions.clear();
  }
}

function waitKey(kind: "approval" | "question", id: unknown): string {
  // 旧宿主可能没有申请 ID，匿名等待也不能和有 ID 的请求互相解除。
  return typeof id === "string" && id.length > 0 && id.length <= 256 ? kind + ":" + id : kind;
}

function addWait(waiting: Set<string>, key: string): void {
  // 异常并发时限制标识数量。超限后保守地等到当前轮次结束。
  if (!waiting.has(key)) waiting.add(waiting.size < 128 ? key : "overflow");
}

function mapPhase(event: DshSessionEvent["event"], waiting: Set<string>): SessionPhase | undefined {
  switch (event.type) {
    case "turn/start":
      return "working";
    case "step/start":
      return "thinking";
    case "tool/call":
      if (event.data.name === "ask_user_question") {
        addWait(waiting, waitKey("question", event.data.callId));
      }
      return "working";
    case "tool/result": {
      const message = event.data.message as { toolCallId?: unknown } | undefined;
      const key = waitKey("question", message?.toolCallId);
      return key !== "question" && waiting.delete(key) ? "working" : undefined;
    }
    case "approval/decided":
      return waiting.delete(waitKey("approval", event.data.id)) ? "working" : undefined;
    case "approval/asked":
      addWait(waiting, waitKey("approval", event.data.id));
      return "waiting_input";
    case "turn/end": {
      const reason = event.data.reason as { kind?: unknown } | undefined;
      switch (reason?.kind) {
        case "completed":
          return "completed";
        case "aborted":
          return "cancelled";
        case "blocked":
          return "waiting_input";
        default:
          return "failed";
      }
    }
    default:
      return undefined;
  }
}
