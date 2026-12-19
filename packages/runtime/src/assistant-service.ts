import { createHash, randomUUID } from "node:crypto";
import {
  localTimeToUtc,
  normalizeAgentReminder,
  normalizeAgentReminderCancelInput,
  normalizeAgentReminderRescheduleInput,
  parsePersonalIntent,
  sessionProgressReply,
  todoText,
  validDateOnly,
  type AgentReminderCancelReceipt,
  type AgentReminderList,
  type AgentReminderReceipt,
  type AgentReminderRescheduleReceipt,
  type CompanionPreferences,
  type DailyQuotaPolicy,
  type PersonalReminder,
  type PersonalTodo,
  type SessionObservationSource,
  type SystemNotifier,
} from "@maneki-pet/core";
import type { CompanionService } from "./companion-service.js";
import { CompanionStore } from "./companion-store.js";
import { DailyRoutine } from "./daily-routine.js";
import { AssistantStore } from "./assistant-store.js";
import {
  AssistantError,
  parseSettingsUpdate,
  readAssistantSettings,
  settingsView,
} from "./assistant-settings.js";
import { ReminderScheduler } from "./reminder-scheduler.js";
import { RecurringReminders } from "./daily-reminders.js";
import type { EventFeed } from "./events.js";
import type { NotificationBudget } from "./quota.js";
import { validateObject } from "./validate.js";

const fingerprint = (raw: Record<string, unknown>) =>
  createHash("sha256")
    .update(
      JSON.stringify(
        Object.keys(raw)
          .sort()
          .map((key) => [key, raw[key]]),
      ),
    )
    .digest("hex");

const requestId = (raw: unknown): string => {
  if (typeof raw !== "string" || !/^[A-Za-z0-9_-]{1,80}$/.test(raw)) {
    throw new AssistantError(400, "request_id_invalid");
  }
  return raw;
};

const text = (raw: unknown, max: number): string => {
  if (typeof raw !== "string" || !raw.trim() || raw.length > max) {
    throw new AssistantError(400, "text_invalid");
  }
  return raw.trim();
};

export interface AssistantServiceOptions {
  store: AssistantStore;
  configDir: string;
  feed: EventFeed;
  quota: DailyQuotaPolicy;
  notifications: NotificationBudget;
  notifier: SystemNotifier;
  dnd: () => boolean;
  active: (client: string) => boolean;
  now?: () => number;
  expressionState?: () => string;
  observations?: () => SessionObservationSource[];
  observationReport?: () => { host: string; receivedAt: number } | undefined;
}

/**
 * v2 精简助理服务：无 LLM 对话、无外挂记忆、无语音引擎。
 * 专注个人待办、单次与重复提醒调度、跨 Agent 守夜观察与确定性快捷指令。
 */
export class AssistantService {
  companion?: CompanionService;
  readonly routine: DailyRoutine;
  private readonly store: AssistantStore;
  private readonly now: () => number;
  private readonly scheduler: ReminderScheduler;
  private readonly dailyReminders: RecurringReminders;
  private readonly weekdayReminders: RecurringReminders;
  private readonly weeklyReminders: RecurringReminders;
  private readonly confirmations = new Map<
    string,
    { client: string; scope: "history" | "todos"; revision: number; epoch: number; expires: number }
  >();
  private stopped = false;

  constructor(private readonly deps: AssistantServiceOptions) {
    this.store = deps.store;
    this.now = deps.now ?? Date.now;
    this.routine = new DailyRoutine(this.store, this.now, frequencyChanged => {
      if (frequencyChanged) this.companion?.policyChanged();
      deps.feed.publish("assistant.changed", { revision: this.store.revision(), routine: true });
    });
    this.dailyReminders = new RecurringReminders(this.store, this.now, "daily");
    this.weekdayReminders = new RecurringReminders(this.store, this.now, "weekday");
    this.weeklyReminders = new RecurringReminders(this.store, this.now, "weekly");
    this.scheduler = new ReminderScheduler(
      this.store,
      deps.notifier,
      deps.notifications,
      deps.dnd,
      deps.feed,
      this.now,
      [this.dailyReminders, this.weekdayReminders, this.weeklyReminders],
    );
  }

