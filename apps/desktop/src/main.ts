import { CompanionPowerGuard } from "./companion-power.js";
import {
  observationHostLabel,
  observationHosts,
  type ObservationHost,
  petStates,
  type PetState,
  type ValidatedPetPack,
} from "@maneki-pet/core";

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { createAssistantPanel, type AssistantTarget } from "./assistant-panel.js";
import { bindPopupDismiss, createLayoutController } from "./assistant-layout.js";
import { createMotionPicker } from "./pet-motion.js";
import { createPetWardrobe, petPortrait, petVariantForPack, preferredPackOrder } from "./pet-wardrobe.js";
import { assistantText } from "./assistant-text.js";
import { AssistantClientError, assistantToken, readUsage } from "./assistant-client.js";
import { UsageAlerts, type UsageProvider } from "./usage-alerts.js";
import { PetPlayer } from "./player.js";
import { MusicDance } from "./music-dance.js";
import { CompanionClient } from "./companion-client.js";
import { bindCompanionInputFocus, canAnimateBubble, companionDisplayState, CompanionPresence } from "./companion-presence.js";
import { canReturnToCodex, isCodexSession, waitingTarget, type SessionTarget } from "./session-return.js";
import { createSessionOverview } from "./session-overview.js";
import { WaitingNotices } from "./waiting-notices.js";
import { CompanionBubble } from "./companion-bubble.js";
import { loadPack } from "./pack-assets.js";
import { attachWindowDrag, isTauriRuntime } from "./window-drag.js";
import { attachPetInteraction, type PetInteraction } from "./pet-interaction.js";
import * as runtimeClient from "./runtime-client.js";
import { uiText } from "./ui-text.js";
import "./style.css";

const app = document.querySelector<HTMLDivElement>("#app");
if (!app) throw new Error("App root missing");

const petButton = document.createElement("button");
petButton.className = "pet-button";
petButton.type = "button";
petButton.setAttribute("aria-description", uiText.petMenuHint);
petButton.setAttribute("aria-keyshortcuts", "Shift+F10");
petButton.setAttribute("aria-label", uiText.petAction);
const playerRoot = document.createElement("div");
playerRoot.className = "player-root";
let savedPack: string | null = null;
try { savedPack = localStorage.getItem("maneki.selectedPack"); } catch { /* 使用默认形象。 */ }
const packOrder = preferredPackOrder(savedPack);
const placeholder = document.createElement("img");
placeholder.className = "pet-media";
placeholder.src = petPortrait(packOrder[0]!);
placeholder.alt = "";
placeholder.draggable = false;
playerRoot.append(placeholder);
petButton.append(playerRoot);

const status = document.createElement("div");
status.className = "status-bubble";
status.setAttribute("role", "status");
status.textContent = uiText.loading;

const panel = document.createElement("section");
panel.className = "settings-panel";
panel.id = "pet-settings";
panel.setAttribute("aria-label", assistantText.appearanceTitle);
panel.hidden = true;
let selectedPack: string | undefined;
const wardrobe = createPetWardrobe((id) => {
  if (id !== selectedPack) applyPack(id);
  if (!reducedMotion.matches) player.respondToTap();
  try { localStorage.setItem("maneki.selectedPack", id); } catch { /* 仅在本次生效。 */ }
});
const motion = createMotionPicker(
  state => player.setState(state),
  () => player.setState(latestExpression),
  id => player.playAction(id),
);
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
panel.append(motion.root);
app.append(status, petButton, panel);
const assistantHost=document.createElement("section");
assistantHost.className="assistant-panel";
assistantHost.id="watchdog-panel";
assistantHost.hidden=true;
assistantHost.setAttribute("aria-label",assistantText.title);
app.append(assistantHost);
const quickMenu=document.createElement("aside");
quickMenu.id = "pet-quick-menu";
petButton.setAttribute("aria-controls", quickMenu.id);
petButton.setAttribute("aria-expanded", "false");
quickMenu.className="pet-quick-menu";
quickMenu.hidden=true;
quickMenu.setAttribute("aria-label",uiText.quickSettings);
const quickDndLabel=document.createElement("label");
quickDndLabel.className="quick-dnd";
quickDndLabel.append(document.createTextNode(uiText.dndLabel));
const quickDnd=document.createElement("input");
quickDnd.type="checkbox";
quickDnd.className="quick-switch";
quickDnd.disabled=true;
quickDndLabel.append(quickDnd);
const quickWatch=Object.assign(document.createElement("button"),{type:"button",textContent:assistantText.sessions});
quickWatch.className = "quick-watch";
const quickAll=Object.assign(document.createElement("button"),{type:"button",textContent:uiText.quickAll,className:"quick-all"});
const quickCommand = Object.assign(document.createElement("button"), { type: "button", textContent: uiText.quickCommand });
const quickUsage = Object.assign(document.createElement("button"), { type: "button", textContent: assistantText.viewUsage });
quickMenu.append(quickCommand,quickWatch,quickUsage,quickDndLabel,quickAll);
app.append(quickMenu);
let runtimeToken: string | undefined;
let runtimeDnd: boolean | undefined;
let changingQuickDnd = false;

