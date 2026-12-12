import { assistantText } from "./assistant-text.js";
import { uiText } from "./ui-text.js";
import { isTauriRuntime } from "./window-drag.js";

export function createPanelElements() {
  const panel = document.createElement("section");
  panel.className = "settings-panel";
  panel.id = "pet-settings";
  panel.setAttribute("aria-label", assistantText.appearanceTitle);
  panel.hidden = true;
  const runtimeInfo = document.createElement("details");
  const runtimeSectionLabel = document.createElement("summary");
  runtimeSectionLabel.textContent = uiText.runtimeSection;
  const runtimeStateLine = document.createElement("div");
  runtimeStateLine.className = "runtime-line";
  runtimeStateLine.textContent = uiText.runtimeConnecting;
  const runtimeLimitsLine = document.createElement("div");
  runtimeLimitsLine.className = "runtime-line";
  const runtimeDndLine = document.createElement("div");
  runtimeDndLine.className = "runtime-line";
  runtimeInfo.append(runtimeSectionLabel, runtimeStateLine, runtimeLimitsLine, runtimeDndLine);
  runtimeInfo.hidden = !isTauriRuntime();

  const assistantHost = document.createElement("section");
  assistantHost.className = "assistant-panel";
  assistantHost.id = "watchdog-panel";
  assistantHost.hidden = true;
  assistantHost.setAttribute("aria-label", assistantText.title);
  return { panel, assistantHost, runtimeInfo, runtimeStateLine, runtimeLimitsLine, runtimeDndLine };
}

/** 只登记可见的实体控件。头像之间、开关与桌宠之间都保留穿透。 */
export function assistantRegions(host: HTMLElement): HTMLElement[] {
  if (host.hidden) return [];
  const selector = host.dataset.compact === "true"
    ? ".assistant-drawer > nav, .panel-close, .panel-reload, .assistant-notice:not(:empty), " +
      ".wardrobe-choices button, .preference-row, .murmur-snooze, .murmur-preference p:not(:empty), " +
      ".motion-tabs, .motion-choices:not([hidden]) button"
    : ".assistant-drawer > nav, .assistant-paper";
  return Array.from(host.querySelectorAll<HTMLElement>(selector)).filter(el => el.getClientRects().length > 0);
}
