import {
  antigravityPeriodText,
  apiUsageProviders,
  localUsageProviders,
  openRouterSpendLabel,
  type AgentUsageWindow,
  usageProviderLabel,
  usageProviders,
  type AgentUsageView,
  type UsageProvider,
  type UsageProviderConfigSummary,
} from "@maneki-pet/core";
import { AssistantClientError, type PairedClient } from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { button, el } from "./panel-elements.js";
import { displayWindowLabel, hasQuotaRatio, needsRefresh, quotaWindows, reporterState, staleAfterMs } from "./usage-card.js";
import { openRouterRecovery, usageLevel } from "./usage-alerts.js";
import {
  moveUsageProvider,
  normalizeUsageOrder,
  reorderUsageProvider,
  type UsageOrderPreference,
} from "./usage-order.js";

interface SummaryDeps {
  access(): Promise<string>;
  pair?(): Promise<void>;
  read(token: string, provider: UsageProvider, signal: AbortSignal): Promise<AgentUsageView>;
  refresh?(token: string, provider: UsageProvider, signal: AbortSignal): Promise<AgentUsageView>;
  recover?(key: string, observedAt: number): void;
  close?(): void;
  clients(token: string, signal: AbortSignal): Promise<PairedClient[]>;
  waitForWrites?(): Promise<void> | undefined;
  providers?(token: string, signal: AbortSignal): Promise<UsageProviderConfigSummary[]>;
  order?: UsageOrderPreference;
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

/** 各来源独立显示，打开才读取，慢来源不阻塞其他行。 */
export function createUsageSummary(deps: SummaryDeps) {
  const root = el("section");
  root.className = "usage-summary";
  root.setAttribute("aria-label", t.briefTitle);
  const header = el("header");
  const back = button(t.shortcutLabels.back, deps.back);
  back.className = "usage-summary-back";
  back.setAttribute("aria-label", t.shortcutLabels.back);
  const actions = el("div");
  actions.className = "usage-summary-actions";
  const sortToggle = button(t.usageSort, () => setSorting(!sorting));
  sortToggle.className = "usage-summary-sort";
  sortToggle.setAttribute("aria-label", t.usageSortLabel);
  sortToggle.setAttribute("aria-pressed", "false");
  const more = button(t.briefDetails, () => deps.details());
  more.setAttribute("aria-label", t.briefAdd);
  const refresh = button("↻", () => void open(true));
  refresh.className = "brief-refresh";
  refresh.setAttribute("aria-label", t.usageRefresh);
  const exit = button("×", () => (deps.close ?? deps.back)());
  exit.className = "brief-close";
  exit.setAttribute("aria-label", t.close);
  const warning = el("span");
  warning.className = "usage-source-warning";
  warning.setAttribute("role", "status");
  warning.hidden = true;
  const pair = button(t.briefPair, () => {
    const request = active;
    if (!request || !deps.pair || pair.disabled) return;
    pair.disabled = true;
    void deps.pair().then(() => {
      if (active === request) void open();
    }).catch(() => {
      if (active !== request) return;
      warning.textContent = t.briefPairFailed;
      warning.hidden = false;
      pair.disabled = false;
    });
  });
  pair.className = "usage-pair";
  pair.hidden = true;
  more.className = "usage-summary-details";
  actions.append(refresh, sortToggle, more, exit);
  header.append(back, el("strong", t.briefTitle), actions, warning, pair);
  root.append(header);
  root.hidden = true;

  let active: AbortController | undefined;
  let sorting = false;
  let draggingProvider: UsageProvider | undefined;
  let localOrder: UsageProvider[] = normalizeUsageOrder(deps.order?.current());

  function currentOrder(): UsageProvider[] {
    localOrder = normalizeUsageOrder(deps.order ? deps.order.current() : localOrder);
    return localOrder;
  }

  function applyOrder(next: readonly UsageProvider[], persist = false): void {
    const normalized = normalizeUsageOrder(next);
    localOrder = normalized;
    if (persist) deps.order?.setOrder(normalized);
    const orderedNodes = normalized.map(provider => cards.get(provider)!.action);
    const currentRows = Array.from(root.children).slice(1);
    const changed = currentRows.length !== orderedNodes.length
      || currentRows.some((node, index) => node !== orderedNodes[index]);
    if (changed) root.replaceChildren(header, ...orderedNodes);
    syncSortControls();
  }

  function visibleProviders(): UsageProvider[] {
    return currentOrder().filter(provider => !cards.get(provider)!.action.hidden);
  }

  function syncSortControls(): void {
    const visible = visibleProviders();
    const canSort = visible.length > 1;
    sortToggle.hidden = !canSort;
    if (!canSort && sorting) {
      sorting = false;
    }
    root.dataset.sorting = String(sorting);
    sortToggle.setAttribute("aria-pressed", String(sorting));
    sortToggle.textContent = sorting ? t.usageSortDone : t.usageSort;
    for (const [provider, item] of cards) {
      const idx = visible.indexOf(provider);
      item.sortWrap.hidden = !sorting;
      item.options.hidden = sorting;
      item.cycle.disabled = sorting;
      item.up.disabled = idx <= 0;
      item.down.disabled = idx < 0 || idx >= visible.length - 1;
      item.action.draggable = sorting && idx >= 0;
    }
  }

  function setSorting(next: boolean): void {
    sorting = next && visibleProviders().length > 1;
    syncSortControls();
  }

  function move(provider: UsageProvider, direction: "up" | "down"): void {
    const next = moveUsageProvider(currentOrder(), provider, direction, visibleProviders());
    applyOrder(next, true);
    const item = cards.get(provider)!;
    const hold = direction === "up" ? item.up : item.down;
    (hold.disabled ? (direction === "up" ? item.down : item.up) : hold).focus();
  }

  function card(provider: UsageProvider) {
    const action = el("div");
    action.className = "usage-summary-row";
    action.dataset.provider = provider;
    const name = usageProviderLabel[provider];
    let reading: AgentUsageView | undefined;
    let next: AgentUsageWindow | undefined;
    const cycle = button("", () => {
      if (sorting) return;
      if (reading && next) show(reading, next);
      else deps.details(provider);
    });
    cycle.className = "usage-cycle";
    const label = el("strong", name);
    const plan = el("span");
    plan.className = "usage-plan";
    const headline = el("span");
    headline.className = "usage-label";
    headline.append(label, plan);
    const primary = el("span");
    primary.className = "usage-summary-value";
    primary.setAttribute("aria-live", "polite");
    const options = button("•••", () => { if (!sorting) deps.details(provider); });
    options.className = "usage-options";
    options.setAttribute("aria-label", t.briefSettings(name));
    const sortWrap = el("span");
    sortWrap.className = "usage-summary-order";
    sortWrap.hidden = true;
    const up = button("↑", () => move(provider, "up"));
    up.className = "usage-order-btn";
    up.setAttribute("aria-label", t.usageMoveUp(name));
    up.addEventListener("click", event => event.stopPropagation());
    const down = button("↓", () => move(provider, "down"));
    down.className = "usage-order-btn";
    down.setAttribute("aria-label", t.usageMoveDown(name));
    down.addEventListener("click", event => event.stopPropagation());
    sortWrap.append(up, down);
    const track = el("span");
    track.className = "usage-summary-bar";
    track.setAttribute("aria-hidden", "true");
    track.hidden = true;
    const fill = el("i");
    track.append(fill);
    const stamp = el("small");
    const note = el("span");
    note.className = "usage-note";
    const reset = el("span");
    reset.className = "usage-reset";
    stamp.append(note, reset);
    const foot = el("span");
    foot.className = "usage-foot";
    const position = el("span");
    position.className = "usage-position";
    foot.append(track, stamp, position);
    cycle.append(headline, primary, foot);
    action.append(cycle, options, sortWrap);

    action.addEventListener("dragstart", event => {
      if (!sorting) { event.preventDefault(); return; }
      draggingProvider = provider;
      action.dataset.dragging = "true";
      event.dataTransfer?.setData("text/plain", provider);
    });
    action.addEventListener("dragover", event => {
      if (!sorting || !draggingProvider || draggingProvider === provider) return;
      event.preventDefault();
      action.dataset.dropTarget = "true";
    });
    action.addEventListener("dragleave", () => { delete action.dataset.dropTarget; });
    action.addEventListener("drop", event => {
      delete action.dataset.dropTarget;
      if (!sorting || !draggingProvider || draggingProvider === provider) return;
      event.preventDefault();
      const next = reorderUsageProvider(currentOrder(), draggingProvider, provider);
      draggingProvider = undefined;
      applyOrder(next, true);
    });
    action.addEventListener("dragend", () => {
      draggingProvider = undefined;
      delete action.dataset.dragging;
      for (const item of cards.values()) delete item.action.dataset.dropTarget;
    });

    const isApi = (apiUsageProviders as readonly string[]).includes(provider);
    if (isApi) action.hidden = true;
    let expiry: ReturnType<typeof setTimeout> | undefined;
    function render(title: string, value?: ReturnType<typeof usageSummary>) {
      const { reset: detail = "", state = "", note: pool = "" } = value ?? {};
      const percent = pool ? undefined : value?.remainingPercent;
      const counter = value?.next ? `${value.position}/${value.count} ⇄` : "";
      // 长模型池与时间共用一行。有空位时把轮换序号放到来源旁边。
      const besideName = Boolean(counter && pool && !plan.textContent);
      if (headline.contains(position) !== besideName) {
        (besideName ? foot : headline).removeChild(position);
        (besideName ? headline : foot).append(position);
      }
      position.textContent = counter;
      position.hidden = !counter;
      primary.textContent = title;
      note.hidden = !pool;
      note.textContent = pool ? pool + " ·" : "";
      reset.textContent = detail;
      stamp.hidden = !detail;
      foot.hidden = !detail && percent === undefined;
      track.hidden = percent === undefined;
      if (fill.style) fill.style.width = `${percent ?? 0}%`;
      action.dataset.usage = state;
      plan.hidden = !plan.textContent;
      cycle.setAttribute("aria-label", [name, plan.textContent, title, detail].filter(Boolean).join(" · "));
    }
    function show(data: AgentUsageView, chosen?: AgentUsageWindow) {
      clearTimeout(expiry);
      reading = data;
      const now = Date.now();
      const value = usageSummary(data, now, chosen, provider);
      plan.textContent = data.plan ?? "";
      next = value?.next;
      if (!value) return render(t.briefNone);
      render((value.state === "old" ? t.briefOld : "") + [value.period, value.value].filter(Boolean).join("  "), value);
      cycle.setAttribute("aria-label", [name, data.plan && t.briefPlan(data.plan), value.amount, value.when,
        next ? t.briefSwitch(value.position, value.count) : t.briefCard(name)].filter(Boolean).join(" · "));
      if (value.expires) {
        // 月窗口可能超过浏览器单次定时器允许的 32 位有符号毫秒数。
        expiry = setTimeout(() => show(data, chosen), Math.min(0x7fff_ffff, value.expires - now));
      }
    }
    return {
      provider, action, cycle, options, sortWrap, up, down,
      reset() {
        clearTimeout(expiry);
        delete action.dataset.dragging;
        delete action.dataset.dropTarget;
        reading = next = undefined;
        plan.textContent = "";
        render("");
        if (isApi) action.hidden = true;
      },
      async load(token: string, signal: AbortSignal, force: boolean) {
        action.hidden = false;
        syncSortControls();
        render(t.briefLoading);
        try {
          if (signal.aborted) return;
          let data = await deps.read(token, provider, signal);
          if (signal.aborted) return;
          if (provider !== "claude-code" && deps.refresh && (force || needsRefresh(data))) {
            if (data.snapshot?.windows.length) show(data);
            const updated = await deps.refresh(token, provider, signal);
            if (signal.aborted) return;
            data = updated;
          }
          clearTimeout(expiry);
          if (data.snapshot?.windows.length) {
            show(data);
            if (provider === "openrouter") {
              const receipt = openRouterRecovery(data);
              if (receipt) deps.recover?.(receipt.key, receipt.observedAt);
            }
            return;
          }
          reading = next = undefined;
          plan.textContent = data.plan ?? "";
          if (data.status === "unavailable") {
            render(data.reason === "auth_required" ? t.briefAuthRequired :
              data.reason === "not_installed" ? t.briefNotInstalled : t.briefFailed);
          } else if (provider === "claude-code") {
            const clients = await deps.clients(token, signal);
            if (!signal.aborted) render(t.briefReporter[reporterState(clients)]);
          } else render(t.briefNone);
        } catch (error) {
          if (signal.aborted) return;
          if (reading) show({ ...reading, status: "unavailable" });
          else render(error instanceof AssistantClientError &&
            (error.status === 401 || error.status === 403 || error.code === "assistant_credential_pairing_required") ?
            t.briefReporter.missing : t.briefFailed);
        }
      },
    };
  }

  const cards = new Map<UsageProvider, ReturnType<typeof card>>(
    usageProviders.map(provider => [provider, card(provider)]),
  );
  applyOrder(localOrder);

  function close() {
    root.hidden = true;
    sorting = false;
    pair.hidden = true;
    draggingProvider = undefined;
    active?.abort();
    active = undefined;
    for (const item of cards.values()) item.reset();
    syncSortControls();
  }

  async function open(force = false) {
    close();
    applyOrder(currentOrder());
    root.hidden = false;
    root.scrollTop = 0;
    warning.hidden = true;
    (force ? refresh : back).focus();
    const controller = active = new AbortController();
    const { signal } = controller;
    more.hidden = true;
    for (const item of cards.values()) item.action.hidden = true;
    syncSortControls();
    warning.textContent = t.briefLoading;
    warning.hidden = false;
    let token: string;
    try {
      token = await deps.access();
    } catch (error) {
      if (signal.aborted) return;
      const missing = error instanceof AssistantClientError && error.code === "assistant_credential_pairing_required";
      warning.textContent = missing && deps.pair ? t.briefPairHint : t.briefFailed;
      pair.hidden = !missing || !deps.pair;
      pair.disabled = false;
      return;
    }
    if (signal.aborted) return;
    more.hidden = false;
    warning.hidden = true;
    const localReads = localUsageProviders.map(provider => cards.get(provider)!.load(token, signal, force));
    const apiReads = (async () => {
      if (!deps.providers || signal.aborted) return;
      // 从配置页直接返回时，已提交的增删可能还没落盘。只有可选来源依赖这次结果。
      if (deps.waitForWrites) await deps.waitForWrites();
      if (signal.aborted) return;
      const list = await deps.providers(token, signal);
      if (signal.aborted) return;
      const configured = list.filter(item => item.configured).map(item => item.provider);
      await Promise.all(configured.map(provider => cards.get(provider)!.load(token, signal, force)));
    })().catch(() => {
      if (signal.aborted) return;
      warning.textContent = t.briefSourcesFailed;
      warning.hidden = false;
    });
    await Promise.all([...localReads, apiReads]);
    if (!signal.aborted) syncSortControls();
  }

  return {
    root, close, open,
    syncOrder() { applyOrder(currentOrder()); },
  };
}
