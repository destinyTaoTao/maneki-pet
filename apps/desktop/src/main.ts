import { CompanionPowerGuard } from "./companion-power.js";
import {
  isUsageProvider,
  observationHostLabel,
  observationHosts,
  type ObservationHost,
  type CompanionDisplayState,
  petStates,
  type PetState,
  type ValidatedPetPack, type RoutineView,
  usageProviders,
} from "@maneki-pet/core";

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { createAssistantPanel, AssistantTarget } from "./assistant-panel.js";
import { createAssistantSession } from "./assistant-session.js";
import type { PanelRequest } from "./panel-protocol.js";
import { bindPopupDismiss, createLayoutController, createSessionNavigation } from "./assistant-layout.js";
import { assistantRegions, createPanelElements } from "./panel-shell.js";
import { createPanelWindow } from "./panel-window.js";
import { createMotionPicker } from "./pet-motion.js";
import { createPetWardrobe, petPortrait, petVariantForPack, preferredPackOrder } from "./pet-wardrobe.js";
import { assistantText } from "./assistant-text.js";
import { createUsageSummary } from "./usage-summary.js";
import { loadUsageOrder, saveUsageOrder, type UsageOrderPreference } from "./usage-order.js";
import { AssistantClientError, assistantToken, listUsageProviders, localCall, type PairedClient, readUsage } from "./assistant-client.js";
import { UsageAlerts, type UsageProvider } from "./usage-alerts.js";
import { PetPlayer } from "./player.js";
import { DesktopMotion } from "./desktop-motion.js";
import { DailyCompanion } from "./daily-companion.js";
import { hasDesktopScene, desktopScene } from "./desktop-scene.js";
import { MusicDance } from "./music-dance.js";
import { CompanionClient } from "./companion-client.js";
import { bindCompanionInputFocus, canAnimateBubble, companionDisplayState, CompanionPresence } from "./companion-presence.js";
import { canFocusHostWindow, canReturnToCodex, isCodexSession, waitingTarget, type SessionTarget } from "./session-return.js";
import { createSessionOverview } from "./session-overview.js";
import { WaitingNotices } from "./waiting-notices.js";
import { CompanionBubble } from "./companion-bubble.js";
import { createBubbleView } from "./bubble-view.js";
import { RuntimeEventHub } from "./runtime-events.js";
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
const progress = document.createElement("span");
progress.className = "panel-progress";
progress.setAttribute("role", "status");
progress.hidden = true;
progress.textContent = uiText.openingPanel;
let progressTimer: ReturnType<typeof setTimeout> | undefined;

const { panel, assistantHost, runtimeInfo, runtimeStateLine, runtimeLimitsLine, runtimeDndLine } = createPanelElements();
let selectedPack: string | undefined;
const packs = new Map<string, ValidatedPetPack>();
const failedPacks: string[] = [];
function choosePack(id: string): void {
  if (!packs.has(id)) return;
  if (id !== selectedPack) applyPack(id);
  if (!reducedMotion.matches) player.respondToTap();
  try { localStorage.setItem("maneki.selectedPack", id); } catch { /* 仅在本次生效。 */ }
}
const wardrobe = createPetWardrobe(choosePack);
const motion = createMotionPicker(
  state => player.setState(state),
  () => player.setState(latestExpression),
  id => player.playAction(id),
);
app.append(status, progress, petButton);
const quickMenu=document.createElement("aside");
quickMenu.id = "pet-quick-menu";
petButton.setAttribute("aria-controls", quickMenu.id);
petButton.setAttribute("aria-expanded", "false");
quickMenu.className="pet-quick-menu";
quickMenu.hidden=true;
quickMenu.setAttribute("aria-label",uiText.quickSettings);

function orbitItem(kind: string, label: string, extraClass = ""): HTMLButtonElement {
  const item = document.createElement("button");
  item.type = "button";
  item.className = extraClass ? `orbit-item ${extraClass}` : "orbit-item";
  item.dataset.orbit = kind;
  item.setAttribute("aria-label", label);
  const disc = document.createElement("span");
  disc.className = "orbit-disc";
  disc.setAttribute("aria-hidden", "true");
  const text = document.createElement("span");
  text.className = "orbit-label";
  text.textContent = label;
  item.append(disc, text);
  return item;
}