  start(): void {
    this.store.recover();
    this.scheduler.wake();
    this.companion?.wake();
  }

  async stop(): Promise<void> {
    this.stopped = true;
    this.routine.stop();
    await this.companion?.stop();
    await this.scheduler.stop();
  }

  checkRoutineClient(client: string) {
    if (this.stopped || !this.deps.active(client)) throw new AssistantError(403, "desktop_scope_required");
  }

  wakeReminders(): void {
    this.scheduler.wake();
  }

  private changed(): void {
    this.deps.feed.publish("assistant.changed", { revision: this.store.revision() });
    this.scheduler.wake();
  }

  snapshot() {
    const companion = this.companion ? new CompanionStore(this.store) : undefined;
    return {
      revision: this.store.revision(),
      epoch: this.store.epoch(),
      settings: settingsView(readAssistantSettings(this.store), companion),
      todos: this.store.todos(),
      reminders: this.store.reminders(),
      messages: this.store.messages(Number.MAX_SAFE_INTEGER, 24),
      observationReport: this.deps.observationReport?.(),
      ...(this.deps.observations ? { observations: this.deps.observations() } : {}),
    };
  }

  history(before: number) {
    return { messages: this.store.messages(before, 24) };
  }

  settings() {
    const companion = this.companion ? new CompanionStore(this.store) : undefined;
    return settingsView(readAssistantSettings(this.store), companion);
  }

  updateSettings(raw: unknown) {
    const companionStore = this.companion ? new CompanionStore(this.store) : undefined;
    const saved = this.store.transaction(() => {
      const current = readAssistantSettings(this.store);
      const { next, companion } = parseSettingsUpdate(raw, current);
      if (companion !== undefined && companionStore) {
        if (!companion || typeof companion !== "object" || Array.isArray(companion)) {
          throw new AssistantError(400, "companion_settings_invalid");
        }
        const raw = companion as Record<string, unknown>;
        const currentPrefs = companionStore.readPreferences();
        const enabled = raw.murmurEnabled === undefined ? currentPrefs.murmurEnabled : raw.murmurEnabled;
        const snoozed = raw.murmurSnoozedUntil === undefined ? currentPrefs.murmurSnoozedUntil : raw.murmurSnoozedUntil;
        if (typeof enabled !== "boolean" || (snoozed !== null && (typeof snoozed !== "number" || !Number.isSafeInteger(snoozed) || snoozed < 0))) {
          throw new AssistantError(400, "companion_settings_invalid");
        }
        const nextPrefs: CompanionPreferences = { murmurEnabled: enabled, murmurSnoozedUntil: snoozed };
        companionStore.writePreferences(nextPrefs);
      }
      this.store.set("settings", JSON.stringify(next));
      this.store.changed();
      return next;
    });
    this.changed();
    this.companion?.policyChanged();
    return settingsView(saved, companionStore);
  }

  /** 确定性快捷指令入口（零 LLM 依赖）：查进度、记待办、设提醒、查/改/删待办与提醒。 */
  submit(client: string, raw: Record<string, unknown>): Record<string, unknown> {
    if (this.stopped) throw new AssistantError(503, "assistant_stopping");
    const id = requestId(raw.requestId);
    const input = text(raw.text, 512);
    const hash = fingerprint({ text: input });
    const existing = this.store.request(client, id);
    if (existing) {
      if (existing.hash !== hash) throw new AssistantError(409, "request_id_conflict");
      return {
        requestId: id,
        status: existing.status,
        reply: this.store.message(existing.reply_seq),
      };
    }

    const replyText = this.executeQuickCommand(client, id, input);
    const reply = this.store.transaction(() => {
      const userSeq = this.store.append("user", input);
      this.store.createRequest(client, id, hash, userSeq);
      const replySeq = this.store.append("assistant", replyText);
      this.store.settleRequest(client, id, "completed", replySeq, null);
      this.store.changed();
      return this.store.message(replySeq);
    });
    this.changed();
    return { requestId: id, status: "completed", reply };
  }

