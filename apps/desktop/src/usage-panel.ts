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

interface UsagePanelOptions {
  read(provider: UsageProvider, refresh: boolean): Promise<AgentUsageView>;
  listClients(): Promise<PairedClient[]>;
  listConfigs?(): Promise<UsageProviderConfigSummary[]>;
  saveConfig?(provider: ApiUsageProvider, patch: { apiKey?: string; region?: UsageRegion; targetBalance?: number | null }): Promise<UsageProviderConfigSummary>;
  deleteConfig?(provider: ApiUsageProvider): Promise<UsageProviderConfigSummary>;
  returnToBoard(): void;
  resetScroll(): void;
}

/** 总览与明细共用每个来源的读数、过期计时器和提醒开关。 */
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
  for (const provider of apiUsageProviders) {
    configSummaries.set(provider, { provider, configured: false });
  }

  let currentView: UsageProvider | "overview" = "overview";
  let configsLoaded = false;

  const newUsageCard = (provider: UsageProvider) => createUsageCard(
    provider,
    refresh => options.read(provider, refresh),
    alerts?.[provider],
    options.listClients,
    () => {
      void selectUsage(provider);
      usageButtons[provider].focus();
    },
    isApiUsageProvider(provider) && options.saveConfig && options.deleteConfig ? {
      getSummary: () => configSummaries.get(provider),
      save: patch => options.saveConfig!(provider, patch),
      remove: () => options.deleteConfig!(provider),
      onConfigChanged: summary => {
        configSummaries.set(provider, summary);
        syncProviderChips();
      },
    } : undefined,
  );

  const usageCards = Object.fromEntries(
    usageProviders.map(provider => [provider, newUsageCard(provider)]),
  ) as Record<UsageProvider, ReturnType<typeof createUsageCard>>;

  const usageButtons = {
    overview: button(t.usageOverview, () => void selectUsage("overview")),
    ...Object.fromEntries(
      usageProviders.map(provider => [provider, button(usageProviderLabel[provider], () => void selectUsage(provider))]),
    ),
  } as Record<UsageProvider | "overview", HTMLButtonElement>;

  usageOptions.append(...Object.values(usageButtons));

  // 总览底部提供「添加更多平台」芯片条，不把未配置的 API 平台堆满首屏。
  const moreSection = el("section");
  moreSection.className = "usage-more-providers";
  const moreTitle = el("small", t.usageMoreProviders);
  const moreChips = el("div");
  moreChips.className = "usage-more-chips";
  const moreButtons = new Map<ApiUsageProvider, HTMLButtonElement>();
  for (const provider of apiUsageProviders) {
    const chip = button(`+ ${usageProviderLabel[provider]}`, () => {
      void selectUsage(provider).then(() => {
        if (currentView === provider) usageCards[provider].openConfig();
      });
    });
    moreButtons.set(provider, chip);
    moreChips.append(chip);
  }
  moreSection.append(moreTitle, moreChips);

  usageRoot.append(usageOptions, ...Object.values(usageCards).map(card => card.root), moreSection);
  const usageHint = el("small", t.usageAlertsHint);
  usageHint.className = "usage-overview-hint";
  if (alerts) usageRoot.append(usageHint);
  usageRoot.append(button(t.usageBack, options.returnToBoard));

  function syncProviderChips(): void {
    let hasUnconfigured = false;
    for (const provider of apiUsageProviders) {
      const configured = Boolean(configSummaries.get(provider)?.configured);
      usageButtons[provider].hidden = !configured && currentView !== provider;
      moreButtons.get(provider)!.hidden = configured;
      if (!configured) hasUnconfigured = true;
    }
    moreSection.hidden = currentView !== "overview" || !options.saveConfig || !hasUnconfigured;
  }

  async function loadConfigs(): Promise<void> {
    if (!options.listConfigs) return;
    try {
      const list = await options.listConfigs();
      for (const item of list) configSummaries.set(item.provider, item);
      configsLoaded = true;
    } catch {
      // 旧版 Runtime 无 /usage/providers 时仅保留本机 CLI 平台，不阻断用量查看。
    }
    syncProviderChips();
  }

  function overviewProviders(): UsageProvider[] {
    const activeApi = apiUsageProviders.filter(provider => configSummaries.get(provider)?.configured);
    return [...localUsageProviders, ...activeApi];
  }

  async function selectUsage(provider: UsageProvider | "overview"): Promise<void> {
    options.resetScroll();
    currentView = provider;
    usageRoot.dataset.usageView = provider;
    usageHint.hidden = provider !== "overview";
    for (const [source, control] of Object.entries(usageButtons)) {
      control.setAttribute("aria-pressed", String(source === provider));
    }
    if (!configsLoaded && (provider === "overview" || isApiUsageProvider(provider))) {
      await loadConfigs();
    } else {
      syncProviderChips();
    }
    const visibleSet = new Set<UsageProvider>(
      provider === "overview" ? overviewProviders() : [provider],
    );
    await Promise.all(usageProviders.map(source => {
      if (visibleSet.has(source)) return usageCards[source].show(provider === "overview");
      usageCards[source].hide();
      return Promise.resolve();
    }));
  }

  syncProviderChips();
  return {
    root: usageRoot,
    select: selectUsage,
    hide() {
      configsLoaded = false;
      for (const card of Object.values(usageCards)) card.hide();
    },
    refresh() {
      void loadConfigs().then(() => {
        for (const card of Object.values(usageCards)) if (!card.root.hidden) void card.refresh();
      });
    },
  };
}
