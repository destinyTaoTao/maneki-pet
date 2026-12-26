import { performance } from "node:perf_hooks";
import {
  apiUsageProviders,
  openRouterSpendLabel,
  type AgentUsageReason,
  type AgentUsageView,
  type AgentUsageWindow,
  type ApiUsageProvider,
  type UsageProviderConfigSummary,
  type UsageRegion,
} from "@maneki-pet/core";
import { AntigravityUsage, type ReadAntigravityUsage } from "./antigravity-usage.js";
import { UsageConfigStore, type StoredUsageProviderConfig, type UsageProviderConfigPatch } from "./usage-config.js";

const REFRESH_INTERVAL_MS = 30_000;
const HTTP_TIMEOUT_MS = 8_000;
const MAX_RESPONSE_BYTES = 64 * 1024;
const MAX_DATE_MS = 8_640_000_000_000_000;
const DEFAULT_DEEPSEEK_TARGET = 100;

export type UsageFetch = (url: string, init: RequestInit) => Promise<Response>;

interface ProviderFetchResult {
  windows: AgentUsageWindow[];
  plan?: string;
  sourceTag?: string;
  reason?: AgentUsageReason;
}

const OFFICIAL_URLS = {
  kimiCn: "https://api.kimi.com/coding/v1/usages",
  kimiGlobal: "https://api.kimi.ai/coding/v1/usages",
  glmCn: "https://open.bigmodel.cn/api/monitor/usage/quota/limit",
  glmGlobal: "https://api.z.ai/api/monitor/usage/quota/limit",
  deepseek: "https://api.deepseek.com/user/balance",
  openrouter: "https://openrouter.ai/api/v1/key",
} as const;

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

function clampPercent(value: number): number {
  return Math.min(100, Math.max(0, value));
}

function num(value: unknown): number | undefined {
  if (typeof value === "number" && Number.isFinite(value)) return value;
  if (typeof value === "string" && value.trim()) {
    const parsed = Number(value);
    if (Number.isFinite(parsed)) return parsed;
  }
  return undefined;
}

function parseTimestamp(value: unknown): number | null {
  if (typeof value === "number" && Number.isFinite(value) && value > 0) {
    const ms = value < 1e12 ? Math.round(value * 1000) : Math.round(value);
    return ms > 0 && ms <= MAX_DATE_MS ? ms : null;
  }
  if (typeof value === "string" && value.trim()) {
    const parsed = Date.parse(value.trim());
    if (Number.isFinite(parsed) && parsed > 0 && parsed <= MAX_DATE_MS) return parsed;
  }
  return null;
}

function formatMoney(currency: string, amount: number): string {
  const symbol = currency === "CNY" ? "¥" : currency === "USD" ? "$" : `${currency} `;
  return `${symbol}${amount.toFixed(2)}`;
}

async function readBoundedJson(
  fetchFn: UsageFetch,
  url: string,
  apiKey: string,
  signal: AbortSignal,
): Promise<{ status: number; body?: unknown; reason?: AgentUsageReason }> {
  const parsedUrl = new URL(url);
  if (signal.aborted || parsedUrl.protocol !== "https:") return { status: 0, reason: "network_error" };
  let response: Response;
  try {
    response = await fetchFn(url, {
      method: "GET",
      headers: {
        authorization: `Bearer ${apiKey}`,
        accept: "application/json",
      },
      redirect: "error",
      signal,
    });
  } catch {
    return { status: 0, reason: "network_error" };
  }

  if (signal.aborted || !response.ok) {
    void response.body?.cancel().catch(() => undefined);
    const status = response.status;
    const reason = signal.aborted ? "network_error"
      : status === 401 || status === 403 ? "invalid_key" : status === 429 ? "rate_limited" : "network_error";
    return { status, reason };
  }

  try {
    const reader = response.body?.getReader();
    let bytes: Uint8Array;
    if (reader) {
      const chunks: Uint8Array[] = [];
      let total = 0;
      while (true) {
        const { done, value } = await reader.read();
        if (done) break;
        total += value.byteLength;
        if (signal.aborted || total > MAX_RESPONSE_BYTES) {
          void reader.cancel().catch(() => undefined);
          return { status: response.status, reason: "network_error" };
        }
        chunks.push(value);
      }
      bytes = Buffer.concat(chunks);
    } else {
      const text = await response.text();
      if (Buffer.byteLength(text) > MAX_RESPONSE_BYTES) return { status: response.status, reason: "network_error" };
      bytes = Buffer.from(text, "utf8");
    }
    if (signal.aborted) return { status: response.status, reason: "network_error" };
    return { status: response.status, body: JSON.parse(new TextDecoder().decode(bytes)) };
  } catch {
    return { status: response.status, reason: "network_error" };
  }
}

