import type { RuntimeEvent } from "./runtime-client.js";
import type { SessionTarget } from "./session-return.js";

/** 合并短时间内的新等待。清除通知只能撤下同一会话的气泡。 */
export class WaitingNotices {
  private readonly pending = new Map<string, RuntimeEvent>();
  private displayed: { key: string; eventId: string } | undefined;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private lastShown = -Infinity;
  private count = 0;
  private reading = false;

  constructor(
    private readonly show: (event: RuntimeEvent, count: number) => boolean,
    private readonly dismiss: (eventId: string) => void,
    private readonly updateCount?: (count: number) => void,
  ) {}

  receive(event: RuntimeEvent): void {
    const { waitingId, waitingCount } = event.payload;
    const before = this.count;
    if (typeof waitingCount === "number" && Number.isSafeInteger(waitingCount) && waitingCount >= 0) {
      this.count = waitingCount;
    } else if (event.kind === "observations.waiting") {
      this.count = 1;
    }
    if (this.displayed && this.displayed.key !== waitingId && this.count !== before) {
      this.updateCount?.(this.count);
    }
    if (event.kind === "observations.waiting_cleared") {
      if (typeof waitingId !== "string") return;
      this.pending.delete(waitingId);
      if (this.displayed?.key === waitingId) {
        this.dismiss(this.displayed.eventId);
        this.displayed = undefined;
      }
      return;
    }
    if (event.kind !== "observations.waiting") return;
    // 旧 Runtime 没有等待标识，只能按该次通知展示。
    const key = typeof waitingId === "string" ? waitingId : event.eventId;
    if (this.displayed?.key === key) return;
    this.pending.delete(key);
    this.pending.set(key, event);
    this.schedule();
  }

  setReading(reading: boolean): void {
    if (this.reading === reading) return;
    this.reading = reading;
    if (reading) {
      clearTimeout(this.timer);
      this.timer = undefined;
    } else this.schedule();
  }

  /** 用户已展开并看到了这一行，仅撤下本地排队的提醒，不代做看板确认。 */
  presented(targets: SessionTarget[]): void {
    for (const [key, { payload }] of this.pending) {
      if (targets.some(target => target.phase === "waiting_input" && target.clientId === payload.clientId &&
          target.sourceId === payload.sourceId && target.host === payload.host && target.sessionId === payload.sessionId &&
          (payload.selectionId === undefined || target.selectionId === payload.selectionId))) {
        this.pending.delete(key);
      }
    }
  }

  resumePending(): void {
    this.schedule();
  }

  private schedule(): void {
    if (this.reading || !this.pending.size || this.timer !== undefined) return;
    const delay = 900 - (performance.now() - this.lastShown);
    if (delay > 0) this.timer = setTimeout(() => this.flush(), delay);
    else this.flush();
  }

  clear(): void {
    clearTimeout(this.timer);
    this.timer = undefined;
    this.pending.clear();
    this.count = 0;
    this.reading = false;
    if (this.displayed) this.dismiss(this.displayed.eventId);
    this.displayed = undefined;
    this.lastShown = -Infinity;
  }

  private flush(): void {
    this.timer = undefined;
    const latest = Array.from(this.pending.entries()).at(-1);
    if (!latest) return;
    const [key, event] = latest;
    if (this.show(event, this.count)) {
      this.pending.clear();
      this.displayed = { key, eventId: event.eventId };
      this.lastShown = performance.now();
    } else if (typeof event.payload.waitingId !== "string") {
      // 旧事件没有撤回标识，稍后无法确定是否仍有效。
      this.pending.delete(key);
    }
  }
}
