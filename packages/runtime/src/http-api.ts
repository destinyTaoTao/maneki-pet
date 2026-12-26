import { createServer, type IncomingMessage, type Server, type ServerResponse } from "node:http";
import { randomBytes } from "node:crypto";

import {
  CLAUDE_CODE_USAGE_CLIENT,
  isApiUsageProvider,
  isUsageProvider,
  localParts,
  type AgentUsageView,
  type DailyQuotaPolicy,
  type WorkBriefing,
} from "@maneki-pet/core";

import {
  ADMIN_SCOPE,
  ALL_SCOPES,
  ASSISTANT_SCOPE,
  BRIEFING_SCOPE,
  CLIENT_NAME_PATTERN,
  DESKTOP_SCOPE,
  EXPRESS_SCOPE,
  EXTERNAL_SCOPES,
  type ExternalScope,
  OBSERVE_SCOPE,
  REMIND_SCOPE,
  SETTINGS_SCOPE,
  TicketIssuer,
  checkHost,
  checkOrigin,
  clientIdentityProof,
  generateToken,
  hashToken,
  parseBearer,
  runtimeIdentityProof,
} from "./auth.js";
import type { EventFeed } from "./events.js";
import { expressionStates, type ExpressionStateFeed } from "./expression-state.js";
import { limitsView, type NotificationBudget, type RuntimeLimitsConfig } from "./quota.js";
import type { RuntimeStore } from "./store.js";
import { validateObject } from "./validate.js";
import type { AssistantService } from "./assistant-service.js";
import { handleAssistantHttp } from "./assistant-http.js";
import { ObservationReportError, type SessionObservations } from "./session-observations.js";
import { AssistantError } from "./assistant-settings.js";
import { parseClaudeUsageReport } from "./claude-usage.js";
import { CodexUsage, type ReadCodexUsage } from "./codex-usage.js";
import type { MultiProviderUsageManager } from "./api-usage-providers.js";
import { UsageConfigError } from "./usage-config.js";

const MAX_BODY_BYTES = 64 * 1024;
const EXPRESSION_SAY_WINDOW_MS = 60_000;
const EXPRESSION_SAY_MAX_PER_MIN = 20;

const recurringRoutes = [
  {
    path: "/v1/recurring-reminders",
    adminPath: "/v1/admin/recurring-reminders",
    list: "listDailyReminders",
    create: "createDailyReminder",
    cancel: "cancelDailyReminder",
    targets: "listDailyRescheduleTargets",
    reschedule: "rescheduleDailyReminder",
  },
  {
    path: "/v1/recurring-reminders/weekdays",
    adminPath: "/v1/admin/recurring-reminders/weekdays",
    list: "listWeekdayReminders",
    create: "createWeekdayReminder",
    cancel: "cancelWeekdayReminder",
    targets: "listWeekdayRescheduleTargets",
    reschedule: "rescheduleWeekdayReminder",
  },
  {
    path: "/v1/recurring-reminders/weekly",
    adminPath: "/v1/admin/recurring-reminders/weekly",
    list: "listWeeklyReminders",
    create: "createWeeklyReminder",
    cancel: "cancelWeeklyReminder",
    targets: "listWeeklyRescheduleTargets",
    reschedule: "rescheduleWeeklyReminder",
  },
] as const;

type RecurringRoute = typeof recurringRoutes[number];

export interface LocalHttpApiDeps {
  assistant?: AssistantService;
  observations?: SessionObservations;
  readCodexUsage?: ReadCodexUsage;
  usageManager?: MultiProviderUsageManager;
  host: string;
  port: number;
  store: RuntimeStore;
  tickets: TicketIssuer;
  originAllowlist: string[];
  instanceId: string;
  version: string;
  rootToken: string;
  config: RuntimeLimitsConfig;
  quotaPolicy: DailyQuotaPolicy;
  notifications: NotificationBudget;
  feed: EventFeed;
  expressions: ExpressionStateFeed;
  dnd: { get(): boolean; set(value: boolean): void };
  onShutdown?: () => void;
  onClientRevoked: (clientId: string) => void;
}

interface AuthedClient {
  clientId: string;
  name: string;
  scopes: string[];
}

export class LocalHttpApi {
  private server: Server | undefined;
  private stopping = false;
  private stopPromise: Promise<void> | undefined;
  private readonly sayRates = new Map<string, number[]>();
  private readonly codexUsage: CodexUsage;
  private claudeUsage: { clientId: string; snapshot: NonNullable<AgentUsageView["snapshot"]> } | undefined;

  constructor(private readonly deps: LocalHttpApiDeps) {
    this.codexUsage = new CodexUsage(deps.readCodexUsage);
  }