export function parseKimiCodeUsage(payload: unknown, sourceTag: string): ProviderFetchResult {
  const root = asRecord(payload);
  if (!root) return { windows: [], reason: "network_error" };
  const membership = asRecord(asRecord(root.user)?.membership);
  const rawLevel = typeof membership?.level === "string" ? membership.level : undefined;
  const planMap: Record<string, string> = {
    LEVEL_BASIC: "Basic",
    LEVEL_STANDARD: "Standard",
    LEVEL_ADVANCED: "Advanced",
    LEVEL_PRO: "Pro",
    LEVEL_MAX: "Max",
  };
  const plan = rawLevel ? (planMap[rawLevel] ?? rawLevel.replace(/^LEVEL_/i, "")) : undefined;
  const windows: AgentUsageWindow[] = [];

  if (Array.isArray(root.limits)) {
    for (const entry of root.limits) {
      const item = asRecord(entry);
      const win = asRecord(item?.window);
      const detail = asRecord(item?.detail);
      const limit = num(detail?.limit);
      if (!limit || limit <= 0) continue;
      const used = num(detail?.used);
      const remaining = num(detail?.remaining);
      const computedUsed = used !== undefined ? used : remaining !== undefined ? Math.max(0, limit - remaining) : undefined;
      if (computedUsed === undefined) continue;
      const duration = num(win?.duration);
      const unit = typeof win?.timeUnit === "string" ? win.timeUnit.toUpperCase() : "";
      let durationMinutes: number | null = null;
      if (duration && duration > 0) {
        if (unit.includes("DAY")) durationMinutes = Math.round(duration * 1440);
        else if (unit.includes("HOUR")) durationMinutes = Math.round(duration * 60);
        else durationMinutes = Math.round(duration);
      }
      windows.push({
        durationMinutes,
        usedPercent: clampPercent((computedUsed / limit) * 100),
        resetsAt: parseTimestamp(detail?.resetTime),
      });
    }
  }

  const cycle = asRecord(root.usage);
  const cycleLimit = num(cycle?.limit);
  if (cycleLimit && cycleLimit > 0) {
    const cycleUsed = num(cycle?.used);
    const cycleRemaining = num(cycle?.remaining);
    const computedUsed = cycleUsed !== undefined
      ? cycleUsed
      : cycleRemaining !== undefined ? Math.max(0, cycleLimit - cycleRemaining) : undefined;
    if (computedUsed !== undefined) {
      windows.push({
        durationMinutes: null,
        label: "周期总额度",
        usedPercent: clampPercent((computedUsed / cycleLimit) * 100),
        resetsAt: parseTimestamp(cycle?.resetTime),
      });
    }
  }

  return {
    windows,
    ...(plan ? { plan } : {}),
    sourceTag,
    ...(windows.length === 0 ? { reason: "network_error" } : {}),
  };
}

