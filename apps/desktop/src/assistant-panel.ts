import { invoke } from "@tauri-apps/api/core";
import {
  assistantCall, assistantToken, localCall, AssistantClientError,
  type AssistantSettingsView, type AssistantSnapshot, type PairedClient,
} from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { petVariantForPack } from "./pet-wardrobe.js";
import * as runtime from "./runtime-client.js";
import { isTauriRuntime } from "./window-drag.js";
import { canReturnToCodex, isCodexSession, returnToCodex } from "./session-return.js";
import { observationHostLabel, sessionPhaseText } from "@maneki-pet/core";
import "./assistant.css";
import "./pet-settings.css";

type Tab = "sessions" | "agenda" | "settings";
interface WatchdogStatus {
  configured: boolean;
  installedEvents: number;
  totalEvents: number;
  legacyPreToolUse: boolean;
  mode: "command" | "mcp" | null;
  lastDrop: { at: string; reason: keyof typeof t.dropReasons } | null;
}
interface CompanionDisplay {
  onEvent(event: runtime.RuntimeEvent): void;
  onReady(ready: runtime.WsReady): void;
  onDisconnected(): void;
  say(): Promise<void>;
}
const el = <K extends keyof HTMLElementTagNameMap>(
  tag: K,
  text?: string,
): HTMLElementTagNameMap[K] => {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  return node;
};
function button(text: string, action: () => void): HTMLButtonElement {
  const node = el("button", text);
  node.type = "button";
  node.addEventListener("click", action);
  return node;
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
) {
  let token: string | undefined;
  let snapshot: AssistantSnapshot | undefined;
  let pendingCommand: { requestId: string; text: string } | undefined;
  let tab: Tab = "sessions";
  let disposed = false;
  let connecting: Promise<void> | undefined;
  let stopEvents: (() => void) | undefined;
  let eventGeneration = 0;
  let refreshing: Promise<void> | undefined;
  let refreshingAgain = false;
  let clientsGeneration = 0;
  let codexReturnAvailable = false;
  let companionAvailability: string | null = null;

  const header = el("header");
  const heading = el("strong", t.title);
  const close = button(t.close, onClose);
  header.append(heading, button(t.reload, () => void perform(async () => {
    if (tab === "settings" && !connections.hidden) void refreshWatchdogs();
    await connect(true);
    await refreshVisible();
  })), close);
  const tabs = el("nav");
  tabs.setAttribute("aria-label", t.title);
  const railMark = el("div", t.railMark);
  railMark.className = "assistant-rail-mark";
  railMark.setAttribute("aria-hidden", "true");
  tabs.append(railMark);
  const notice = el("p");
  notice.className = "assistant-notice";
  notice.setAttribute("role", "status");
  const content = el("main");
  const views = new Map<Tab, HTMLElement>();
  const tabButtons = new Map<Tab, HTMLButtonElement>();
  for (const name of ["sessions", "agenda", "settings"] as const) {
    const view = el("section");
    view.className = `assistant-${name}`;
    views.set(name, view);
    content.append(view);
    const tabButton = button(t[name], () => {
      selectTab(name);
      if (name === "settings" && token) void perform(refreshSettings);
    });
    tabs.append(tabButton);
    tabButtons.set(name, tabButton);
  }
  function selectTab(name: Tab): void {
    tab = name;
    host.dataset.tab = name;
    heading.textContent = name === "settings" ? t.settings : t.title;
    content.scrollTop = 0;
    for (const [key, view] of views) view.hidden = key !== name;
    for (const [key, tabButton] of tabButtons) tabButton.setAttribute("aria-pressed", String(key === name));
    if (name === "settings" && !connections.hidden) void refreshWatchdogs();
  }

  const commandForm = el("form");
  commandForm.className = "assistant-command";
  const command = input(t.commandLabel);
  command.input.maxLength = 512;
  command.input.required = true;
  command.input.placeholder = t.commandExample;
  command.input.autocomplete = "off";
  const run = el("button", t.run);
  run.type = "submit";
  commandForm.append(command.label, run);
  commandForm.addEventListener("submit", (event) => {
    event.preventDefault();
    if (run.disabled) return;
    run.disabled = true;
    void perform(async () => {
      await connect(true);
      const text = command.input.value.trim();
      if (!text) return;
      if (text === t.companionSay) {
        await companion.say();
      } else {
        if (pendingCommand?.text !== text) pendingCommand = { requestId: crypto.randomUUID(), text };
        const result = await assistantCall<{ reply: { text: string } }>(token!, "/chat", pendingCommand);
        pendingCommand = undefined;
        notice.textContent = result.reply.text;
        await refresh();
      }
      command.input.value = "";
    }).finally(() => { run.disabled = false; });
  });

  const drawer = el("div");
  drawer.className = "assistant-drawer";
  drawer.append(tabs, header, notice, content, commandForm);
  host.append(drawer);

  const setPetAppearance = (packId: string): void => {
    const variant = petVariantForPack(packId);
    if (variant === "custom") {
      railMark.textContent = t.railMark;
      return;
    }
    const avatar = el("img");
    avatar.className = "assistant-rail-avatar";
    avatar.alt = "";
    avatar.draggable = false;
    avatar.src = `/variants/${variant}.png`;
    avatar.onerror = () => { if (railMark.contains(avatar)) railMark.textContent = t.railMark; };
    railMark.replaceChildren(avatar);
  };
  function showError(error: unknown): void {
    const code = error instanceof AssistantClientError ? error.code : "runtime_unavailable";
    notice.textContent = t.errors[code] ?? `${t.unknown}（${code}）`;
  }

  async function perform(action: () => Promise<void>): Promise<void> {
    notice.textContent = "";
    try { await action(); } catch (error) { showError(error); }
  }

  async function mutate(body: Record<string, unknown>): Promise<void> {
    if (!token) throw new AssistantClientError("assistant_credential_pairing_required");
    await assistantCall(token, "/mutations", { requestId: crypto.randomUUID(), ...body });
    await refresh();
  }

  const todos = el("section"),
    todoList = el("div"),
    todoForm = el("form");
  const title = input(t.titleLabel),
    notes = input(t.notes),
    deadline = input(t.deadline, "date");
  title.input.required = true;
  title.input.maxLength = 200;
  notes.input.maxLength = 2000;
  let editingTodo: { id: string; version: number } | undefined;
  const todoSave = el("button", t.add);
  todoSave.type = "submit";
  const resetTodo = () => {
    editingTodo = undefined;
    todoForm.reset();
    todoSave.textContent = t.add;
  };
  todoForm.append(
    title.label,
    notes.label,
    deadline.label,
    todoSave,
    button(t.back, resetTodo),
  );
  todoForm.addEventListener("submit", (event) => {
    event.preventDefault();
    void perform(async () => {
      await mutate({
        action: editingTodo ? "todo.update" : "todo.create",
        ...editingTodo,
        title: title.input.value,
        notes: notes.input.value,
        dueDate: deadline.input.value,
      });
      resetTodo();
    });
  });
  todos.append(el("h2", t.todos), todoForm, todoList);

  function renderTodos() {
    todoList.replaceChildren();
    if (!snapshot?.todos.length) todoList.append(el("p", t.noTodos));
    for (const item of snapshot?.todos ?? []) {
      const card = el("article");
      card.append(el("strong", `${item.completed ? "✓ " : ""}${item.title}`));
      if (item.notes) card.append(el("p", item.notes));
      if (item.dueDate)
        card.append(el("small", `${t.deadlinePrefix} ${item.dueDate}`));
      card.append(
        button(
          item.completed ? t.reopen : t.complete,
          () =>
            void perform(() =>
              mutate({
                action: "todo.update",
                id: item.id,
                version: item.version,
                completed: !item.completed,
              }),
            ),
        ),
        button(t.edit, () => {
          editingTodo = { id: item.id, version: item.version };
          title.input.value = item.title;
          notes.input.value = item.notes;
          deadline.input.value = item.dueDate ?? "";
          todoSave.textContent = t.save;
          title.input.focus();
        }),
        button(
          t.remove,
          () =>
            void perform(() =>
              mutate({
                action: "todo.delete",
                id: item.id,
                version: item.version,
              }),
            ),
        ),
      );
      todoList.append(card);
    }
  }
  const reminders = el("section"),
    reminderList = el("div"),
    reminderForm = el("form");
  const remindBody = input(t.remindBody),
    remindTime = input(t.remindTime, "datetime-local"),
    linkLabel = el("label", t.link),
    link = el("select"),
    zone = el("small");
  remindBody.input.required = true;
  remindBody.input.maxLength = 512;
  remindTime.input.required = true;
  linkLabel.append(link);
  let editingReminder: { id: string; version: number } | undefined;
  const reminderSave = el("button", t.add);
  reminderSave.type = "submit";
  const resetReminder = () => {
    editingReminder = undefined;
    reminderForm.reset();
    link.disabled = false;
    reminderSave.textContent = t.add;
  };
  reminderForm.append(
    remindBody.label,
    remindTime.label,
    zone,
    linkLabel,
    reminderSave,
    button(t.back, resetReminder),
  );
  reminderForm.addEventListener("submit", (event) => {
    event.preventDefault();
    void perform(async () => {
      await mutate({
        action: editingReminder ? "reminder.update" : "reminder.create",
        ...editingReminder,
        message: remindBody.input.value,
        remindLocal: remindTime.input.value,
        ...(!editingReminder && link.value ? { todoId: link.value } : {}),
      });
      resetReminder();
    });
  });
  reminders.append(el("h2", t.reminders), reminderForm, reminderList);
  function renderReminders() {
    zone.textContent = `${t.timeZone}：${snapshot?.settings?.timeZone ?? "—"}`;
    const selected = link.value;
    link.replaceChildren(new Option(t.independent, ""));
    for (const item of snapshot?.todos ?? [])
      if (!item.completed) link.append(new Option(item.title, item.id));
    link.value = selected;
    reminderList.replaceChildren();
    if (!snapshot?.reminders.length)
      reminderList.append(el("p", t.noReminders));
    for (const item of snapshot?.reminders ?? []) {
      const card = el("article");
      card.append(
        el("strong", item.message),
        el(
          "p",
          `${new Date(item.remindAt).toLocaleString("zh-CN", { timeZone: item.timeZone })} · ${item.timeZone}`,
        ),
        el("small", t.notificationStatus[item.status] ?? item.status),
      );
      if (item.todoId)
        card.append(
          el(
            "small",
            `${t.linkPrefix}：${snapshot?.todos.find((todo) => todo.id === item.todoId)?.title ?? t.missingTodo}`,
          ),
        );
      if (item.code) card.append(el("small", t.errors[item.code] ?? item.code));
      if (item.seenAt != null)
        card.append(
          el(
            "small",
            `${t.reminderSeen}：${new Date(item.seenAt).toLocaleString("zh-CN", { timeZone: snapshot?.settings?.timeZone ?? item.timeZone })}`,
          ),
        );
      else if (["accepted", "failed"].includes(item.status))
        card.append(
          button(
            t.reminderAck,
            () =>
              void perform(() =>
                mutate({
                  action: "reminder.ack",
                  id: item.id,
                  version: item.version,
                }),
              ),
          ),
        );
      if (item.status === "failed")
        card.append(
          button(
            t.reminderRetry,
            () =>
              void perform(() =>
                mutate({
                  action: "reminder.retry",
                  id: item.id,
                  version: item.version,
                }),
              ),
          ),
        );
      if (item.status === "pending")
        card.append(
          button(t.edit, () => {
            editingReminder = { id: item.id, version: item.version };
            remindBody.input.value = item.message;
            // datetime-local 显示 Runtime 设置时区，不使用浏览器时区偏移。
            const parts = new Intl.DateTimeFormat("sv-SE", {
              timeZone: snapshot?.settings?.timeZone ?? item.timeZone,
              year: "numeric",
              month: "2-digit",
              day: "2-digit",
              hour: "2-digit",
              minute: "2-digit",
              hourCycle: "h23",
            }).format(item.remindAt);
            remindTime.input.value = parts.replace(" ", "T");
            link.value = item.todoId ?? "";
            link.disabled = true;
            reminderSave.textContent = t.save;
          }),
        );
      card.append(
        button(
          t.remove,
          () =>
            void perform(() =>
              mutate({
                action: "reminder.delete",
                id: item.id,
                version: item.version,
              }),
            ),
        ),
      );
      reminderList.append(card);
    }
  }
  views.get("agenda")!.append(reminders, todos);

  function renderSessions(): void {
    const view = views.get("sessions")!;
    view.replaceChildren();
    const last = snapshot?.observationReport;
    if (last) view.append(el("p", `${t.lastObservation} ${observationHostLabel[last.host]} · ${new Date(last.receivedAt).toLocaleString("zh-CN")}`));
    const sources = snapshot?.observations ?? [];
    const rows = sources.flatMap((source) => source.sessions.map((session) => ({
      source, session, host: session.host ?? source.host ?? "dsh",
    })));
    if (!rows.length) {
      view.append(el("p", snapshot ? t.noSessions : t.loading));
      if (snapshot && isTauriRuntime()) view.append(button(t.openConnections, () => {
        selectCategory("connections");
        selectTab("settings");
        if (token) void perform(refreshSettings);
      }));
    }
    rows.sort((a, b) =>
      Number(b.source.connected && b.session.phase === "waiting_input") -
      Number(a.source.connected && a.session.phase === "waiting_input") ||
      b.session.observedAt - a.session.observedAt,
    );
    const visible = rows.slice(0, 20);
    for (const { source, session, host } of visible) {
      const card = el("article");
      card.dataset.phase = source.connected ? session.phase : "offline";
      const hostName = observationHostLabel[host];
      const phase = sessionPhaseText[session.phase];
      const sameName = rows.filter((other) => other.host === host &&
        other.session.projectName === session.projectName && other.session !== session);
      const projectName = session.projectName || t.unknownProject;
      const projectLabel = sameName.length && session.projectParent
        ? `${session.projectParent}/${projectName}`
        : projectName;
      card.append(el("small", hostName), el("strong", projectLabel),
        el("p", source.connected ? phase : `${t.offline} · ${phase}`));
      const sameLocation = sameName.filter((other) => other.session.projectParent === session.projectParent);
      if (sameLocation.length || (sameName.length && !session.projectParent)) {
        const suffix = session.sessionId.slice(-8);
        const uniqueSuffix = sameLocation.every((other) => other.session.sessionId.slice(-8) !== suffix);
        const label = session.sessionId.length > 8 && uniqueSuffix ? `…${suffix}` : session.sessionId;
        const identifier = el("small", `${t.sessionIdentifier} ${label}`);
        identifier.title = session.sessionId;
        card.append(identifier);
      }
      const ambiguousId = sameLocation.some((other) => other.session.sessionId === session.sessionId);
      const origin = ambiguousId ? [source.profileId, source.clientId, source.sourceId].join(" / ") : "";
      if (origin) card.append(el("small", origin));
      if (session.summary) card.append(el("p", session.summary));
      const meta = el("small", new Date(session.observedAt).toLocaleString("zh-CN"));
      meta.title = session.sessionId;
      const copy = button(t.copyLocation, () => void perform(async () => {
        const location = sameName.length && session.projectParent ? projectLabel : session.projectName;
        await navigator.clipboard.writeText([hostName, location, session.sessionId, origin].filter(Boolean).join(" / "))
          .catch(() => { throw new AssistantClientError("observation_copy_failed"); });
        notice.textContent = t.locationCopied;
      }));
      function observationButton(label: string, action: "ack" | "dismiss") {
        const control = button(label, () => {
          control.disabled = true;
          void perform(async () => {
            try {
              await localCall(token!, `/observations/${action}`, {
                clientId: source.clientId, sourceId: source.sourceId, host,
                sessionId: session.sessionId, sequence: session.sequence,
                ...(session.selectionId ? { selectionId: session.selectionId } : {}),
              });
            } finally { await refresh(); }
          }).finally(() => { control.disabled = false; });
        });
        return control;
      }
      card.append(meta, copy);
      if (codexReturnAvailable && isCodexSession(host, session.sessionId)) {
        card.append(button(t.returnToCodex, () => void perform(async () => {
          try { await returnToCodex(session.sessionId); }
          catch { throw new AssistantClientError("session_return_failed"); }
        })));
      }
      if (source.connected && session.phase === "waiting_input" && session.selectionId) {
        card.append(session.acknowledged ? el("small", t.acknowledgedWait) : observationButton(t.acknowledgeWait, "ack"));
      }
      card.append(observationButton(t.dismissObservation, "dismiss"));
      view.append(card);
    }
    if (rows.length > 20 || sources.some((source) => source.truncated)) view.append(el("p", t.partialSessions));
  }

  const settings = views.get("settings")!;
  const dnd = check(t.dnd, false);
  const autostart = check(t.autostart, false);
  autostart.input.disabled = true;
  let autostartUpdating = false;
  autostart.input.addEventListener("change", () => {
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
      }
    });
  });
  const murmur = check(t.companionEnabled, false);
  const companionStatus = el("p");
  const snooze = button(t.companionSnooze, () => void perform(snoozeCompanion));
  const integrations = el("section");
  integrations.hidden = !isTauriRuntime();
  const onboarding = <T>(command: string, args: Record<string, string>): Promise<T> =>
    invoke<T>(command, args).catch((error: unknown) => {
      throw new AssistantClientError(typeof error === "string" && Object.hasOwn(t.errors, error) ? error : "runtime_unavailable");
    });
  const watchdogs = (["codex", "claude-code"] as const).map((host) => {
    const name = observationHostLabel[host];
    const card = el("article");
    const status = el("p", t.checkingHooks);
    const diagnostic = el("small");
    const installLabel = host === "codex" ? t.setupCodex : t.setupClaudeCode;
    const setup = button(installLabel, () => runOnboarding(async () => {
      await onboarding("setup_watchdog", { host });
      return host === "codex" ? t.codexSetupDone : t.claudeSetupDone;
    }));
    const remove = button(t.removeHooks(name), () => runOnboarding(async () => {
      await onboarding("uninstall_watchdog", { host });
      return t.hooksRemoved;
    }));
    remove.hidden = true;
    setup.disabled = true;
    card.append(el("strong", name), status, diagnostic, setup, remove);
    return { host, name, card, status, diagnostic, setup, remove, installLabel, readable: false };
  });
  let watchdogRead = 0;
  async function refreshWatchdogs(): Promise<void> {
    if (integrations.hidden) return;
    const generation = ++watchdogRead;
    await Promise.all(watchdogs.map(async (row) => {
      row.readable = false;
      row.setup.disabled = row.remove.disabled = true;
      row.status.textContent = t.checkingHooks;
      row.diagnostic.textContent = "";
      try {
        const state = await onboarding<WatchdogStatus>("watchdog_status", { host: row.host });
        if (generation !== watchdogRead || disposed) return;
        const managed = state.installedEvents > 0 || state.legacyPreToolUse;
        row.status.textContent = [
          managed ? t.hookCount(state.configured, state.installedEvents, state.totalEvents) : t.noHooks,
          state.mode && (state.mode === "mcp" ? t.mcpMode : t.commandMode),
          state.legacyPreToolUse && t.legacyHooks,
        ].filter(Boolean).join(" · ");
        if (state.lastDrop) {
          row.diagnostic.textContent = `${t.lastHookDrop} ${new Date(state.lastDrop.at).toLocaleString("zh-CN")} · ${t.dropReasons[state.lastDrop.reason]}`;
        }
        row.setup.textContent = managed ? t.updateHooks(row.name) : row.installLabel;
        row.remove.hidden = !managed;
        row.readable = true;
      } catch (error) {
        if (generation !== watchdogRead || disposed) return;
        row.status.textContent = (error instanceof AssistantClientError && t.errors[error.code]) || t.errors.watchdog_status_failed!;
        row.remove.hidden = true;
      }
      row.setup.disabled = row.remove.disabled = onboardingPending || !row.readable;
    }));
  }
  const botLabel = el("label", t.botName);
  const botName = el("input");
  botName.type = "text";
  botName.value = "orca-bot";
  botName.maxLength = 48;
  botName.spellcheck = false;
  botName.autocomplete = "off";
  botLabel.append(botName);
  const copyBot = button(t.copyBotConfig, () => runOnboarding(async () => {
    const name = botName.value.trim();
    if (!/^[a-z0-9][a-z0-9_-]{0,47}$/.test(name)) throw new AssistantClientError("bot_name_invalid");
    const config = await onboarding<string>("bot_mcp_config", { name });
    try {
      await navigator.clipboard.writeText(config);
    } catch {
      throw new AssistantClientError("bot_copy_failed");
    }
    return t.botConfigCopied;
  }));
  const integrationControls = [botName, copyBot, ...watchdogs.flatMap(({ setup, remove }) => [setup, remove])];
  let onboardingPending = false;
  function runOnboarding(action: () => Promise<string>): void {
    if (onboardingPending) return;
    onboardingPending = true;
    for (const control of integrationControls) control.disabled = true;
    void perform(async () => {
      notice.textContent = t.integrationPending;
      try {
        notice.textContent = await action();
      } finally {
        await Promise.all([refreshWatchdogs(), refreshSettings().catch(() => undefined)]);
      }
    }).finally(() => {
      onboardingPending = false;
      for (const control of integrationControls) control.disabled = false;
      for (const row of watchdogs) row.setup.disabled = row.remove.disabled = !row.readable;
    });
  }
  integrations.append(el("h2", t.integrations), el("p", t.integrationHint), ...watchdogs.map(({ card }) => card), botLabel, copyBot);
  const partners = el("div");
  const appearanceBlock = el("section");
  appearanceBlock.className = "assistant-appearance";
  appearanceBlock.append(appearance);
  const preferences = el("section");
  preferences.className = "pet-preferences";
  const actions = el("div");
  actions.className = "companion-actions";
  actions.append(button(t.companionSay, () => void perform(companion.say)), snooze);
  for (const [field, hint] of [[dnd, t.dndHint], [murmur, t.companionHint], [autostart, ""]] as const) {
    field.input.setAttribute("role", "switch");
    field.label.className = "preference-row";
    if (hint) field.label.append(el("small", hint));
  }
  preferences.append(dnd.label, murmur.label, actions, companionStatus, autostart.label);
  const connections = el("section");
  connections.className = "pet-connections";
  connections.append(integrations, el("h2", t.pairedClients), partners);
  if (runtimeInfo) connections.append(runtimeInfo);
  const categories = el("div");
  categories.className = "settings-categories";
  categories.setAttribute("role", "group");
  categories.setAttribute("aria-label", t.settings);
  const sections = [
    { section: appearanceBlock, label: t.wardrobe, id: "wardrobe" },
    { section: preferences, label: t.preferences, id: "companion" },
    { section: connections, label: t.connections, id: "connections" },
  ] as const;
  function selectCategory(id: typeof sections[number]["id"]): void {
    sections.forEach((item, index) => {
      item.section.hidden = item.id !== id;
      categoryButtons[index]!.setAttribute("aria-pressed", String(item.id === id));
    });
    content.scrollTop = 0;
    if (id === "connections" && tab === "settings") void refreshWatchdogs();
  }
  const categoryButtons = sections.map(({ section, label, id }) => {
    const choice = button(label, () => selectCategory(id));
    section.id = `pet-settings-${id}`;
    section.setAttribute("aria-label", label);
    section.hidden = section !== appearanceBlock;
    choice.setAttribute("aria-controls", section.id);
    choice.setAttribute("aria-pressed", String(!section.hidden));
    return choice;
  });
  categories.append(...categoryButtons);
  settings.append(categories, ...sections.map(({ section }) => section));
  dnd.input.disabled = true;
  murmur.input.disabled = true;
  snooze.disabled = true;
  dnd.input.addEventListener("change", () => {
    const enabled = dnd.input.checked;
    dnd.input.disabled = true;
    void perform(async () => {
      if (!token) return;
      try { await runtime.setDnd(token, enabled); }
      finally {
        dnd.input.checked = await runtime.getDnd(token).catch(() => !enabled);
        dnd.input.disabled = false;
      }
    });
  });
  murmur.input.addEventListener("change", () => {
    const enabled = murmur.input.checked;
    murmur.input.disabled = true;
    void perform(async () => {
      try { await setCompanionEnabled(enabled); }
      finally { renderPreferences(); }
    });
  });

  function renderPreferences(): void {
    const prefs = snapshot?.settings.companion;
    murmur.input.checked = prefs?.murmurEnabled ?? false;
    murmur.input.disabled = !prefs;
    snooze.disabled = !prefs;
    const until = prefs?.murmurSnoozedUntil;
    companionStatus.textContent = companionAvailability ??
      (until && until > Date.now() ? `${t.companionSnoozedUntil} ${new Date(until).toLocaleString("zh-CN")}` : "");
  }

  async function refreshSettings(): Promise<void> {
    if (!token) return;
    const generation = ++clientsGeneration;
    const [enabled, result, startup] = await Promise.all([
      runtime.getDnd(token),
      localCall<{ clients: PairedClient[] }>(token, "/clients"),
      invoke<boolean>("autostart_enabled").catch(() => undefined),
    ]);
    if (disposed || generation !== clientsGeneration) return;
    if (!autostartUpdating) {
      autostart.input.disabled = startup === undefined;
      autostart.input.checked = startup ?? false;
    }
    dnd.input.checked = enabled;
    dnd.input.disabled = false;
    const externalScopes = ["observe", "express", "briefing", "remind"];
    const clients = result.clients.filter((client) =>
      client.scopes.length > 0 && client.scopes.every((scope) => externalScopes.includes(scope)));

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
              await localCall(token!, "/clients/revoke", { clientId: client.clientId });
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

  async function refresh(): Promise<void> {
    if (!token || disposed) return;
    if (refreshing) {
      refreshingAgain = true;
      return refreshing;
    }
    const credential = token;
    refreshing = (async () => {
      do {
        refreshingAgain = false;
        const next = await assistantCall<AssistantSnapshot>(credential, "/snapshot");
        if (disposed) return;
        snapshot = next;
        renderSessions();
        renderTodos();
        renderReminders();
        renderPreferences();
      } while (refreshingAgain);
    })().finally(() => { refreshing = undefined; });
    return refreshing;
  }

  async function refreshVisible(): Promise<void> {
    await refresh();
    if (tab === "settings") await refreshSettings();
  }

  async function connect(create: boolean): Promise<void> {
    if (connecting) {
      try { await connecting; }
      catch (error) { if (!create || token) throw error; }
      if (create && !token) await connect(true);
      return;
    }
    if (stopEvents || disposed) return;
    connecting = (async () => {
      token = await assistantToken(create);
      if (disposed) return;
      const generation = ++eventGeneration;
      const stop = await runtime.connectEvents(token, (event) => {
        if (generation !== eventGeneration) return;
        companion.onEvent(event);
        if (event.kind === "assistant.reminder" && typeof event.payload.body === "string") onReminder(event.payload.body);
        if (!host.hidden && (event.kind === "assistant.changed" || event.kind === "assistant.observations_changed")) {
          void refresh().catch(showError);
        }
        if (!host.hidden && tab === "settings" && event.kind === "dnd.changed") void refreshSettings().catch(showError);
      }, (connected) => {
        if (generation !== eventGeneration) return;
        if (!connected) companion.onDisconnected();
        else if (!host.hidden) void refreshVisible().catch(showError);
      }, (ready) => {
        if (generation === eventGeneration) companion.onReady(ready);
      });
      if (disposed || generation !== eventGeneration) stop();
      else stopEvents = stop;
    })().finally(() => { connecting = undefined; });
    await connecting;
  }

  async function snoozeCompanion(): Promise<void> {
    if (!token) throw new AssistantClientError("assistant_credential_pairing_required");
    const current = await assistantCall<AssistantSettingsView>(token, "/settings");
    await mutate({ action: "companion.snooze", version: current.version });
  }

  async function setCompanionEnabled(enabled: boolean): Promise<void> {
    if (!token) throw new AssistantClientError("assistant_credential_pairing_required");
    const current = await assistantCall<AssistantSettingsView>(token, "/settings");
    await assistantCall(token, "/settings", { version: current.version, companion: { murmurEnabled: enabled } }, "PUT");
    await refresh();
  }

  selectTab("sessions");
  return {
    setPetAppearance,
    snoozeCompanion,
    setCompanionEnabled,
    setCompanionAvailability(reason: string | null): void {
      companionAvailability = reason;
      renderPreferences();
    },
    async companionCall(path: string, body?: unknown): Promise<unknown> {
      if (!token) throw new AssistantClientError("assistant_credential_pairing_required");
      return assistantCall(token, path, body);
    },
    reconnectCompanion(): void {
      eventGeneration++;
      stopEvents?.();
      stopEvents = undefined;
      void (async () => {
        await connecting?.catch(() => undefined);
        await connect(false);
      })().catch(() => undefined);
    },
    async open(draft?: string, target: Tab = "sessions"): Promise<void> {
      host.hidden = false;
      void canReturnToCodex().then((available) => {
        if (disposed || codexReturnAvailable === available) return;
        codexReturnAvailable = available;
        if (!host.hidden) renderSessions();
      }).catch(() => undefined);
      appearance.hidden = false;
      selectTab(target);
      if (draft) {
        command.input.value = draft;
        command.input.focus();
      } else close.focus();
      await perform(async () => {
        await connect(true);
        await refreshVisible();
        if (draft?.trim() && !host.hidden) commandForm.requestSubmit();
      });
    },
    async reuse(): Promise<void> {
      // 启动时仅复用现有授权，首次配对由打开面板触发。
      await connect(false).catch(() => undefined);
    },
    close(): void {
      host.hidden = true;
      appearance.hidden = true;
    },
    dispose(): void {
      disposed = true;
      eventGeneration++;
      stopEvents?.();
    },
  };
}