  request(client: string, id: string) {
    const row = this.store.request(client, requestId(id));
    if (!row) throw new AssistantError(404, "request_not_found");
    return {
      requestId: row.request_id,
      status: row.status,
      code: row.code,
      reply: this.store.message(row.reply_seq),
    };
  }

  private executeQuickCommand(client: string, reqId: string, input: string): string {
    if (this.deps.observations) {
      const progress = sessionProgressReply(input, this.deps.observations());
      if (progress !== null) return progress;
    }
    const settings = readAssistantSettings(this.store);
    const intent = parsePersonalIntent(input, this.now(), settings.timeZone);
    switch (intent.kind) {
      case "todo": {
        this.applyMutation(client, {
          requestId: `${reqId}-todo`,
          action: "todo.create",
          title: intent.title,
          ...(intent.dueDate ? { dueDate: intent.dueDate } : {}),
        });
        return `已记录待办：「${intent.title}」${intent.dueDate ? `（截止 ${intent.dueDate}）` : ""}。`;
      }
      case "reminder": {
        this.applyMutation(client, {
          requestId: `${reqId}-rem`,
          action: "reminder.create",
          message: intent.message,
          remindAt: intent.remindAt,
        });
        return `已安排提醒：「${intent.message}」（${new Date(intent.remindAt).toLocaleString("zh-CN", { timeZone: settings.timeZone })}）。`;
      }
      case "list": {
        if (intent.entity === "todo") {
          const items = this.store.todos().filter((item) =>
            intent.filter === "completed" ? item.completed : intent.filter === "open" ? !item.completed : true,
          );
          if (!items.length) return "当前没有符合条件的待办。";
          return items
            .slice(0, 15)
            .map((item) => `- [${item.completed ? "x" : " "}] ${item.title}${item.dueDate ? `（${item.dueDate}）` : ""}`)
            .join("\n");
        }
        const reminders = this.store.reminders().filter((item) => item.status === "pending");
        if (!reminders.length) return "当前没有待触发的提醒。";
        return reminders
          .slice(0, 15)
          .map((item) => `- ${item.message}（${new Date(item.remindAt).toLocaleString("zh-CN", { timeZone: item.timeZone })}）`)
          .join("\n");
      }
      case "complete": {
        const matches = this.store.todos().filter((item) => !item.completed && item.title.includes(intent.title));
        if (matches.length !== 1) return matches.length ? "找到多条同名待办，请在面板里直接勾选。" : "未找到对应的待办。";
        const target = matches[0]!;
        this.applyMutation(client, {
          requestId: `${reqId}-done`,
          action: "todo.update",
          id: target.id,
          version: target.version,
          completed: true,
        });
        return `已完成待办：「${target.title}」。`;
      }
      case "delete": {
        const matches = this.store.todos().filter((item) => item.title.includes(intent.title));
        if (matches.length !== 1) return matches.length ? "找到多条同名待办，请在面板里确认删除。" : "未找到对应的待办。";
        const target = matches[0]!;
        this.applyMutation(client, {
          requestId: `${reqId}-del`,
          action: "todo.delete",
          id: target.id,
          version: target.version,
        });
        return `已删除待办：「${target.title}」。`;
      }
      case "reminder.cancel": {
        const matches = this.store.reminders().filter((item) => item.status === "pending" && item.message.includes(intent.title));
        if (matches.length !== 1) return matches.length ? "找到多条同名提醒，请在面板里确认取消。" : "未找到对应的待触发提醒。";
        const target = matches[0]!;
        this.applyMutation(client, {
          requestId: `${reqId}-rcancel`,
          action: "reminder.delete",
          id: target.id,
          version: target.version,
        });
        return `已取消提醒：「${target.message}」。`;
      }
      case "clarify":
        return intent.text;
      default:
        return "我是守夜人与提醒助手（无内置大模型）。可以输入：「半小时后提醒我休息」、「待办：明天交周报」、「哪个会话在等我」或「查看会话进度」；深度对话请交给你的 Bot 或编程 Agent。";
    }
  }

  // ---- Agent Reminder APIs (unified `remind` scope, strictly scoped by clientId) ----