export function parseGlmUsage(payload: unknown, sourceTag: string): ProviderFetchResult {
  const root = asRecord(payload);
  if (!root) return { windows: [], reason: "network_error" };
  if (typeof root.code === "number" && root.code !== 200 && root.code !== 0) {
    return { windows: [], reason: root.code === 401 || root.code === 403 ? "invalid_key" : "network_error" };
  }
  const data = asRecord(root.data) ?? root;
  const rawLevel = typeof data.level === "string" ? data.level.trim() : undefined;
  const plan = rawLevel ? rawLevel.charAt(0).toUpperCase() + rawLevel.slice(1) : undefined;
  const limits = Array.isArray(data.limits) ? data.limits : [];
  const windows: AgentUsageWindow[] = [];

  for (const entry of limits) {
    const item = asRecord(entry);
    if (!item) continue;
    const percentage = num(item.percentage);
    if (percentage === undefined || percentage < 0 || percentage > 100) continue;
    const type = typeof item.type === "string" ? item.type : "";
    const unit = num(item.unit);
    let durationMinutes: number | null = null;
    let label: string | undefined;
    if (type === "TOKENS_LIMIT") {
      if (unit === 3) {
        durationMinutes = 300;
        label = "5 小时 Token 额度";
      } else if (unit === 6) {
        durationMinutes = 10_080;
        label = "每周 Token 额度";
      } else {
        label = "Token 额度";
      }
    } else if (type === "TIME_LIMIT") {
      label = "工具调用额度";
    }
    const used = num(item.currentValue);
    const total = num(item.usage);
    const detail = used !== undefined && total !== undefined && total > 0 ? `已用 ${used} / ${total}` : undefined;
    windows.push({
      durationMinutes,
      usedPercent: clampPercent(percentage),
      resetsAt: parseTimestamp(item.nextResetTime),
      ...(label ? { label } : {}),
      ...(detail ? { detail } : {}),
    });
  }

  return {
    windows,
    ...(plan ? { plan } : {}),
    sourceTag,
    ...(windows.length === 0 ? { reason: "network_error" } : {}),
  };
}

export function parseDeepSeekUsage(payload: unknown, targetBalance?: number): ProviderFetchResult {
  const root = asRecord(payload);
  if (!root) return { windows: [], reason: "network_error" };
  const infos = Array.isArray(root.balance_infos) ? root.balance_infos : [];
  const available = root.is_available !== false;
  const target = targetBalance && targetBalance > 0 ? targetBalance : DEFAULT_DEEPSEEK_TARGET;
  const windows: AgentUsageWindow[] = [];

  for (const entry of infos) {
    const info = asRecord(entry);
    if (!info) continue;
    const currency = typeof info.currency === "string" && info.currency.trim() ? info.currency.trim().toUpperCase() : "CNY";
    const total = num(info.total_balance);
    if (total === undefined) continue;
    const granted = num(info.granted_balance) ?? 0;
    const topped = num(info.topped_up_balance) ?? 0;
    const remainingRatio = available && total > 0 ? Math.min(1, total / target) : 0;
    const usedPercent = clampPercent(100 - remainingRatio * 100);
    const parts = [
      topped > 0 ? `充值 ${formatMoney(currency, topped)}` : "",
      granted > 0 ? `赠金 ${formatMoney(currency, granted)}` : "",
      !available ? "余额不足" : "",
    ].filter(Boolean);
    windows.push({
      durationMinutes: null,
      usedPercent,
      resetsAt: null,
      label: infos.length > 1 ? `账户余额（${currency}）` : "账户余额",
      valueText: formatMoney(currency, total),
      ...(parts.length ? { detail: parts.join(" · ") } : {}),
    });
  }

  return {
    windows,
    sourceTag: "api.deepseek.com",
    ...(windows.length === 0 ? { reason: "network_error" } : {}),
  };
}