const quickWatch = orbitItem("watch", assistantText.sessions, "quick-watch");
const quickUsage = orbitItem("usage", assistantText.shortcutLabels.usage);
const quickDndLabel = document.createElement("label");
quickDndLabel.className = "orbit-item quick-dnd";
quickDndLabel.dataset.orbit = "dnd";
const quickDnd = document.createElement("input");
quickDnd.type = "checkbox";
quickDnd.className = "quick-switch";
quickDnd.setAttribute("role", "switch");
quickDnd.setAttribute("aria-label", uiText.dndLabel);
quickDnd.disabled = true;
const quickDndDisc = document.createElement("span");
quickDndDisc.className = "orbit-disc";
quickDndDisc.setAttribute("aria-hidden", "true");
const quickDndText = document.createElement("span");
quickDndText.className = "orbit-label";
quickDndText.textContent = uiText.dndLabel;
quickDndLabel.append(quickDnd, quickDndDisc, quickDndText);
const quickAll = orbitItem("settings", assistantText.settings, "quick-all");
quickMenu.append(quickWatch, quickUsage, quickDndLabel, quickAll);
function closeUsageSummary() {
  usageSummary.close();
  delete quickMenu.dataset.usage;
}
function backToQuickMenu() {
  closeUsageSummary();
  quickUsage.focus();
}
let usageOrderState = loadUsageOrder(typeof localStorage === "undefined" ? undefined : localStorage);
const usageOrder: UsageOrderPreference = {
  current: () => usageOrderState,
  setOrder(order) {
    usageOrderState = saveUsageOrder(order, typeof localStorage === "undefined" ? undefined : localStorage);
    usageSummary.syncOrder();
    inline?.syncUsageOrder();
    panelWindow.sync();
  },
};
const usageSummary = createUsageSummary({
  async access() {
    await assistantSession.ensureConnected();
    return assistantToken(false);
  },
  read: (token, provider, signal) => localCall(token, `/usage/${provider}`, undefined, "GET", { signal, timeoutMs: 3000 }),
  refresh: (token, provider, signal) => readUsage(token, provider, true, signal),
  recover: (key, at) => usageAlerts?.openrouter.recover(key, at),
  close() { setQuickOpen(false); petButton.focus(); },
  clients: async (token, signal) =>
    (await localCall<{ clients: PairedClient[] }>(token, "/clients", undefined, "GET", { signal, timeoutMs: 3000 })).clients,
  providers: (token, signal) => listUsageProviders(token, signal),
  order: usageOrder,
  back: backToQuickMenu,
  details(provider) {
    const view: AssistantTarget = !provider ? "usage" : provider === "claude-code" ? "claude-usage" : `${provider}-usage`;
    void openAssistant(view).catch(() => showBubble(uiText.runtimeUnavailable));
  },
});
quickMenu.append(usageSummary.root);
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
        const view: AssistantTarget = target === "overview" ? "usage" : target === "claude-code" ? "claude-usage" : `${target}-usage`;
        void openAssistant(view).catch(() => showBubble(uiText.runtimeUnavailable));
      }) ?? false;
    },
    hide: () => companionBubble?.dropUsage(provider),
  });
}
const usageAlerts = isTauriRuntime()
  ? Object.fromEntries(usageProviders.map(provider => [provider, createUsageAlerts(provider)])) as Record<UsageProvider, UsageAlerts>
  : undefined;
const reducedMotion = matchMedia("(prefers-reduced-motion: reduce)");
const music = isTauriRuntime() ? new MusicDance({
  storage: localStorage,
  playing: () => invoke<boolean>("music_playing"),
  canDance: () => status.dataset.visible !== "true" && player.canDance(),
  dance: () => player.dance(),
  stop: () => player.stopDance(),
}) : undefined;

const roaming = hasDesktopScene() ? new DesktopMotion({
  storage: localStorage,
  scene: () => desktopScene(),
  move: ({ x, y }, mode) => invoke<boolean>("move_pet", { x, y, mode }),
  animate: mode => player.travel(mode),
  startStride: (gait, left) => player.startStride(gait, left),
  random: Math.random,
  frame: run => window.requestAnimationFrame(run),
  cancel: id => window.cancelAnimationFrame(id),
  now: () => performance.now(),
}) : undefined;