let latestExpression: PetState = "idle";
let companionClient:CompanionClient|undefined;
let companionPresence:CompanionPresence|undefined;
let companionBubble:CompanionBubble|undefined;
let nativeVisible=false;
let windowShown = true;
let interaction: PetInteraction | undefined;
let visibilityGeneration=0;
let resyncRuntime: (() => void) | undefined;
let usageExpressionReady = false;
let companionIdle = false;
function createUsageAlerts(provider: UsageProvider): UsageAlerts {
  return new UsageAlerts(provider, {
    storage: localStorage,
    read: async () => readUsage(await assistantToken(false), provider, true),
    show: notice => {
      const id = crypto.randomUUID();
      return companionBubble?.showUsage(id, notice, target => {
        companionBubble?.dismiss(id);
        const view = target === "overview" ? "usage" : target === "codex" ? "codex-usage" : "claude-usage";
        void openAssistant(view).catch(() => showBubble(uiText.runtimeUnavailable));
      }) ?? false;
    },
    hide: () => companionBubble?.dropUsage(provider),
  });
}
const usageAlerts = isTauriRuntime() ? {
  codex: createUsageAlerts("codex"),
  "claude-code": createUsageAlerts("claude-code"),
} : undefined;
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
const music = isTauriRuntime() ? new MusicDance({
  storage: localStorage,
  playing: () => invoke<boolean>("music_playing"),
  canDance: () => status.dataset.visible !== "true" && player.canDance(),
  dance: () => player.dance(),
  stop: () => player.stopDance(),
}) : undefined;

function setUsageAlertAvailability(available: boolean): void {
  if (!usageAlerts) return;
  for (const alerts of Object.values(usageAlerts)) alerts.setAvailable(available);
}

function syncProactiveAvailability(): void {
  syncOverviewEntry();
  const presence = companionPresence?.snapshot();
  const synchronized = usageExpressionReady && runtimeDnd === false;
  const ready = Boolean(presence?.visible && !presence.busyReasons.length && synchronized);
  // 额度气泡只暂停轻陪伴，避免把正在显示的告急提示一起撤下。
  const idle = synchronized && latestExpression === "idle" && !companionBubble?.showingUsage;
  if (companionIdle !== idle) {
    companionIdle = idle;
    if (presence) companionClient?.setDisplayState(companionDisplayState(presence, idle));
  }
  if (!canAnimateBubble(presence, idle, reducedMotion.matches)) player.stopBubbleAction();
  setUsageAlertAvailability(ready && latestExpression !== "waiting_input");
  const mayMove = ready && idle && !reducedMotion.matches && status.dataset.visible !== "true";
  player.setIdleAvailable(mayMove);
  music?.setAvailable(mayMove);
}
function syncMotionPreference(): void {
  player.setReducedMotion(reducedMotion.matches);
  syncProactiveAvailability();
}
reducedMotion.addEventListener("change", syncMotionPreference);

