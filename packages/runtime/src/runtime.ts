import { chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

import { DailyQuotaPolicy, observationHostLabel, type ObservationHost, type SystemNotifier } from "@maneki-pet/core";
import { AssistantService } from "./assistant-service.js";
import { readAssistantSettings } from "./assistant-settings.js";
import { generateToken, hashToken, TicketIssuer } from "./auth.js";
import type { ReadCodexUsage } from "./codex-usage.js";
import type { ReadAntigravityUsage } from "./antigravity-usage.js";
import { MultiProviderUsageManager } from "./api-usage-providers.js";
import type { StoredUsageProviderConfig } from "./usage-config.js";
import type { ApiUsageProvider } from "@maneki-pet/core";
import { CompanionLeases } from "./companion-leases.js";
import { CompanionService } from "./companion-service.js";
import { CompanionStore } from "./companion-store.js";
import { EventFeed } from "./events.js";
import { ExpressionStateFeed } from "./expression-state.js";
import { LocalHttpApi } from "./http-api.js";
import { InstanceLock, RuntimeLifecycle, type RuntimeState } from "./lifecycle.js";
import { loadRuntimeConfig, NotificationBudget } from "./quota.js";
import { RELEASE_VERSION } from "./release-version.js";
import { SessionObservations } from "./session-observations.js";
import { RuntimeStore } from "./store.js";
import { WindowsSystemNotifier } from "./system-notifier.js";
import { WsHub } from "./ws.js";


export interface RuntimeOptions {
  notifier?: SystemNotifier;
  configDir: string;
  port?: number;
  originAllowlist?: string[];
  version?: string;
  log?: (line: string) => void;
  onShutdownError?: () => void;
  wsAuthTimeoutMs?: number;
  readCodexUsage?: ReadCodexUsage;
  readAntigravityUsage?: ReadAntigravityUsage;
  fetchApiUsage?: (
    provider: ApiUsageProvider,
    config: StoredUsageProviderConfig,
    signal: AbortSignal,
  ) => Promise<{ windows: import("@maneki-pet/core").AgentUsageWindow[]; plan?: string; sourceTag?: string; reason?: import("@maneki-pet/core").AgentUsageReason }>;
}

export interface StartedRuntime {
  assistant: AssistantService;
  observations: SessionObservations;
  port: number;
  instanceId: string;
  rootToken: string;
  rootTokenPath: string;
  feed: EventFeed;
  store: RuntimeStore;
  state(): RuntimeState;
  stop(): Promise<void>;
}

/**
 * 共享本机 Runtime 装配（v2）：单实例 OS 锁、SQLite 单一拥有者、
 * 跨宿主会话守夜、可靠提醒调度、外部表达与无模型模板轻陪伴。
 */
export async function startRuntime(options: RuntimeOptions): Promise<StartedRuntime> {
  const lifecycle = new RuntimeLifecycle();
  lifecycle.transition("starting");
  const log = options.log ?? (() => undefined);
  mkdirSync(options.configDir, { recursive: true });
  const lock = new InstanceLock(join(options.configDir, "runtime.lock"));
  lock.acquire();

  type Cleanup = () => void | Promise<void>;
  const cleanup: {
    http?: Cleanup;
    ws?: Cleanup;
    assistant?: Cleanup;
    expressions?: Cleanup;
    observations?: Cleanup;
    audit?: (kind: string, failedStages: string[]) => void;
    database?: Cleanup;
  } = {};
  let stopPromise: Promise<void> | undefined;

  async function release(startupFailed: boolean): Promise<void> {
    lifecycle.transition("stopping");
    const failedStages: string[] = [];
    async function attempt(stage: string, close?: Cleanup): Promise<void> {
      try {
        await close?.();
      } catch {
        failedStages.push(stage);
      }
    }
    const httpDrain = attempt("http", cleanup.http);
    const stoppingAssistant = attempt("assistant", cleanup.assistant);
    await attempt("ws", cleanup.ws);
    await stoppingAssistant;
    await attempt("expressions", cleanup.expressions);
    await attempt("observations", cleanup.observations);
    await httpDrain;
    const kind = startupFailed ? "runtime.start_failed" : failedStages.length ? "runtime.stop_failed" : "runtime.stopped";
    await attempt("audit", () => cleanup.audit?.(kind, [...failedStages]));
    await attempt("database", cleanup.database);
    await attempt("lock", () => lock.release());
    lifecycle.transition("stopped");
    if (failedStages.length && !startupFailed) await attempt("host", options.onShutdownError);
    if (failedStages.length || !startupFailed) {
      await attempt("log", () =>
        log(failedStages.length ? `runtime cleanup failed: ${failedStages.join(", ")}` : "maneki runtime stopped cleanly"),
      );
    }
    if (failedStages.length) throw new Error(`runtime cleanup failed: ${failedStages.join(", ")}`);
  }

  try {
    const store = new RuntimeStore(join(options.configDir, "runtime.db"));
    cleanup.database = () => store.close();
    const { config } = loadRuntimeConfig(options.configDir);

    const storedId = store.kvGet("instanceId");
    const instanceId = storedId || `rt-${generateToken().slice(0, 12)}`;
    if (!storedId) store.kvSet("instanceId", instanceId);
    cleanup.audit = (kind, failedStages) =>
      store.audit(kind, instanceId, failedStages.length ? { failedStages } : {}, new Date().toISOString());

    const root = ensureRootToken(options.configDir, store);
    const feed = new EventFeed();
    const expressions = new ExpressionStateFeed({
      active: (clientId) => {
        const client = store.findClient(clientId);
        return client != null && !client.revokedAt;
      },
      publish: (state) => feed.publish("expression.state", { state }),
    });
    cleanup.expressions = () => expressions.close();

    const dnd = {
      get: (): boolean => store.kvGet("dnd") === "1",
      set: (value: boolean): void => {
        store.kvSet("dnd", value ? "1" : "0");
      },
    };

    let nextResultNoticeAt = 0;
    const publishResult = (host: ObservationHost, count: number, failed: boolean) => {
      const now = Date.now();
      if (now < nextResultNoticeAt || dnd.get() || expressions.current() === "waiting_input") return;
      nextResultNoticeAt = now + 15_000;
      const name = observationHostLabel[host];
      const text = failed
        ? (count === 1 ? `${name} 这轮出错了。` : `${name} 有 ${count} 个会话出错了。`)
        : (count === 1 ? `${name} 这轮完成啦。` : `${name} 有 ${count} 个会话完成了。`);
      feed.publish("expression.say", { text, ttlMs: 4_000, reason: failed ? "session_failed" : "session_completed" });
    };
    const observations = new SessionObservations({
      active: (clientId) => {
        const client = store.findClient(clientId);
        return Boolean(client && !client.revokedAt);
      },
      publish: () => feed.publish("assistant.observations_changed"),
      onAggregateState: (state) => {
        expressions.setObservedState(state);
      },
      onWaitingInput: (notice) => {
        if (!dnd.get()) feed.publish("observations.waiting", notice);
      },
      onWaitingCleared: (notice) => feed.publish("observations.waiting_cleared", notice),
      onFailed: (host, count) => publishResult(host, count, true),
      onCompleted: (host, count) => publishResult(host, count, false),
    });
    cleanup.observations = () => observations.close();

    const tickets = new TicketIssuer();
    const quotaPolicy = new DailyQuotaPolicy(
      {
        proactiveDailyTokenLimit: config.limits.proactiveDailyTokenLimit,
        interactiveDailyTokenLimit: config.limits.interactiveDailyTokenLimit,
      },
      store.asQuotaLedger(),
      () => new Date(),
    );
    const notifications = new NotificationBudget(config.limits.maxNotificationsPerHour);
    const assistantStore = store.assistantStore();
    const assistant = new AssistantService({
      store: assistantStore,
      configDir: options.configDir,
      feed,
      quota: quotaPolicy,
      notifications,
      notifier: options.notifier ?? new WindowsSystemNotifier(),
      dnd: () => dnd.get(),
      active: (clientId) => {
        const client = store.findClient(clientId);
        return Boolean(client && !client.revokedAt);
      },
      expressionState: () => expressions.current(),
      observations: () => observations.snapshot(),
      observationReport: () => observations.latestReport(),
    });
    cleanup.assistant = () => assistant.stop();

    const ws = new WsHub({
      tickets,
      feed,
      clientScopes: (clientId) => {
        const client = store.findClient(clientId);
        return client && !client.revokedAt ? client.scopes : undefined;
      },
      onConnectionClosed: (connectionId) => assistant.companion?.connectionClosed(connectionId),
      ...(options.wsAuthTimeoutMs !== undefined ? { authTimeoutMs: options.wsAuthTimeoutMs } : {}),
      originAllowlist: options.originAllowlist ?? [],
      log,
    });
    const companionStore = new CompanionStore(assistantStore);
    companionStore.initialize(Date.now());
    const companionLeases = new CompanionLeases({
      runtimeEpoch: ws.runtimeEpoch,
      now: Date.now,
      mono: () => performance.now(),
      scopes: (clientId) => {
        const client = store.findClient(clientId);
        return client && !client.revokedAt ? client.scopes : undefined;
      },
      ownsConnection: (clientId, connectionId) => ws.ownsConnection(clientId, connectionId),
      policyRevision: () => assistant.companion?.policyRevision() ?? 0,
    });
    assistant.companion = new CompanionService({
      store: companionStore,
      leases: companionLeases,
      feed,
      runtimeEpoch: ws.runtimeEpoch,
      settings: () => {
        const s = readAssistantSettings(assistantStore);
        return { version: s.version, timeZone: s.timeZone, frequency: assistant.routine.frequency };
      },
      historyEpoch: () => assistantStore.epoch(),
      dnd: () => dnd.get(),
    });

    const usageManager = new MultiProviderUsageManager(options.configDir, {
      ...(options.readAntigravityUsage ? { readAntigravityUsage: options.readAntigravityUsage } : {}),
      ...(options.fetchApiUsage ? { fetchApiUsage: options.fetchApiUsage } : {}),
    });

    const http = new LocalHttpApi({
      assistant,
      observations,
      usageManager,
      ...(options.readCodexUsage ? { readCodexUsage: options.readCodexUsage } : {}),
      host: "127.0.0.1",
      port: options.port ?? 0,
      store,
      tickets,
      originAllowlist: options.originAllowlist ?? [],
      instanceId,
      version: options.version ?? RELEASE_VERSION,
      rootToken: root.token,
      config,
      quotaPolicy,
      notifications,
      feed,
      expressions,
      dnd,
      onShutdown: () => {
        setImmediate(() => {
          void stop().catch(() => undefined);
        });
      },
      onClientRevoked: (clientId) => {
        ws.revokeClient(clientId);
        assistant.companion?.revoke(clientId);
        assistant.routine.revoke(clientId);
      },
    });
    cleanup.http = () => http.stop();

    const { port } = await http.start();
    ws.attach(http.rawServer);
    cleanup.ws = () => ws.detach();
    assistant.start();

    lifecycle.transition("ready");
    store.audit("runtime.started", instanceId, { port }, new Date().toISOString());
    log(`maneki runtime ready: port=${port}`);

    async function stop(): Promise<void> {
      if (stopPromise) return stopPromise;
      if (lifecycle.state === "stopped") return;
      stopPromise = release(false);
      return stopPromise;
    }

    return {
      assistant,
      observations,
      port,
      instanceId,
      rootToken: root.token,
      rootTokenPath: root.path,
      feed,
      store,
      state: () => lifecycle.state,
      stop,
    };
  } catch (error) {
    await release(true).catch(() => undefined);
    throw error;
  }
}

function ensureRootToken(configDir: string, store: RuntimeStore): { token: string; path: string } {
  const path = join(configDir, "root-token");
  if (existsSync(path)) {
    const token = readFileSync(path, "utf8").trim();
    const record = store.findClientByTokenHash(hashToken(token));
    if (record && !record.revokedAt) {
      return { token, path };
    }
  }
  const token = generateToken();
  writeFileSync(path, `${token}\n`, { encoding: "utf8", mode: 0o600 });
  try {
    chmodSync(path, 0o600);
  } catch {
    // Windows ignores POSIX mode
  }
  if (!store.findClient("root")) {
    store.createClient({
      clientId: "root",
      name: "installation-root",
      tokenHash: hashToken(token),
      scopes: ["admin", "desktop", "settings", "notify", "observe", "express", "briefing", "remind"],
      createdAt: new Date().toISOString(),
    });
  }
  return { token, path };
}
