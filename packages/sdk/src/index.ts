import { randomUUID } from "node:crypto";
import {
  expressionStates,
  petStates,
  type AgentReminderCancelInput,
  type AgentReminderCancelReceipt,
  type AgentReminderInput,
  type AgentReminderList,
  type AgentReminderReceipt,
  type AgentReminderRescheduleInput,
  type AgentReminderRescheduleReceipt,
  type DailyReminderCancelInput,
  type DailyReminderCancelReceipt,
  type DailyReminderInput,
  type DailyReminderList,
  type DailyReminderReceipt,
  type DailyReminderRescheduleInput,
  type DailyReminderRescheduleReceipt,
  type CodexUsageWindow,
  type DailyReminderRescheduleTargetList,
  type ObservedSession,
  type PetState,
  type SessionObservationEventInput,
  type WeeklyReminderInput,
  type WeeklyReminderList,
  type WeeklyReminderReceipt,
  type WeeklyReminderRescheduleInput,
  type WeeklyReminderRescheduleReceipt,
  type WeeklyReminderRescheduleTargetList,
  type WorkBriefing,
} from "@maneki-pet/core";
import {
  ManekiClientError,
  createTransport,
  readPairedCredential,
  type ManekiClientOptions,
  type PairedCredential,
} from "./transport.js";

export { ManekiClientError, readPairedCredential, type ManekiClientOptions, type PairedCredential };
export { expressionStates };
export type ExpressionState = typeof expressionStates[number];

export function isExpressionState(value: unknown): value is ExpressionState {
  return expressionStates.some((state) => state === value);
}

export interface UnifiedClientOptions extends ManekiClientOptions {
  /** 跨进程续租同一表达来源时显式提供 UUID。 */
  sourceId?: string;
}

/**
 * 统一 Maneki v2 客户端：单个凭证按授权 scope 使用观察、表达、简报与提醒全部能力。
 */
