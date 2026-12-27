// 两个桌面壳共用用量语义，保持此处独立于 DOM 与 Tauri。
import {
  antigravityPeriodText,
  CLAUDE_CODE_USAGE_CLIENT,
  openRouterSpendLabel,
  type AgentUsageView,
  type AgentUsageWindow,
  type UsageProvider,
} from "@maneki-pet/core";
import type { PairedClient } from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { usageLevel } from "./usage-alerts.js";

export const staleAfterMs = 5 * 60_000;

export function needsRefresh(data: AgentUsageView) {
  const now = Date.now();
  const sample = data.snapshot;
  return !sample?.windows.length || data.status !== "ready" || sample.observedAt > now ||
    now >= sample.observedAt + staleAfterMs ||
    sample.windows.some(w => w.resetsAt !== null && sample.observedAt < w.resetsAt && w.resetsAt <= now);
}

export function windowLabel(minutes: number | null, index?: number): string {
  if (minutes === null) return index === undefined ? t.usageGenericWindow : t.usageWindow(index + 1);
  if (minutes % 1440 === 0) return t.usageDays(minutes / 1440);
  if (minutes % 60 === 0) return t.usageHours(minutes / 60);
  return t.usageMinutes(minutes);
}

export function displayWindowLabel(window: Pick<AgentUsageWindow, "durationMinutes" | "label">, index?: number): string {
  return window.label || windowLabel(window.durationMinutes, index);
}

export function reporterState(clients: PairedClient[]): "waiting" | "revoked" | "missing" {
  const reporters = clients.filter(client => client.name === CLAUDE_CODE_USAGE_CLIENT && client.scopes.includes("observe"));
  if (reporters.some(client => !client.revokedAt)) return "waiting";
  return reporters.length ? "revoked" : "missing";
}

export function hasQuotaRatio(view: AgentUsageView, window: AgentUsageWindow, provider?: UsageProvider) {
  if (provider === "deepseek" || view.balanceTargetConfigured === false) return view.balanceTargetConfigured === true;
  return provider !== "openrouter" || window.label !== openRouterSpendLabel;
}

/** 仅当全部已重置时回看历史。不同币种的余额和不限额消费都没有可比较的剩余比例。 */
export function quotaWindows(view: AgentUsageView, now: number, provider?: UsageProvider) {
  const all = view.snapshot?.windows ?? [];
  const live = all.filter(w => w.resetsAt === null || w.resetsAt > now);
  const available = live.length ? live : all;
  const comparable = available.filter(w => hasQuotaRatio(view, w, provider));
  const tightest = comparable.length ? comparable.reduce((a, b) => a.usedPercent >= b.usedPercent ? a : b) : available[0];
  return { available, tightest };
}

function time(stamp: number, now: number) {
  const date = new Date(stamp);
  const pad = (n: number) => String(n).padStart(2, "0");
  const local = pad(date.getHours()) + ":" + pad(date.getMinutes());
  return date.toDateString() === new Date(now).toDateString() ? local :
    (date.getMonth() + 1) + "/" + date.getDate() + " " + local;
}

function period(window: AgentUsageWindow, provider?: UsageProvider) {
  const { durationMinutes: minutes, label } = window;
  if (provider === "deepseek") return t.briefAvailable;
  if (provider === "openrouter" && label === openRouterSpendLabel) return t.briefSpent;
  if (minutes === 1_440) return t.briefDay;
  if (minutes === 10_080) return t.briefWeek;
  if (minutes === 43_200) return t.briefMonth;
  if (minutes === null) return label ? "" : t.briefUnknown;
  if (minutes % 1440 === 0) return `${minutes / 1440}d`;
  if (minutes % 60 === 0) return `${minutes / 60}h`;
  return `${minutes}m`;
}

function summaryNote({ label, durationMinutes }: AgentUsageWindow, provider?: UsageProvider) {
  if (!label || provider === "deepseek" || provider === "openrouter") return "";
  if (provider !== "antigravity") return label;
  const period = antigravityPeriodText(durationMinutes);
  if (!period) return label;
  const suffix = " · " + period;
  return label.endsWith(suffix) && label.length > suffix.length ? label.slice(0, -suffix.length) : label;
}

/** 默认最小余量，手动轮换只在当前读数内有效。窗口重置后从剩余的可用窗口重新选择。 */
export function usageSummary(view: AgentUsageView, now: number, chosen?: AgentUsageWindow, provider?: UsageProvider) {
  const data = view.snapshot;
  const { available, tightest } = quotaWindows(view, now, provider);
  if (!data || !tightest) return;
  const selected = chosen && available.includes(chosen) ? chosen : tightest;
  const index = available.indexOf(selected);
  const validUntil = data.observedAt + staleAfterMs;
  const previous = view.status !== "ready" || data.observedAt > now || now >= validUntil ||
    (selected.resetsAt !== null && selected.resetsAt <= now);
  const ratio = hasQuotaRatio(view, selected, provider);
  const remaining = Math.round(1000 - selected.usedPercent * 10) / 10;
  const label = displayWindowLabel(selected);
  const reset = selected.resetsAt === null
    ? (selected.detail ?? t.usageResetUnknown)
    : selected.resetsAt <= now ? t.briefResetPassed : t.usageReset(time(selected.resetsAt, now));
  const amountText = selected.valueText ?? t.usageRemaining(remaining + "%");
  // 旧读数也要在下一次重置时重新选择。已过期的窗口不能再次触发立即检查。
  let expires = previous ? Infinity : validUntil;
  for (const { resetsAt } of available) {
    if (resetsAt !== null && resetsAt > now) expires = Math.min(expires, resetsAt);
  }
  return {
    amount: (previous ? t.briefOld : "") + label + " · " + amountText,
    when: t.usageUpdated(time(data.observedAt, now)) + " · " + reset,
    value: selected.valueText ?? remaining + "%",
    period: period(selected, provider),
    note: summaryNote(selected, provider),
    reset,
    position: index + 1,
    count: available.length,
    next: available.length > 1 ? available[(index + 1) % available.length] : undefined,
    remainingPercent: ratio ? Math.max(0, Math.min(100, remaining)) : undefined,
    state: previous ? "old" : ratio && usageLevel(view, selected.usedPercent) === "low" ? "low" : "current",
    expires: Number.isFinite(expires) ? expires : undefined,
  };
}
