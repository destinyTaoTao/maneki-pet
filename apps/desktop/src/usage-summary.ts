import { observationHostLabel, type AgentUsageView } from "@maneki-pet/core";
import { AssistantClientError, type PairedClient } from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { button, el } from "./panel-elements.js";
import { reporterState, staleAfterMs, windowLabel } from "./usage-card.js";
import { lowUsageThreshold, type UsageProvider } from "./usage-alerts.js";

interface SummaryDeps {
  access(): Promise<string>;
  read(token: string, provider: UsageProvider, signal: AbortSignal): Promise<AgentUsageView>;
  clients(token: string, signal: AbortSignal): Promise<PairedClient[]>;
  back(): void;
  details(provider?: UsageProvider): void;
}

function time(stamp: number, now: number) {
  const date = new Date(stamp);
  const pad = (n: number) => String(n).padStart(2, "0");
  const local = pad(date.getHours()) + ":" + pad(date.getMinutes());
  return date.toDateString() === new Date(now).toDateString() ? local :
    (date.getMonth() + 1) + "/" + date.getDate() + " " + local;
}

/** 先取未重置的最紧张窗口。所有窗口都已重置时只展示标明过期的历史值。 */
export function usageSummary(view: AgentUsageView, now: number) {
  const data = view.snapshot;
  if (!data?.windows.length) return;
  const live = data.windows.filter(w => w.resetsAt === null || w.resetsAt > now);
  const selected = (live.length ? live : data.windows).reduce((a, b) => a.usedPercent >= b.usedPercent ? a : b);
  const expires = Math.min(data.observedAt + staleAfterMs, selected.resetsAt ?? Infinity);
  const previous = view.status !== "ready" || data.observedAt > now || now >= expires;
  const remaining = Math.round(1000 - selected.usedPercent * 10) / 10;
  const label = windowLabel(selected.durationMinutes);
  const reset = selected.resetsAt === null ? t.usageResetUnknown : t.usageReset(time(selected.resetsAt, now));
  return {
    amount: (previous ? t.briefOld : "") + label + " · " + t.usageRemaining(remaining + "%"),
    when: t.usageUpdated(time(data.observedAt, now)) + " · " + reset,
    state: previous ? "old" : 100 - selected.usedPercent <= lowUsageThreshold ? "low" : "current",
    expires: !previous ? expires : undefined,
  };
}

/** 只在用户展开时读本机缓存。两个来源独立显示，收起时释放读取和过期定时器。 */
export function createUsageSummary(deps: SummaryDeps) {
  const root = el("section");
  root.className = "usage-summary";
  root.setAttribute("aria-label", t.briefTitle);
  const header = el("header");
  const back = button(t.shortcutLabels.back, deps.back);
  header.append(back, el("strong", t.briefTitle), button(t.briefDetails, () => deps.details()));
  root.append(header);
  root.hidden = true;
  let active: AbortController | undefined;
  function card(provider: UsageProvider) {
    const action = button("", () => deps.details(provider));
    const primary = el("span");
    const stamp = el("small");
    const name = observationHostLabel[provider];
    action.append(el("strong", name), primary, stamp);
    action.className = "usage-summary-row";
    action.setAttribute("aria-live", "polite");
    root.append(action);
    let expiry: ReturnType<typeof setTimeout> | undefined;
    function render(title: string, detail = "", state = "") {
      primary.textContent = title;
      stamp.textContent = detail;
      stamp.hidden = !detail;
      action.dataset.usage = state;
    }
    function show(data: AgentUsageView) {
      const now = Date.now();
      const value = usageSummary(data, now);
      if (!value) return render(t.briefNone);
      render(value.amount, value.when, value.state);
      if (value.expires) expiry = setTimeout(() => show(data), Math.max(1, value.expires - now));
    }
    return {
      reset() { clearTimeout(expiry); render(""); },
      async load(access: Promise<string>, signal: AbortSignal) {
        render(t.briefLoading);
        try {
          const token = await access;
          if (signal.aborted) return;
          const data = await deps.read(token, provider, signal);
          if (signal.aborted) return;
          if (data.snapshot?.windows.length) show(data);
          else if (data.status === "unavailable") render(t.briefFailed);
          else if (provider === "claude-code") {
            const clients = await deps.clients(token, signal);
            if (!signal.aborted) render(t.briefReporter[reporterState(clients)]);
          } else render(t.briefNone);
        } catch (error) {
          if (!signal.aborted) render(error instanceof AssistantClientError &&
            (error.status === 401 || error.status === 403 || error.code === "assistant_credential_pairing_required") ?
            t.briefReporter.missing : t.briefFailed);
        }
      },
    };
  }
  const cards = [card("codex"), card("claude-code")];
  function close() {
    root.hidden = true;
    active?.abort();
    active = undefined;
    for (const item of cards) item.reset();
  }
  return {
    root, close,
    async open() {
      close();
      root.hidden = false;
      back.focus();
      const controller = active = new AbortController();
      const access = deps.access();
      await Promise.all(cards.map(item => item.load(access, controller.signal)));
    },
  };
}