  async start(): Promise<{ port: number }> {
    const server = createServer((req, res) => {
      void this.handle(req, res).catch(() => this.sendJson(res, 500, { error: "internal error" }));
    });
    this.server = server;
    await new Promise<void>((resolve, reject) => {
      server.once("error", reject);
      server.listen(this.deps.port, this.deps.host, () => resolve());
    });
    return { port: (server.address() as { port: number }).port };
  }

  get rawServer(): Server {
    if (!this.server) throw new Error("http api not started");
    return this.server;
  }

  async stop(): Promise<void> {
    if (this.stopPromise) return this.stopPromise;
    const server = this.server;
    if (!server) return;
    this.stopping = true;
    this.codexUsage.close();
    this.deps.usageManager?.close();
    this.stopPromise = new Promise<void>((resolve) => {
      let done = false;
      const finish = () => {
        if (done) return;
        done = true;
        clearTimeout(force);
        this.server = undefined;
        resolve();
      };
      const force = setTimeout(() => {
        server.closeAllConnections();
        finish();
      }, 1_000);
      force.unref();
      server.close(() => finish());
      server.closeIdleConnections();
    });
    return this.stopPromise;
  }

  private async handle(req: IncomingMessage, res: ServerResponse): Promise<void> {
    if (this.stopping) {
      res.setHeader("connection", "close");
      this.sendJson(res, 503, { error: "runtime_stopping" });
      return;
    }
    const address = this.server?.address();
    const boundPort = typeof address === "object" && address ? address.port : this.deps.port;
    const expectedHost = `${this.deps.host}:${boundPort}`;

    const hostCheck = checkHost(req.headers.host, expectedHost);
    if (!hostCheck.ok) {
      this.sendJson(res, hostCheck.status, { error: hostCheck.reason });
      return;
    }
    const originCheck = checkOrigin(req.headers.origin, this.deps.originAllowlist);
    if (!originCheck.ok) {
      this.sendJson(res, originCheck.status, { error: originCheck.reason });
      return;
    }
    if (req.headers.origin) {
      res.setHeader("access-control-allow-origin", req.headers.origin);
      res.setHeader("vary", "Origin");
      res.setHeader("access-control-allow-headers", "Authorization, Content-Type");
      res.setHeader("access-control-allow-methods", "GET, POST, PUT, DELETE, OPTIONS");
    }
    if (req.method === "OPTIONS") {
      res.writeHead(204);
      res.end();
      return;
    }

    const url = (req.url ?? "/").split("?")[0] ?? "/";
    const method = req.method ?? "GET";

    if (method === "GET" && url === "/v1/health") {
      this.handleHealth(req, res, boundPort);
      return;
    }

    if (url.startsWith("/v1/assistant/")) res.setHeader("cache-control", "no-store");
    const client = this.authenticate(req, res);
    if (!client) return;

    if (method === "GET" && url === "/v1/identity") {
      res.setHeader("cache-control", "no-store");
      this.sendJson(res, 200, { clientId: client.clientId, name: client.name, scopes: client.scopes });
      return;
    }

    // ---- Observations (multi-agent watchdog) ----
    if (method === "POST" && url === "/v1/observations/event") {
      if (!hasAnyScope(client, OBSERVE_SCOPE, DESKTOP_SCOPE, ADMIN_SCOPE)) {
        this.forbidden(res, "observe scope required");
        return;
      }
      if (!this.deps.observations) {
        this.sendJson(res, 503, { error: "observations_unavailable" });
        return;
      }
      const body = await this.readJson(req, res, 16 * 1024);
      if (body === undefined) return;
      try {
        // 进程线索只留在桌面快照，避免上报响应把 PID 带入 CLI 输出或宿主日志。
        const { focusHint: _localOnly, focusPidAt: _localTime, ...session } = this.deps.observations.reportEvent(client.clientId, body);
        this.sendJson(res, 202, { accepted: true, session });
      } catch (error) {
        if (!(error instanceof ObservationReportError)) throw error;
        this.sendJson(res, error.status, { error: error.message });
      }
      return;
    }

    if (method === "POST" && url === "/v1/observations/sessions") {
      if (!hasAnyScope(client, OBSERVE_SCOPE, DESKTOP_SCOPE, ADMIN_SCOPE)) {
        this.forbidden(res, "observe scope required");
        return;
      }
      if (!this.deps.observations) {
        this.sendJson(res, 503, { error: "observations_unavailable" });
        return;
      }
      const body = await this.readJson(req, res);
      if (body === undefined) return;
      try {
        this.deps.observations.report(client.clientId, body);
        res.setHeader("x-maneki-project-parent", "1");
        res.setHeader("x-maneki-focus-hint", "1");
        res.setHeader("x-maneki-wait-start", "1");
        this.sendJson(res, 202, { accepted: true });
      } catch (error) {
        if (!(error instanceof ObservationReportError)) throw error;
        this.sendJson(res, error.status, { error: error.message });
      }
      return;
    }

    if (method === "POST" && (url === "/v1/observations/dismiss" || url === "/v1/observations/ack")) {
      if (!hasScope(client, DESKTOP_SCOPE)) {
        this.forbidden(res, "desktop scope required");
        return;
      }
      if (!this.deps.observations) {
        this.sendJson(res, 503, { error: "observations_unavailable" });
        return;
      }
      const body = await this.readJson(req, res, 2048);
      if (body === undefined) return;
      try {
        if (url === "/v1/observations/ack") {
          this.deps.observations.acknowledge(body);
          this.sendJson(res, 200, { acknowledged: true });
        } else {
          this.deps.observations.dismiss(body);
          this.sendJson(res, 200, { dismissed: true });
        }
      } catch (error) {
        if (!(error instanceof ObservationReportError)) throw error;
        this.sendJson(res, error.status, { error: error.message });
      }
      return;
    }

    // ---- Work Briefing ----
    if (method === "GET" && url === "/v1/briefing") {
      if (!hasAnyScope(client, BRIEFING_SCOPE, DESKTOP_SCOPE, ASSISTANT_SCOPE, ADMIN_SCOPE)) {
        this.forbidden(res, "briefing scope required");
        return;
      }
      if (!this.deps.observations) {
        this.sendJson(res, 503, { error: "observations_unavailable" });
        return;
      }
      res.setHeader("cache-control", "no-store");
      const personal = this.deps.store.assistantStore();
      const timeZone = personal.briefingTimeZone();
      const date = localParts(Date.now(), timeZone).date;
      const briefing: WorkBriefing = { date, timeZone, ...personal.dueTodos(date), ...this.deps.observations.briefing() };
      this.sendJson(res, 200, briefing);
      return;
    }

    // ---- External Expression (state / say / play) ----
    if ((method === "GET" || method === "POST") && url === "/v1/expressions/state") {
      if (!hasAnyScope(client, EXPRESS_SCOPE, DESKTOP_SCOPE, ADMIN_SCOPE)) {
        this.forbidden(res, "express scope required");
        return;
      }
      if (method === "POST") {
        const body = await this.readJson(req, res);
        if (body === undefined) return;
        const checked = validateObject(body, {
          sourceId: { type: "string", required: true, maxLength: 36 },
          state: { type: "string", required: true, maxLength: 20, enumValues: expressionStates },
        });
        if (!checked.ok || !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(checked.value.sourceId as string)) {
          this.sendJson(res, 400, { error: checked.ok ? "sourceId must be a UUID" : checked.reason });
          return;
        }
        if (!this.deps.expressions.update(client.clientId, checked.value.sourceId as string, checked.value.state as typeof expressionStates[number])) {
          this.sendJson(res, 429, { error: "expression source limit reached" });
          return;
        }
      }
      this.sendJson(res, method === "POST" ? 202 : 200, { state: this.deps.expressions.current() });
      return;
    }

    if (method === "POST" && url === "/v1/expressions/say") {
      if (!hasAnyScope(client, EXPRESS_SCOPE, DESKTOP_SCOPE, ADMIN_SCOPE)) {
        this.forbidden(res, "express scope required");
        return;
      }
      const body = await this.readJson(req, res, 4096);
      if (body === undefined) return;
      const checked = validateObject(body, {
        text: { type: "string", required: true, maxLength: 160 },
        ttlMs: { type: "number", required: false, min: 2000, max: 15000 },
      });
      if (!checked.ok) {
        this.sendJson(res, 400, { error: checked.reason });
        return;
      }
      const cleanText = String(checked.value.text).replace(/[\x00-\x1f\x7f]/g, " ").replace(/\s+/g, " ").trim();
      if (!cleanText) {
        this.sendJson(res, 400, { error: "text must not be empty" });
        return;
      }
      if (!this.admitSayRate(client.clientId)) {
        this.sendJson(res, 429, { error: "expression_say_rate_limited" });
        return;
      }
      if (this.deps.dnd.get()) {
        this.sendJson(res, 202, { accepted: false, suppressed: "dnd" });
        return;
      }
      const ttlMs = checked.value.ttlMs !== undefined ? Math.round(Number(checked.value.ttlMs)) : 6000;
      this.deps.feed.publish("expression.say", {
        clientId: client.clientId,
        sourceName: client.name,
        text: cleanText,
        ttlMs,
      });
      this.sendJson(res, 202, { accepted: true, ttlMs });
      return;
    }

    if (method === "POST" && url === "/v1/expressions/play") {
      if (!hasAnyScope(client, EXPRESS_SCOPE, DESKTOP_SCOPE, ADMIN_SCOPE)) {
        this.forbidden(res, "express scope required");
        return;
      }
      const body = await this.readJson(req, res, 2048);
      if (body === undefined) return;
      const checked = validateObject(body, {
        action: { type: "string", required: true, maxLength: 48 },
      });
      if (!checked.ok || !/^[a-z0-9][a-z0-9_-]{0,47}$/.test(String(checked.value.action))) {
        this.sendJson(res, 400, { error: "invalid action id" });
        return;
      }
      this.deps.feed.publish("expression.play", {
        clientId: client.clientId,
        action: String(checked.value.action),
      });
      this.sendJson(res, 202, { accepted: true, action: String(checked.value.action) });
      return;
    }

    // ---- Unified Agent Reminders (`remind` scope, strictly scoped to own clientId) ----
    if (url.startsWith("/v1/reminders")) {
      await this.handleAgentReminders(req, res, client, method, url);
      return;
    }

    const recurring = recurringRoutes.find(
      (route) =>
        url === route.path ||
        url === `${route.path}/cancel` ||
        url === `${route.path}/reschedule` ||
        url === `${route.path}/reschedule/targets`,
    );
    if (recurring) {
      await this.handleRecurringReminders(req, res, client, method, url, recurring);
      return;
    }

    const adminRecurring = recurringRoutes.find((route) => url === route.adminPath || url === `${route.adminPath}/cancel`);
    if (adminRecurring) {
      await this.handleAdminRecurring(req, res, client, method, url, adminRecurring);
      return;
    }

    // ---- Assistant / Desktop Snapshot, Todos, Reminders, Settings, Companion ----
    if (url.startsWith("/v1/assistant/")) {
      if (!this.deps.assistant) {
        this.sendJson(res, 503, { error: "assistant_unavailable" });
        return;
      }
      await handleAssistantHttp(req, res, client, this.deps.assistant, (maxBytes) =>
        this.readJson(req, res, maxBytes ?? MAX_BODY_BYTES),
      );
      return;
    }

    // ---- Pairing, Client Management & Shutdown ----
    if (method === "POST" && url === "/v1/pair") {
      if (!hasScope(client, ADMIN_SCOPE)) {
        this.forbidden(res, "pairing requires admin scope");
        return;
      }
      const body = await this.readJson(req, res);
      if (body === undefined) return;
      const checked = validateObject(body, {
        name: { type: "string", required: true, maxLength: 64 },
        scopes: { type: "string", required: true, maxLength: 200 },
        uniqueName: { type: "boolean", required: false },
      });
      if (!checked.ok) {
        this.sendJson(res, 400, { error: checked.reason });
        return;
      }
      const name = String(checked.value.name);
      if (!CLIENT_NAME_PATTERN.test(name)) {
        this.sendJson(res, 400, { error: "invalid client name" });
        return;
      }
      const scopes = [...new Set(String(checked.value.scopes).split(",").map((s) => s.trim()).filter(Boolean))];
      if (scopes.length === 0 || scopes.some((s) => !ALL_SCOPES.includes(s as typeof ALL_SCOPES[number]) || s === ADMIN_SCOPE)) {
        this.sendJson(res, 400, { error: "invalid or disallowed scopes" });
        return;
      }
      if (checked.value.uniqueName === true && this.deps.store.findActiveClientByName(name)) {
        this.sendJson(res, 409, { error: "client_name_conflict" });
        return;
      }
      const token = generateToken();
      const clientId = `client-${randomBytes(6).toString("hex")}`;
      const now = new Date().toISOString();
      this.deps.store.createClient({ clientId, name, tokenHash: hashToken(token), scopes, createdAt: now });
      this.deps.store.audit("client.paired", clientId, { name, scopes }, now);
      this.sendJson(res, 200, { clientId, name, scopes, token });
      return;
    }

    if (method === "GET" && url === "/v1/clients") {
      if (!hasAnyScope(client, ADMIN_SCOPE, DESKTOP_SCOPE, ASSISTANT_SCOPE)) {
        this.forbidden(res, "listing clients requires desktop or admin scope");
        return;
      }
      const clients = this.deps.store
        .listClients()
        .filter((record) => record.clientId !== "root")
        .map((record) => ({
          clientId: record.clientId,
          name: record.name,
          scopes: record.scopes,
          createdAt: record.createdAt,
          revokedAt: record.revokedAt,
        }));
      this.sendJson(res, 200, { clients });
      return;
    }

    const pathRevoke = method === "POST" ? /^\/v1\/clients\/(client-[0-9a-f]{12})\/revoke$/.exec(url) : null;
    if ((method === "POST" && url === "/v1/clients/revoke") || pathRevoke) {
      if (!hasAnyScope(client, ADMIN_SCOPE, DESKTOP_SCOPE)) {
        this.forbidden(res, "revoking clients requires admin or desktop scope");
        return;
      }
      const body = pathRevoke ? { clientId: pathRevoke[1]! } : await this.readJson(req, res);
      if (body === undefined) return;
      const checked = validateObject(body, {
        clientId: { type: "string", required: false, maxLength: 64 },
        name: { type: "string", required: false, maxLength: 64 },
      });
      if (!checked.ok || (!checked.value.clientId && !checked.value.name)) {
        this.sendJson(res, 400, { error: "clientId or name required" });
        return;
      }
      const target = checked.value.clientId
        ? this.deps.store.findClient(String(checked.value.clientId))
        : this.deps.store.findActiveClientByName(String(checked.value.name)) ??
          this.deps.store.findLatestClientByName(String(checked.value.name));
      if (!target) {
        this.sendJson(res, 404, { error: "unknown client" });
        return;
      }
      if (target.clientId === "root" || target.scopes.includes(ADMIN_SCOPE)) {
        this.sendJson(res, 409, { error: "cannot revoke root identity" });
        return;
      }
      if (!hasScope(client, ADMIN_SCOPE) &&
        (target.scopes.length === 0 || !target.scopes.every((scope) => EXTERNAL_SCOPES.includes(scope as ExternalScope)))) {
        this.forbidden(res, "desktop can only revoke external clients");
        return;
      }
      if (!target.revokedAt) {
        const now = new Date().toISOString();
        this.deps.store.revokeClient(target.clientId, now);
        this.deps.store.audit("client.revoked", target.clientId, { name: target.name, by: client.clientId }, now);
      }
      this.deps.tickets.revokeClient(target.clientId);
      this.deps.expressions.revokeClient(target.clientId);
      this.deps.observations?.revokeClient(target.clientId);
      if (this.claudeUsage?.clientId === target.clientId) this.claudeUsage = undefined;
      this.deps.onClientRevoked(target.clientId);
      this.sendJson(res, 200, { revoked: target.clientId, name: target.name });
      return;
    }

    if (method === "POST" && url === "/v1/ws-ticket") {
      if (!hasAnyScope(client, EXPRESS_SCOPE, DESKTOP_SCOPE, ASSISTANT_SCOPE)) {
        this.forbidden(res, "ws ticket requires desktop, assistant, or express scope");
        return;
      }
      const issued = this.deps.tickets.issue({
        clientId: client.clientId,
        origin: req.headers.origin,
        scopes: client.scopes,
      });
      this.sendJson(res, 200, issued);
      return;
    }

    if (method === "GET" && url === "/v1/limits") {
      this.sendJson(res, 200, limitsView(this.deps.config, this.deps.quotaPolicy, this.deps.store, this.deps.notifications));
      return;
    }

    if (method === "GET" && url === "/v1/usage/providers") {
      if (!hasScope(client, DESKTOP_SCOPE)) {
        this.forbidden(res, "desktop scope required");
        return;
      }
      res.setHeader("cache-control", "no-store");
      this.sendJson(res, 200, { providers: this.deps.usageManager?.listConfigs() ?? [] });
      return;
    }

    const usageConfigMatch = /^\/v1\/usage\/([a-z0-9-]+)\/config$/.exec(url);
    if (usageConfigMatch && (method === "PUT" || method === "DELETE")) {
      const provider = usageConfigMatch[1]!;
      if (!isApiUsageProvider(provider)) {
        this.sendJson(res, 404, { error: "not_found" });
        return;
      }
      if (!hasScope(client, DESKTOP_SCOPE)) {
        this.forbidden(res, "desktop scope required");
        return;
      }
      if (!this.deps.usageManager) {
        this.sendJson(res, 503, { error: "usage_unavailable" });
        return;
      }
      res.setHeader("cache-control", "no-store");
      try {
        if (method === "DELETE") {
          this.sendJson(res, 200, { config: this.deps.usageManager.deleteConfig(provider) });
          return;
        }
        const body = await this.readJson(req, res, 4096);
        if (body === undefined) return;
        const allowedKeys = new Set(["apiKey", "region", "targetBalance"]);
        if (Object.keys(body).some((key) => !allowedKeys.has(key))) {
          this.sendJson(res, 400, { error: "unknown_usage_config_field" });
          return;
        }
        const config = this.deps.usageManager.updateConfig(provider, body);
        this.sendJson(res, 200, { config });
      } catch (error) {
        if (error instanceof UsageConfigError) {
          this.sendJson(res, error.status, { error: error.code });
          return;
        }
        throw error;
      }
      return;
    }

    const usageMatch = /^\/v1\/usage\/([a-z0-9-]+)(\/refresh)?$/.exec(url);
    if (usageMatch && ((method === "GET" && !usageMatch[2]) || (method === "POST" && usageMatch[2] === "/refresh"))) {
      const provider = usageMatch[1]!;
      const isRefresh = usageMatch[2] === "/refresh";
      if (!isUsageProvider(provider) || (provider === "claude-code" && isRefresh)) {
        this.sendJson(res, 404, { error: "not_found" });
        return;
      }
      if (!hasScope(client, DESKTOP_SCOPE)) {
        this.forbidden(res, "desktop scope required");
        return;
      }
      res.setHeader("cache-control", "no-store");
      if (provider === "claude-code") {
        const usage: AgentUsageView = this.claudeUsage
          ? { status: "ready", snapshot: this.claudeUsage.snapshot }
          : { status: "idle", snapshot: null };
        this.sendJson(res, 200, usage);
        return;
      }
      if (provider === "codex") {
        const usage = isRefresh ? await this.codexUsage.refresh() : this.codexUsage.current();
        this.sendJson(res, 200, usage);
        return;
      }
      if (!this.deps.usageManager) {
        this.sendJson(res, 503, { error: "usage_unavailable" });
        return;
      }
      if (provider === "antigravity") {
        const usage = isRefresh
          ? await this.deps.usageManager.antigravity.refresh()
          : this.deps.usageManager.antigravity.current();
        this.sendJson(res, 200, usage);
        return;
      }
      const usage = isRefresh
        ? await this.deps.usageManager.refreshApi(provider)
        : this.deps.usageManager.currentApi(provider);
      this.sendJson(res, 200, usage);
      return;
    }

    if (method === "POST" && url === "/v1/usage/claude-code/report") {
      if (client.name !== CLAUDE_CODE_USAGE_CLIENT || !hasScope(client, OBSERVE_SCOPE)) {
        this.forbidden(res, "Claude Code usage reporter required");
        return;
      }
      const body = await this.readJson(req, res, 1024);
      if (body === undefined) return;
      // 等待读取请求体期间，来源可能已经被撤销。
      const reporter = this.deps.store.findClient(client.clientId);
      if (!reporter || reporter.revokedAt) {
        this.sendJson(res, 401, { error: "invalid or revoked token" });
        return;
      }
      const windows = parseClaudeUsageReport(body);
      if (!windows) {
        this.sendJson(res, 400, { error: "invalid_claude_usage_report" });
        return;
      }
      this.claudeUsage = { clientId: client.clientId, snapshot: { observedAt: Date.now(), windows } };
      this.sendJson(res, 202, { ok: true });
      return;
    }

    if (method === "GET" && url === "/v1/dnd") {
      const value = this.deps.dnd.get();
      this.sendJson(res, 200, { enabled: value, dnd: value });
      return;
    }

    if (method === "POST" && url === "/v1/dnd") {
      if (!hasAnyScope(client, SETTINGS_SCOPE, DESKTOP_SCOPE, ADMIN_SCOPE)) {
        this.forbidden(res, "changing dnd requires settings scope");
        return;
      }
      const body = await this.readJson(req, res);
      if (body === undefined) return;
      const checked = validateObject(body, {
        enabled: { type: "boolean", required: false },
        dnd: { type: "boolean", required: false },
      });
      const rawValue = checked.ok ? (checked.value.enabled ?? checked.value.dnd) : undefined;
      if (!checked.ok || typeof rawValue !== "boolean") {
        this.sendJson(res, 400, { error: "boolean enabled or dnd required" });
        return;
      }
      const value = rawValue;
      this.deps.dnd.set(value);
      this.deps.store.audit("dnd.changed", client.clientId, { enabled: value, dnd: value }, new Date().toISOString());
      this.deps.feed.publish("dnd.changed", { enabled: value, dnd: value });
      this.deps.assistant?.companion?.policyChanged();
      if (!value) this.deps.assistant?.wakeReminders();
      this.sendJson(res, 200, { enabled: value, dnd: value });
      return;
    }

    if (method === "POST" && url === "/v1/shutdown") {
      if (!hasScope(client, ADMIN_SCOPE)) {
        this.forbidden(res, "shutdown requires admin scope");
        return;
      }
      this.deps.store.audit("runtime.shutdown_requested", client.clientId, {}, new Date().toISOString());
      this.sendJson(res, 200, { stopping: true });
      this.deps.onShutdown?.();
      return;
    }

    this.sendJson(res, 404, { error: "not_found" });
  }