  createAgentReminder(client: string, raw: unknown): Record<string, unknown> {
    const input = normalizeAgentReminder(raw);
    if (!input) throw new AssistantError(400, "reminder_input_invalid");
    const { requestId: id, message, afterSeconds } = input;
    return this.applyMutation(client, { action: "reminder.create", requestId: id, message }, afterSeconds);
  }

  listAgentReminders(creator: string): AgentReminderList {
    return { reminders: this.store.listAgentReminders(creator) };
  }

  cancelAgentReminder(client: string, creator: string, raw: unknown): AgentReminderCancelReceipt {
    const input = normalizeAgentReminderCancelInput(raw);
    if (!input) throw new AssistantError(400, "reminder_cancel_input_invalid");
    const { requestId: id, reminderId, version } = input;
    const hash = fingerprint({ action: "reminder.cancel", ...input });
    const receipt = { requestId: id, reminderId, cancelled: true } satisfies AgentReminderCancelReceipt;
    const changed = this.store.transaction(() => {
      const cached = this.store.mutation(client, id);
      if (cached) {
        if (cached.hash !== hash) throw new AssistantError(409, "request_id_conflict");
        if (cached.result !== JSON.stringify(receipt)) throw new AssistantError(503, "reminder_cancel_receipt_unavailable");
        return false;
      }
      this.requirePendingAgentReminder(creator, reminderId, version);
      this.store.deleteReminder(reminderId);
      this.store.rememberMutation(client, id, hash, receipt);
      this.store.changed();
      return true;
    });
    if (changed) this.changed();
    return receipt;
  }

  rescheduleAgentReminder(client: string, creator: string, raw: unknown): AgentReminderRescheduleReceipt {
    const input = normalizeAgentReminderRescheduleInput(raw);
    if (!input) throw new AssistantError(400, "reminder_reschedule_input_invalid");
    const { requestId: id, reminderId, version, afterSeconds } = input;
    const hash = fingerprint({ action: "reminder.reschedule", ...input });
    const nextVersion = version + 1;
    const { receipt, changed } = this.store.transaction(() => {
      const cached = this.store.mutation(client, id);
      if (cached) {
        if (cached.hash !== hash) throw new AssistantError(409, "request_id_conflict");
        let stored: Partial<AgentReminderRescheduleReceipt> | null;
        try {
          stored = JSON.parse(cached.result);
        } catch {
          throw new AssistantError(503, "reminder_reschedule_receipt_unavailable");
        }
        const remindAt = stored?.remindAt;
        if (typeof remindAt !== "number" || !Number.isSafeInteger(remindAt) || remindAt <= 0 || !Number.isSafeInteger(nextVersion)) {
          throw new AssistantError(503, "reminder_reschedule_receipt_unavailable");
        }
        const restored = { requestId: id, reminderId, remindAt, version: nextVersion };
        if (cached.result !== JSON.stringify(restored)) {
          throw new AssistantError(503, "reminder_reschedule_receipt_unavailable");
        }
        return { receipt: restored, changed: false };
      }
      this.requirePendingAgentReminder(creator, reminderId, version);
      if (!Number.isSafeInteger(nextVersion)) throw new AssistantError(409, "reminder_version_exhausted");
      const now = this.now();
      const remindAt = now + afterSeconds * 1000;
      const nextReceipt = { requestId: id, reminderId, remindAt, version: nextVersion };
      this.store.consumeAgentReminderQuota("reschedule", client, now);
      this.store.rescheduleReminder(reminderId, remindAt);
      this.store.rememberMutation(client, id, hash, nextReceipt);
      this.store.changed();
      return { receipt: nextReceipt, changed: true };
    });
    if (changed) this.changed();
    return receipt;
  }

  private requirePendingAgentReminder(creator: string, reminderId: string, version: number): void {
    const target = this.store.agentReminderTarget(creator, reminderId);
    if (!target) throw new AssistantError(404, "reminder_not_found");
    if (target.version !== version) throw new AssistantError(409, "version_conflict");
    if (target.status !== "pending" || target.attempts !== 0) throw new AssistantError(409, "reminder_not_pending");
  }