const companionPower = new CompanionPowerGuard(
  () => invoke<number>("companion_power_generation"),
  () => companionPresence?.resume(),
);
async function refreshCompanionVisibility():Promise<boolean> {
  const generation=++visibilityGeneration;
  let windowVisible: boolean | undefined;
  let visible = false;
  try {
    visible = !document.hidden && (!isTauriRuntime() || await companionPower.checkVisible(async () => {
      windowVisible = await invoke<boolean>("companion_window_visible");
      return windowVisible;
    }, () => !document.hidden));
  } catch { /* 原生探测失败时暂停主动打扰，但不让桌宠消失。 */ }
  if (generation !== visibilityGeneration) return false;
  // 电源代数只控制主动打扰。探测异常时仍允许可见页面恢复渲染。
  windowShown = windowVisible !== false;
  player.setVisible(!document.hidden && windowShown);
  interaction?.setWindowVisible(windowShown);
  if (!visible && nativeVisible) clearTransientSessions();
  if (visible && !nativeVisible) resyncRuntime?.();
  nativeVisible = visible;
  companionPresence?.setVisible(visible);
  return visible;
}
let openingPanels = 0;
function syncPanelBusy(): void {
  companionPresence?.setBusy("panel", openingPanels > 0 || !quickMenu.hidden || !assistantHost.hidden || !overview.root.hidden);
  syncOverviewEntry();
}
const setQuickOpen = (open: boolean): void => {
  quickMenu.hidden = !open;
  if (open) overview.close();
  syncPanelBusy();
  petButton.setAttribute("aria-expanded", String(open));
  if (open) quickCommand.focus();
};
let navigation = 0;
const layout = createLayoutController(
  async target => {
    if (isTauriRuntime()) await invoke("assistant_view", { open: target !== "closed", compact: target === "compact" });
  },
  target => {
    if (target !== "closed") closeAssistant();
    showBubble(uiText.interactionUnavailable);
  },
);
function closeAssistant(): void {
  navigation++;
  assistantPanel.close();
  setQuickOpen(false);
  app!.dataset.assistantOpen="false";
  for(const node of [status,petButton,panel])node.inert=false;
  petButton.focus();
  layout.request("closed");
}
const assistantPanel = createAssistantPanel(assistantHost, closeAssistant, showBubble, panel, {
  say: sayCompanion,
  onReady: ready => {
    void companionClient?.connected(ready);
    void overview.refresh();
  },
  onDisconnected: () => {
    overview.close();
    companionClient?.disconnected();
  },
  onEvent:(event)=>{
    if (event.kind === "assistant.observations_changed") {
      motion.stop();
      void overview.refresh();
    }
    if(event.kind==="assistant.companion")void refreshCompanionVisibility().then(visible=>{if(visible)companionClient?.onEvent(event);});
    else companionClient?.onEvent(event);
  },
}, runtimeInfo, usageAlerts, music, {
  wardrobe: wardrobe.root,
  stopPreview: motion.stop,
  onLayout: compact => layout.request(compact ? "compact" : "panel"),
});
const overview = createSessionOverview({
  read: assistantPanel.readSessions,
  canReturn: () => codexLinksAvailable,
  openBoard: () => void openAssistant().catch(() => showBubble(uiText.runtimeUnavailable)),
  locate: target => void locateSession(target),
  presented: targets => waitingNotices.presented(targets),
  onToggle: () => { navigation++; syncPanelBusy(); },
  focusPet: () => petButton.focus({ preventScroll: true }),
});
app.append(overview.entry, overview.root);

function syncOverviewEntry(): void {
  const state = usageExpressionReady && nativeVisible ? latestExpression : undefined;
  const free = !openingPanels && quickMenu.hidden && assistantHost.hidden && status.dataset.visible !== "true";
  overview.setEntry(state, free);
  if (!overview.root.hidden && (!state || !["thinking", "working", "waiting_input"].includes(state))) {
    const focused = overview.root.contains(document.activeElement);
    overview.close();
    if (focused && nativeVisible && document.hasFocus()) petButton.focus({ preventScroll: true });
  }
}
function clearTransientSessions(): void {
  navigation++;
  overview.close();
  waitingNotices.clear();
  motion.stop();
}

async function openAssistant(target: AssistantTarget = "sessions", waiting?: SessionTarget, message?: string): Promise<void> {
  // 切换窗口期间维持占用，否则会在菜单收起与面板出现之间消耗待答通知。
  navigation++;
  openingPanels++;
  overview.close();
  setQuickOpen(false);
  try {
    app!.dataset.assistantOpen = "true";
    // 面板会抑制主动气泡，用户点播的手动气泡仍可关闭。
    status.inert = status.dataset.interactive !== "true";
    if (runtimeToken) void refreshRuntimePanel(runtimeToken);
    // open 同步显示面板，数据加载慢时也允许用户随时收起。
    return assistantPanel.open(target, waiting, message);
  } finally {
    openingPanels--;
    syncPanelBusy();
  }
}
quickDnd.addEventListener("change",()=>{
  const enabled=quickDnd.checked;
  if(!runtimeToken){quickDnd.checked=!enabled;return;}
  const token=runtimeToken;
  changingQuickDnd = true;
  quickDnd.disabled=true;
  void (async()=>{
    try{
      const confirmed = await runtimeClient.setDnd(token, enabled);
      if (runtimeDnd !== undefined && runtimeDnd !== confirmed) {
        setRuntimeDnd(confirmed);
        await runtimeClient.syncRuntimeDnd(confirmed).catch(() => { runtimeStateLine.textContent = uiText.dndSyncFailure; });
      }
    }catch{
      quickDnd.checked = runtimeDnd ?? !enabled;
      showBubble(uiText.dndSyncFailure);
    } finally {
      changingQuickDnd = false;
      quickDnd.disabled = runtimeDnd === undefined;
    }
  })();
});
quickCommand.addEventListener("click", () => void openAssistant("command").catch(() => showBubble(uiText.runtimeUnavailable)));
quickWatch.addEventListener("click",()=>void openAssistant().catch(()=>showBubble(uiText.runtimeUnavailable)));
quickUsage.addEventListener("click", () => void openAssistant("usage").catch(() => showBubble(uiText.runtimeUnavailable)));
quickAll.addEventListener("click",()=>void openAssistant("settings").catch(()=>showBubble(uiText.runtimeUnavailable)));
document.addEventListener("pointerdown",(event)=>{
  if(quickMenu.hidden||!(event.target instanceof Node))return;
  if(!quickMenu.contains(event.target)&&!petButton.contains(event.target))setQuickOpen(false);
});
window.addEventListener("pagehide",()=>assistantPanel.dispose(),{once:true});
if(isTauriRuntime()){
  void listen("maneki://assistant-open",()=>void openAssistant().catch(()=>showBubble(uiText.runtimeUnavailable)));
  void invoke<boolean>("assistant_entry").then(open=>{if(open)void openAssistant().catch(()=>showBubble(uiText.runtimeUnavailable));});
}

