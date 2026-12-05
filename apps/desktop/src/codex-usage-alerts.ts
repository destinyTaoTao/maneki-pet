import type { CodexUsageView, CodexUsageWindow } from "@maneki-pet/core";

const intervalMs = 10 * 60_000;
const freshnessMs = 2 * 60_000;
const enabledKey = "maneki.codexUsageAlerts";
const shownKey = "maneki.codexUsageAlerts.shown";
export type UsageAlertWindow = CodexUsageWindow & { resetsAt: number };

interface UsageAlertOptions {
  storage: Pick<Storage, "getItem" | "setItem">;
  read(): Promise<CodexUsageView>;
  show(window: UsageAlertWindow): boolean;
  hide(): void;
}

export class CodexUsageAlerts {
  private enabled: boolean;
  private available = false;
  private generation = 0;
  private inFlight = false;
  private nextPoll = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private readonly shown: Map<string, number>;

  constructor(private readonly options: UsageAlertOptions) {
    this.enabled = this.readLocal(enabledKey) === true;
    const entries = this.readLocal(shownKey);
    this.shown = new Map(Array.isArray(entries) ? entries.slice(-16).filter(isActiveReceipt) : []);
  }

  isEnabled(): boolean { return this.enabled; }

  setEnabled(enabled: boolean): void {
    if (this.enabled === enabled) return;
    this.enabled = enabled;
    this.writeLocal(enabledKey, enabled);
    this.update();
  }

  setAvailable(available: boolean): void {
    if (this.available === available) return;
    this.available = available;
    this.update();
  }

  private update(): void {
    this.generation++;
    clearTimeout(this.timer);
    this.timer = undefined;
    if (!this.available || !this.enabled) this.options.hide();
    this.schedule();
  }

  private schedule(): void {
    if (!this.available || !this.enabled || this.inFlight) return;
    const delay = Math.max(0, Math.ceil(this.nextPoll - performance.now()));
    this.timer = setTimeout(() => void this.poll(), delay);
  }

  private async poll(): Promise<void> {
    this.timer = undefined;
    if (performance.now() < this.nextPoll) {
      this.schedule();
      return;
    }
    const generation = this.generation;
    this.inFlight = true;
    this.nextPoll = performance.now() + intervalMs;
    try {
      const view = await this.options.read();
      if (generation === this.generation) this.maybeShow(view);
    } catch {
      // 查询失败时继续静默，手动用量保留独立入口。
    } finally {
      this.inFlight = false;
      this.schedule();
    }
  }

  private maybeShow(view: CodexUsageView): void {
    const now = Date.now();
    const snapshot = view.snapshot;
    if (view.status !== "ready" || !snapshot || snapshot.observedAt > now || now - snapshot.observedAt > freshnessMs) return;
    for (const [key, reset] of this.shown) if (reset <= now) this.shown.delete(key);

    const candidates = snapshot.windows.filter((window): window is UsageAlertWindow =>
      window.usedPercent >= 90 && window.resetsAt !== null && window.resetsAt > now);
    candidates.sort((a, b) => b.usedPercent - a.usedPercent);
    for (const window of candidates) {
      const key = `${window.durationMinutes}:${window.resetsAt}`;
      if (this.shown.has(key)) continue;
      if (this.options.show(window)) {
        this.shown.set(key, window.resetsAt);
        this.writeLocal(shownKey, [...this.shown].slice(-16));
      }
      return;
    }
  }

  private readLocal(key: string): unknown {
    try {
      const value = this.options.storage.getItem(key);
      return value === null ? null : JSON.parse(value);
    } catch {
      return null;
    }
  }

  private writeLocal(key: string, value: unknown): void {
    try { this.options.storage.setItem(key, JSON.stringify(value)); }
    catch { /* 当前桌宠实例仍保留偏好和去重记录。 */ }
  }
}

function isActiveReceipt(entry: unknown): entry is [string, number] {
  return Array.isArray(entry) && typeof entry[0] === "string" && entry[0].length <= 64 &&
    typeof entry[1] === "number" && Number.isFinite(entry[1]) && entry[1] > Date.now();
}