export function parseOpenRouterUsage(payload: unknown): ProviderFetchResult {
  const root = asRecord(payload);
  const data = asRecord(root?.data) ?? root;
  if (!data) return { windows: [], reason: "network_error" };
  const usage = num(data.usage) ?? 0;
  const limit = num(data.limit);
  const remaining = num(data.limit_remaining);
  const daily = num(data.usage_daily);
  const monthly = num(data.usage_monthly);
  const details = [
    daily !== undefined ? `今日 ${formatMoney("USD", daily)}` : "",
    monthly !== undefined ? `本月 ${formatMoney("USD", monthly)}` : "",
  ].filter(Boolean);

  const resetName = typeof data.limit_reset === "string" ? data.limit_reset.toLowerCase() : "";
  const durationMinutes = resetName === "daily" ? 1_440 : resetName === "weekly" ? 10_080 : resetName === "monthly" ? 43_200 : null;
  const label = typeof data.label === "string" && data.label.trim() ? data.label.trim().slice(0, 32) : undefined;

  if (limit !== undefined && limit > 0) {
    const left = remaining !== undefined ? Math.max(0, remaining) : Math.max(0, limit - usage);
    const usedPercent = clampPercent(100 - (left / limit) * 100);
    return {
      ...(label ? { sourceTag: label } : { sourceTag: "openrouter.ai" }),
      windows: [{
        durationMinutes,
        usedPercent,
        resetsAt: null,
        label: "密钥剩余额度",
        valueText: `${formatMoney("USD", left)} / ${formatMoney("USD", limit)}`,
        ...(details.length ? { detail: details.join(" · ") } : {}),
      }],
    };
  }

  return {
    ...(label ? { sourceTag: label } : { sourceTag: "openrouter.ai" }),
    windows: [{
      durationMinutes: null,
      usedPercent: 0,
      resetsAt: null,
      label: openRouterSpendLabel,
      valueText: formatMoney("USD", usage),
      ...(details.length ? { detail: details.join(" · ") } : {}),
    }],
  };
}

async function fetchRegionProvider(
  fetchFn: UsageFetch,
  region: UsageRegion,
  cn: { url: string; tag: string },
  global: { url: string; tag: string },
  apiKey: string,
  signal: AbortSignal,
  parse: (body: unknown, tag: string) => ProviderFetchResult,
): Promise<ProviderFetchResult> {
  const targets = region === "cn" ? [cn] : region === "global" ? [global] : [cn, global];
  let lastReason: AgentUsageReason = "network_error";
  for (const target of targets) {
    const res = await readBoundedJson(fetchFn, target.url, apiKey, signal);
    if (!res.reason && res.body !== undefined) {
      const parsed = parse(res.body, target.tag);
      if (parsed.windows.length > 0) return parsed;
      lastReason = parsed.reason ?? "network_error";
      if (lastReason !== "invalid_key") return parsed;
    } else {
      lastReason = res.reason ?? "network_error";
      if (lastReason !== "invalid_key") return { windows: [], reason: lastReason };
    }
  }
  return { windows: [], reason: lastReason };
}

export async function fetchApiProviderUsage(
  provider: ApiUsageProvider,
  config: StoredUsageProviderConfig,
  parent: AbortSignal,
  fetchFn: UsageFetch = fetch,
): Promise<ProviderFetchResult> {
  const signal = AbortSignal.any([parent, AbortSignal.timeout(HTTP_TIMEOUT_MS)]);
  switch (provider) {
    case "kimi-code":
      return fetchRegionProvider(
        fetchFn,
        config.region ?? "auto",
        { url: OFFICIAL_URLS.kimiCn, tag: "kimi.com" },
        { url: OFFICIAL_URLS.kimiGlobal, tag: "kimi.ai" },
        config.apiKey,
        signal,
        parseKimiCodeUsage,
      );
    case "glm":
      return fetchRegionProvider(
        fetchFn,
        config.region ?? "auto",
        { url: OFFICIAL_URLS.glmCn, tag: "bigmodel.cn" },
        { url: OFFICIAL_URLS.glmGlobal, tag: "z.ai" },
        config.apiKey,
        signal,
        parseGlmUsage,
      );
    case "deepseek": {
      const res = await readBoundedJson(fetchFn, OFFICIAL_URLS.deepseek, config.apiKey, signal);
      if (res.reason || res.body === undefined) return { windows: [], reason: res.reason ?? "network_error" };
      return parseDeepSeekUsage(res.body, config.targetBalance);
    }
    case "openrouter": {
      const res = await readBoundedJson(fetchFn, OFFICIAL_URLS.openrouter, config.apiKey, signal);
      if (res.reason || res.body === undefined) return { windows: [], reason: res.reason ?? "network_error" };
      return parseOpenRouterUsage(res.body);
    }
  }
}

interface CachedProviderState {
  controller: AbortController;
  view: AgentUsageView;
  pending: Promise<AgentUsageView> | undefined;
  nextRefresh: number;
}

