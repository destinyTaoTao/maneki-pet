/**
 * 桌宠 Shell ↔ 共享 Runtime 客户端（#43/#44 的 Shell 侧）：
 * 健康发现 →（必要时）拉起 sidecar → native 配对（WebView 不接触 root）
 * → WS 一次性票据订阅事件流；托盘勿扰 ⇄ /v1/dnd 双向同步。
 * 客户端令牌由 native 管理入口保存，WebView 仅在内存持有。
 */
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { uiText } from "./ui-text";

const RUNTIME_PORT = 18100;
const BASE = `http://127.0.0.1:${RUNTIME_PORT}`;
const CLIENT_TOKEN_KEY = "maneki.clientToken";
const RECONNECT_MS = 3_000;
let pendingStartup: Promise<boolean> | undefined;
let confirmedDnd: boolean | undefined;
let dndRevision = 0;
let dndReadSequence = 0;

export interface RuntimeInfo {
  port: number;
  configDir: string;
}

export interface LimitsView {
  dayKey: string;
  proactive: { limit: number; used: number; remaining: number };
  interactive: { limit: number; used: number; remaining: number } | null;
  meteringHealthy: boolean;
  notifications: { maxPerHour: number; usedThisHour: number };
}

export interface RuntimeEvent {
  eventId: string;
  occurredAt: string;
  kind: string;
  payload: Record<string, unknown>;
}

export interface WsReady { connectionId?: string; runtimeEpoch?: string }

export interface RuntimeSession {
  token: string;
  close(): void;
}

async function fetchJson(
  path: string,
  init: RequestInit = {},
  timeoutMs = 3_000,
): Promise<{ status: number; body: unknown }> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const signal = init.signal ? AbortSignal.any([init.signal, controller.signal]) : controller.signal;
    const response = await fetch(`${BASE}${path}`, { ...init, signal, redirect: "error" });
    const body = (await response.json().catch(() => null)) as unknown;
    return { status: response.status, body };
  } finally {
    clearTimeout(timer);
  }
}

function authHeaders(token: string): Record<string, string> {
  return { authorization: `Bearer ${token}`, "content-type": "application/json" };
}

export async function checkHealth(): Promise<boolean> {
  try {
    const { status } = await fetchJson("/v1/health", {}, 1_500);
    return status === 200;
  } catch {
    return false;
  }
}

/** 桌宠与助理同时唤醒时共用一次启动。完成后重新探测，后台可能已退出。 */
export function ensureRuntime(): Promise<boolean> {
  return pendingStartup ??= checkOrStartRuntime().finally(() => { pendingStartup = undefined; });
}

async function checkOrStartRuntime(): Promise<boolean> {
  if (await checkHealth()) return true;
  await invoke("spawn_runtime");
  for (let attempt = 0; attempt < 20; attempt += 1) {
    if (await checkHealth()) return true;
    // 原生预热通常已接近就绪，避免前几轮固定空等半秒；慢机仍有约十秒的重试窗口。
    await new Promise((resolve) => setTimeout(resolve, attempt === 0 ? 150 : attempt === 1 ? 300 : 500));
  }
  return false;
}

export async function pairIfNeeded(): Promise<string> {
  localStorage.removeItem(CLIENT_TOKEN_KEY);
  return invoke<string>("desktop_client_token");
}

export async function getDnd(token: string, signal?: AbortSignal): Promise<boolean> {
  const revision = dndRevision;
  const sequence = ++dndReadSequence;
  const { status, body } = await fetchJson("/v1/dnd", { headers: authHeaders(token), signal: signal ?? null });
  if (status !== 200 || typeof (body as { enabled?: unknown })?.enabled !== "boolean") throw new Error(`${uiText.dndSyncFailure}（HTTP ${status}）`);
  const enabled = (body as { enabled: boolean }).enabled;
  if (revision === dndRevision && sequence === dndReadSequence) confirmedDnd = enabled;
  return confirmedDnd ?? enabled;
}

/** 已确认的共享事件优先于在途旧读取，也作为失败回滚的事实来源。 */
export async function syncRuntimeDnd(enabled: boolean): Promise<void> {
  confirmedDnd = enabled;
  dndRevision += 1;
  await invoke("sync_tray_dnd", { enabled });
}

export async function getExpressionState(token: string): Promise<unknown> {
  const { status, body } = await fetchJson("/v1/expressions/state", { headers: authHeaders(token) });
  if (status !== 200) throw new Error("expression snapshot unavailable");
  return (body as { state?: unknown })?.state;
}

/** 当前连接缺少快照时重试。断线或较新的实时事件使旧读取失效。 */
export async function synchronizeRuntimeState<T>(
  read: () => Promise<T>,
  apply: (value: T) => boolean,
  isCurrent: () => boolean,
): Promise<void> {
  let delay = 500;
  while (isCurrent()) {
    try {
      const value = await read();
      if (!isCurrent() || apply(value)) return;
    } catch {
      // 保持未同步状态，下一次读取仍受连接和事件版本约束。
    }
    if (!isCurrent()) return;
    await new Promise<void>(resolve => setTimeout(resolve, delay));
    delay = Math.min(delay * 2, 10_000);
  }
}