function setUsageAlertAvailability(available: boolean): void {
  if (!usageAlerts) return;
  for (const alerts of Object.values(usageAlerts)) alerts.setAvailable(available);
}

function syncCompanionDisplay(presence: CompanionDisplayState): void {
  const display = companionDisplayState(presence, companionIdle);
  const character = petVariantForPack(selectedPack ?? packOrder[0]!);
  companionClient?.setDisplayState(character === "custom" ? display : { ...display, character });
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
    if (presence) syncCompanionDisplay(presence);
    if (!idle) companionBubble?.dropAutomatic();
  }
  if (!canAnimateBubble(presence, idle, reducedMotion.matches)) player.stopBubbleAction();
  setUsageAlertAvailability(ready && latestExpression !== "waiting_input");
  const mayMove = ready && idle && !reducedMotion.matches && status.dataset.visible !== "true";
  player.setIdleAvailable(mayMove);
  music?.setAvailable(mayMove);
  roaming?.setAvailable(mayMove && !motion.active);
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
let inline: ReturnType<typeof createAssistantPanel> | undefined;
let inlineRevision = 0;
let openingPanels = 0;
const isPanelHidden = () => assistantHost.hidden && !panelWindow.active;
function syncPanelBusy(): void {
  companionPresence?.setBusy("panel", openingPanels > 0 || !quickMenu.hidden || !isPanelHidden() || !overview.root.hidden);
  syncOverviewEntry();
}
const setQuickOpen = (open: boolean): void => {
  if (!usageSummary.root.hidden) closeUsageSummary();
  quickMenu.hidden = !open;
  quickWatch.dataset.waiting = String(latestExpression === "waiting_input");
  if (open) overview.close();
  syncPanelBusy();
  petButton.setAttribute("aria-expanded", String(open));
  if (open) quickWatch.focus();
};
const navigation = createSessionNavigation();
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
  navigation.cancel();
  inlineRevision++;
  inline?.close();
  setQuickOpen(false);
  app!.dataset.assistantOpen="false";
  delete app!.dataset.panelCompact;
  for(const node of [status,petButton,panel])node.inert=false;
  if (document.hasFocus()) petButton.focus();
  if (inline) layout.request("closed");
}
const daily = new DailyCompanion({
  now: Date.now, storage: localStorage,
  visible: () => nativeVisible && !document.hidden,
  available: () => runtimeDnd === false && usageExpressionReady && latestExpression === "idle" &&
    !companionPresence?.snapshot().busyReasons.length && status.dataset.visible !== "true" && !motion.active,
  scene: readIdle => hasDesktopScene() ? desktopScene(readIdle) :
    Promise.resolve({ fullscreen: !!document.fullscreenElement, idleSeconds: null }),
  weather: version => assistantSession.companionCall<RoutineView>("/weather/refresh", { version }),
  show: text => companionBubble?.showDaily(crypto.randomUUID(), text) ?? false,
});
let routineGeneration = 0;
async function loadRoutine(): Promise<void> {
  const request = ++routineGeneration;
  const prefs = await assistantSession.companionCall<RoutineView>("/routine").catch(() => undefined);
  if (request === routineGeneration) daily.apply(prefs);
}
const runtimeEvents = new RuntimeEventHub();
const assistantSession = createAssistantSession(runtimeEvents, {
  say: sayCompanion,
  onReady: ready => {
    void companionClient?.connected(ready);
    void loadRoutine();
    void overview.refresh();
  },
  onDisconnected: () => {
    overview.close();
    companionClient?.disconnected();
    routineGeneration++;
    daily.apply();
  },
  onEvent:(event)=>{
    if (event.kind === "assistant.observations_changed") {
      stopPreview();
      void overview.refresh();
    }
    if(event.kind==="assistant.companion")void refreshCompanionVisibility().then(visible=>{if(visible)companionClient?.onEvent(event);});
    else companionClient?.onEvent(event);
  },
}, showBubble, change => {
  if (change === "routine.changed") void loadRoutine();
  panelWindow.notify(change);
  inline?.notify(change);
});

