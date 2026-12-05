import { observationHostLabel, type AgentUsageView } from "@maneki-pet/core";
import { assistantText as t } from "./assistant-text.js";
import type { UsageAlertWindow, UsageProvider } from "./usage-alerts.js";

const staleAfterMs = 5 * 60_000;
const dateTime = new Intl.DateTimeFormat("zh-CN", { dateStyle: "short", timeStyle: "short" });
const percent = new Intl.NumberFormat("zh-CN", { style: "percent", maximumFractionDigits: 1 });

function windowLabel(minutes: number | null, index?: number): string {
  if (minutes === null) return index === undefined ? t.usageGenericWindow : t.usageWindow(index + 1);
  if (minutes % 1440 === 0) return t.usageDays(minutes / 1440);
  if (minutes % 60 === 0) return t.usageHours(minutes / 60);
  return t.usageMinutes(minutes);
}

export function usageAlertText(provider: UsageProvider, window: UsageAlertWindow): string {
  return t.usageAlertMessage(observationHostLabel[provider], windowLabel(window.durationMinutes), percent.format((100 - window.usedPercent) / 100),
    dateTime.format(window.resetsAt));
}

export interface UsageAlertSettings {
  isEnabled(): boolean;
  setEnabled(enabled: boolean): void;
}

export function createUsageCard(provider: UsageProvider, read: (refresh: boolean) => Promise<AgentUsageView>, alerts?: UsageAlertSettings) {
  const root = document.createElement("section");
  root.className = "agent-usage";
  const status = document.createElement("p");
  status.className = "agent-usage-status";
  status.setAttribute("role", "status");
  const windows = document.createElement("div");
  root.append(windows, status);
  const setup = document.createElement("p");
  if (provider === "claude-code") {
    setup.className = "agent-usage-setup";
    setup.textContent = t.claudeUsageSetup;
    const command = document.createElement("code");
    command.textContent = "maneki.cmd setup-claude-usage";
    setup.append(command);
    root.append(setup);
  }
  if (alerts) {
    const label = document.createElement("label");
    label.className = "agent-usage-alert-option";
    label.textContent = t.usageAlerts;
    const toggle = document.createElement("input");
    toggle.type = "checkbox";
    toggle.checked = alerts.isEnabled();
    const hintId = `${provider}-usage-alert-hint`;
    toggle.setAttribute("aria-describedby", hintId);
    toggle.addEventListener("change", () => alerts.setEnabled(toggle.checked));
    const hint = document.createElement("small");
    hint.id = hintId;
    hint.className = "agent-usage-alert-hint";
    hint.textContent = t.usageAlertsHint;
    label.append(toggle);
    root.append(label, hint);
  }

  let view: AgentUsageView = { status: "idle", snapshot: null };
  let loading: Promise<void> | undefined;
  let visible = false;
  let expiry: ReturnType<typeof setTimeout> | undefined;

  function render(): void {
    clearTimeout(expiry);
    if (!visible) return;
    const now = Date.now();
    const data = view.snapshot;
    setup.hidden = loading !== undefined || data !== null;
    const staleAt = data ? data.observedAt + staleAfterMs : 0;
    const outdated = view.status === "unavailable" || staleAt <= now;
    let nextUpdate = staleAt > now ? staleAt : Infinity;
    windows.replaceChildren();
    for (const [index, window] of (data?.windows ?? []).entries()) {
      const resetPassed = window.resetsAt !== null && window.resetsAt <= now;
      if (window.resetsAt !== null && !resetPassed) nextUpdate = Math.min(nextUpdate, window.resetsAt);
      const remaining = 100 - window.usedPercent;
      const label = windowLabel(window.durationMinutes, index);
      const row = document.createElement("article");
      const heading = document.createElement("strong");
      heading.textContent = label;
      const amount = document.createElement("p");
      amount.textContent = t.usageRemaining(percent.format(remaining / 100));
      const meter = document.createElement("meter");
      meter.max = 100;
      meter.value = remaining;
      meter.setAttribute("aria-label", `${label} ${amount.textContent}`);
      const reset = document.createElement("small");
      reset.textContent = resetPassed ? t.usageResetPassed : window.resetsAt === null
        ? t.usageResetUnknown : t.usageReset(dateTime.format(window.resetsAt));
      row.append(heading, amount, meter, reset);
      windows.append(row);
    }
    const loadingText = t.usageLoading(observationHostLabel[provider]);
    const unavailableText = provider === "codex" ? t.usageUnavailable : t.claudeUsageUnavailable;
    const message = data ? [
      loading ? loadingText : outdated ? t.usageOutdated : "",
      t.usageUpdated(dateTime.format(data.observedAt)),
    ].filter(Boolean).join(" ") : loading ? loadingText : unavailableText;
    if (status.textContent !== message) status.textContent = message;
    if (Number.isFinite(nextUpdate)) expiry = setTimeout(render, Math.min(nextUpdate - now, 2_147_483_647));
  }

  function refresh(): Promise<void> {
    if (loading) return loading;
    loading = (async () => {
      try {
        view = await read(false);
        if (provider === "codex") {
          render();
          view = await read(true);
        }
      } catch {
        view = { status: "unavailable", snapshot: view.snapshot };
      }
    })().finally(() => {
      loading = undefined;
      render();
    });
    render();
    return loading;
  }

  return {
    root,
    show(): Promise<void> {
      visible = true;
      return refresh();
    },
    hide(): void {
      visible = false;
      clearTimeout(expiry);
    },
    refresh,
  };
}