  createDailyReminder(clientId: string, raw: unknown) {
    const receipt = this.dailyReminders.create(clientId, raw);
    this.scheduler.wake();
    return receipt;
  }
  listDailyReminders(clientId: string) {
    return this.dailyReminders.list(clientId);
  }
  listDailyRescheduleTargets(ownerId: string) {
    return this.dailyReminders.listRescheduleTargets(ownerId);
  }
  rescheduleDailyReminder(actorId: string, ownerId: string, raw: unknown) {
    const { receipt, changed } = this.dailyReminders.reschedule(actorId, ownerId, raw);
    if (changed) this.scheduler.wake();
    return receipt;
  }
  cancelDailyReminder(clientId: string, raw: unknown) {
    const receipt = this.dailyReminders.cancel(clientId, raw);
    this.scheduler.wake();
    return receipt;
  }

  createWeekdayReminder(clientId: string, raw: unknown) {
    const receipt = this.weekdayReminders.create(clientId, raw);
    this.scheduler.wake();
    return receipt;
  }
  listWeekdayReminders(clientId: string) {
    return this.weekdayReminders.list(clientId);
  }
  listWeekdayRescheduleTargets(ownerId: string) {
    return this.weekdayReminders.listRescheduleTargets(ownerId);
  }
  rescheduleWeekdayReminder(actorId: string, ownerId: string, raw: unknown) {
    const { receipt, changed } = this.weekdayReminders.reschedule(actorId, ownerId, raw);
    if (changed) this.scheduler.wake();
    return receipt;
  }
  cancelWeekdayReminder(clientId: string, raw: unknown) {
    const receipt = this.weekdayReminders.cancel(clientId, raw);
    this.scheduler.wake();
    return receipt;
  }

  createWeeklyReminder(clientId: string, raw: unknown) {
    const receipt = this.weeklyReminders.createWeekly(clientId, raw);
    this.scheduler.wake();
    return receipt;
  }
  listWeeklyReminders(clientId: string) {
    return this.weeklyReminders.listWeekly(clientId);
  }
  listWeeklyRescheduleTargets(ownerId: string) {
    return this.weeklyReminders.listWeeklyRescheduleTargets(ownerId);
  }
  rescheduleWeeklyReminder(actorId: string, ownerId: string, raw: unknown) {
    const { receipt, changed } = this.weeklyReminders.rescheduleWeekly(actorId, ownerId, raw);
    if (changed) this.scheduler.wake();
    return receipt;
  }
  cancelWeeklyReminder(clientId: string, raw: unknown) {
    const receipt = this.weeklyReminders.cancel(clientId, raw);
    this.scheduler.wake();
    return receipt;
  }

  // ---- Desktop Mutations ----

  mutation(client: string, raw: Record<string, unknown>): Record<string, unknown> {
    return this.applyMutation(client, raw);
  }

