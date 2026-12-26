import { invoke } from "@tauri-apps/api/core";
import type {
  PersonalTodo,
  PersonalReminder,
  SessionObservationSource,
  ObservationHost,
  CompanionPreferences,
  AgentUsageView,
  ApiUsageProvider,
  UsageProvider,
  UsageProviderConfigSummary,
  UsageRegion,
} from "@maneki-pet/core";
import { readBounded } from "./bounded-fetch.js";

export interface AssistantSettingsView {
  version: number;
  timeZone: string;
  companion?: CompanionPreferences;
}

export interface AssistantSnapshot {
  todos: PersonalTodo[];
  reminders: PersonalReminder[];
  settings: AssistantSettingsView;
  observations?: SessionObservationSource[];
  observationReport?: { host: ObservationHost; receivedAt: number };
}

export interface PairedClient {
  clientId: string;
  name: string;
  scopes: string[];
  revokedAt: string | null;
}

export class AssistantClientError extends Error {
  constructor(readonly code: string, readonly status?: number) {
    super(code);
  }
}
const base = "http://127.0.0.1:18100/v1";
export function readUsage(token: string, provider: UsageProvider, refresh: boolean, signal?: AbortSignal): Promise<AgentUsageView> {
  const path = `/usage/${provider}`;
  if (provider === "claude-code" || !refresh) return localCall(token, path, undefined, "GET", signal ? { signal } : {});
  return localCall(token, `${path}/refresh`, undefined, "POST", { ...(signal && { signal }), timeoutMs: provider === "antigravity" ? 15_000 : 10_000 });
}

export async function listUsageProviders(
  token: string,
  signal?: AbortSignal,
): Promise<UsageProviderConfigSummary[]> {
  try {
    const res = await localCall<{ providers: UsageProviderConfigSummary[] }>(
      token,
      "/usage/providers",
      undefined,
      "GET",
      signal ? { signal, timeoutMs: 3000 } : undefined,
    );
    return Array.isArray(res.providers) ? res.providers : [];
  } catch (error) {
    if (error instanceof AssistantClientError && error.status === 404) return [];
    throw error;
  }
}

export async function saveUsageProviderConfig(
  token: string,
  provider: ApiUsageProvider,
  patch: { apiKey?: string; region?: UsageRegion; targetBalance?: number | null },
): Promise<UsageProviderConfigSummary> {
  const res = await localCall<{ config: UsageProviderConfigSummary }>(token, `/usage/${provider}/config`, patch, "PUT");
  return res.config;
}

export async function deleteUsageProviderConfig(
  token: string,
  provider: ApiUsageProvider,
): Promise<UsageProviderConfigSummary> {
  const res = await localCall<{ config: UsageProviderConfigSummary }>(token, `/usage/${provider}/config`, undefined, "DELETE");
  return res.config;
}

let savedToken: string | undefined;
export async function assistantToken(create: boolean): Promise<string> {
  if (!savedToken) {
    try {
      savedToken = await invoke<string>("assistant_client_token", { create });
    } catch (error) {
      throw new AssistantClientError(
        typeof error === "string" &&
        /^assistant_credential_[a-z_]+$/.test(error)
          ? error
          : "runtime_unavailable",
      );
    }
  }
  return savedToken;
}
export async function assistantCall<T>(
  token: string,
  path: string,
  body?: unknown,
  method = body === undefined ? "GET" : "POST",
  options: { signal?: AbortSignal; timeoutMs?: number } = {},
): Promise<T> {
  return localCall(token, "/assistant" + path, body, method, options);
}

export async function localCall<T>(
  token: string,
  path: string,
  body?: unknown,
  method = body === undefined ? "GET" : "POST",
  options: { signal?: AbortSignal; timeoutMs?: number } = {},
): Promise<T> {
  let response: Response;
  try {
    response = await fetch(base + path, {
      method, cache: "no-store",
      headers: {
        authorization: `Bearer ${token}`,
        "content-type": "application/json",
      },
      ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      redirect: "error",
      signal: options.signal
        ? AbortSignal.any([
            options.signal,
            AbortSignal.timeout(options.timeoutMs ?? 10000),
          ])
        : AbortSignal.timeout(options.timeoutMs ?? 10000),
    });
  } catch {
    throw new AssistantClientError("runtime_unavailable");
  }
  // 保留服务端错误码，且错误响应也须受读取上限约束。
  const bytes = await readBounded(new Response(response.body), path.startsWith("/assistant/companion/") ? 16 * 1024 : 4 * 1024 * 1024);
  let value: unknown;
  try {
    value = JSON.parse(new TextDecoder().decode(bytes));
  } catch {
    throw new AssistantClientError("invalid_response");
  }
  if (!response.ok)
    throw new AssistantClientError(
      typeof value === "object" && value !== null && "error" in value
        ? String(value.error)
        : "assistant_failed",
      response.status,
    );
  return value as T;
}