  private handleHealth(req: IncomingMessage, res: ServerResponse, boundPort: number): void {
    const challenge = req.headers["x-maneki-challenge"];
    const clientIdHeader = req.headers["x-maneki-client-id"];
    if (challenge !== undefined && (typeof challenge !== "string" || !/^[A-Za-z0-9_-]{32,128}$/.test(challenge))) {
      this.sendJson(res, 400, { error: "invalid challenge" });
      return;
    }
    if (clientIdHeader !== undefined && (typeof clientIdHeader !== "string" || !/^client-[0-9a-f]{12}$/.test(clientIdHeader))) {
      this.sendJson(res, 400, { error: "invalid client id" });
      return;
    }
    let clientProof: string | undefined;
    if (typeof clientIdHeader === "string" && typeof challenge === "string") {
      const record = this.deps.store.findClient(clientIdHeader);
      if (record && !record.revokedAt) {
        clientProof = clientIdentityProof(record.tokenHash, record.clientId, challenge, this.deps.instanceId, boundPort);
      }
    }
    res.setHeader("cache-control", "no-store");
    if (clientProof && this.deps.observations) res.setHeader("x-maneki-focus-hint", "1");
    this.sendJson(res, 200, {
      status: "ok",
      version: this.deps.version,
      protocolVersion: 2,
      instanceId: this.deps.instanceId,
      ...(typeof challenge === "string" && !clientIdHeader
        ? { identityProof: runtimeIdentityProof(this.deps.rootToken, challenge, 2, this.deps.instanceId, boundPort) }
        : {}),
      ...(clientProof ? { clientProof } : {}),
    });
  }