export async function setDnd(token: string, enabled: boolean): Promise<boolean> {
  const revision = dndRevision;
  const { status, body } = await fetchJson("/v1/dnd", {
    method: "POST",
    headers: authHeaders(token),
    body: JSON.stringify({ enabled }),
  });
  if (status !== 200 || (body as { enabled?: unknown })?.enabled !== enabled) throw new Error(`${uiText.dndSyncFailure}（HTTP ${status}）`);
  if (revision === dndRevision) {
    confirmedDnd = enabled;
    dndRevision += 1;
  }
  return confirmedDnd ?? enabled;
}

export async function getLimits(token: string): Promise<LimitsView> {
  const { body } = await fetchJson("/v1/limits", { headers: authHeaders(token) });
  return body as LimitsView;
}

async function issueWsTicket(token: string, signal: AbortSignal): Promise<string> {
  const { status, body } = await fetchJson("/v1/ws-ticket", { method: "POST", headers: authHeaders(token), signal });
  const ticket = (body as { ticket?: unknown } | null)?.ticket;
  if (status !== 200 || typeof ticket !== "string" || !ticket) throw new Error("ws ticket unavailable");
  return ticket;
}

/** 订阅事件流：断线自动重连（有界退避），重连后重新取票据认证。 */
export async function connectEvents(
  token: string,
  onEvent: (event: RuntimeEvent) => void,
  onStateChange?: (connected: boolean) => void,
  onReady?: (ready: WsReady) => void,
): Promise<() => void> {
  return subscribeRuntime(RUNTIME_PORT, signal => issueWsTicket(token, signal), onEvent, onStateChange, onReady);
}

/** 原生端和浏览器端分别从自己的鉴权传输获取单次票据，共用重连逻辑。 */
export function subscribeRuntime(
  port: number,
  issue: (signal: AbortSignal) => Promise<string>,
  onEvent: (event: RuntimeEvent) => void,
  onStateChange?: (connected: boolean) => void,
  onReady?: (ready: WsReady) => void,
): () => void {
  const subscription = new AbortController();
  let socket: WebSocket | undefined;
  let offline = false;
  // 只有等待鉴权或重连时需要计时，连接存续期间由 close 事件驱动。
  let timer: ReturnType<typeof setTimeout> | undefined;

  function retry(): void {
    if (subscription.signal.aborted) return;
    timer = setTimeout(() => void open(), RECONNECT_MS);
    // 同一段离线期只清理一次界面，取票失败仍按原间隔继续重连。
    if (offline) return;
    offline = true;
    onStateChange?.(false);
  }

  async function open(): Promise<void> {
    let ticket: string;
    let ws: WebSocket;
    try {
      ticket = await issue(subscription.signal);
      if (subscription.signal.aborted) return;
      ws = new WebSocket(`ws://127.0.0.1:${port}/v1/events`);
    } catch {
      retry();
      return;
    }
    socket = ws;
    let authed = false;
    const disconnect = (close: boolean) => {
      // 超时、error 和 close 可能先后到达，只有当前连接能发起一次重试。
      if (socket !== ws) return;
      socket = undefined;
      clearTimeout(timer);
      if (close) ws.close();
      retry();
    };
    timer = setTimeout(() => disconnect(true), 4_000);
    ws.addEventListener("close", () => disconnect(false));
    ws.addEventListener("error", () => disconnect(true));
    ws.addEventListener("open", () => {
      if (socket === ws) ws.send(JSON.stringify({ type: "auth", ticket }));
    });
    ws.addEventListener("message", (event) => {
      if (socket !== ws) return;
      let message: Record<string, unknown>;
      try { message = JSON.parse(event.data as string) as Record<string, unknown>; } catch { return; }
      if (!message || typeof message !== "object") return;
      const payloadEvent = message.event as { kind?: unknown } | undefined;
      if (typeof payloadEvent?.kind === "string" && payloadEvent.kind.startsWith("assistant.companion")
        && new TextEncoder().encode(event.data as string).length > 16384) return;
      if (!authed) {
        if (message.type !== "ready") return;
        authed = true;
        offline = false;
        clearTimeout(timer);
        onReady?.({
          ...(typeof message.connectionId === "string" ? { connectionId: message.connectionId } : {}),
          ...(typeof message.runtimeEpoch === "string" ? { runtimeEpoch: message.runtimeEpoch } : {}),
        });
        if (socket === ws) onStateChange?.(true);
      } else if (message.type === "event") {
        onEvent(message.event as RuntimeEvent);
      }
    });
  }
  void open();

  return () => {
    subscription.abort();
    clearTimeout(timer);
    const ws = socket;
    socket = undefined;
    ws?.close();
  };
}

export async function getRuntimeInfo(): Promise<RuntimeInfo> {
  return invoke<RuntimeInfo>("runtime_info");
}

/** 托盘勿扰开关 ⇄ Runtime：托盘变更事件转写为 /v1/dnd。 */
export async function watchTrayDnd(token: string, onError: (error: unknown) => void): Promise<() => void> {
  let pending = Promise.resolve();
  return listen<boolean>("maneki://dnd-changed", (event) => {
    // 同一托盘的连续点击按顺序提交；失败恢复最后一次已确认状态。
    pending = pending.then(async () => {
      try {
        await setDnd(token, event.payload);
        await invoke("sync_tray_dnd", { enabled: confirmedDnd });
      } catch (error) {
        if (confirmedDnd !== undefined) await invoke("sync_tray_dnd", { enabled: confirmedDnd }).catch(() => undefined);
        onError(error);
      }
    });
  });
}
