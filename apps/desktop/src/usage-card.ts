import { CLAUDE_CODE_USAGE_CLIENT, observationHostLabel, type AgentUsageView } from "@maneki-pet/core";
import type { PairedClient } from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { lowUsageThreshold, type UsageNotice, type UsageProvider } from "./usage-alerts.js";

export const staleAfterMs = 5 * 60_000;
const dateTime = new Intl.DateTimeFormat("zh-CN", { dateStyle: "short", timeStyle: "short" });
const percent = new Intl.NumberFormat("zh-CN", { style: "percent", maximumFractionDigits: 1 });

export function windowLabel(minutes: number | null, index?: number): string {
  if (minutes === null) return index === undefined ? t.usageGenericWindow : t.usageWindow(index + 1);
  if (minutes % 1440 === 0) return t.usageDays(minutes / 1440);
  if (minutes % 60 === 0) return t.usageHours(minutes / 60);
  return t.usageMinutes(minutes);
}

export function usageAlertText(notices: UsageNotice[]): string {
  const [first] = notices;
  if (notices.length === 1 && first?.windows.length === 1) {
    const window = first.windows[0]!;
    return t.usageAlertMessage(observationHostLabel[first.provider], windowLabel(window.durationMinutes),
      percent.format((100 - window.usedPercent) / 100), dateTime.format(window.resetsAt));
  }
  return notices.map(({ provider, windows }) => t.usageAlertGroup(observationHostLabel[provider],
    windows.map((window, index) => `${windowLabel(window.durationMinutes, index)}${t.usageRemaining(percent.format((100 - window.usedPercent) / 100))}`),
  )).join("。");
}

export interface UsageAlertSettings {
  isEnabled(): boolean;
  setEnabled(enabled: boolean): void;
}

export function reporterState(clients: PairedClient[]): "waiting" | "revoked" | "missing" {
  const reporters = clients.filter(client => client.name === CLAUDE_CODE_USAGE_CLIENT && client.scopes.includes("observe"));
  if (reporters.some(client => !client.revokedAt)) return "waiting";
  return reporters.length ? "revoked" : "missing";
}

function reporterHint(clients: PairedClient[]): string {
  return { waiting: t.claudeUsageWaiting, revoked: t.claudeUsageRevoked, missing: t.claudeUsageMissing }[reporterState(clients)];
}

