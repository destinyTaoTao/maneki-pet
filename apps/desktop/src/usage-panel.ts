import { observationHostLabel, type AgentUsageView } from "@maneki-pet/core";
import type { PairedClient } from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { button, el } from "./panel-elements.js";
import type { UsageProvider } from "./usage-alerts.js";
import { createUsageCard, type UsageAlertSettings } from "./usage-card.js";

interface UsagePanelOptions {
  read(provider: UsageProvider, refresh: boolean): Promise<AgentUsageView>;
  listClients(): Promise<PairedClient[]>;
  returnToBoard(): void;
  resetScroll(): void;
}

/** 总览与明细共用每个来源的读数、过期计时器和提醒开关。 */
export function createUsagePanel(options: UsagePanelOptions, alerts?: Record<UsageProvider, UsageAlertSettings>) {
  const usageRoot = el("section");
  const usageOptions = el("div");
  usageOptions.className = "usage-providers";
  usageOptions.setAttribute("role", "group");
  usageOptions.setAttribute("aria-label", t.usageTitle);
  const newUsageCard = (provider: UsageProvider) => createUsageCard(
    provider, refresh => options.read(provider, refresh), alerts?.[provider], options.listClients,
    () => {
      void selectUsage("claude-code");
      usageButtons["claude-code"].focus();
    },
  );
  const usageCards = { codex: newUsageCard("codex"), "claude-code": newUsageCard("claude-code") };
  const usageButtons = {
    overview: button(t.usageOverview, () => void selectUsage("overview")),
    codex: button(observationHostLabel.codex, () => void selectUsage("codex")),
    "claude-code": button(observationHostLabel["claude-code"], () => void selectUsage("claude-code")),
  };
  usageOptions.append(...Object.values(usageButtons));
  usageRoot.append(usageOptions, ...Object.values(usageCards).map(card => card.root));
  const usageHint = el("small", t.usageAlertsHint);
  usageHint.className = "usage-overview-hint";
  if (alerts) usageRoot.append(usageHint);
  usageRoot.append(button(t.usageBack, options.returnToBoard));

  async function selectUsage(provider: UsageProvider | "overview"): Promise<void> {
    options.resetScroll();
    usageRoot.dataset.usageView = provider;
    usageHint.hidden = provider !== "overview";
    for (const [source, control] of Object.entries(usageButtons)) {
      control.setAttribute("aria-pressed", String(source === provider));
    }
    await Promise.all(Object.entries(usageCards).map(([source, card]) => {
      if (provider === "overview" || source === provider) return card.show(provider === "overview");
      return card.hide();
    }));
  }

  return {
    root: usageRoot,
    select: selectUsage,
    hide() {
      for (const card of Object.values(usageCards)) card.hide();
    },
    refresh() {
      for (const card of Object.values(usageCards)) if (!card.root.hidden) void card.refresh();
    },
  };
}