  private applyMutation(
    client: string,
    raw: Record<string, unknown>,
    afterSeconds?: number,
  ): Record<string, unknown> {
    const id = requestId(raw.requestId);
    const hash = fingerprint(afterSeconds === undefined ? raw : { ...raw, afterSeconds });
    const cached = this.store.mutation(client, id);
    if (cached) {
      if (cached.hash !== hash) throw new AssistantError(409, "request_id_conflict");
      return JSON.parse(cached.result) as Record<string, unknown>;
    }
    if (raw.action === "companion.snooze") {
      if (
        Object.keys(raw).length !== 3 ||
        !Object.hasOwn(raw, "version") ||
        !Number.isSafeInteger(raw.version) ||
        Number(raw.version) < 0
      ) {
        throw new AssistantError(400, "mutation_invalid");
      }
      let result: { murmurSnoozedUntil: number; settingsVersion: number };
      try {
        result = this.store.transaction(() => {
          const settings = readAssistantSettings(this.store);
          if (raw.version !== settings.version) throw new AssistantError(409, "settings_conflict");
          const companion = new CompanionStore(this.store);
          const preferences = companion.readPreferences();
          const murmurSnoozedUntil = this.now() + 7_200_000;
          companion.writePreferences({ ...preferences, murmurSnoozedUntil });
          settings.version++;
          this.store.set("settings", JSON.stringify(settings));
          const res = { murmurSnoozedUntil, settingsVersion: settings.version };
          this.store.rememberMutation(client, id, hash, res);
          this.store.changed();
          return res;
        });
      } catch (error) {
        if (error instanceof AssistantError) {
          if (error.code === "companion_state_unavailable") {
            try {
              this.companion?.status();
            } catch {
              // ignore
            }
          }
          throw error;
        }
        this.companion?.storageFailure();
        throw new AssistantError(503, "companion_state_unavailable");
      }
      this.changed();
      this.companion?.policyChanged();
      return result;
    }

    const checked = validateObject(raw, {
      requestId: { type: "string", required: true, maxLength: 80 },
      action: {
        type: "string",
        required: true,
        enumValues: [
          "todo.create",
          "todo.update",
          "todo.delete",
          "reminder.create",
          "reminder.update",
          "reminder.delete",
          "reminder.ack",
          "reminder.retry",
        ],
        maxLength: 30,
      },
      id: { type: "string", required: false, maxLength: 80 },
      version: { type: "number", required: false, min: 1 },
      title: { type: "string", required: false, maxLength: 200 },
      notes: { type: "string", required: false, maxLength: 2000 },
      dueDate: { type: "string", required: false, maxLength: 10 },
      completed: { type: "boolean", required: false },
      message: { type: "string", required: false, maxLength: 512 },
      todoId: { type: "string", required: false, maxLength: 80 },
      remindLocal: { type: "string", required: false, maxLength: 16 },
      remindAt: { type: "number", required: false, min: 1 },
    });
    if (!checked.ok) throw new AssistantError(400, "mutation_invalid");
    if (
      ["reminder.ack", "reminder.retry"].includes(String(raw.action)) &&
      Object.keys(raw).some((key) => !["requestId", "action", "id", "version"].includes(key))
    ) {
      throw new AssistantError(400, "mutation_invalid");
    }

    const settings = readAssistantSettings(this.store);
    const result = this.store.transaction(() => {
      let out: Record<string, unknown>;
      if (String(raw.action).startsWith("todo.")) {
        const creating = raw.action === "todo.create";
        const current = creating ? undefined : this.store.todo(String(raw.id));
        if (!creating && !current) throw new AssistantError(404, "todo_not_found");
        if (current && raw.version !== current.version) throw new AssistantError(409, "version_conflict");
        if (raw.action === "todo.delete") {
          this.store.deleteTodo(current!.id);
          out = { todoId: current!.id, deleted: true };
        } else {
          if (creating && this.store.todos().length >= 200) throw new AssistantError(409, "todo_limit");
          const parsed = todoText(
            raw.title === undefined ? (current?.title ?? "") : text(raw.title, 200),
            this.now(),
            settings.timeZone,
          );
          const dueDate =
            raw.dueDate === undefined
              ? (current?.dueDate ?? parsed.dueDate)
              : raw.dueDate === ""
                ? null
                : String(raw.dueDate);
          if (dueDate !== null && !validDateOnly(dueDate)) throw new AssistantError(400, "date_invalid");
          const item: PersonalTodo = {
            id: current?.id ?? randomUUID(),
            title: text(parsed.title, 200),
            notes: raw.notes === undefined ? (current?.notes ?? "") : String(raw.notes),
            dueDate,
            completed: raw.completed === undefined ? (current?.completed ?? false) : Boolean(raw.completed),
            version: (current?.version ?? 0) + 1,
            createdAt: current?.createdAt ?? new Date(this.now()).toISOString(),
            updatedAt: new Date(this.now()).toISOString(),
          };
          this.store.saveTodo(item);
          out = { todoId: item.id };
        }
      } else {
        const creating = raw.action === "reminder.create";
        const current = creating ? undefined : this.store.reminder(String(raw.id));
        if (!creating && !current) throw new AssistantError(404, "reminder_not_found");
        if (current && raw.version !== current.version) throw new AssistantError(409, "version_conflict");
        if (raw.action === "reminder.delete") {
          this.store.deleteReminder(current!.id);
          out = { reminderId: current!.id, deleted: true };
        } else if (raw.action === "reminder.ack") {
          if (!["accepted", "failed"].includes(current!.status)) throw new AssistantError(409, "reminder_not_delivered");
          const seenAt = current!.seenAt ?? this.now();
          this.store.acknowledgeReminder(current!.id, seenAt);
          out = { reminderId: current!.id, seenAt };
        } else if (raw.action === "reminder.retry") {
          if (current!.status !== "failed") throw new AssistantError(409, "reminder_not_failed");
          if (current!.todoId) {
            const todo = this.store.todo(current!.todoId);
            if (!todo || todo.completed) throw new AssistantError(409, "todo_unavailable");
          }
          this.store.retryReminder(current!.id);
          out = { reminderId: current!.id, retried: true };
        } else {
          if (current && current.status !== "pending") throw new AssistantError(409, "reminder_not_pending");
          const now = this.now();
          if (afterSeconds !== undefined) this.store.consumeAgentReminderQuota("creation", client, now);
          if (creating && this.store.reminders().length >= 200) throw new AssistantError(409, "reminder_limit");
          const todoId = current?.todoId ?? (raw.todoId ? String(raw.todoId) : null);
          if (todoId) {
            const todo = this.store.todo(todoId);
            if (!todo || todo.completed) throw new AssistantError(409, "todo_unavailable");
            if (creating && this.store.reminders().some((r) => r.todoId === todoId)) {
              throw new AssistantError(409, "reminder_already_linked");
            }
          }
          if (raw.remindAt !== undefined && raw.remindLocal !== undefined) throw new AssistantError(400, "time_invalid");
          const remindAt =
            afterSeconds !== undefined
              ? now + afterSeconds * 1000
              : raw.remindLocal !== undefined
                ? localTimeToUtc(String(raw.remindLocal), settings.timeZone)
                : raw.remindAt !== undefined
                  ? Number(raw.remindAt)
                  : (current?.remindAt ?? null);
          if (remindAt === null || !Number.isSafeInteger(remindAt) || remindAt <= now || remindAt > now + 366 * 86_400_000) {
            throw new AssistantError(400, "future_time_required");
          }
          const item: PersonalReminder = {
            id: current?.id ?? randomUUID(),
            todoId,
            message: text(raw.message ?? current?.message, 512),
            remindAt,
            timeZone: settings.timeZone,
            status: "pending",
            attempts: current?.attempts ?? 0,
            code: null,
            version: (current?.version ?? 0) + 1,
          };
          this.store.saveReminder(item);
          out =
            afterSeconds === undefined
              ? { reminderId: item.id }
              : ({ requestId: id, reminderId: item.id, remindAt } satisfies AgentReminderReceipt);
        }
      }
      this.store.rememberMutation(client, id, hash, out);
      this.store.changed();
      return out;
    });
    this.changed();
    return result;
  }