// 媒体提示与真实会话共用一个位置。通知接管后，旧的加载回调和计时器均不得清空它。
let mediaTimer: number | undefined;
function clearMediaStatus(): void {
  window.clearTimeout(mediaTimer);
  delete status.dataset.mediaStatus;
}
function showMediaStatus(text: string, transient = false): void {
  if (status.dataset.visible === "true" && !status.dataset.mediaStatus) return;
  clearMediaStatus();
  status.dataset.mediaStatus = transient ? "temporary" : "unavailable";
  status.textContent = text;
  status.dataset.visible = "true";
  if (transient) mediaTimer = window.setTimeout(() => {
    if (status.dataset.mediaStatus !== "temporary") return;
    clearMediaStatus();
    status.dataset.visible = "false";
    syncProactiveAvailability();
  }, 4000);
  syncProactiveAvailability();
}
const player = new PetPlayer(playerRoot,
  () => showMediaStatus(uiText.playbackFallback),
  () => showMediaStatus(uiText.playbackRestricted),
  () => {
    if (status.dataset.mediaStatus === "unavailable") showMediaStatus(uiText.playbackRecovered, true);
  },
);
player.setReducedMotion(reducedMotion.matches);
if (document.hidden) player.setVisible(false);
window.addEventListener("pagehide", () => { motion.stop(false); clearMediaStatus(); player.dispose(); }, { once: true });
companionBubble=new CompanionBubble({
  render:(value)=>{
    clearMediaStatus();
    // 第二个来源加入时保留当前按钮，键盘焦点和按下中的点击都能进入总览。
    if (value?.openUsage) {
      const action = status.querySelector<HTMLButtonElement>(".usage-action");
      const message = status.querySelector("span");
      if (action && message) {
        message.textContent = value.text;
        action.onclick = value.openUsage;
        return;
      }
    }
    const actionHadFocus = status.contains(document.activeElement) && !!status.querySelector(".waiting-action, .usage-action");
    status.replaceChildren();
    if (actionHadFocus && assistantHost.hidden) petButton.focus({ preventScroll: true });
    queueMicrotask(syncWaitingReading);
    status.dataset.visible=value?"true":"false";status.inert=!assistantHost.hidden&&!value?.utterance;
    companionPresence?.setBusy("important",value?.mode==="important" || value?.mode==="external");
    syncProactiveAvailability();
    if (!value) queueMicrotask(() => waitingNotices.resumePending());
    if(!value){delete status.dataset.interactive;return;}
    const text=document.createElement("span");text.textContent=value.text;status.append(text);
    if (value.waiting) {
      status.dataset.interactive = "true";
      const action = document.createElement("button");
      action.type = "button";
      action.className = "waiting-action";
      const source = document.createElement("small");
      source.textContent = value.waiting.source;
      const question = document.createElement("strong");
      question.textContent = value.text;
      question.title = value.text;
      const label = document.createElement("span");
      label.textContent = value.waiting.label;
      action.append(source, question, label);
      action.addEventListener("click", value.waiting.activate);
      status.replaceChildren(action);
      if (value.waiting.others) {
        const others = document.createElement("button");
        others.type = "button";
        others.className = "waiting-others";
        others.textContent = value.waiting.others.label;
        others.title = uiText.overview;
        others.setAttribute("aria-controls", overview.root.id);
        others.addEventListener("click", value.waiting.others.activate);
        status.append(others);
      }
    } else if (value.openUsage) {
      status.dataset.interactive = "true";
      const action = document.createElement("button");
      action.type = "button";
      action.className = "usage-action";
      action.textContent = assistantText.viewUsage;
      action.onclick = value.openUsage;
      status.append(action);
    } else if(value.utterance){
      status.dataset.interactive="true";
      const close = document.createElement("button");
      close.type = "button";
      close.className = "bubble-close";
      close.setAttribute("aria-label", assistantText.companionClose);
      close.addEventListener("click", () => companionBubble?.dismiss(value.utteranceId));
      status.append(close);
    } else delete status.dataset.interactive;
  },
  playAction: (...choices) => {
    if (canAnimateBubble(companionPresence?.snapshot(), companionIdle, reducedMotion.matches)) {
      player.playBubbleAction(...choices);
    }
  },
  restoreLatest: () => player.stopBubbleAction(),
});
companionClient=new CompanionClient({
  call:(path,body)=>assistantPanel.companionCall(path,body),
  beforeShow:()=>refreshCompanionVisibility(),
  show:(utterance)=>nativeVisible?companionBubble!.show(utterance):false,
  reconnect:()=>assistantPanel.reconnectCompanion(),wallNow:Date.now,monoNow:()=>performance.now(),
  onDropAutomatic:()=>companionBubble?.dropAutomatic(),
  onPolicy:(policy)=>assistantPanel.setCompanionAvailability(policy.healthy?null:assistantText.companionUnavailable),
  onUnavailable:()=>assistantPanel.setCompanionAvailability(assistantText.companionUnavailable),
});
companionPresence=new CompanionPresence(state=>{
  companionClient?.setDisplayState(companionDisplayState(state, companionIdle));
  companionBubble?.setUserBusy(state.busyReasons.some(reason=>reason!=="important"));
  syncProactiveAvailability();
  if (state.visible && !state.busyReasons.length) queueMicrotask(() => waitingNotices.resumePending());
},()=>companionClient?.invalidate());
const visibilityTimer = setInterval(() => {
  companionClient?.checkClock();
  void refreshCompanionVisibility().then(visible => {
    if (visible && music) {
      syncProactiveAvailability();
      void music.check();
    }
  });
}, 2000);
document.addEventListener("visibilitychange", () => {
  if (document.hidden) {
    visibilityGeneration++;
    nativeVisible = false;
    player.setVisible(false);
    clearTransientSessions();
    companionPresence?.setVisible(false);
  }
  companionPresence?.resume();
  if (!document.hidden) void refreshCompanionVisibility();
});
window.addEventListener("pageshow",()=>{companionPresence?.resume();void refreshCompanionVisibility();});
window.addEventListener("focus", () => {
  if (!windowShown && !document.hidden) void refreshCompanionVisibility();
});
window.addEventListener("pagehide", () => {
  visibilityGeneration++;
  layout.dispose();
  clearInterval(visibilityTimer);
  reducedMotion.removeEventListener("change", syncMotionPreference);
  companionPresence?.setVisible(false);
  setUsageAlertAvailability(false);
  music?.setAvailable(false);
  companionPresence?.dispose();
  companionClient?.dispose();
  companionBubble?.dispose();
}, { once: true });
void refreshCompanionVisibility();
app.addEventListener("pointerdown",()=>companionPresence?.noteInteraction());
app.addEventListener("keydown",()=>companionPresence?.noteInteraction());
const stopCompanionInputFocus=bindCompanionInputFocus(app,document,window,value=>companionPresence?.setBusy("input",value));
window.addEventListener("pagehide",stopCompanionInputFocus,{once:true});
petButton.addEventListener("pointerdown",()=>companionPresence?.setBusy("drag",true));
for(const event of ["pointerup","pointercancel","lostpointercapture"] as const)window.addEventListener(event,()=>companionPresence?.setBusy("drag",false));
async function sayCompanion(): Promise<void> {
  if (!companionClient?.isReady()) throw new AssistantClientError("companion_display_busy");
  await refreshCompanionVisibility();
  await companionClient.say();
}
const companionSay = Object.assign(document.createElement("button"), { type: "button", textContent: assistantText.companionSay });
companionSay.addEventListener("click", () => {
  setQuickOpen(false);
  petButton.focus();
  void sayCompanion().catch(() => showFeedback(assistantText.companionUnavailable));
});
quickMenu.insertBefore(companionSay, quickDndLabel);
const packs = new Map<string, ValidatedPetPack>();
const dragHandle = isTauriRuntime() ? attachWindowDrag(petButton) : undefined;