export function createManekiClient(options: UnifiedClientOptions) {
  const sourceId = options.sourceId ?? randomUUID();
  if (!/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(sourceId)) {
    throw new ManekiClientError("sourceId 必须为小写 UUID");
  }
  const exchange = createTransport(options);

  return {
    sourceId,
    credential: (): PairedCredential => exchange.credential(),

    identity: async (signal?: AbortSignal) => {
      const body = await exchange("GET", "/v1/identity", undefined, signal ? { signal } : undefined);
      return body as { clientId: string; name: string; scopes: string[] };
    },

    reportClaudeUsage: async (windows: CodexUsageWindow[]): Promise<void> => {
      await exchange("POST", "/v1/usage/claude-code/report", { windows }, { expectedStatuses: [202], maxBytes: 4096 });
    },

    // ---- Observe ----
    reportSession: async (event: SessionObservationEventInput, signal?: AbortSignal): Promise<ObservedSession> => {
      const body = await exchange("POST", "/v1/observations/event", (headers) => {
        if (headers["x-maneki-focus-hint"] === "1") return event;
        const { focusHint: _local, ...compatible } = event;
        return compatible;
      }, signal ? { signal } : undefined);
      return body.session as ObservedSession;
    },

    // ---- Express ----
    getState: async (signal?: AbortSignal): Promise<PetState> => {
      const body = await exchange("GET", "/v1/expressions/state", undefined, signal ? { signal } : undefined);
      const current = petStates.find((entry) => entry === body.state);
      if (!current) throw new ManekiClientError("Runtime 状态响应格式无效");
      return current;
    },

    setState: async (state: ExpressionState, signal?: AbortSignal): Promise<PetState> => {
      if (!isExpressionState(state)) throw new ManekiClientError("无效的表达状态");
      const body = await exchange("POST", "/v1/expressions/state", { sourceId, state }, signal ? { signal } : undefined);
      const current = petStates.find((entry) => entry === body.state);
      if (!current) throw new ManekiClientError("Runtime 状态响应格式无效");
      return current;
    },

    say: async (text: string, opts?: { ttlMs?: number; signal?: AbortSignal }) => {
      const payload = {
        text,
        ...(opts?.ttlMs !== undefined ? { ttlMs: opts.ttlMs } : {}),
      };
      const body = await exchange("POST", "/v1/expressions/say", payload, opts?.signal ? { signal: opts.signal } : undefined);
      return body as { accepted: boolean; suppressed?: string; ttlMs?: number };
    },

    play: async (action: string, signal?: AbortSignal) => {
      const body = await exchange("POST", "/v1/expressions/play", { action }, signal ? { signal } : undefined);
      return body as { accepted: boolean; action: string };
    },

    // ---- Briefing ----
    getBriefing: async (signal?: AbortSignal): Promise<WorkBriefing> => {
      const body = await exchange("GET", "/v1/briefing", undefined, signal ? { signal } : undefined);
      return body as unknown as WorkBriefing;
    },

    // ---- One-shot Reminders ----
    createReminder: async (input: AgentReminderInput, signal?: AbortSignal): Promise<AgentReminderReceipt> =>
      (await exchange("POST", "/v1/reminders", input, signal ? { signal } : undefined)) as unknown as AgentReminderReceipt,

    listReminders: async (signal?: AbortSignal): Promise<AgentReminderList> =>
      (await exchange("GET", "/v1/reminders/pending", undefined, signal ? { signal } : undefined)) as unknown as AgentReminderList,

    cancelReminder: async (input: AgentReminderCancelInput, signal?: AbortSignal): Promise<AgentReminderCancelReceipt> =>
      (await exchange("POST", "/v1/reminders/cancel", input, signal ? { signal } : undefined)) as unknown as AgentReminderCancelReceipt,

    rescheduleReminder: async (input: AgentReminderRescheduleInput, signal?: AbortSignal): Promise<AgentReminderRescheduleReceipt> =>
      (await exchange("POST", "/v1/reminders/reschedule", input, signal ? { signal } : undefined)) as unknown as AgentReminderRescheduleReceipt,

    // ---- Recurring Reminders (daily / weekdays / weekly) ----
    createDailyReminder: async (input: DailyReminderInput, signal?: AbortSignal): Promise<DailyReminderReceipt> =>
      (await exchange("POST", "/v1/recurring-reminders", input, signal ? { signal } : undefined)) as unknown as DailyReminderReceipt,

    listDailyReminders: async (signal?: AbortSignal): Promise<DailyReminderList> =>
      (await exchange("GET", "/v1/recurring-reminders", undefined, signal ? { signal } : undefined)) as unknown as DailyReminderList,

    cancelDailyReminder: async (input: DailyReminderCancelInput, signal?: AbortSignal): Promise<DailyReminderCancelReceipt> =>
      (await exchange("POST", "/v1/recurring-reminders/cancel", input, signal ? { signal } : undefined)) as unknown as DailyReminderCancelReceipt,

    listDailyRescheduleTargets: async (signal?: AbortSignal): Promise<DailyReminderRescheduleTargetList> =>
      (await exchange("GET", "/v1/recurring-reminders/reschedule/targets", undefined, signal ? { signal } : undefined)) as unknown as DailyReminderRescheduleTargetList,

    rescheduleDailyReminder: async (input: DailyReminderRescheduleInput, signal?: AbortSignal): Promise<DailyReminderRescheduleReceipt> =>
      (await exchange("POST", "/v1/recurring-reminders/reschedule", input, signal ? { signal } : undefined)) as unknown as DailyReminderRescheduleReceipt,

    createWeekdayReminder: async (input: DailyReminderInput, signal?: AbortSignal): Promise<DailyReminderReceipt> =>
      (await exchange("POST", "/v1/recurring-reminders/weekdays", input, signal ? { signal } : undefined)) as unknown as DailyReminderReceipt,

    listWeekdayReminders: async (signal?: AbortSignal): Promise<DailyReminderList> =>
      (await exchange("GET", "/v1/recurring-reminders/weekdays", undefined, signal ? { signal } : undefined)) as unknown as DailyReminderList,

    cancelWeekdayReminder: async (input: DailyReminderCancelInput, signal?: AbortSignal): Promise<DailyReminderCancelReceipt> =>
      (await exchange("POST", "/v1/recurring-reminders/weekdays/cancel", input, signal ? { signal } : undefined)) as unknown as DailyReminderCancelReceipt,

    listWeekdayRescheduleTargets: async (signal?: AbortSignal): Promise<DailyReminderRescheduleTargetList> =>
      (await exchange("GET", "/v1/recurring-reminders/weekdays/reschedule/targets", undefined, signal ? { signal } : undefined)) as unknown as DailyReminderRescheduleTargetList,

    rescheduleWeekdayReminder: async (input: DailyReminderRescheduleInput, signal?: AbortSignal): Promise<DailyReminderRescheduleReceipt> =>
      (await exchange("POST", "/v1/recurring-reminders/weekdays/reschedule", input, signal ? { signal } : undefined)) as unknown as DailyReminderRescheduleReceipt,

    createWeeklyReminder: async (input: WeeklyReminderInput, signal?: AbortSignal): Promise<WeeklyReminderReceipt> =>
      (await exchange("POST", "/v1/recurring-reminders/weekly", input, signal ? { signal } : undefined)) as unknown as WeeklyReminderReceipt,

    listWeeklyReminders: async (signal?: AbortSignal): Promise<WeeklyReminderList> =>
      (await exchange("GET", "/v1/recurring-reminders/weekly", undefined, signal ? { signal } : undefined)) as unknown as WeeklyReminderList,

    cancelWeeklyReminder: async (input: DailyReminderCancelInput, signal?: AbortSignal): Promise<DailyReminderCancelReceipt> =>
      (await exchange("POST", "/v1/recurring-reminders/weekly/cancel", input, signal ? { signal } : undefined)) as unknown as DailyReminderCancelReceipt,

    listWeeklyRescheduleTargets: async (signal?: AbortSignal): Promise<WeeklyReminderRescheduleTargetList> =>
      (await exchange("GET", "/v1/recurring-reminders/weekly/reschedule/targets", undefined, signal ? { signal } : undefined)) as unknown as WeeklyReminderRescheduleTargetList,

    rescheduleWeeklyReminder: async (input: WeeklyReminderRescheduleInput, signal?: AbortSignal): Promise<WeeklyReminderRescheduleReceipt> =>
      (await exchange("POST", "/v1/recurring-reminders/weekly/reschedule", input, signal ? { signal } : undefined)) as unknown as WeeklyReminderRescheduleReceipt,
  };
}

export type ManekiClient = ReturnType<typeof createManekiClient>;
export type {
  AgentReminderCancelInput,
  AgentReminderCancelReceipt,
  AgentReminderInput,
  AgentReminderList,
  AgentReminderReceipt,
  AgentReminderRescheduleInput,
  AgentReminderRescheduleReceipt,
  DailyReminderCancelInput,
  DailyReminderCancelReceipt,
  DailyReminderInput,
  DailyReminderList,
  DailyReminderReceipt,
  DailyReminderRescheduleInput,
  DailyReminderRescheduleReceipt,
  DailyReminderRescheduleTargetList,
  ObservedSession,
  PetState,
  SessionObservationEventInput,
  WeeklyReminderInput,
  WeeklyReminderList,
  WeeklyReminderReceipt,
  WeeklyReminderRescheduleInput,
  WeeklyReminderRescheduleReceipt,
  WeeklyReminderRescheduleTargetList,
  WorkBriefing,
};