// 副窗不可用才加载单窗看板。它和副窗一样仅复用主窗的凭证和变化通知。
async function openInline({ target, waiting, message }: PanelRequest) {
  const request = ++inlineRevision;
  openingPanels++;
  syncPanelBusy();
  try {
    if (!inline) {
      const { createAssistantPanel } = await import("./assistant-panel.js");
      if (inlineRevision !== request) return;
      panel.append(motion.root);
      app!.append(panel, assistantHost);
      inline = createAssistantPanel(assistantHost, closeAssistant, showBubble, panel, {
        onEvent() {}, onReady() {}, onDisconnected() {}, say: sayCompanion,
      }, runtimeInfo, usageAlerts, music, {
        wardrobe: wardrobe.root, stopPreview: motion.stop, ...(roaming && { travel: roaming }), usageOrder,
        onLayout: compact => layout.request(compact ? "compact" : "panel"),
      }, { requestAccess: assistantSession.ensureConnected });
      inline.setCompanionAvailability(companionAvailability);
      if (selectedPack) inline.setPetAppearance(selectedPack);
    }
    app!.dataset.assistantOpen = "true";
    await inline.open(target, waiting, message);
  } catch (error) {
    if (inlineRevision === request) closeAssistant();
    throw error;
  } finally {
    openingPanels--;
    syncPanelBusy();
  }
}

let companionAvailability: string | null = null;
function setCompanionAvailability(reason: string | null) {
  companionAvailability = reason;
  inline?.setCompanionAvailability(reason);
  panelWindow.sync();
}
function stopPreview(restore = true) {
  if (!motion.active) return;
  motion.stop(restore);
  panelWindow.stopPreview();
}
const panelWindow = createPanelWindow({
  settings: () => ({
    selected: selectedPack ?? null,
    packs: Array.from(packs, ([id, { pack }]) => ({ id, name: pack.name, actions: pack.actions.map(a => a.id) })),
    failed: failedPacks,
    enabled: {
      ...(Object.fromEntries(
        usageProviders.map(provider => [provider, usageAlerts?.[provider].isEnabled() ?? false]),
      ) as Record<UsageProvider, boolean>),
      music: music?.isEnabled() ?? false,
    },
    musicUnavailable: music?.unavailable ?? false,
    usageOrder: usageOrder.current(),
    ...(roaming && { motion: roaming.current() }),
    companion: companionAvailability,
    runtime: { state: runtimeStateLine.textContent, limits: runtimeLimitsLine.textContent, dnd: runtimeDndLine.textContent },
  }),
  access: assistantSession.ensureConnected,
  say: sayCompanion,
  choose: choosePack,
  preview: (pack, preview) => {
    if (pack === selectedPack) motion.start(preview.type, preview.value);
  },
  restore: () => motion.stop(),
  preparing(pending) {
    clearTimeout(progressTimer);
    petButton.setAttribute("aria-busy", String(pending));
    if (pending) progressTimer = setTimeout(() => { progress.hidden = false; }, 120);
    else progress.hidden = true;
  },
  motion(mode) {
    roaming?.setMode(mode);
    panelWindow.sync();
  },
  usageRecovered(key, observedAt) {
    usageAlerts?.openrouter.recover(key, observedAt);
  },
  usageOrder(order) {
    usageOrder.setOrder(order);
  },
  setting(name, enabled) {
    if (typeof enabled !== "boolean") return;
    if (name === "music") music?.setEnabled(enabled);
    else if (isUsageProvider(name)) usageAlerts?.[name].setEnabled(enabled);
    panelWindow.sync();
  },
  shown: compact => { app.dataset.panelCompact = String(compact); },
  closed: closeAssistant,
  fallback(request) {
    void openInline(request).catch(() => showBubble(uiText.runtimeUnavailable));
  },
  unavailable: () => showBubble(uiText.interactionUnavailable),
});
const runtimeDetails = new MutationObserver(() => panelWindow.sync());
runtimeDetails.observe(runtimeInfo, { childList: true, subtree: true, characterData: true });
window.addEventListener("pagehide", () => runtimeDetails.disconnect(), { once: true });
const overview = createSessionOverview({
  read: assistantSession.readSessions,
  canReturn: () => codexLinksAvailable,
  canFocusHost: () => hostFocusAvailable,
  openBoard: () => void openAssistant().catch(() => showBubble(uiText.runtimeUnavailable)),
  locate: target => void locateSession(target),
  presented: targets => waitingNotices.presented(targets),
  onToggle: () => { navigation.cancel(); syncPanelBusy(); },
  focusPet: () => {
    if (nativeVisible && document.hasFocus()) petButton.focus({ preventScroll: true });
  },
});
app.append(overview.entry, overview.root);