  private async handleAgentReminders(
    req: IncomingMessage,
    res: ServerResponse,
    client: AuthedClient,
    method: string,
    url: string,
  ): Promise<void> {
    if (!hasAnyScope(client, REMIND_SCOPE, ADMIN_SCOPE)) {
      this.forbidden(res, "remind scope required");
      return;
    }
    if (!this.deps.assistant) {
      this.sendJson(res, 503, { error: "assistant_unavailable" });
      return;
    }
    res.setHeader("cache-control", "no-store");
    try {
      if (method === "GET" && url === "/v1/reminders/pending") {
        this.sendJson(res, 200, this.deps.assistant.listAgentReminders(client.clientId));
        return;
      }
      if (method === "POST" && (url === "/v1/reminders" || url === "/v1/reminders/cancel" || url === "/v1/reminders/reschedule")) {
        const body = await this.readJson(req, res, 8 * 1024);
        if (body === undefined) return;
        const result =
          url === "/v1/reminders"
            ? this.deps.assistant.createAgentReminder(client.clientId, body)
            : url === "/v1/reminders/cancel"
              ? this.deps.assistant.cancelAgentReminder(client.clientId, client.clientId, body)
              : this.deps.assistant.rescheduleAgentReminder(client.clientId, client.clientId, body);
        this.sendJson(res, 200, result);
        return;
      }
      this.sendJson(res, 404, { error: "not_found" });
    } catch (error) {
      if (!(error instanceof AssistantError)) throw error;
      this.sendJson(res, error.status, { error: error.code });
    }
  }

