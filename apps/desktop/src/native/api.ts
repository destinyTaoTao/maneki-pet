import type { AgentUsageView, UsageProvider } from "@maneki-pet/core";
import type { Send } from "./menu.js";

export interface Brief {
  provider: UsageProvider;
  name: string;
  plan: string;
  hint: string;
  freshUntil?: number;
  windows: { period: string; note: string; value: string; reset: string; when: string;
    resetsAt: number | null; remaining?: number }[];
}

export type Method = "GET" | "POST" | "PUT" | "DELETE";
export interface Exchange {
  <T>(method: Method, path: string, body?: object, options?: {signal?: AbortSignal; maxBytes?: number}): Promise<T>;
}

export interface NativeApi {
  storage: Pick<Storage, "getItem" | "setItem">;
  send: Send;
  trial: boolean;
  version: string;
  system<T>(op: "autostart" | "startup" | "music" | "scene" | "focus" | "codex" | "copy" | "detect" |
    "status" | "setup" | "uninstall" | "mcp" | "shortcut" | "claudeUsage", args?: object): Promise<T>;
  canReadAssistant(): Promise<boolean>;
  pair(): Promise<void>;
  reconnect(): void;
  exchange: Exchange;
  readMenu(exchange: Exchange, force: boolean, emit: (row: Brief | {warning: string}) => void,
    signal: AbortSignal, only?: UsageProvider): Promise<void>;
}

export function assistant<T>(api: NativeApi, path: string, body?: object, signal?: AbortSignal, method: Method = body ? "POST" : "GET") {
  return api.exchange<T>(method, "/v1/assistant" + path, body, signal ? { signal } : {});
}

export function alertRead(api: NativeApi, provider: UsageProvider) {
  return provider === "claude-code"
    ? api.exchange<AgentUsageView>("GET", "/v1/usage/" + provider)
    : api.exchange<AgentUsageView>("POST", "/v1/usage/" + provider + "/refresh");
}
