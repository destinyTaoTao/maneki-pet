import { invoke } from "@tauri-apps/api/core";
import {
  assistantCall, deleteUsageProviderConfig, listUsageProviders, localCall, readUsage,
  saveUsageProviderConfig, AssistantClientError,
  type AssistantSettingsView, type AssistantSnapshot, type PairedClient,
} from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import type { MusicDance } from "./music-dance.js";
import { groupSessions, sessionBoard, sessionLocation, type SessionGrouping } from "./session-board.js";
import * as runtime from "./runtime-client.js";
import { isTauriRuntime } from "./window-drag.js";
import {
  canFocusHostWindow, canReturnToCodex, findCurrentSession,
  isCodexSession, sessionTarget, type SessionTarget,
} from "./session-return.js";
import { observationHostLabel, sessionPhaseText, usageProviderLabel, usageProviders } from "@maneki-pet/core";
import { button, el, syncChildren } from "./panel-elements.js";
import type { MotionPreference } from "./desktop-motion.js";
import { hasDesktopScene } from "./desktop-scene.js";
import { createRoutinePanel } from "./routine-panel.js";
import { createReminderHistory } from "./reminder-history.js";
import { routineText } from "./routine-text.js";
import { createHostConnections } from "./host-connections.js";
import { createUsagePanel } from "./usage-panel.js";
import type { UsageAlertSettings } from "./usage-card.js";
import type { UsageOrderPreference } from "./usage-order.js";
import type { UsageProvider } from "./usage-alerts.js";
import { createAssistantSession, readSessionSnapshot, type CompanionDisplay } from "./assistant-session.js";
import type { AssistantFeed, PanelChange } from "./assistant-connection.js";
import "./assistant.css";
import "./pet-settings.css";

type Tab = "sessions" | "settings";
type View = Tab | "usage";
export type AssistantTarget =
  | View
  | "codex-usage"
  | "claude-usage"
  | `${UsageProvider}-usage`;

function usageTargetProvider(target: AssistantTarget): UsageProvider | "overview" | undefined {
  if (target === "usage") return "overview";
  if (target === "claude-usage") return "claude-code";
  if (target.endsWith("-usage")) {
    const candidate = target.slice(0, -"-usage".length);
    if ((usageProviders as readonly string[]).includes(candidate)) return candidate as UsageProvider;
  }
  return undefined;
}
interface SessionControls {
  card: HTMLElement;
  signature: string;
  selectionId: string | undefined;
  updateLocation(location: ReturnType<typeof sessionLocation>): void;
  primary: HTMLButtonElement;
  returnHint: HTMLElement;
  ack: HTMLButtonElement | undefined;
  more: HTMLDetailsElement;
  copy: HTMLButtonElement;
  dismiss: HTMLButtonElement;
}
function input(
  label: string,
  type = "text",
  value = "",
): { label: HTMLLabelElement; input: HTMLInputElement } {
  const node = el("input");
  node.type = type;
  node.value = value;
  const wrapper = el("label", label);
  wrapper.append(node);
  return { label: wrapper, input: node };
}
function check(label: string, checked: boolean) {
  const field = input(label, "checkbox");
  field.input.checked = checked;
  return field;
}

