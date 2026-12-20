import {
  usageProviders,
  type AgentUsageView,
  type AgentUsageWindow,
  type UsageProvider,
} from "@maneki-pet/core";

export { usageProviders, type UsageProvider };

const freshnessMs = 2 * 60_000;
const displayRetryMs = 6_500;
const balanceCooldownMs = 12 * 60 * 60_000;
export const lowUsageThreshold = 10;

const alertConfig: Record<UsageProvider, { storageKey: string; intervalMs: number }> = {
  codex: { storageKey: "maneki.codexUsageAlerts", intervalMs: 10 * 60_000 },
  "claude-code": { storageKey: "maneki.claudeCodeUsageAlerts", intervalMs: 30_000 },
  antigravity: { storageKey: "maneki.antigravityUsageAlerts", intervalMs: 10 * 60_000 },
  "kimi-code": { storageKey: "maneki.kimiCodeUsageAlerts", intervalMs: 10 * 60_000 },
  glm: { storageKey: "maneki.glmUsageAlerts", intervalMs: 10 * 60_000 },
  deepseek: { storageKey: "maneki.deepseekUsageAlerts", intervalMs: 10 * 60_000 },
  openrouter: { storageKey: "maneki.openrouterUsageAlerts", intervalMs: 10 * 60_000 },
};

export type UsageAlertWindow = AgentUsageWindow & { resetsAt: number | null };
export interface UsageNotice {
  provider: UsageProvider;
  windows: UsageAlertWindow[];
  expiresAt: number;
}

interface UsageAlertOptions {
  storage: Pick<Storage, "getItem" | "setItem">;
  read(): Promise<AgentUsageView>;
  show(notice: UsageNotice): boolean;
  hide(): void;
}

export class UsageAlerts {
  private enabled: boolean;
  private available = false;
  private generation = 0;
  private inFlight = false;
  private nextPoll = 0;
  private timer: ReturnType<typeof setTimeout> | undefined;
  private displayRetry: ReturnType<typeof setTimeout> | undefined;
  private readonly shown: Map<string, number>;
  private readonly config: { storageKey: string; intervalMs: number };

  constructor(private readonly provider: UsageProvider, private readonly options: UsageAlertOptions) {
    this.config = alertConfig[provider];
    this.enabled = this.readLocal(this.config.storageKey) === true;
    const entries = this.readLocal(`${this.config.storageKey}.shown`);
    this.shown = new Map(Array.isArray(entries) ? entries.slice(-16).filter(isActiveReceipt) : []);
  }

  isEnabled(): boolean { return this.enabled; }

  setEnabled(enabled: boolean): void {
    if (this.enabled === enabled) return;
    this.enabled = enabled;
    this.writeLocal(this.config.storageKey, enabled);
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
    clearTimeout(this.displayRetry);
    this.displayRetry = undefined;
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
    this.nextPoll = performance.now() + this.config.intervalMs;
    try {
      const view = await this.options.read();
      if (generation === this.generation && this.tryShow(view) === "blocked") {
        // 等已有气泡退场，复用这次读数，避免把后到的提醒推迟到下一轮采集。
        this.displayRetry = setTimeout(() => {
          this.displayRetry = undefined;
          if (generation === this.generation) this.tryShow(view);
        }, displayRetryMs);
      }
    } catch {
      // 查询失败时继续静默，手动用量保留独立入口。
    } finally {
      this.inFlight = false;
      this.schedule();
    }
  }

  private tryShow(view: AgentUsageView): "blocked" | undefined {
    const now = Date.now();
    const snapshot = view.snapshot;
    if (view.status !== "ready" || !snapshot || snapshot.observedAt > now || now - snapshot.observedAt >= freshnessMs) return;
    for (const [key, reset] of this.shown) if (reset <= now) this.shown.delete(key);

    const candidates = new Map<string, { window: UsageAlertWindow; receiptUntil: number }>();
    for (const window of snapshot.windows) {
      if (window.usedPercent < 100 - lowUsageThreshold) continue;
      const isBalanceWindow = window.resetsAt === null && Boolean(window.valueText);
      if (!isBalanceWindow && (window.resetsAt === null || window.resetsAt <= now)) continue;
      const receiptUntil = window.resetsAt ?? (now + balanceCooldownMs);
      const id = window.label ?? String(window.durationMinutes);
      const key = `${id}:${window.resetsAt ?? "balance"}`;
      if (this.shown.has(key) || (candidates.get(key)?.window.usedPercent ?? 0) >= window.usedPercent) continue;
      candidates.set(key, { window: { ...window, resetsAt: window.resetsAt }, receiptUntil });
    }
    if (!candidates.size) return;
    const windows = [...candidates.values()].map(item => item.window).sort((a, b) => b.usedPercent - a.usedPercent);
    const resetBounds = windows.map(w => w.resetsAt).filter((v): v is number => v !== null);
    const expiresAt = Math.min(snapshot.observedAt + freshnessMs, ...resetBounds);
    if (!this.options.show({ provider: this.provider, windows, expiresAt })) return "blocked";
    for (const [key, entry] of candidates) this.shown.set(key, entry.receiptUntil);
    this.writeLocal(`${this.config.storageKey}.shown`, [...this.shown].slice(-16));
    return undefined;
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