const showQuickMenu = (): void => {
  if (!windowShown) void refreshCompanionVisibility();
  if (assistantHost.hidden && !openingPanels) setQuickOpen(true);
};
window.addEventListener("blur", () => { navigation++; });
const stopPopupDismiss = bindPopupDismiss(window, () => {
  overview.close();
  if (!quickMenu.hidden) setQuickOpen(false);
}, () => overview.initialFocusAt);
window.addEventListener("pagehide", stopPopupDismiss, { once: true });
petButton.addEventListener("keydown", (event) => {
  if (event.key === "ContextMenu" || (event.shiftKey && event.key === "F10")) {
    event.preventDefault();
    showQuickMenu();
  }
});
window.addEventListener("keydown", (event) => {
  if (event.key === "Escape" && !event.defaultPrevented && !event.isComposing && !event.repeat) {
    if (!assistantHost.hidden) {
      if (!(event.target instanceof Node) || !assistantHost.contains(event.target)) assistantPanel.backOrClose();
      return;
    }
    if (!quickMenu.hidden) {
      setQuickOpen(false);
      petButton.focus();
      return;
    }
    if (!overview.root.hidden) {
      overview.close(true);
      return;
    }
    if (status.querySelector(".waiting-action") && (status.matches(":hover") || status.contains(document.activeElement))) {
      companionBubble?.dropWaiting();
      return;
    }
    if (document.activeElement instanceof HTMLElement) document.activeElement.blur();
  }
});
if (isTauriRuntime()) {
  let pageClosed = false;
  window.addEventListener("pagehide", () => {
    pageClosed = true;
    interaction?.dispose();
    interaction = undefined;
    dragHandle?.detach();
  }, { once: true });
  void attachPetInteraction(petButton, () => {
    const regions: HTMLElement[] = [];
    if (!assistantHost.hidden) {
      const compact = assistantHost.dataset.compact === "true";
      // 只登记可见的实体控件，圆形头像之间、开关与桌宠之间保留穿透。
      const selector = compact
        ? ".assistant-drawer > nav, .panel-close, .panel-reload, .assistant-notice:not(:empty), " +
          ".wardrobe-choices button, .preference-row, .murmur-snooze, .murmur-preference p:not(:empty), " +
          ".motion-tabs, .motion-choices:not([hidden]) button"
        : ".assistant-drawer > nav, .assistant-paper";
      for (const region of assistantHost.querySelectorAll<HTMLElement>(selector)) {
        if (region.getClientRects().length) regions.push(region);
      }
    } else if (!quickMenu.hidden) {
      regions.push(...quickMenu.querySelectorAll<HTMLElement>(":scope > button, :scope > label"));
    } else if (!overview.root.hidden) {
      regions.push(overview.root);
    } else if (!overview.entry.hidden) {
      regions.push(overview.entry);
    }
    if (!status.inert && status.dataset.visible === "true" && status.dataset.interactive === "true") regions.push(status);
    return regions;
  }, showQuickMenu, () => showBubble(uiText.interactionUnavailable), nearby => player.setNearby(nearby))
    .then((bridge) => {
      if (pageClosed) { bridge.dispose(); return; }
      interaction = bridge;
      interaction.setWindowVisible(windowShown);
    })
    .catch(() => showBubble(uiText.interactionUnavailable));
}