/** 所有宿主上报及本机指令结果均以纯文本展示。 */
export function createAssistantPanel(
  host: HTMLElement,
  onClose: () => void,
  onReminder: (text: string) => void,
  appearance: HTMLElement,
  companion: CompanionDisplay,
  runtimeInfo?: HTMLElement,
  usageAlerts?: Partial<Record<UsageProvider, UsageAlertSettings>>,
  music?: Pick<MusicDance, "isEnabled" | "setEnabled" | "unavailable">,
  pet?: {
    wardrobe: HTMLElement;
    stopPreview(): void;
    parent?(): void;
    travel?: MotionPreference;
    usageOrder?: UsageOrderPreference;
  },
  events?: AssistantFeed,
) {
  let snapshot: AssistantSnapshot | undefined;
  const running = new Set<Promise<unknown>>();
  const usageWrites = new Set<Promise<unknown>>();
  let tab: View = "sessions";
  let disposed = false;
  let refreshing: { controller: AbortController; full: boolean; again: boolean; done: Promise<void> } | undefined;
  let unavailable = false;
  let settingsRead: AbortController | undefined;
  let codexReturnAvailable = false;
  let hostFocusAvailable = false;
  let cardNavigation = 0;
  let selectedWait: SessionTarget | undefined;
  let selectionEnded = false;
  let focusRequested: "primary" | "copy" | undefined;
  let otherSessions: HTMLDetailsElement | undefined;
  let sessionControls = new Map<string, SessionControls>();
  let companionAvailability: string | null = null;

  function notify(change: PanelChange): void {
    if (disposed) return;
    if (change === "disconnected") {
      invalidateSessions();
      focusRequested = undefined;
      return;
    }
    if (host.hidden || tab === "usage") return;
    if (change === "routine.changed") void routine.refresh();
    else if (change === "connected") void refreshVisible().catch(showError);
    else if (change === "dnd.changed") {
      if (tab === "settings") void refreshSettings().catch(showError);
    } else void refresh(change === "assistant.observations_changed" ? "sessions" : "all").catch(showError);
  }

  const assistantSession = createAssistantSession(events, companion, onReminder, notify);
  const { connection } = assistantSession;
  const { connect } = connection;

  const header = el("header");
  const heading = el("strong", t.title);
  const close = button(t.close, onClose);
  const reload = button(t.reload, () => {
    if (tab === "usage") {
      usage.refresh();
      return;
    }
    void perform(async () => {
      if (showingConnections()) void hosts.refresh();
      await connect(true);
      await refreshVisible();
    });
  });
  reload.className = "panel-reload";
  close.className = "panel-close";
  close.setAttribute("aria-label", t.close);
  const back = button(t.shortcutLabels.back, backOrClose);
  back.className = "settings-back";
  header.append(back, heading, reload, close);
  const notice = el("p");
  notice.className = "assistant-notice";
  notice.setAttribute("role", "status");
  function setNotice(message: string, tone: "info" | "error" = "info"): void {
    notice.dataset.tone = tone;
    notice.textContent = message;
  }
  const content = el("main");
  const views = new Map<View, HTMLElement>();
  for (const name of ["sessions", "settings"] as const) {
    const view = el("section");
    view.className = `assistant-${name}`;
    views.set(name, view);
    content.append(view);
  }

  async function usageAccess(signal: AbortSignal) {
    signal.throwIfAborted();
    await connect(true);
    signal.throwIfAborted();
    if (!connection.token) throw new AssistantClientError("assistant_credential_pairing_required");
    return connection.token;
  }

  const usage = createUsagePanel({
    read: async (provider, refresh, signal) => readUsage(await usageAccess(signal), provider, refresh, signal),
    listClients: async signal => (await localCall<{ clients: PairedClient[] }>(
      await usageAccess(signal), "/clients", undefined, "GET", { signal },
    )).clients,
    listConfigs: async signal => listUsageProviders(await usageAccess(signal), signal),
    saveConfig: (provider, patch) => track(async () => {
      await connect(true);
      if (!connection.token) throw new AssistantClientError("assistant_credential_pairing_required");
      return saveUsageProviderConfig(connection.token, provider, patch);
    }, usageWrites),
    deleteConfig: provider => track(async () => {
      await connect(true);
      if (!connection.token) throw new AssistantClientError("assistant_credential_pairing_required");
      return deleteUsageProviderConfig(connection.token, provider);
    }, usageWrites),
    ...(pet?.usageOrder && { order: pet.usageOrder }),
    onView(provider) {
      heading.textContent = provider === "overview" ? t.usageTitle : usageProviderLabel[provider];
      host.setAttribute("aria-label", heading.textContent);
      back.textContent = provider === "overview" ? t.backToQuotas : t.shortcutLabels.back;
      back.setAttribute("aria-label", back.textContent);
    },
    resetScroll: () => { content.scrollTop = 0; },
  }, usageAlerts);
  views.set("usage", usage.root);
  content.append(usage.root);
  const sessionToolbar = el("div");
  sessionToolbar.className = "session-toolbar";
  const counts = el("strong");
  counts.tabIndex = -1;
  const addHost = button(t.addHost, showConnections);
  addHost.hidden = !isTauriRuntime();
  let grouping: SessionGrouping = "phase";
  const groupSwitch = el("div");
  groupSwitch.className = "session-group-switch";
  groupSwitch.setAttribute("role", "group");
  groupSwitch.setAttribute("aria-label", t.groupLabel);
  function groupButton(label: string, mode: SessionGrouping) {
    const control = button(label, () => {
      if (mode === grouping) return;
      grouping = mode;
      updateGroupSwitch();
      renderSessions();
    });
    groupSwitch.append(control);
    return control;
  }
  const byPhase = groupButton(t.byPhase, "phase");
  const byHost = groupButton(t.byHost, "host");
  const shortcut = el("small");
  shortcut.className = "session-hotkey";
  shortcut.hidden = true;
  const sessionFooter = el("div");
  sessionFooter.className = "session-footer";
  sessionFooter.append(addHost, shortcut);
  function updateShortcut(): void {
    void invoke<unknown>("session_hotkey").catch(() => undefined).then(key => {
      if (disposed) return;
      const known = key === "primary" || key === "alternate" || key === "unavailable";
      shortcut.hidden = !known;
      shortcut.textContent = known ? t.sessionHotkey[key] : "";
      shortcut.title = key === "unavailable" ? t.sessionHotkeyUnavailable : t.sessionHotkeyHint;
      shortcut.setAttribute("aria-label", [shortcut.title, shortcut.textContent].join(" "));
    });
  }
  function updateGroupSwitch() {
    byPhase.setAttribute("aria-pressed", String(grouping === "phase"));
    byHost.setAttribute("aria-pressed", String(grouping === "host"));
  }
  updateGroupSwitch();
  sessionToolbar.append(counts, groupSwitch);
  sessionToolbar.hidden = true;
  const emptyBoard = el("div");
  emptyBoard.className = "session-empty";
  emptyBoard.hidden = true;
  const firstHost = button(t.openConnections, showConnections);
  firstHost.hidden = !isTauriRuntime();
  emptyBoard.append(el("h2", t.noSessions), el("p", t.startWatching), firstHost);
  const sessionList = el("div");
  const reminderHistory = createReminderHistory((id, version) =>
    perform(() => mutate({ action: "reminder.retry", id, version })));
  views.get("sessions")!.append(sessionToolbar, sessionList, emptyBoard, sessionFooter, reminderHistory.root);

  function showConnections(): void {
    selectTab("settings");
    selectCategory("connections", true);
    back.focus();
  }
  function showUsage(provider: UsageProvider | "overview" = "overview"): Promise<void> {
    focusRequested = undefined;
    selectTab("usage");
    setNotice("");
    reload.focus();
    return usage.select(provider);
  }

  function selectTab(name: View): void {
    if (tab !== name) setNotice("");
    if (name !== "sessions") focusRequested = undefined;
    if (name !== "settings") { settingsRead?.abort(); pet?.stopPreview(); routine.hide(); }
    if (name !== "usage") usage.hide();
    tab = name;
    host.dataset.tab = name;
    heading.textContent = name === "usage" ? t.usageTitle : name === "settings" ? t.settingsHome : t.title;
    back.textContent = t.backToMenu;
    back.setAttribute("aria-label", back.textContent);
    host.setAttribute("aria-label", heading.textContent);
    reload.textContent = name === "usage" ? t.usageRefresh : t.reload;
    reload.setAttribute("aria-label", reload.textContent);
    content.scrollTop = 0;
    for (const [key, view] of views) view.hidden = key !== name;
  }

  const paper = el("div");
  paper.className = "assistant-paper";
  paper.append(header, notice, content);
  host.append(paper);

  function showError(error: unknown): void {
    const code = error instanceof AssistantClientError ? error.code : "runtime_unavailable";
    setNotice(t.errors[code] ?? `${t.unknown}（${code}）`, "error");
  }

  function track<T>(action: () => Promise<T>, requests = running): Promise<T> {
    const pending = action();
    requests.add(pending);
    return pending.finally(() => { requests.delete(pending); });
  }

  function perform(action: () => Promise<void>): Promise<void> {
    setNotice("");
    return track(async () => {
      try { await action(); } catch (error) { showError(error); }
    });
  }

  async function mutate(body: Record<string, unknown>): Promise<void> {
    if (!connection.token) throw new AssistantClientError("assistant_credential_pairing_required");
    await assistantCall(connection.token, "/mutations", { requestId: crypto.randomUUID(), ...body });
    await refresh().catch(showError);
  }

  function renderSessions(): void {
    const view = sessionList;
    const active = document.activeElement;
    if (active !== close) focusRequested = undefined;
    const previous = active && [...sessionControls].find(([, row]) =>
      active === row.primary || active === row.ack || row.more.contains(active));
    const otherSummaryFocused = active && active === otherSessions?.firstElementChild;
    const prior = sessionControls;
    sessionControls = new Map();
    const items: HTMLElement[] = [];
    const others: HTMLElement[] = [];
    const last = !unavailable && snapshot?.observationReport;
    const sources = unavailable ? [] : snapshot?.observations ?? [];
    const selected = !selectionEnded && selectedWait ? findCurrentSession(sources, selectedWait) : undefined;
    const { rows, visible, waiting, active: running, partial } = sessionBoard(sources, selected);
    sessionToolbar.hidden = sessionFooter.hidden = !rows.length;
    if (!rows.length && (active === byPhase || active === byHost)) {
      if (unavailable || !snapshot) close.focus();
      else firstHost.focus();
    }
    emptyBoard.hidden = unavailable || !snapshot || rows.length > 0;
    counts.textContent = t.sessionCounts(waiting, running, rows.length);
    if (tab === "sessions" && !host.hidden) {
      if (active === firstHost && rows.length) counts.focus();
      if (active === addHost && !emptyBoard.hidden) firstHost.focus();
    }
    if (unavailable) {
      if (previous || otherSummaryFocused || active === firstHost || active === addHost) close.focus();
      otherSessions = undefined;
      view.replaceChildren(el("p", t.sessionsUnavailable));
      return;
    }
    if (selectedWait && !selected && snapshot) {
      const { phase, clientId, sourceId, host, sessionId } = selectedWait;
      if (phase && phase !== "waiting_input") items.push(el("p", t.sessionChanged));
      else {
        // 仅用于解释旧定位为何结束。不能把当前卡片当作旧气泡的操作目标。
        const sameSession = findCurrentSession(sources, { clientId, sourceId, host, sessionId });
        items.push(el("p", sameSession ? t.waitingUpdated : t.waitingGone));
      }
    }
    if (!rows.length) {
      if (focusRequested && snapshot) {
        close.focus();
        focusRequested = undefined;
      }
      if (!snapshot) items.push(el("p", t.loading));
    }
    if (selected && visible.length > 1) {
      otherSessions ??= el("details");
      const summary = (otherSessions.firstElementChild as HTMLElement | null) ?? el("summary");
      const label = t.otherSessions(visible.length - 1);
      if (summary.textContent !== label) summary.textContent = label;
      others.push(summary);
    } else otherSessions = undefined;
    const boardVisible = () => !host.hidden && tab === "sessions";
    for (const { row, heading } of groupSessions(visible, grouping, selected)) {
      const { source, session, host } = row;
      const { clientId, sourceId } = source;
      const key = JSON.stringify([clientId, sourceId, host, session.sessionId]);
      const old = prior.get(key);
      const dest = otherSessions && session !== selected ? others : items;
      if (heading) {
        const title = el("h3", heading);
        title.className = "session-group";
        dest.push(title);
      }
      const canReturn = row.rank <= 1 && codexReturnAvailable && isCodexSession(host, session.sessionId);
      const canFocus = source.connected && hostFocusAvailable && row.rank <= 1;
      const location = sessionLocation(row, rows);
      // 包含操作所用的序号和选择标识。来源、轮次、分组或位置变化时不能沿用旧按钮闭包。
      const signature = JSON.stringify([dest === others, dest.length, session === selected, source.connected,
        canReturn, canFocus, session]);
      if (old?.signature === signature) {
        old.updateLocation(location);
        sessionControls.set(key, old);
        dest.push(old.card);
        continue;
      }
      const card = el("article");
      card.dataset.phase = source.connected ? session.phase : "offline";
      const hostName = observationHostLabel[host];
      const phase = sessionPhaseText[session.phase];
      const project = el("strong");
      const hostLabel = el("small", hostName);
      hostLabel.className = "session-host";
      project.className = "session-project";
      card.append(hostLabel, project);
      if (session.summary) {
        const question = el("p", session.summary);
        question.className = "session-summary";
        card.append(question);
      }
      const identifier = el("small");
      identifier.title = session.sessionId;
      const origin = el("small");
      card.append(identifier, origin);
      // 其他同名会话的进出会改变消歧文案和复制内容，操作目标不变。
      let copyText = "";
      function updateLocation(next: ReturnType<typeof sessionLocation>): void {
        const label = next.identifier ? `${t.sessionIdentifier} ${next.identifier}` : "";
        if (project.textContent !== next.project) project.textContent = next.project;
        if (identifier.textContent !== label) identifier.textContent = label;
        if (origin.textContent !== next.origin) origin.textContent = next.origin;
        identifier.hidden = !label;
        origin.hidden = !next.origin;
        copyText = [hostName, session.projectName && next.project, session.sessionId, next.origin].filter(Boolean).join(" / ");
      }
      updateLocation(location);
      const context = el("div");
      context.className = "session-context";
      const state = el("span", source.connected ? phase : [t.offline, phase].join(" · "));
      context.append(state);
      const meta = el("small", new Date(session.observedAt).toLocaleString("zh-CN"));
      meta.title = session.sessionId;
      const returnHint = el("small");
      returnHint.className = "session-return-hint";
      returnHint.setAttribute("role", "status");
      const copy = button(t.copyLocation, () => void perform(async () => {
        returnHint.textContent = "";
        await navigator.clipboard.writeText(copyText)
          .catch(() => { throw new AssistantClientError("observation_copy_failed"); });
        setNotice(t.locationCopied);
      }));
      function observationButton(label: string, action: "ack" | "dismiss") {
        const control = button(label, () => {
          if (document.activeElement === control) primary.focus();
          control.disabled = true;
          void perform(async () => {
            try {
              await localCall(connection.token!, `/observations/${action}`, {
                clientId, sourceId, host,
                sessionId: session.sessionId, sequence: session.sequence,
                ...(session.selectionId ? { selectionId: session.selectionId } : {}),
              });
            } finally { await refresh("sessions"); }
          }).finally(() => { control.disabled = false; });
        });
        return control;
      }
      const primary = canReturn || canFocus ? button(canReturn ? t.returnToCodex : t.focusHostWindow, () => void perform(async () => {
        returnHint.textContent = "";
        const request = ++cardNavigation;
        const current = () => boardVisible() && request === cardNavigation && sessionControls.get(key)?.card === card;
        try {
          const ok = await assistantSession.returnIfCurrent(sessionTarget(row), current, {
            codexAvailable: canReturn, hostFocusAvailable: canFocus,
          });
          if (ok || !current()) return;
          await refresh("sessions");
          if (!current()) {
            if (request === cardNavigation && boardVisible()) setNotice(t.sessionChanged);
            return;
          }
        } catch {
          if (!current()) return;
        }
        more.open = true;
        copy.focus();
        returnHint.textContent = t.errors[canReturn ? "session_return_failed" : "host_focus_failed"] ?? t.unknown;
      })) : copy;
      primary.className = "session-primary";
      const actions = el("div");
      actions.className = "session-actions";
      actions.append(primary);
      const ack = source.connected && session.phase === "waiting_input" && session.selectionId && !session.acknowledged
        ? observationButton(t.acknowledgeWait, "ack") : undefined;
      if (ack) actions.append(ack);
      if (session.acknowledged && card.dataset.phase === "waiting_input") actions.append(el("small", t.acknowledgedWait));
      const more = el("details");
      more.open = old?.card.dataset.phase === card.dataset.phase && old?.selectionId === session.selectionId && old?.more.open === true;
      const disclosure = el("summary", t.moreActions);
      disclosure.setAttribute("aria-label", t.moreActions);
      more.append(disclosure);
      if (canReturn || canFocus) more.append(copy);
      const dismiss = observationButton(t.dismissObservation, "dismiss");
      more.append(dismiss);
      actions.append(more);
      context.append(meta);
      card.append(actions, returnHint, context);
      sessionControls.set(key, { card, signature, selectionId: session.selectionId, updateLocation, primary, ack, more, copy, dismiss, returnHint });
      dest.push(card);
      if (selected === session) card.dataset.selected = "true";
    }
    if (otherSessions) {
      syncChildren(otherSessions, others);
      items.push(otherSessions);
    }
    if (last && !selectedWait) items.push(el("small", `${t.lastObservation} ${observationHostLabel[last.host]} · ${new Date(last.receivedAt).toLocaleString("zh-CN")}`));
    if (partial) items.push(el("p", t.partialSessions));
    syncChildren(view, items);
    if (tab === "sessions" && !host.hidden) {
      const first = sessionControls.values().next().value;
      if (focusRequested && snapshot) {
        if (focusRequested === "copy" && selected && first && first.copy !== first.primary) {
          first.more.open = true;
          first.copy.focus();
        } else (selected ? first?.primary ?? close : close).focus();
        focusRequested = undefined;
      } else if (previous) {
        const [key, old] = previous;
        const current = sessionControls.get(key);
        // 定位轮次结束时，焦点回到概览，避免跟着旧卡片滚到末尾或直接落在另一条会话的操作上。
        const waitChanged = old.card.dataset.phase === "waiting_input" && current && old.selectionId !== current.selectionId;
        if (rows.length && (waitChanged || (old.card.dataset.selected === "true" && !selected))) {
          counts.focus();
          content.scrollTop = 0;
        } else if (!current) close.focus();
        else if (active === old.ack) (current.ack ?? current.primary).focus();
        else if (active === old.dismiss) current.dismiss.focus();
        else if (active === old.copy) current.copy.focus();
        else if (active === old.more.firstElementChild) (current.more.firstElementChild as HTMLElement).focus();
        else current.primary.focus();
      } else if (otherSummaryFocused) (otherSessions?.firstElementChild as HTMLElement | null)?.focus();
    }
  }

  const settings = views.get("settings")!;
  const dnd = check(t.dnd, false);
  const autostart = check(t.preferenceLabels.autostart, false);
  const autostartHint = el("small", t.autostart);
  autostart.label.append(autostartHint);
  autostart.input.disabled = true;
  let autostartUpdating = false;
  autostart.input.addEventListener("change", () => {
    const hadFocus = document.activeElement === autostart.input;
    const enabled = autostart.input.checked;
    autostartUpdating = true;
    autostart.input.disabled = true;
    void perform(async () => {
      try {
        autostart.input.checked = await invoke<boolean>("set_autostart", { enabled });
      } catch {
        autostart.input.checked = await invoke<boolean>("autostart_enabled").catch(() => !enabled);
        throw new AssistantClientError("autostart_failed");
      } finally {
        autostartUpdating = false;
        autostart.input.disabled = false;
        restoreSwitchFocus(autostart.input, hadFocus);
      }
    });
  });
  const murmur = check(t.preferenceLabels.murmur, false);
  const dance = check(t.preferenceLabels.dance, music?.isEnabled() ?? false);
  const danceHint = el("small", t.musicHint);
  dance.label.hidden = !music;
  dance.label.append(danceHint);
  dance.input.addEventListener("change", () => {
    music?.setEnabled(dance.input.checked);
    renderPreferences();
  });
  const companionStatus = el("p");
  const snooze = button(t.companionSnooze, () => {
    if (snooze.disabled) return;
    const hadFocus = document.activeElement === snooze;
    snooze.disabled = true;
    void perform(snoozeCompanion).finally(() => {
      snooze.disabled = false;
      restoreSwitchFocus(murmur.input, hadFocus);
    });
  });
  const connections = el("section");
  const showingConnections = () => !host.hidden && tab === "settings" && !connections.hidden;
  const hosts = createHostConnections(setNotice, perform, refreshSettings, showingConnections);
  const partners = el("div");
  const appearanceBlock = el("section");
  appearanceBlock.className = "assistant-appearance";
  appearanceBlock.append(appearance);
  const preferences = el("section");
  preferences.className = "pet-preferences";
  if (pet) preferences.append(pet.wardrobe);
  const murmurs = el("div");
  murmurs.className = "murmur-preference";
  snooze.hidden = true;
  snooze.className = "murmur-snooze";
  snooze.setAttribute("aria-label", t.companionSnooze);
  snooze.textContent = t.snoozeBrief;
  murmurs.append(murmur.label, snooze, companionStatus);
  companionStatus.setAttribute("role", "status");
  const dndHint = el("small", t.dndHint);
  const murmurHint = el("small", t.companionHint);
  for (const [field, name, icon, hint] of [
    [dnd, t.dnd, "moon", dndHint], [murmur, t.companionEnabled, "message", murmurHint],
    [dance, t.musicDance, "music", danceHint], [autostart, t.autostart, "sun", autostartHint],
  ] as const) {
    field.label.dataset.icon = icon;
    hint.id = "hint-" + icon;
    field.input.setAttribute("aria-describedby", hint.id);
    field.input.setAttribute("role", "switch");
    field.input.setAttribute("aria-label", name);
    field.label.className = "preference-row";
  }
  dnd.label.append(dndHint);
  murmur.label.append(murmurHint);
  autostart.label.hidden = !isTauriRuntime();
  const switchesGrid = el("div");
  switchesGrid.className = "preference-grid";
  switchesGrid.append(dnd.label, murmurs, dance.label, autostart.label);
  preferences.append(switchesGrid);
  preferences.id = "pet-settings-companion";
  connections.className = "pet-connections";
  connections.append(hosts.root, el("h2", t.pairedClients), partners);
  if (runtimeInfo) connections.append(runtimeInfo);
  const routine = createRoutinePanel({
    async token() {
      await connect(true);
      if (!connection.token) throw new AssistantClientError("runtime_unavailable");
      return connection.token;
    },
    perform,
    windows: hasDesktopScene(),
    travel: pet?.travel,
    preview: appearanceBlock,
    resetScroll: () => { content.scrollTop = 0; },
  });
  function goBack(): void {
    if (fromBoard) {
      selectTab("sessions");
      (emptyBoard.hidden ? addHost : firstHost).focus();
      return;
    }
    const origin = Math.max(0, sections.findIndex(item => !item.section.hidden));
    selectCategory("home");
    if (connection.token) void perform(refreshSettings);
    categoryButtons[origin]!.focus();
  }
  const categories = el("div");
  categories.className = "settings-categories";
  categories.setAttribute("role", "group");
  categories.setAttribute("aria-label", t.settingsHome);
  const sections = [
    { section: appearanceBlock, label: t.wardrobe, id: "wardrobe" },
    { section: routine.root, label: routineText.title, id: "routine" },
    { section: connections, label: t.connections, id: "connections" },
  ] as const;
  let fromBoard = false;
  function selectCategory(id: "home" | typeof sections[number]["id"], direct = false): void {
    settingsRead?.abort();
    if (id !== "wardrobe") pet?.stopPreview();
    if (id !== "connections") hosts.collapse();
    const home = id === "home";
    fromBoard = direct;
    back.textContent = direct ? t.backToProgress : home ? t.backToMenu : t.settingsBack;
    back.setAttribute("aria-label", back.textContent);
    categories.hidden = !home;
    hosts.heading.hidden = true;
    preferences.hidden = !home;
    host.dataset.settingsPage = id;
    if (tab === "settings") {
      heading.textContent = id === "connections" ? t.integrations : id === "routine" ? routineText.heading :
        id === "wardrobe" ? t.appearanceTitle : t.settingsHome;
      host.setAttribute("aria-label", heading.textContent);
    }
    sections.forEach((item, index) => {
      item.section.hidden = item.id !== id;
      categoryButtons[index]!.setAttribute("aria-pressed", String(item.id === id));
    });
    content.scrollTop = 0;
    if (tab === "settings" && id === "routine") routine.show();
    else routine.hide();
    if (tab === "settings" && id === "connections") {
      void hosts.refresh();
      if (connection.token) void perform(refreshSettings);
    }
  }
  const categoryButtons = sections.map(({ section, label, id }) => {
    const choice = button(label, () => {
      selectCategory(id);
      back.focus();
    });
    section.id = "pet-settings-" + id;
    section.setAttribute("aria-label", label);
    choice.setAttribute("aria-controls", section.id);
    return choice;
  });
  function backOrClose(): void {
    if (tab === "settings" && preferences.hidden) return goBack();
    if (tab === "usage" && usage.back()) return;
    (pet?.parent ?? onClose)();
  }
  host.addEventListener("keydown", (event) => {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.repeat) return;
    const target = event.target;
    if (!(target instanceof HTMLElement)) return;
    // 编辑时第一次 Esc 回到菜单控件。保留搜索框清空和输入法原生操作。
    if (target.matches("input:not([type=checkbox]), textarea, [contenteditable=true]")) {
      if (target instanceof HTMLInputElement && target.type === "search" && target.value) return;
      event.preventDefault();
      back.focus();
      return;
    }
    if (target.closest("select")) return;
    event.preventDefault();
    const details = target.closest<HTMLDetailsElement>("details[open]");
    if (details) {
      details.open = false;
      details.querySelector("summary")?.focus();
    } else backOrClose();
  });
  categories.append(...categoryButtons);
  settings.append(preferences, categories, ...sections.map(({ section }) => section));
  selectCategory("home");
  dnd.input.disabled = true;
  murmur.input.disabled = true;
  snooze.disabled = true;
  let savingDnd = false;
  let savingMurmur = false;
  function restoreSwitchFocus(control: HTMLInputElement, hadFocus: boolean): void {
    if (hadFocus && document.activeElement === document.body && !host.hidden && tab === "settings" && !preferences.hidden) {
      control.focus();
    }
  }
  dnd.input.addEventListener("change", () => {
    if (!connection.token || savingDnd) return;
    const credential = connection.token;
    const hadFocus = document.activeElement === dnd.input;
    const enabled = dnd.input.checked;
    savingDnd = true;
    dnd.input.disabled = true;
    void perform(async () => {
      try { await runtime.setDnd(credential, enabled); }
      finally {
        dnd.input.checked = await runtime.getDnd(credential).catch(() => !enabled);
        savingDnd = false;
        dnd.input.disabled = false;
        renderPreferences();
        restoreSwitchFocus(dnd.input, hadFocus);
      }
    });
  });
  murmur.input.addEventListener("change", () => {
    if (!connection.token || savingMurmur) return;
    const hadFocus = document.activeElement === murmur.input;
    const enabled = murmur.input.checked;
    savingMurmur = true;
    murmur.input.disabled = true;
    void perform(async () => {
      try { await setCompanionEnabled(enabled); }
      finally {
        savingMurmur = false;
        renderPreferences();
        restoreSwitchFocus(murmur.input, hadFocus);
      }
    });
  });

  function renderPreferences(): void {
    const prefs = snapshot?.settings.companion;
    murmur.input.checked = prefs?.murmurEnabled ?? false;
    murmur.input.disabled = !prefs || savingMurmur;
    snooze.disabled = !prefs;
    dndHint.textContent = dnd.input.checked ? t.dndActive : t.dndHint;
    murmurHint.textContent = dnd.input.checked && murmur.input.checked ? t.murmurQuiet : t.companionHint;
    if (music) {
      danceHint.textContent = !dance.input.checked ? t.musicHint
        : matchMedia("(prefers-reduced-motion: reduce)").matches ? t.musicReduced
        : dnd.input.checked ? t.musicQuiet
        : music.unavailable ? t.musicUnavailable : t.musicHint;
    }
    const until = prefs?.murmurSnoozedUntil;
    const paused = until && until > Date.now() ? new Date(until) : undefined;
    snooze.hidden = !murmur.input.checked || !!companionAvailability || !!paused;
    companionStatus.textContent = !murmur.input.checked ? "" : companionAvailability ??
      (paused ? `${t.companionSnoozedUntil} ${paused.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" })}` : "");
  }

  async function refreshSettings(): Promise<void> {
    if (!connection.token || disposed || host.hidden || tab !== "settings") return;
    settingsRead?.abort();
    const { signal } = settingsRead = new AbortController();
    if (!preferences.hidden && !autostart.label.hidden && !autostartUpdating) {
      void invoke<boolean>("autostart_enabled").catch(() => undefined).then(enabled => {
        if (signal.aborted || autostartUpdating) return;
        autostart.input.disabled = typeof enabled !== "boolean";
        autostart.input.checked = enabled ?? false;
      });
    }
    if (!preferences.hidden) {
      const enabled = await runtime.getDnd(connection.token, signal).catch(error => {
        if (!signal.aborted) throw error;
        return false;
      });
      if (signal.aborted || savingDnd) return;
      dnd.input.checked = enabled;
      dnd.input.disabled = false;
      renderPreferences();
    }
    if (!showingConnections()) return;
    const result = await localCall<{ clients: PairedClient[] }>(
      connection.token, "/clients", undefined, "GET", { signal },
    ).catch(error => {
      if (signal.aborted) return;
      if (showingConnections()) {
        hosts.updateClients();
        partners.replaceChildren();
      }
      throw error;
    });
    if (!result || signal.aborted || !showingConnections()) return;
    const externalScopes = ["observe", "express", "briefing", "remind"];
    const clients = result.clients.filter((client) =>
      client.scopes.length > 0 && client.scopes.every((scope) => externalScopes.includes(scope)));

    hosts.updateClients(clients);
    partners.replaceChildren();
    if (!clients.length) partners.append(el("p", t.noClients));
    for (const client of clients) {
      const card = el("article");
      card.append(el("strong", client.name), el("p", client.scopes.join(" · ")));
      if (client.revokedAt) card.append(el("small", t.revoked));
      else {
        const revoke = button(t.revoke, () => {
          revoke.disabled = true;
          void perform(async () => {
            try {
              await localCall(connection.token!, "/clients/revoke", { clientId: client.clientId });
              await refreshSettings();
            } finally { revoke.disabled = false; }
          });
        });
        revoke.setAttribute("aria-label", `${t.revoke} ${client.name}`);
        card.append(revoke);
      }
      partners.append(card);
    }
  }

  function cancelRefresh(): void {
    assistantSession.invalidate();
    refreshing?.controller.abort();
    refreshing = undefined;
  }

  function invalidateSessions(): void {
    cancelRefresh();
    unavailable = true;
    reminderHistory.update([]);
    hosts.updateSources([]);
    renderSessions();
  }

  async function refresh(scope: "all" | "sessions" = "all"): Promise<void> {
    // 首次配对或已提交的操作可能在收起后才完成。下次打开会重新获取快照。
    if (!connection.token || disposed || host.hidden) return;
    // 失联时清空了提醒记录，恢复时必须重新读取。排队的完整刷新不能被会话变更降级。
    const full = scope === "all" || !snapshot || unavailable;
    if (refreshing) {
      refreshing.full ||= full;
      refreshing.again = true;
      return refreshing.done;
    }
    const credential = connection.token;
    const controller = new AbortController();
    const { signal } = controller;
    const request = { controller, full, again: false, done: Promise.resolve() };
    refreshing = request;
    request.done = (async () => {
      do {
        request.again = false;
        let next: AssistantSnapshot;
        try {
          if (request.full || !snapshot) {
            next = await assistantCall<AssistantSnapshot>(credential, "/snapshot", undefined, "GET", { signal });
          } else {
            const { settings, todos, reminders } = snapshot;
            next = { settings, todos, reminders, ...await readSessionSnapshot(credential, signal) };
          }
        } catch (error) {
          if (signal.aborted) return;
          if (request.again) {
            request.full = true;
            continue;
          }
          invalidateSessions();
          throw error;
        }
        // 已收到更晚的变更时，过时响应不能短暂恢复待答、消费定位请求或抢焦点。
        if (signal.aborted) return;
        if (request.again) continue;
        unavailable = false;
        snapshot = next;
        if (request.full) reminderHistory.update(next.reminders ?? []);
        // 气泡有时只带会话 ID，在首次有效快照锁定轮次。之后同一会话再次提问也不沿用旧定位。
        if (selectedWait && !selectionEnded) {
          const current = findCurrentSession(next.observations ?? [], selectedWait);
          if (!current) selectionEnded = true;
          else if (current.selectionId) selectedWait.selectionId = current.selectionId;
        }
        hosts.updateSources(next.observations ?? []);
        renderSessions();
        if (request.full) {
          renderPreferences();
        }
      } while (request.again);
    })().finally(() => { if (refreshing === request) refreshing = undefined; });
    return request.done;
  }

  async function refreshVisible(): Promise<void> {
    await refresh();
    if (tab === "settings") await Promise.all([refreshSettings(), routine.refresh()]);
  }

  async function snoozeCompanion(): Promise<void> {
    if (!connection.token) throw new AssistantClientError("assistant_credential_pairing_required");
    const current = await assistantCall<AssistantSettingsView>(connection.token, "/settings");
    await mutate({ action: "companion.snooze", version: current.version });
  }

  async function setCompanionEnabled(enabled: boolean): Promise<void> {
    if (!connection.token) throw new AssistantClientError("assistant_credential_pairing_required");
    const current = await assistantCall<AssistantSettingsView>(connection.token, "/settings");
    await assistantCall(connection.token, "/settings", { version: current.version, companion: { murmurEnabled: enabled } }, "PUT");
    await refresh();
  }

  selectTab("sessions");
  return {
    async waitIdle(): Promise<void> {
      // 每个操作在原入口处理错误。收起时也让已经提交的写入正常完成。
      await Promise.allSettled([...running, ...usageWrites]);
    },
    async waitForUsageWrites(): Promise<void> {
      await Promise.allSettled(usageWrites);
    },
    backOrClose,
    snoozeCompanion,
    setCompanionEnabled,
    setCompanionAvailability(reason: string | null): void {
      companionAvailability = reason;
      renderPreferences();
    },
    companionCall: assistantSession.companionCall,
    reconnectCompanion: assistantSession.reconnectCompanion,
    ensureConnected: assistantSession.ensureConnected,
    notify: assistantSession.notify,
    readSessions: assistantSession.readSessions,
    returnIfCurrent: assistantSession.returnIfCurrent,
    focusLatestActionable: assistantSession.focusLatestActionable,
    async open(target: AssistantTarget = "sessions", waiting?: SessionTarget, message?: string): Promise<void> {
      if (host.hidden) {
        snapshot = undefined;
        unavailable = false;
        renderSessions();
      }
      const selection = waiting && { ...waiting };
      selectedWait = selection;
      selectionEnded = false;
      otherSessions = undefined;
      focusRequested = undefined;
      host.hidden = false;
      // 先展示本机设置，配对和数据读取仍等后台启动结束。
      connection.prepare();
      updateShortcut();
      void canReturnToCodex().then((available) => {
        if (disposed || codexReturnAvailable === available) return;
        codexReturnAvailable = available;
        if (!host.hidden) renderSessions();
      }).catch(() => undefined);
      void canFocusHostWindow().then(available => {
        if (disposed || hostFocusAvailable === available) return;
        hostFocusAvailable = available;
        if (!host.hidden) renderSessions();
      });
      appearance.hidden = false;
      const usageTarget = usageTargetProvider(target);
      if (usageTarget) return showUsage(usageTarget);
      selectTab(target as View);
      if (target === "settings") selectCategory("home");
      close.focus();
      await perform(async () => {
        await connect(true);
        if (selection && selectedWait === selection && !host.hidden && tab === "sessions") {
          focusRequested = message ? "copy" : "primary";
        }
        await refreshVisible();
        if (message && !host.hidden && tab === "sessions" && selectedWait === selection) {
          const first = sessionControls.values().next().value;
          if (first?.card.dataset.selected === "true") first.returnHint.textContent = message;
        }
      });
    },
    reuse: assistantSession.reuse,
    syncMotionPreference: routine.syncMotion,
    syncUsageOrder: usage.syncOrder,
    close(): void {
      routine.hide();
      cancelRefresh();
      settingsRead?.abort();
      pet?.stopPreview();
      usage.hide();
      selectedWait = undefined;
      selectionEnded = false;
      focusRequested = undefined;
      host.hidden = true;
      setNotice("");
      appearance.hidden = true;
      // 丢弃快照及其按钮闭包，避免隐藏 DOM 树滞留引用。
      snapshot = undefined;
      sessionControls.clear();
      otherSessions = undefined;
      sessionList.replaceChildren();
      reminderHistory.update([]);
      partners.replaceChildren();
      hosts.resetView();
    },
    dispose(): void {
      settingsRead?.abort();
      routine.hide();
      cancelRefresh();
      reminderHistory.update([]);
      pet?.stopPreview();
      hosts.dispose();
      usage.hide();
      disposed = true;
      assistantSession.dispose();
    },
  };
}