  private async handleRecurringReminders(
    req: IncomingMessage,
    res: ServerResponse,
    client: AuthedClient,
    method: string,
    url: string,
    route: RecurringRoute,
  ): Promise<void> {
    if (!hasAnyScope(client, REMIND_SCOPE, ADMIN_SCOPE)) {
      this.forbidden(res, "remind scope required");
      return;
    }
    if (!this.deps.assistant) {
      this.sendJson(res, 503, { error: "assistant_unavailable" });
      return;
    }
    res.setHeader("cache-control", "no-store");
    try {
      if (method === "GET" && url === route.path) {
        this.sendJson(res, 200, this.deps.assistant[route.list](client.clientId));
        return;
      }
      if (method === "GET" && url === `${route.path}/reschedule/targets`) {
        this.sendJson(res, 200, this.deps.assistant[route.targets](client.clientId));
        return;
      }
      if (method === "POST" && (url === route.path || url === `${route.path}/cancel` || url === `${route.path}/reschedule`)) {
        const body = await this.readJson(req, res, 8 * 1024);
        if (body === undefined) return;
        const result =
          url === route.path
            ? this.deps.assistant[route.create](client.clientId, body)
            : url === `${route.path}/cancel`
              ? this.deps.assistant[route.cancel](client.clientId, body)
              : this.deps.assistant[route.reschedule](client.clientId, client.clientId, body);
        this.sendJson(res, 200, result);
        return;
      }
      this.sendJson(res, 404, { error: "not_found" });
    } catch (error) {
      if (!(error instanceof AssistantError)) throw error;
      this.sendJson(res, error.status, { error: error.code });
    }
  }