export class MultiProviderUsageManager {
  readonly antigravity: AntigravityUsage;
  private readonly configStore: UsageConfigStore;
  private readonly states = new Map<ApiUsageProvider, CachedProviderState>();
  private readonly lifetime = new AbortController();

  constructor(
    configDir: string,
    private readonly options: {
      readAntigravityUsage?: ReadAntigravityUsage;
      fetchApiUsage?: (provider: ApiUsageProvider, config: StoredUsageProviderConfig, signal: AbortSignal) => Promise<ProviderFetchResult>;
      monotonicNow?: () => number;
    } = {},
  ) {
    this.configStore = new UsageConfigStore(configDir);
    this.antigravity = new AntigravityUsage(options.readAntigravityUsage, options.monotonicNow);
    for (const provider of apiUsageProviders) {
      this.resetProviderCache(provider);
    }
  }

  listConfigs(): UsageProviderConfigSummary[] {
    return this.configStore.listSummaries();
  }

  updateConfig(provider: ApiUsageProvider, patch: UsageProviderConfigPatch): UsageProviderConfigSummary {
    const previous = this.configStore.summary(provider);
    const summary = this.configStore.setConfig(provider, patch);
    if (previous.updatedAt !== summary.updatedAt) this.resetProviderCache(provider);
    return summary;
  }

  deleteConfig(provider: ApiUsageProvider): UsageProviderConfigSummary {
    const summary = this.configStore.deleteConfig(provider);
    this.resetProviderCache(provider);
    return summary;
  }

  currentApi(provider: ApiUsageProvider): AgentUsageView {
    const config = this.configStore.getSecret(provider);
    if (!config) return { status: "idle", reason: "not_configured", snapshot: null };
    return this.states.get(provider)!.view;
  }

  refreshApi(provider: ApiUsageProvider): Promise<AgentUsageView> {
    const config = this.configStore.getSecret(provider);
    if (!config) return Promise.resolve({ status: "idle", reason: "not_configured", snapshot: null });
    const state = this.states.get(provider)!;
    if (state.pending) return state.pending;
    const now = (this.options.monotonicNow ?? (() => performance.now()))();
    if (this.lifetime.signal.aborted || now < state.nextRefresh) return Promise.resolve(state.view);
    state.nextRefresh = now + REFRESH_INTERVAL_MS;
    const reader = this.options.fetchApiUsage ?? ((p, cfg, sig) => fetchApiProviderUsage(p, cfg, sig));
    const signal = AbortSignal.any([this.lifetime.signal, state.controller.signal]);
    state.pending = (async () => {
      try {
        const result = await reader(provider, config, signal);
        if (signal.aborted) return { status: "idle" as const, snapshot: null };
        if (result.windows.length === 0) {
          state.view = {
            status: "unavailable",
            ...(result.reason ? { reason: result.reason } : {}),
            ...(result.plan ? { plan: result.plan } : {}),
            ...(result.sourceTag ? { sourceTag: result.sourceTag } : {}),
            snapshot: state.view.snapshot,
          };
        } else {
          state.view = {
            status: "ready",
            configUpdatedAt: config.updatedAt,
            ...(provider === "deepseek" ? { balanceTargetConfigured: config.targetBalance !== undefined } : {}),
            ...(result.plan ? { plan: result.plan } : {}),
            ...(result.sourceTag ? { sourceTag: result.sourceTag } : {}),
            snapshot: { observedAt: Date.now(), windows: result.windows },
          };
        }
      } catch {
        if (signal.aborted) return { status: "idle" as const, snapshot: null };
        state.view = { status: "unavailable", reason: "network_error", snapshot: state.view.snapshot };
      }
      return state.view;
    })().finally(() => {
      state.pending = undefined;
    });
    return state.pending;
  }

  close(): void {
    this.lifetime.abort();
    this.antigravity.close();
  }

  private resetProviderCache(provider: ApiUsageProvider): void {
    // 先换整个状态再取消请求，让旧请求的 catch/finally 只能接触旧缓存。
    const prior = this.states.get(provider);
    this.states.set(provider, {
      controller: new AbortController(), view: { status: "idle", snapshot: null }, pending: undefined, nextRefresh: 0,
    });
    prior?.controller.abort();
  }
}