petButton.addEventListener("contextmenu", (event) => {
  event.preventDefault();
  if (assistantHost.hidden) setQuickOpen(quickMenu.hidden);
  else if (assistantHost.dataset.compact === "true") assistantPanel.backOrClose();
  else void openAssistant("settings").catch(() => showBubble(uiText.runtimeUnavailable));
});
petButton.addEventListener("click", () => {
  if (dragHandle?.consumeRecentDrag()) return;
  setQuickOpen(false);
  if (motion.active) motion.stop();
  if (["thinking", "working", "waiting_input"].includes(latestExpression)) {
    void openAssistant().catch(() => showBubble(uiText.runtimeUnavailable));
  } else {
    player.respondToTap();
  }
});
function applyPack(id: string): void {
  const pack = packs.get(id);
  if (!pack) return;
  selectedPack = id;
  document.documentElement.dataset.petTheme = petVariantForPack(id);
  player.loadPack(pack.pack, id, pack.manifest);
  assistantPanel.setPetAppearance(id);
  wardrobe.select(id, pack.pack.name);
  motion.update(pack.pack);
}

async function start(): Promise<void> {
  try {
    const errors: unknown[] = [];
    for (const id of packOrder) {
      let pack: ValidatedPetPack;
      try { pack = await loadPack(id); }
      catch (error) { wardrobe.showError(id); errors.push(error); continue; }
      packs.set(id, pack);
      wardrobe.add(id, pack.pack.name);
      if (packs.size === 1) {
        applyPack(id);
        if (status.textContent === uiText.loading) {
          status.textContent = "";
          status.dataset.visible = "false";
        }
      }
    }
    if (packs.size === 0) {
      wardrobe.showError();
      throw errors[0] ?? new Error(uiText.loadFailure);
    }
    if (errors.length > 0) {
      const error = errors[0];
      showMediaStatus(error instanceof Error ? error.message : uiText.loadFailure, true);
    }
  } catch (error) {
    showMediaStatus(error instanceof Error ? error.message : uiText.loadFailure);
  }
}