function syncOverviewEntry(): void {
  const state = usageExpressionReady && nativeVisible ? latestExpression : undefined;
  const free = !openingPanels && quickMenu.hidden && isPanelHidden() && status.dataset.visible !== "true";
  overview.setEntry(state, free);
}
function clearTransientSessions(): void {
  navigation.cancel();
  overview.close();
  waitingNotices.clear();
  stopPreview();
}

async function openAssistant(target: AssistantTarget = "sessions", waiting?: SessionTarget, message?: string): Promise<void> {
  // 切换窗口期间维持占用，否则会在菜单收起与面板出现之间消耗待答通知。
  navigation.cancel();
  openingPanels++;
  overview.close();
  setQuickOpen(false);
  try {
    // 面板会抑制主动气泡，用户点播的手动气泡仍可关闭。
    status.inert = status.dataset.interactive !== "true";
    if (runtimeToken) void refreshRuntimePanel(runtimeToken);
    if (isTauriRuntime() && panelWindow.open({ target, waiting, message })) return;
    return openInline({ target, waiting, message });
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
quickWatch.addEventListener("click",()=>void openAssistant().catch(()=>showBubble(uiText.runtimeUnavailable)));
quickUsage.addEventListener("click", () => {
  quickMenu.dataset.usage = "true";
  void usageSummary.open();
});
quickAll.addEventListener("click",()=>void openAssistant("settings").catch(()=>showBubble(uiText.runtimeUnavailable)));
document.addEventListener("pointerdown",(event)=>{
  if(quickMenu.hidden||!(event.target instanceof Node))return;
  if(!quickMenu.contains(event.target)&&!petButton.contains(event.target))setQuickOpen(false);
});
window.addEventListener("pagehide", () => {
  inlineRevision++;
  inline?.dispose();
  usageSummary.close();
  assistantSession.dispose();
}, { once: true });
if (isTauriRuntime()) {
  const unavailable = () => showBubble(uiText.runtimeUnavailable);
  const openBoard = () => void openAssistant().catch(unavailable);
  // 先等原生监听注册完成，再取启动期间积压的打开请求，避免两条路径之间漏收。
  void listen("maneki://focus-latest-waiting", () => void focusLatestWaiting());
  void listen("maneki://assistant-open", openBoard)
    .catch(unavailable)
    .then(() => invoke<boolean>("assistant_entry"))
    .then(open => { if (open) openBoard(); })
    .catch(unavailable);
}

const bubbleView = createBubbleView({
  status,
  overviewId: overview.root.id,
  isPanelHidden,
  onFocusPet: () => petButton.focus({ preventScroll: true }),
  onDismissUtterance: (id) => companionBubble?.dismiss(id),
  onImportantChange: (important) => companionPresence?.setBusy("important", important),
  onVisibilityChange: syncProactiveAvailability,
  onEmpty: () => waitingNotices.resumePending(),
  onWaitingReadingChange: (reading) => {
    companionBubble?.setWaitingReading(reading);
    waitingNotices.setReading(reading);
  },
});
const player = new PetPlayer(playerRoot,
  () => bubbleView.showMediaStatus(uiText.playbackFallback),
  () => bubbleView.showMediaStatus(uiText.playbackRestricted),
  () => {
    if (status.dataset.mediaStatus === "unavailable") bubbleView.showMediaStatus(uiText.playbackRecovered, true);
  },
);
player.setReducedMotion(reducedMotion.matches);
if (document.hidden) player.setVisible(false);
window.addEventListener("pagehide", () => { motion.stop(false); bubbleView.dispose(); player.dispose(); }, { once: true });
companionBubble=new CompanionBubble({
  render:(value)=>bubbleView.render(value),
  playAction: (...choices) => {
    if (canAnimateBubble(companionPresence?.snapshot(), companionIdle, reducedMotion.matches)) {
      player.playBubbleAction(...choices);
    }
  },
  restoreLatest: () => player.stopBubbleAction(),
});
companionClient=new CompanionClient({
  call:(path,body)=>assistantSession.companionCall(path,body),
  beforeShow:()=>refreshCompanionVisibility(),
  show:(utterance)=>nativeVisible?companionBubble!.show(utterance):false,
  reconnect:()=>assistantSession.reconnectCompanion(),wallNow:Date.now,monoNow:()=>performance.now(),
  onDropAutomatic:()=>companionBubble?.dropAutomatic(),
  onPolicy:(policy)=>setCompanionAvailability(policy.healthy?null:assistantText.companionUnavailable),
  onUnavailable:()=>setCompanionAvailability(assistantText.companionUnavailable),
});
companionPresence=new CompanionPresence(state=>{
  syncCompanionDisplay(state);
  companionBubble?.setUserBusy(state.busyReasons.some(reason=>reason!=="important"));
  syncProactiveAvailability();
  if (state.visible && !state.busyReasons.length) queueMicrotask(() => waitingNotices.resumePending());
},()=>companionClient?.invalidate());
const visibilityTimer = setInterval(() => {
  companionClient?.checkClock();
  void refreshCompanionVisibility().then(visible => {
    void daily.tick();
    if (visible) void roaming?.tick();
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
  routineGeneration++;
  daily.apply();
  reducedMotion.removeEventListener("change", syncMotionPreference);
  companionPresence?.setVisible(false);
  setUsageAlertAvailability(false);
  music?.setAvailable(false);
  roaming?.dispose();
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
const companionSay = orbitItem("say", assistantText.companionSay);
companionSay.addEventListener("click", () => {
  setQuickOpen(false);
  petButton.focus();
  void sayCompanion().catch(() => showFeedback(assistantText.companionUnavailable));
});
quickMenu.insertBefore(companionSay, quickDndLabel);
const dragHandle = isTauriRuntime() ? attachWindowDrag(petButton, panelWindow.close, roaming) : undefined;

const showQuickMenu = (): void => {
  if (!windowShown) void refreshCompanionVisibility();
  if (roaming?.current() === "peek") void roaming.recover();
  if (isPanelHidden() && !openingPanels) setQuickOpen(true);
};
window.addEventListener("blur", navigation.blur);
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
    if (panelWindow.active) { panelWindow.back(); return; }
    if (!assistantHost.hidden) {
      if (!(event.target instanceof Node) || !assistantHost.contains(event.target)) inline?.backOrClose();
      return;
    }
    if (!quickMenu.hidden) {
      if (!usageSummary.root.hidden) return backToQuickMenu();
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
      regions.push(...assistantRegions(assistantHost));
    } else if (!quickMenu.hidden) {
      if (!usageSummary.root.hidden) regions.push(usageSummary.root);
      else regions.push(...quickMenu.querySelectorAll<HTMLElement>(":scope > button, :scope > label"));
    } else if (!overview.root.hidden) {
      regions.push(overview.root);
    } else if (!overview.entry.hidden) {
      regions.push(overview.entry);
    }
    if (!status.inert && status.dataset.visible === "true" && status.dataset.interactive === "true") regions.push(status);
    return regions;
  }, showQuickMenu, () => showBubble(uiText.interactionUnavailable), nearby => {
    roaming?.approach(nearby);
    player.setNearby(nearby);
  })
    .then((bridge) => {
      if (pageClosed) { bridge.dispose(); return; }
      interaction = bridge;
      interaction.setWindowVisible(windowShown);
    })
    .catch(() => showBubble(uiText.interactionUnavailable));
}

petButton.addEventListener("contextmenu", (event) => {
  event.preventDefault();
  if (isPanelHidden()) setQuickOpen(quickMenu.hidden);
  else if (panelWindow.active && panelWindow.compact) panelWindow.back();
  else if (assistantHost.dataset.compact === "true") inline?.backOrClose();
  else void openAssistant("settings").catch(() => showBubble(uiText.runtimeUnavailable));
});
petButton.addEventListener("click", () => {
  if (dragHandle?.consumeRecentDrag()) return;
  setQuickOpen(false);
  stopPreview();
  if (["thinking", "working", "waiting_input"].includes(latestExpression)) {
    void openAssistant().catch(() => showBubble(uiText.runtimeUnavailable));
  } else {
    player.respondToTap();
  }
});
function applyPack(id: string): void {
  const pack = packs.get(id);
  if (!pack) return;
  if (id !== selectedPack) companionBubble?.dropCharacterLine();
  selectedPack = id;
  if (companionPresence) syncCompanionDisplay(companionPresence.snapshot());
  document.documentElement.dataset.petTheme = petVariantForPack(id);
  player.loadPack(pack.pack, id, pack.manifest);
  inline?.setPetAppearance(id);
  wardrobe.select(id, pack.pack.name);
  motion.update(pack.pack);
  panelWindow.sync();
}

async function start(): Promise<void> {
  try {
    const errors: unknown[] = [];
    for (const id of packOrder) {
      let pack: ValidatedPetPack;
      try { pack = await loadPack(id); }
      catch (error) { wardrobe.showError(id); failedPacks.push(id); panelWindow.sync(); errors.push(error); continue; }
      packs.set(id, pack);
      wardrobe.add(id, pack.pack.name);
      if (packs.size > 1) panelWindow.sync();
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
      bubbleView.showMediaStatus(error instanceof Error ? error.message : uiText.loadFailure, true);
    }
  } catch (error) {
    bubbleView.showMediaStatus(error instanceof Error ? error.message : uiText.loadFailure);
  }
}

function showFeedback(text:string):void {
  if(companionBubble){companionBubble.showFeedback(crypto.randomUUID(),text);return;}
  showBubble(text);
}
let codexLinksAvailable = false;
let hostFocusAvailable = false;
if (isTauriRuntime()) {
  void canReturnToCodex().then(available => { codexLinksAvailable = available; });
  void canFocusHostWindow().then(available => { hostFocusAvailable = available; });
}

const returnCapabilities = () => ({ codexAvailable: codexLinksAvailable, hostFocusAvailable });

async function locateSession(target?: SessionTarget): Promise<void> {
  const request = navigation.begin();
  let message: string | undefined;
  let fallback = target;
  const exact = target && codexLinksAvailable && isCodexSession(target.host, target.sessionId);
  if (target && (exact || hostFocusAvailable)) {
    try {
      const result = await assistantSession.focusSession(returnCapabilities(), request.canReturn, target);
      if (result.focused) {
        if (request.canReturn()) overview.close();
        return;
      }
      fallback = result.target;
      message = exact ? assistantText.errors.session_return_failed : assistantText.errors.host_focus_failed;
    } catch {
      if (!target.selectionId) fallback = undefined;
      message = assistantText.errors.runtime_unavailable;
    }
  }
  if (request.canOpenBoard()) await openAssistant("sessions", fallback, message).catch(() => showBubble(uiText.runtimeUnavailable));
}

async function focusLatestWaiting(): Promise<void> {
  const request = navigation.begin();
  try {
    const result = await assistantSession.focusLatestActionable(returnCapabilities(), request.canReturn);
    if (result.focused) { overview.close(); return; }
    if (request.canOpenBoard()) await openAssistant("sessions", result.target, result.target ? assistantText.errors.host_focus_failed : undefined);
  } catch {
    if (request.canOpenBoard()) await openAssistant().catch(() => showBubble(uiText.runtimeUnavailable));
  }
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
    label: direct ? uiText.answerInCodex : target && hostFocusAvailable
      ? uiText.focusHost(observationHostLabel[host as ObservationHost])
      : target ? uiText.viewWaiting : uiText.openWatchdog,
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
  bubbleView.updateWaitingOthers(overviewLabel(count));
});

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
    stopPreview(false);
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
  const stopShellEvents = runtimeEvents.subscribe({
    onEvent: (event) => {
      if (event.kind === "expression.state") {
        if (applyExpressionState(event.payload.state)) stateRevision += 1;
        return;
      }
      if (event.kind === "observations.waiting" || event.kind === "observations.waiting_cleared") {
        // 第二个会话进入待答时，聚合状态可能不变，也要立刻让出预览。
        if (event.kind === "observations.waiting") stopPreview();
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
    onStateChange: (connected) => {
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
  });
  await runtimeEvents.attach(token, "desktop");
  void assistantSession.reuse();
  window.addEventListener("pagehide", () => {
    resyncRuntime = undefined;
    stateRevision += 1;
    dndRevision += 1;
    stopTray?.();
    stopShellEvents();
    runtimeEvents.dispose();
  }, { once: true });
}

void start();
void connectRuntime();
