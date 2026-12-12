import type { RuntimeEvent } from "./runtime-client.js";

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
  ) {}

  receive(event: RuntimeEvent): void {
    const { waitingId, waitingCount } = event.payload;
    if (typeof waitingCount === "number" && Number.isSafeInteger(waitingCount) && waitingCount >= 0) {
      this.count = waitingCount;
    } else if (event.kind === "observations.waiting") {
      this.count = 1;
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