function showFeedback(text:string):void {
  if(companionBubble){companionBubble.showFeedback(crypto.randomUUID(),text);return;}
  showBubble(text);
}
let codexLinksAvailable = false;
if (isTauriRuntime()) void canReturnToCodex().then(available => { codexLinksAvailable = available; });

async function locateSession(target?: SessionTarget): Promise<void> {
  const origin = ++navigation;
  const isCurrent = () => origin === navigation;
  let message: string | undefined;
  if (target && codexLinksAvailable && isCodexSession(target.host, target.sessionId)) {
    try {
      if (await assistantPanel.returnIfCurrent(target, isCurrent)) {
        if (isCurrent()) overview.close();
        return;
      }
    } catch {
      message = assistantText.errors.session_return_failed;
    }
  }
  if (isCurrent()) await openAssistant("sessions", target, message).catch(() => showBubble(uiText.runtimeUnavailable));
}

// 心跳恢复同一待答时不会再招手。即便最后一次通知只含一项，也要能主动查看最新会话。
const overviewLabel = (count: number) => count > 1 ? uiText.otherWaiting(count - 1) : uiText.overview;
const waitingNotices = new WaitingNotices((event, count) => {
  if (runtimeDnd !== false || !nativeVisible || count < 1) return false;
  const { host, projectName, summary } = event.payload;
  if (!observationHosts.includes(host as ObservationHost) || typeof projectName !== "string") return false;
  const target = waitingTarget(event.payload);
  const direct = target && codexLinksAvailable && isCodexSession(target.host, target.sessionId);
  const source = [observationHostLabel[host as ObservationHost], projectName].join(" · ");
  const text = typeof summary === "string" && summary.trim() ? summary : uiText.waitingFallback(projectName);
  const shown = companionBubble?.showWaiting(event.eventId, text, {
    source,
    label: direct ? uiText.answerInCodex : target ? uiText.viewWaiting : uiText.openWatchdog,
    activate: () => {
      companionBubble?.dismiss(event.eventId);
      void locateSession(target);
    },
    others: {
      label: overviewLabel(count),
      activate: () => {
        companionBubble?.dismiss(event.eventId);
        overview.open();
      },
    },
  });
  if (shown) player.waveWhileWaiting();
  return Boolean(shown);
}, eventId => companionBubble?.dismiss(eventId), count => {
  const others = status.querySelector<HTMLButtonElement>(".waiting-others");
  if (others) others.textContent = overviewLabel(count);
});

// 指针和键盘共享阅读状态；任一方式仍在阅读时，保持当前按钮的会话目标。
function syncWaitingReading(): void {
  const reading = !document.hidden && !!status.querySelector(".waiting-action") &&
    (status.matches(":hover") || (document.hasFocus() && status.contains(document.activeElement)));
  companionBubble?.setWaitingReading(reading);
  waitingNotices.setReading(reading);
}
for (const event of ["pointerenter", "pointerleave", "focusin"]) status.addEventListener(event, syncWaitingReading);
status.addEventListener("focusout", () => queueMicrotask(syncWaitingReading));
for (const event of ["blur", "focus"]) window.addEventListener(event, syncWaitingReading);
document.addEventListener("visibilitychange", syncWaitingReading);
window.addEventListener("pagehide", clearTransientSessions, { once: true });

function setRuntimeDnd(enabled: boolean): void {
  runtimeDnd = enabled;
  quickDnd.checked = enabled;
  quickDnd.disabled = changingQuickDnd;
  runtimeDndLine.textContent = `${uiText.dndStateLabel}：${enabled ? uiText.dndOn : uiText.dndOff}`;
  if (enabled) {
    waitingNotices.clear();
    player.stopWaitingWave();
    companionBubble?.dropAutomatic();
    companionBubble?.dropExternal();
  } else waitingNotices.resumePending();
  syncProactiveAvailability();
}

function showBubble(text: string): void {
  if(companionBubble){companionBubble.showImportant(crypto.randomUUID(),text);return;}
  status.textContent = text;
  status.dataset.visible = "true";
  window.setTimeout(() => {
    status.dataset.visible = "false";
  }, 4000);
}

async function refreshRuntimePanel(token: string): Promise<void> {
  try {
    const limits = await runtimeClient.getLimits(token);
    runtimeLimitsLine.textContent =
      `${uiText.limitsLabel}：${limits.proactive.remaining}/${limits.proactive.limit}` +
      ` · ${uiText.notificationsLabel}：${limits.notifications.usedThisHour}/${limits.notifications.maxPerHour}`;
  } catch {
    // 刷新失败保持上次内容，连接状态由事件流回调维护。
  }
}

