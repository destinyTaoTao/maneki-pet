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
  observedAt: number;
}

/** 轻量只读 dsh 事件观察器：按单调序号与已结束 turn 水位过滤乱序或重复事件。 */
export class DshSessionObserver {
  private readonly positions = new Map<string, { sequence: number; settledTurn: number }>();

  process(entry: DshSessionEvent, now: number = Date.now()): DshObservedUpdate | undefined {
    const { sessionId, event } = entry;
    const phase = mapPhase(event);
    if (!phase || !sessionId || !Number.isSafeInteger(event.seq) || event.seq < 0) return undefined;
    const turn = event.data.turn;
    const isTurnLifecycle = event.type === "turn/start" || event.type === "turn/end";
    if (isTurnLifecycle && (!Number.isSafeInteger(turn) || (turn as number) < 0)) return undefined;
    const previous = this.positions.get(sessionId);
    if (previous && (event.seq <= previous.sequence || (typeof turn === "number" && turn <= previous.settledTurn))) {
      return undefined;
    }
    const terminal = phase === "completed" || phase === "failed" || phase === "cancelled";
    this.positions.delete(sessionId);
    this.positions.set(sessionId, {
      sequence: event.seq,
      settledTurn: terminal ? (turn as number) : previous?.settledTurn ?? -1,
    });
    if (this.positions.size > 128) {
      this.positions.delete(this.positions.keys().next().value!);
    }
    return { sessionId, phase, sequence: event.seq, observedAt: now };
  }

  clear(): void {
    this.positions.clear();
  }
}

function mapPhase(event: DshSessionEvent["event"]): SessionPhase | undefined {
  switch (event.type) {
    case "turn/start":
      return "working";
    case "step/start":
      return "thinking";
    case "tool/call":
      return event.data.name === "ask_user_question" ? "waiting_input" : "working";
    case "approval/decided":
      return "working";
    case "approval/asked":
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