export function createUsageCard(
  provider: UsageProvider,
  read: (refresh: boolean) => Promise<AgentUsageView>,
  alerts?: UsageAlertSettings,
  listClients?: () => Promise<PairedClient[]>,
  onSetup?: () => void,
) {
  const root = document.createElement("section");
  root.className = "agent-usage";
  const name = observationHostLabel[provider];
  root.setAttribute("aria-label", name);
  const title = document.createElement("h2");
  title.textContent = name;
  const status = document.createElement("p");
  status.className = "agent-usage-status";
  status.setAttribute("role", "status");
  const windows = document.createElement("div");
  windows.className = "agent-usage-windows";
  root.append(title, windows, status);
  const setup = document.createElement("div");
  const details = document.createElement("button");
  const feedback = document.createElement("small");
  if (provider === "claude-code") {
    details.type = "button";
    details.className = "usage-setup-details";
    details.textContent = t.usageSetupDetails;
    if (onSetup) details.addEventListener("click", onSetup);
    setup.className = "agent-usage-setup";
    setup.textContent = t.claudeUsageSetup;
    const command = document.createElement("code");
    const setupCommand = ".\\maneki.cmd setup-claude-usage";
    command.textContent = setupCommand;
    const copy = document.createElement("button");
    copy.type = "button";
    copy.textContent = t.usageCopy;
    feedback.setAttribute("role", "status");
    copy.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(setupCommand);
        feedback.textContent = t.usageCopied;
      } catch {
        feedback.textContent = t.usageCopyFailed;
      }
    });
    setup.append(command, copy, feedback);
    root.append(setup, details);
  }
  if (alerts) {
    const label = document.createElement("label");
    label.className = "agent-usage-alert-option";
    label.textContent = t.usageAlerts;
    const toggle = document.createElement("input");
    toggle.type = "checkbox";
    toggle.setAttribute("role", "switch");
    toggle.setAttribute("aria-label", t.usageProviderAlerts(name));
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
  let emptyHint: string = t.claudeUsageUnavailable;
  let loading: Promise<void> | undefined;
  let generation = 0;
  let visible = false;
  let overview = false;
  let expiry: ReturnType<typeof setTimeout> | undefined;

  function render(): void {
    clearTimeout(expiry);
    if (!visible) return;
    const now = Date.now();
    const data = view.snapshot;
    const needsSetup = !loading && !data && view.status === "idle";
    setup.hidden = overview || !needsSetup;
    details.hidden = !overview || !needsSetup || !onSetup;
    const staleAt = data ? data.observedAt + staleAfterMs : 0;
    const outdated = view.status !== "ready" || staleAt <= now || (data !== null && data.observedAt > now);
    let nextUpdate = staleAt > now ? staleAt : Infinity;
    windows.replaceChildren();
    for (const [index, window] of (data?.windows ?? []).entries()) {
      const resetPassed = window.resetsAt !== null && window.resetsAt <= now;
      if (window.resetsAt !== null && !resetPassed) nextUpdate = Math.min(nextUpdate, window.resetsAt);
      const remaining = 100 - window.usedPercent;
      const label = windowLabel(window.durationMinutes, index);
      const row = document.createElement("article");
      const previous = outdated || resetPassed;
      const low = !previous && remaining <= lowUsageThreshold;
      row.dataset.usage = previous ? "previous" : low ? "low" : "current";
      const heading = document.createElement("strong");
      heading.textContent = label;
      if (previous || low) {
        const note = document.createElement("span");
        note.textContent = previous ? t.usagePrevious : t.usageLow;
        heading.append(note);
      }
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
    const loadingText = t.usageLoading(name);
    const unavailableText = provider === "codex" ? t.usageUnavailable :
      view.status === "unavailable" ? t.usageReadFailed : emptyHint;
    const message = data ? [
      loading ? loadingText : outdated ? t.usageOutdated : "",
      t.usageUpdated(dateTime.format(data.observedAt)),
    ].filter(Boolean).join(" ") : loading ? loadingText : unavailableText;
    if (status.textContent !== message) status.textContent = message;
    if (Number.isFinite(nextUpdate)) expiry = setTimeout(render, Math.min(nextUpdate - now, 2_147_483_647));
  }

  function refresh(): Promise<void> {
    if (loading) return loading;
    const current = generation;
    feedback.textContent = "";
    loading = (async () => {
      try {
        const cached = await read(false);
        if (current !== generation) return;
        view = cached;
        if (provider === "codex") {
          render();
          const result = await read(true);
          if (current === generation) view = result;
        } else if (view.status === "idle" && !view.snapshot && listClients) {
          // 只为缺失的 Claude 读数查授权，配对成功不代表状态栏已经上报。
          const hint = await listClients().then(reporterHint).catch(() => t.claudeUsageUnavailable);
          if (current === generation) emptyHint = hint;
        }
      } catch {
        if (current === generation) view = { status: "unavailable", snapshot: view.snapshot };
      }
    })().finally(() => {
      if (current !== generation) return;
      loading = undefined;
      render();
    });
    render();
    return loading;
  }

  return {
    root,
    show(inOverview = false): Promise<void> {
      overview = inOverview;
      title.hidden = !overview;
      // 从总览进入明细时复用当前读数，避免重复启动 Codex。
      if (visible) {
        render();
        return loading ?? Promise.resolve();
      }
      visible = true;
      root.hidden = false;
      return refresh();
    },
    hide(): void {
      visible = false;
      root.hidden = true;
      // 用户可能在设置页撤销上报授权。重开时只接受 Runtime 重新确认的快照。
      generation++;
      loading = undefined;
      view = { status: "idle", snapshot: null };
      clearTimeout(expiry);
    },
    refresh,
  };
}
