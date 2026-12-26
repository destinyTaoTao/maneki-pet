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

/** 同一时刻只存在一个二级菜单命中区，透明圆角外继续穿透。 */
export function assistantRegions(host: HTMLElement): HTMLElement[] {
  if (host.hidden) return [];
  return Array.from(host.querySelectorAll<HTMLElement>(".assistant-paper")).filter(el => el.getClientRects().length > 0);
}
