import type { CodexUsageView } from "@maneki-pet/core";
import { assistantText as t } from "./assistant-text.js";

const staleAfterMs = 5 * 60_000;
const dateTime = new Intl.DateTimeFormat("zh-CN", { dateStyle: "short", timeStyle: "short" });
const percent = new Intl.NumberFormat("zh-CN", { style: "percent", maximumFractionDigits: 1 });

function windowLabel(minutes: number | null, index: number): string {
  if (minutes === null) return t.usageWindow(index + 1);
  if (minutes % 1440 === 0) return t.usageDays(minutes / 1440);
  if (minutes % 60 === 0) return t.usageHours(minutes / 60);
  return t.usageMinutes(minutes);
}

export function createCodexUsageCard(read: (refresh: boolean) => Promise<CodexUsageView>) {
  const root = document.createElement("section");
  root.className = "codex-usage";
  const status = document.createElement("p");
  status.className = "codex-usage-status";
  status.setAttribute("role", "status");
  const windows = document.createElement("div");
  root.append(windows, status);

  let view: CodexUsageView = { status: "idle", snapshot: null };
  let loading: Promise<void> | undefined;
  let visible = false;
  let expiry: ReturnType<typeof setTimeout> | undefined;

  function render(): void {
    clearTimeout(expiry);
    if (!visible) return;
    const now = Date.now();
    const data = view.snapshot;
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
    const message = data ? [
      loading ? t.usageLoading : outdated ? t.usageOutdated : "",
      t.usageUpdated(dateTime.format(data.observedAt)),
    ].filter(Boolean).join(" ") : loading ? t.usageLoading : t.usageUnavailable;
    if (status.textContent !== message) status.textContent = message;
    if (Number.isFinite(nextUpdate)) expiry = setTimeout(render, Math.min(nextUpdate - now, 2_147_483_647));
  }

  function refresh(): Promise<void> {
    if (loading) return loading;
    loading = (async () => {
      try {
        view = await read(false);
        render();
        view = await read(true);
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
