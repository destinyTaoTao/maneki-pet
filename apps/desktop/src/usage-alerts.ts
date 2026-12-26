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

export function usageLevel(view: AgentUsageView, usedPercent: number): "low" | "warn" | "current" {
  if (view.balanceTargetConfigured === false) return "current";
  return usedPercent >= 100 - lowUsageThreshold ? "low" : usedPercent >= 75 ? "warn" : "current";
}

function fresh(observedAt: number, now: number): boolean {
  return Number.isSafeInteger(observedAt) && observedAt <= now && now - observedAt < freshnessMs;
}

function receiptKey(view: AgentUsageView, window: AgentUsageWindow, periodic: boolean): string {
  const revision = view.configUpdatedAt ? view.configUpdatedAt + ":" : "";
  const id = window.label ?? String(window.durationMinutes);
  return revision + id + ":" + (periodic ? "period-" + window.durationMinutes : window.resetsAt ?? "balance");
}

/** 手动读取只解除已有的周期去重。主窗不接收用量正文、账户名或完整读数。 */
export function openRouterRecovery(view: AgentUsageView) {
  const snapshot = view.snapshot;
  if (view.status !== "ready" || !snapshot || !fresh(snapshot.observedAt, Date.now())) return;
  const window = snapshot.windows.find(w => w.durationMinutes !== null && w.resetsAt === null &&
    w.usedPercent < 100 - lowUsageThreshold);
  return window ? { key: receiptKey(view, window, true), observedAt: snapshot.observedAt } : undefined;
}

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
  private lastPeriod?: { key: string; observedAt: number };
  // null 表示只有周期、无明确重置点；等读数恢复后再允许同一周期告急。
  private readonly shown: Map<string, number | null>;
  private readonly config: { storageKey: string; intervalMs: number };

  constructor(private readonly provider: UsageProvider, private readonly options: UsageAlertOptions) {
    this.config = alertConfig[provider];
    this.enabled = this.readLocal(this.config.storageKey) === true;
    const entries = this.readLocal(`${this.config.storageKey}.shown`);
    this.shown = new Map(Array.isArray(entries) ? entries.slice(-16).filter(isActiveReceipt) : []);
  }

  isEnabled(): boolean { return this.enabled; }

  private outdated(key: string, observedAt: number, now: number): boolean {
    const prior = this.lastPeriod;
    return prior?.key === key && prior.observedAt <= now && observedAt < prior.observedAt;
  }

  recover(key: string, observedAt: number): void {
    const now = Date.now();
    if (this.provider !== "openrouter" || !fresh(observedAt, now)) return;
    if (this.lastPeriod?.key === key) {
      if (this.outdated(key, observedAt, now)) return;
      this.lastPeriod = { key, observedAt };
      // 被别的气泡挡住时还没有写入去重记录，恢复也须取消延迟展示。
      clearTimeout(this.displayRetry);
      this.displayRetry = undefined;
    }
    if (this.shown.get(key) === null) {
      this.shown.delete(key);
      this.saveReceipts();
    }
  }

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
    if (view.status !== "ready" || !snapshot || !fresh(snapshot.observedAt, now)) return;
    if (this.provider === "deepseek" && !view.balanceTargetConfigured) return;
    for (const [key, reset] of this.shown) if (reset !== null && reset <= now) this.shown.delete(key);

    const candidates = new Map<string, { window: UsageAlertWindow; receiptUntil: number | null }>();
    for (const window of snapshot.windows) {
      const periodic = this.provider === "openrouter" && window.durationMinutes !== null && window.resetsAt === null;
      const balance = window.durationMinutes === null && window.resetsAt === null && !!window.valueText;
      if (!periodic && !balance && (window.resetsAt === null || window.resetsAt <= now)) continue;
      const key = receiptKey(view, window, periodic);
      if (periodic) {
        if (this.outdated(key, snapshot.observedAt, now)) continue;
        this.lastPeriod = { key, observedAt: snapshot.observedAt };
      }
      if (usageLevel(view, window.usedPercent) !== "low") {
        if (periodic) this.recover(key, snapshot.observedAt);
        continue;
      }
      const receiptUntil = periodic ? null : window.resetsAt ?? (now + balanceCooldownMs);
      if (this.shown.has(key) || (candidates.get(key)?.window.usedPercent ?? 0) >= window.usedPercent) continue;
      candidates.set(key, { window: { ...window, resetsAt: window.resetsAt }, receiptUntil });
    }
    if (!candidates.size) return;
    const windows = [...candidates.values()].map(item => item.window).sort((a, b) => b.usedPercent - a.usedPercent);
    const resetBounds = windows.map(w => w.resetsAt).filter((v): v is number => v !== null);
    const expiresAt = Math.min(snapshot.observedAt + freshnessMs, ...resetBounds);
    if (!this.options.show({ provider: this.provider, windows, expiresAt })) return "blocked";
    for (const [key, entry] of candidates) this.shown.set(key, entry.receiptUntil);
    this.saveReceipts();
    return undefined;
  }

  private saveReceipts(): void {
    while (this.shown.size > 16) this.shown.delete(this.shown.keys().next().value!);
    this.writeLocal(`${this.config.storageKey}.shown`, [...this.shown]);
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

function isActiveReceipt(entry: unknown): entry is [string, number | null] {
  return Array.isArray(entry) && typeof entry[0] === "string" && entry[0].length <= 192 &&
    (entry[1] === null ? /:period-\d+$/.test(entry[0])
      : typeof entry[1] === "number" && Number.isFinite(entry[1]) && entry[1] > Date.now());
}
