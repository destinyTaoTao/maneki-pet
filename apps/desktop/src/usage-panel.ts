import {
  apiUsageProviders,
  isApiUsageProvider,
  localUsageProviders,
  usageProviderLabel,
  usageProviders,
  type AgentUsageView,
  type ApiUsageProvider,
  type UsageProvider,
  type UsageProviderConfigSummary,
  type UsageRegion,
} from "@maneki-pet/core";
import type { PairedClient } from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { button, el } from "./panel-elements.js";
import { createUsageCard, type UsageAlertSettings } from "./usage-card.js";
import {
  moveUsageProvider,
  normalizeUsageOrder,
  reorderUsageProvider,
  type UsageOrderPreference,
} from "./usage-order.js";

interface UsagePanelOptions {
  read(provider: UsageProvider, refresh: boolean, signal: AbortSignal): Promise<AgentUsageView>;
  listClients(signal: AbortSignal): Promise<PairedClient[]>;
  listConfigs?(signal: AbortSignal): Promise<UsageProviderConfigSummary[]>;
  saveConfig?(provider: ApiUsageProvider, patch: { apiKey?: string; region?: UsageRegion; targetBalance?: number | null }): Promise<UsageProviderConfigSummary>;
  deleteConfig?(provider: ApiUsageProvider): Promise<UsageProviderConfigSummary>;
  order?: UsageOrderPreference;
  onView(provider: UsageProvider | "overview"): void;
  resetScroll(): void;
}

