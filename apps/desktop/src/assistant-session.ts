import { assistantCall, AssistantClientError, type AssistantSnapshot } from "./assistant-client.js";
import { createAssistantConnection, type AssistantFeed, type PanelChange } from "./assistant-connection.js";
import { createSessionActions } from "./session-return.js";
import type * as runtime from "./runtime-client.js";

export interface CompanionDisplay {
  onEvent(event: runtime.RuntimeEvent): void;
  onReady(ready: runtime.WsReady): void;
  onDisconnected(): void;
  say(): Promise<void>;
}

/** 旧 Runtime 会忽略 view，限制会话刷新能更新的字段。 */
export async function readSessionSnapshot(token: string, signal?: AbortSignal) {
  const { observations, observationReport } = await assistantCall<Pick<AssistantSnapshot, "observations" | "observationReport">>(
    token, "/snapshot?view=sessions", undefined, "GET", signal ? { signal } : {},
  );
  return { observations: observations ?? [], ...(observationReport && { observationReport }) };
}

/** 主窗常驻的授权、提醒和会话定位。按需创建的看板只复用授权，不额外订阅事件流。 */
export function createAssistantSession(
  events: AssistantFeed | undefined,
  companion: CompanionDisplay,
  onReminder: (text: string) => void,
  onChange: (change: PanelChange) => void,
) {
  let disposed = false;
  let snapshotRevision = 0;
  function notify(change: PanelChange) {
    if (disposed) return;
    if (change === "assistant.observations_changed" || change === "disconnected") snapshotRevision++;
    onChange(change);
  }
  const connection = createAssistantConnection(events, {
    onEvent(event) {
      companion.onEvent(event);
      if (event.kind === "assistant.reminder" && typeof event.payload.body === "string") onReminder(event.payload.body);
      if (event.kind === "assistant.changed" && event.payload.routine === true) notify("routine.changed");
      else if (event.kind === "assistant.changed" || event.kind === "assistant.observations_changed" || event.kind === "dnd.changed")
        notify(event.kind);
    },
    onStateChange(connected) {
      notify(connected ? "connected" : "disconnected");
      if (!connected) companion.onDisconnected();
    },
    onReady: ready => companion.onReady(ready),
  });
  const { connect } = connection;
  const sessionActions = createSessionActions(async (signal, valid) => {
    signal?.throwIfAborted();
    await connect(true);
    signal?.throwIfAborted();
    if (valid && !valid()) return [];
    return (await readSessionSnapshot(connection.token!, signal)).observations;
  }, () => snapshotRevision, () => disposed);

  return {
    connection,
    notify,
    ...sessionActions,
    invalidate() { snapshotRevision++; },
    async companionCall<T = unknown>(path: string, body?: unknown): Promise<T> {
      if (!connection.token) throw new AssistantClientError("assistant_credential_pairing_required");
      return assistantCall(connection.token, path, body);
    },
    reconnectCompanion(): void { void connection.reconnect().catch(() => undefined); },
    async ensureConnected(): Promise<void> {
      connection.prepare();
      await connect(true);
    },
    async reuse(): Promise<void> {
      // 启动时仅复用现有授权，首次配对由打开面板触发。
      await connect(false).catch(() => undefined);
    },
    dispose() {
      disposed = true;
      connection.dispose();
    },
  };
}