async function connectRuntime(): Promise<void> {
  if (!isTauriRuntime()) {
    return;
  }
  let ready: boolean;
  try {
    ready = await runtimeClient.ensureRuntime();
  } catch (error) {
    runtimeStateLine.textContent = String(error);
    return;
  }
  if (!ready) {
    runtimeStateLine.textContent = uiText.runtimeUnavailable;
    return;
  }
  let token: string;
  try {
    token = await runtimeClient.pairIfNeeded();
  } catch (error) {
    runtimeStateLine.textContent = `${uiText.runtimePairFailure}：${String(error)}`;
    return;
  }
  runtimeToken=token;
  runtimeStateLine.textContent = uiText.runtimeConnected;
  void assistantPanel.reuse();
  const trayFailure = () => {
    runtimeStateLine.textContent = uiText.dndSyncFailure;
  };
  const stopTray = await runtimeClient.watchTrayDnd(token, trayFailure).catch(trayFailure);
  let stateRevision = 0;
  let dndRevision = 0;
  const applyExpressionState = (state: unknown): boolean => {
    if (typeof state !== "string" || !petStates.includes(state as PetState)) return false;
    const restart = latestExpression !== state || motion.active;
    latestExpression = state as PetState;
    usageExpressionReady = true;
    motion.stop(false);
    if (restart) player.setState(latestExpression);
    syncProactiveAvailability();
    return true;
  };
  function applyDnd(enabled: boolean): boolean {
    setRuntimeDnd(enabled);
    void runtimeClient.syncRuntimeDnd(enabled).catch(trayFailure);
    return true;
  }
  function syncSnapshots(): void {
    const revision = ++stateRevision;
    const dndAtConnect = ++dndRevision;
    usageExpressionReady = false;
    runtimeDnd = undefined;
    quickDnd.disabled = true;
    syncProactiveAvailability();
    void runtimeClient.synchronizeRuntimeState(
      () => runtimeClient.getDnd(token), applyDnd, () => dndRevision === dndAtConnect,
    );
    void runtimeClient.synchronizeRuntimeState(
      () => runtimeClient.getExpressionState(token), applyExpressionState, () => stateRevision === revision,
    );
  }
  const stopEvents = await runtimeClient.connectEvents(
    token,
    (event) => {
      if (event.kind === "expression.state") {
        if (applyExpressionState(event.payload.state)) stateRevision += 1;
        return;
      }
      if (event.kind === "observations.waiting" || event.kind === "observations.waiting_cleared") {
        // 第二个会话进入待答时，聚合状态可能不变，也要立刻让出预览。
        if (event.kind === "observations.waiting") motion.stop();
        if (runtimeDnd !== true && nativeVisible) waitingNotices.receive(event);
        return;
      }
      if (event.kind === "expression.say") {
        const { text, ttlMs } = event.payload;
        if (runtimeDnd === false && nativeVisible && typeof text === "string" && typeof ttlMs === "number" && ttlMs >= 2000 && ttlMs <= 15000) {
          companionBubble?.showExternal(event.eventId, text, ttlMs, event.payload.reason);
        }
        return;
      }
      if (event.kind === "expression.play") {
        if (!motion.active && runtimeDnd === false && nativeVisible && !reducedMotion.matches && typeof event.payload.action === "string") player.playExternalAction(event.payload.action);
        return;
      }
      if (event.kind === "notification.sent") {
        const title = String(event.payload.title ?? "");
        const body = String(event.payload.body ?? "");
        showBubble(`${title}：${body}`);
        void refreshRuntimePanel(token);
        return;
      }
      if (event.kind === "dnd.changed") {
        if (typeof event.payload.enabled === "boolean") {
          dndRevision += 1;
          applyDnd(event.payload.enabled);
        }
        return;
      }
      if (event.kind === "runtime.ready") {
        runtimeStateLine.textContent = uiText.runtimeConnected;
      }
    },
    (connected) => {
      runtimeStateLine.textContent = connected ? uiText.runtimeConnected : uiText.runtimeDisconnected;
      resyncRuntime = connected ? syncSnapshots : undefined;
      if (connected) return syncSnapshots();
      stateRevision += 1;
      dndRevision += 1;
      usageExpressionReady = false;
      runtimeDnd = undefined;
      quickDnd.disabled = true;
      syncProactiveAvailability();
      clearTransientSessions();
      latestExpression = "idle";
      player.setState(latestExpression);
    },
  );
  window.addEventListener("pagehide", () => {
    resyncRuntime = undefined;
    stateRevision += 1;
    dndRevision += 1;
    stopTray?.();
    stopEvents();
  }, { once: true });
}

void start();
void connectRuntime();
