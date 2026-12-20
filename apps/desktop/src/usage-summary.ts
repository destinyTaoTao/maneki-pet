import {
  apiUsageProviders,
  localUsageProviders,
  usageProviderLabel,
  usageProviders,
  type AgentUsageView,
  type ApiUsageProvider,
  type UsageProvider,
  type UsageProviderConfigSummary,
} from "@maneki-pet/core";
import { AssistantClientError, type PairedClient } from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { button, el } from "./panel-elements.js";
import { displayWindowLabel, reporterState, staleAfterMs } from "./usage-card.js";
import { lowUsageThreshold } from "./usage-alerts.js";

interface SummaryDeps {
  access(): Promise<string>;
  read(token: string, provider: UsageProvider, signal: AbortSignal): Promise<AgentUsageView>;
  clients(token: string, signal: AbortSignal): Promise<PairedClient[]>;
  providers?(token: string, signal: AbortSignal): Promise<UsageProviderConfigSummary[]>;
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
  const label = displayWindowLabel(selected);
  const reset = selected.resetsAt === null
    ? (selected.detail ?? t.usageResetUnknown)
    : t.usageReset(time(selected.resetsAt, now));
  const amountText = selected.valueText ?? t.usageRemaining(remaining + "%");
  return {
    amount: (previous ? t.briefOld : "") + label + " · " + amountText,
    when: t.usageUpdated(time(data.observedAt, now)) + " · " + reset,
    remainingPercent: Math.max(0, Math.min(100, remaining)),
    state: previous ? "old" : 100 - selected.usedPercent <= lowUsageThreshold ? "low" : "current",
    expires: !previous ? expires : undefined,
  };
}

/** 只在用户展开时读本机缓存。各来源独立显示，收起时释放读取和过期定时器。 */
export function createUsageSummary(deps: SummaryDeps) {
  const root = el("section");
  root.className = "usage-summary";
  root.setAttribute("aria-label", t.briefTitle);
  const header = el("header");
  const back = button(t.shortcutLabels.back, deps.back);
  back.className = "usage-summary-back";
  const more = button(t.briefDetails, () => deps.details());
  more.className = "usage-summary-details";
  header.append(back, el("strong", t.briefTitle), more);
  root.append(header);
  root.hidden = true;
  let active: AbortController | undefined;

  function card(provider: UsageProvider) {
    const action = button("", () => deps.details(provider));
    const primary = el("span");
    primary.className = "usage-summary-value";
    const track = el("span");
    track.className = "usage-summary-bar";
    track.setAttribute("aria-hidden", "true");
    track.hidden = true;
    const fill = el("i");
    track.append(fill);
    const stamp = el("small");
    const name = usageProviderLabel[provider];
    action.append(el("strong", name), primary, track, stamp);
    action.className = "usage-summary-row";
    action.dataset.provider = provider;
    action.setAttribute("aria-live", "polite");
    const isApi = (apiUsageProviders as readonly string[]).includes(provider);
    if (isApi) action.hidden = true;
    root.append(action);
    let expiry: ReturnType<typeof setTimeout> | undefined;
    function render(title: string, detail = "", state = "", percent?: number) {
      primary.textContent = title;
      stamp.textContent = detail;
      stamp.hidden = !detail;
      if (percent !== undefined && Number.isFinite(percent)) {
        track.hidden = false;
        if (fill.style) fill.style.width = `${Math.max(0, Math.min(100, percent))}%`;
      } else {
        track.hidden = true;
        if (fill.style) fill.style.width = "0%";
      }
      action.dataset.usage = state;
    }
    function show(data: AgentUsageView) {
      const now = Date.now();
      const value = usageSummary(data, now);
      if (!value) return render(t.briefNone);
      render(value.amount, value.when, value.state, value.remainingPercent);
      if (value.expires) expiry = setTimeout(() => show(data), Math.max(1, value.expires - now));
    }
    return {
      provider,
      action,
      reset() {
        clearTimeout(expiry);
        render("");
        if (isApi) action.hidden = true;
      },
      async load(access: Promise<string>, signal: AbortSignal) {
        action.hidden = false;
        render(t.briefLoading);
        try {
          const token = await access;
          if (signal.aborted) return;
          const data = await deps.read(token, provider, signal);
          if (signal.aborted) return;
          if (data.snapshot?.windows.length) show(data);
          else if (data.status === "unavailable") {
            render(data.reason === "auth_required" ? "未登录" : t.briefFailed);
          } else if (provider === "claude-code") {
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

  const cards = new Map<UsageProvider, ReturnType<typeof card>>(
    usageProviders.map(provider => [provider, card(provider)]),
  );

  function close() {
    root.hidden = true;
    active?.abort();
    active = undefined;
    for (const item of cards.values()) item.reset();
  }

  return {
    root, close,
    async open() {
      close();
      root.hidden = false;
      back.focus();
      const controller = active = new AbortController();
      const access = deps.access();
      const localReads = localUsageProviders.map(provider => cards.get(provider)!.load(access, controller.signal));
      const apiReads = deps.providers
        ? access.then(async token => {
            if (controller.signal.aborted) return;
            const list = await deps.providers!(token, controller.signal).catch(() => []);
            if (controller.signal.aborted) return;
            const configured = list
              .filter((item): item is UsageProviderConfigSummary & { provider: ApiUsageProvider } => item.configured)
              .map(item => item.provider);
            await Promise.all(configured.map(provider => cards.get(provider)!.load(Promise.resolve(token), controller.signal)));
          }).catch(() => undefined)
        : Promise.resolve();
      await Promise.all([...localReads, apiReads]);
    },
  };
}