  private async handleAdminRecurring(
    req: IncomingMessage,
    res: ServerResponse,
    client: AuthedClient,
    method: string,
    url: string,
    route: RecurringRoute,
  ): Promise<void> {
    if (!hasScope(client, ADMIN_SCOPE)) {
      this.forbidden(res, "admin scope required");
      return;
    }
    if (!this.deps.assistant) {
      this.sendJson(res, 503, { error: "assistant_unavailable" });
      return;
    }
    if (method !== "POST") {
      this.sendJson(res, 404, { error: "not_found" });
      return;
    }
    const body = await this.readJson(req, res, 8 * 1024);
    if (body === undefined) return;
    const name = body.name;
    if (typeof name !== "string" || !CLIENT_NAME_PATTERN.test(name)) {
      this.sendJson(res, 400, { error: "invalid client name" });
      return;
    }
    const target = this.deps.store.findActiveClientByName(name) ?? this.deps.store.findLatestClientByName(name);
    if (!target) {
      this.sendJson(res, 404, { error: "unknown client" });
      return;
    }
    try {
      if (url === route.adminPath) {
        this.sendJson(res, 200, this.deps.assistant[route.list](target.clientId));
      } else {
        const { name: _ignored, ...cancelBody } = body;
        this.sendJson(res, 200, this.deps.assistant[route.cancel](target.clientId, cancelBody));
      }
    } catch (error) {
      if (!(error instanceof AssistantError)) throw error;
      this.sendJson(res, error.status, { error: error.code });
    }
  }