  preview(client: string, scope: unknown) {
    if (scope !== "history" && scope !== "todos") throw new AssistantError(400, "clear_scope_invalid");
    for (const [key, value] of this.confirmations) {
      if (value.expires < this.now()) this.confirmations.delete(key);
    }
    if (this.confirmations.size >= 32) throw new AssistantError(429, "confirmation_limit");
    const confirmationId = randomUUID();
    this.confirmations.set(confirmationId, {
      client,
      scope,
      revision: this.store.revision(),
      epoch: this.store.epoch(),
      expires: this.now() + 60_000,
    });
    return {
      confirmationId,
      scope,
      count: scope === "todos" ? this.store.todos().length : this.store.messageCount(),
      expiresAt: this.now() + 60_000,
    };
  }

  clear(client: string, id: unknown) {
    if (typeof id !== "string") throw new AssistantError(400, "confirmation_invalid");
    const confirmation = this.confirmations.get(id);
    if (!confirmation || confirmation.client !== client || confirmation.expires < this.now()) {
      this.confirmations.delete(id);
      throw new AssistantError(409, "confirmation_expired");
    }
    this.confirmations.delete(id);
    if (confirmation.revision !== this.store.revision() || confirmation.epoch !== this.store.epoch()) {
      throw new AssistantError(409, "state_changed");
    }
    this.store.transaction(() => {
      if (confirmation.scope === "todos") this.store.clearTodos();
      else this.store.clearHistory();
    });
    this.changed();
    return { cleared: confirmation.scope, revision: this.store.revision(), epoch: this.store.epoch() };
  }
}