/** 总览与明细共用每个来源的读数、过期计时器、提醒开关与自定义展示顺序。 */
export function createUsagePanel(
  options: UsagePanelOptions,
  alerts?: Partial<Record<UsageProvider, UsageAlertSettings>>,
) {
  const usageRoot = el("section");
  usageRoot.className = "usage-panel-root";
  const usageOptions = el("div");
  usageOptions.className = "usage-providers";
  usageOptions.setAttribute("role", "group");
  usageOptions.setAttribute("aria-label", t.usageTitle);

  const configSummaries = new Map<ApiUsageProvider, UsageProviderConfigSummary>();
  const configError = el("p", t.briefSourcesFailed);
  configError.setAttribute("role", "status");
  configError.hidden = true;
  let configRevision = 0;

  let currentView: UsageProvider | "overview" = "overview";
  let active = false;
  let fromOverview = false;
  let configState: "idle" | "ready" | "failed" = "idle";
  let pendingConfigs: Promise<void> | undefined;
  let selection = 0;
  let configRequest: AbortController | undefined;
  let sorting = false;
  let draggingProvider: UsageProvider | undefined;
  let localOrder: UsageProvider[] = normalizeUsageOrder(options.order?.current());

  function showProvider(provider: UsageProvider) {
    if (sorting) return;
    void selectUsage(provider);
    usageButtons.overview.focus();
  }
  function showOverview() {
    if (currentView !== "overview") void selectUsage("overview", currentView);
  }
  const usageButtons = {
    overview: button(t.usageOverview, showOverview),
    ...Object.fromEntries(
      usageProviders.map(provider => [provider, button(usageProviderLabel[provider], () => showProvider(provider))]),
    ),
  } as Record<UsageProvider | "overview", HTMLButtonElement>;

  const newUsageCard = (provider: UsageProvider) => createUsageCard(
    provider,
    (refresh, signal) => options.read(provider, refresh, signal),
    usageButtons[provider],
    alerts?.[provider],
    options.listClients,
    () => showProvider(provider),
    isApiUsageProvider(provider) && options.saveConfig && options.deleteConfig ? {
      getSummary: () => configSummaries.get(provider),
      save: patch => options.saveConfig!(provider, patch),
      remove: () => options.deleteConfig!(provider),
      onConfigChanged: summary => {
        if (!active) return;
        configRevision++;
        // 已提交的写入可以跨越重开。在途全量读取负责再次核对，不能用单项写入结果覆盖其他来源。
        if (pendingConfigs) return;
        configSummaries.set(provider, summary);
        syncControls();
        if (active && currentView === "overview") void showCards(false);
      },
    } : undefined,
  );

  const usageCards = Object.fromEntries(
    usageProviders.map(provider => [provider, newUsageCard(provider)]),
  ) as Record<UsageProvider, ReturnType<typeof createUsageCard>>;

  const sortToggle = button(t.usageSort, () => {
    sorting = !sorting;
    syncControls();
  });
  sortToggle.className = "usage-sort-toggle";
  sortToggle.setAttribute("aria-label", t.usageSortLabel);
  sortToggle.setAttribute("aria-pressed", "false");

  const heading = el("strong", t.usageManageAlerts);
  const addToggle = button(t.usageMoreProviders, () => setAdding(moreSection.hidden));
  addToggle.className = "usage-add-toggle";
  usageOptions.append(usageButtons.overview, heading, addToggle, sortToggle);

  // 为每张总览卡片挂载轻巧的上移/下移排序条，仅在开启「排序」时出现。
  const cardOrderControls = new Map<UsageProvider, { wrap: HTMLElement; up: HTMLButtonElement; down: HTMLButtonElement }>();
  for (const provider of usageProviders) {
    const cardRoot = usageCards[provider].root;
    const name = usageProviderLabel[provider];
    const wrap = el("div");
    wrap.className = "usage-card-order";
    wrap.hidden = true;
    const up = button("↑", () => move(provider, "up"));
    up.className = "usage-card-order-btn";
    up.setAttribute("aria-label", t.usageMoveUp(name));
    const down = button("↓", () => move(provider, "down"));
    down.className = "usage-card-order-btn";
    down.setAttribute("aria-label", t.usageMoveDown(name));
    wrap.append(up, down);
    cardRoot.append(wrap);
    cardOrderControls.set(provider, { wrap, up, down });

    cardRoot.addEventListener("dragstart", event => {
      if (!sorting || currentView !== "overview") { event.preventDefault(); return; }
      draggingProvider = provider;
      cardRoot.dataset.dragging = "true";
      event.dataTransfer?.setData("text/plain", provider);
    });
    cardRoot.addEventListener("dragover", event => {
      if (!sorting || currentView !== "overview" || !draggingProvider || draggingProvider === provider) return;
      event.preventDefault();
      cardRoot.dataset.dropTarget = "true";
    });
    cardRoot.addEventListener("dragleave", () => { delete cardRoot.dataset.dropTarget; });
    cardRoot.addEventListener("drop", event => {
      delete cardRoot.dataset.dropTarget;
      if (!sorting || currentView !== "overview" || !draggingProvider || draggingProvider === provider) return;
      event.preventDefault();
      const next = reorderUsageProvider(currentOrder(), draggingProvider, provider);
      draggingProvider = undefined;
      applyOrder(next, true);
    });
    cardRoot.addEventListener("dragend", () => {
      draggingProvider = undefined;
      delete cardRoot.dataset.dragging;
      for (const item of Object.values(usageCards)) delete item.root.dataset.dropTarget;
    });
  }

  // 首屏留给已启用来源。展开时仅显示选项，选择来源后才进入配置。
  const moreSection = el("div");
  moreSection.className = "usage-more-providers";
  moreSection.id = "usage-more-providers";
  moreSection.hidden = true;
  addToggle.setAttribute("aria-controls", moreSection.id);
  function setAdding(open: boolean) {
    moreSection.hidden = !open || addToggle.hidden;
    addToggle.setAttribute("aria-expanded", String(!moreSection.hidden));
  }
  const moreButtons = new Map<ApiUsageProvider, HTMLButtonElement>();
  for (const provider of apiUsageProviders) {
    const chip = button(`+ ${usageProviderLabel[provider]}`, () => {
      void selectUsage(provider).then(() => {
        if (currentView === provider) usageCards[provider].openConfig();
      });
    });
    moreButtons.set(provider, chip);
    moreSection.append(chip);
  }

  const cardsWrap = el("div");
  cardsWrap.className = "usage-cards-stack";
  const usageHint = el("small", t.usageAlertsHint);
  usageHint.className = "usage-overview-hint";

  usageRoot.append(usageOptions, configError, moreSection, cardsWrap);
  if (alerts) usageRoot.append(usageHint);

  function currentOrder(): UsageProvider[] {
    localOrder = normalizeUsageOrder(options.order ? options.order.current() : localOrder);
    return localOrder;
  }

  function overviewProviders(): UsageProvider[] {
    const activeSet = new Set<UsageProvider>([
      ...localUsageProviders,
      ...apiUsageProviders.filter(provider => configSummaries.get(provider)?.configured),
    ]);
    return currentOrder().filter(provider => activeSet.has(provider));
  }

  function applyOrder(next: readonly UsageProvider[], persist = false): void {
    const normalized = normalizeUsageOrder(next);
    localOrder = normalized;
    if (persist) options.order?.setOrder(normalized);

    const desiredCards = normalized.map(provider => usageCards[provider].root);
    const currentCards = Array.from(cardsWrap.children);
    if (currentCards.length !== desiredCards.length || currentCards.some((node, i) => node !== desiredCards[i])) {
      cardsWrap.replaceChildren(...desiredCards);
    }

    syncControls();
  }

  function syncControls(): void {
    const visible = currentView === "overview" ? overviewProviders() : [];
    const canSort = currentView === "overview" && visible.length > 1;
    sortToggle.hidden = !canSort;
    if (!canSort && sorting) sorting = false;
    syncAddOptions();
    usageRoot.dataset.usageSorting = String(sorting);
    sortToggle.setAttribute("aria-pressed", String(sorting));
    sortToggle.textContent = sorting ? t.usageSortDone : t.usageSort;
    for (const provider of usageProviders) {
      const ctrl = cardOrderControls.get(provider)!;
      const idx = visible.indexOf(provider);
      usageButtons[provider].disabled = sorting;
      ctrl.wrap.hidden = !sorting || idx < 0;
      ctrl.up.disabled = idx <= 0;
      ctrl.down.disabled = idx < 0 || idx >= visible.length - 1;
      usageCards[provider].root.draggable = sorting && idx >= 0;
    }
  }

  function move(provider: UsageProvider, direction: "up" | "down"): void {
    const next = moveUsageProvider(currentOrder(), provider, direction, overviewProviders());
    applyOrder(next, true);
    const controls = cardOrderControls.get(provider)!;
    const hold = controls[direction];
    (hold.disabled ? controls[direction === "up" ? "down" : "up"] : hold).focus();
  }

  function syncAddOptions(): void {
    let hasUnconfigured = false;
    for (const provider of apiUsageProviders) {
      const show = configSummaries.get(provider)?.configured === false;
      moreButtons.get(provider)!.hidden = !show;
      if (show) hasUnconfigured = true;
    }
    configError.hidden = currentView !== "overview" || !active || configState !== "failed";
    addToggle.hidden = !active || sorting || currentView !== "overview" || !options.saveConfig || !hasUnconfigured;
    setAdding(!moreSection.hidden);
  }

  function loadConfigs(): Promise<void> {
    configRequest?.abort();
    configRequest = new AbortController();
    const pending = readConfigs(configRequest.signal).finally(() => {
      if (pendingConfigs === pending) pendingConfigs = undefined;
    });
    pendingConfigs = pending;
    return pending;
  }

  async function readConfigs(signal: AbortSignal): Promise<void> {
    if (!options.listConfigs) return;
    const revision = configRevision;
    try {
      const list = await options.listConfigs(signal);
      if (signal.aborted) return;
      if (revision !== configRevision) return readConfigs(signal);
      for (const provider of apiUsageProviders) {
        const item = list.find(entry => entry.provider === provider) ?? { provider, configured: false };
        const previous = configSummaries.get(provider);
        // 仍在同一来源也可能已经换了账号。先作废旧读数，再按当前视图加载。
        if (!previous || previous.configured !== item.configured || previous.updatedAt !== item.updatedAt) {
          usageCards[item.provider].hide();
        }
        configSummaries.set(item.provider, item);
      }
      configState = "ready";
    } catch {
      if (signal.aborted) return;
      if (revision !== configRevision) return readConfigs(signal);
      // 读取失败时旧账号可能已被移除，只保留本机来源。
      configState = "failed";
      configSummaries.clear();
      for (const provider of apiUsageProviders) usageCards[provider].hide();
    }
    syncControls();
  }

  async function selectUsage(provider: UsageProvider | "overview", refocus?: UsageProvider): Promise<void> {
    const current = ++selection;
    if (!active || currentView === "overview") fromOverview = active && currentView === "overview";
    active = true;
    options.onView(provider);
    options.resetScroll();
    currentView = provider;
    if (provider !== "overview") sorting = false;
    usageRoot.dataset.usageView = provider;
    usageHint.hidden = provider !== "overview";
    heading.hidden = provider !== "overview" || !alerts;
    usageButtons.overview.hidden = provider === "overview";
    for (const [source, control] of Object.entries(usageButtons)) {
      control.setAttribute("aria-pressed", String(source === provider));
    }
    applyOrder(currentOrder());
    if ((configState !== "ready" || pendingConfigs) && (provider === "overview" || isApiUsageProvider(provider))) {
      await (pendingConfigs ?? loadConfigs());
      if (current !== selection) return;
    } else {
      syncControls();
    }
    const reading = showCards(false);
    if (refocus) {
      if (isApiUsageProvider(refocus) && configSummaries.get(refocus)?.configured === false) {
        setAdding(true);
        moreButtons.get(refocus)?.focus();
      } else if (usageCards[refocus].root.hidden) {
        sortToggle.focus();
      } else usageButtons[refocus].focus();
    }
    await reading;
  }

  async function showCards(forceRefresh: boolean): Promise<void> {
    const visibleSet = new Set<UsageProvider>(
      currentView === "overview" ? overviewProviders() : [currentView],
    );
    await Promise.all(usageProviders.map(source => {
      if (visibleSet.has(source)) return usageCards[source].show(currentView === "overview", forceRefresh);
      usageCards[source].hide();
      return Promise.resolve();
    }));
  }

  applyOrder(localOrder);
  return {
    root: usageRoot,
    select: selectUsage,
    back() {
      if (!moreSection.hidden) {
        setAdding(false);
        addToggle.focus();
        return true;
      }
      if (!active || currentView === "overview" || !fromOverview) return false;
      showOverview();
      return true;
    },
    syncOrder() {
      applyOrder(currentOrder());
    },
    hide() {
      active = false;
      selection++;
      configRequest?.abort();
      pendingConfigs = undefined;
      configState = "idle";
      configSummaries.clear();
      configError.hidden = true;
      sorting = false;
      draggingProvider = undefined;
      for (const card of Object.values(usageCards)) card.hide();
      syncControls();
    },
    refresh() {
      const current = ++selection;
      void loadConfigs().then(() => {
        if (current !== selection) return;
        return showCards(true);
      });
    },
  };
}