  private admitSayRate(clientId: string): boolean {
    const now = Date.now();
    const recent = (this.sayRates.get(clientId) ?? []).filter((ts) => now - ts < EXPRESSION_SAY_WINDOW_MS);
    if (recent.length >= EXPRESSION_SAY_MAX_PER_MIN) {
      this.sayRates.set(clientId, recent);
      return false;
    }
    recent.push(now);
    this.sayRates.set(clientId, recent);
    return true;
  }

  private authenticate(req: IncomingMessage, res: ServerResponse): AuthedClient | undefined {
    const parsed = parseBearer(req.headers.authorization);
    if (!parsed.ok) {
      this.sendJson(res, parsed.status, { error: parsed.reason });
      return undefined;
    }
    const record = this.deps.store.findClientByTokenHash(hashToken(parsed.token));
    if (!record || record.revokedAt) {
      this.sendJson(res, 401, { error: "invalid or revoked token" });
      return undefined;
    }
    return { clientId: record.clientId, name: record.name, scopes: record.scopes };
  }

  private async readJson(req: IncomingMessage, res: ServerResponse, maxBytes = MAX_BODY_BYTES): Promise<Record<string, unknown> | undefined> {
    const chunks: Buffer[] = [];
    let total = 0;
    for await (const chunk of req) {
      const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
      total += buf.length;
      if (total > maxBytes) {
        this.sendJson(res, 413, { error: "body too large" });
        return undefined;
      }
      chunks.push(buf);
    }
    if (this.stopping) {
      res.setHeader("connection", "close");
      this.sendJson(res, 503, { error: "runtime_stopping" });
      return undefined;
    }
    try {
      const text = Buffer.concat(chunks).toString("utf8");
      const parsed = text.trim() ? JSON.parse(text) : {};
      if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
        this.sendJson(res, 400, { error: "body must be a JSON object" });
        return undefined;
      }
      return parsed as Record<string, unknown>;
    } catch {
      this.sendJson(res, 400, { error: "invalid JSON body" });
      return undefined;
    }
  }

  private forbidden(res: ServerResponse, reason: string): void {
    this.sendJson(res, 403, { error: reason });
  }

  private sendJson(res: ServerResponse, status: number, body: unknown): void {
    if (res.writableEnded) return;
    res.writeHead(status, { "content-type": "application/json" });
    res.end(JSON.stringify(body));
  }
}

function hasScope(client: AuthedClient, scope: string): boolean {
  return client.scopes.includes(scope);
}

function hasAnyScope(client: AuthedClient, ...scopes: string[]): boolean {
  return scopes.some((scope) => client.scopes.includes(scope));
}
