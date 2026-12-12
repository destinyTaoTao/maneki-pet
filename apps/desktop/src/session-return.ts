import type { SessionObservationSource } from "@maneki-pet/core";
import { invoke } from "@tauri-apps/api/core";

const threadId = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

export function isCodexSession(host: string, id: string): boolean {
  return host === "codex" && id.length === 36 && threadId.test(id);
}

export async function canReturnToCodex(): Promise<boolean> {
  try {
    return await invoke<boolean>("can_return_to_codex");
  } catch {
    return false;
  }
}

export async function returnToCodex(sessionId: string): Promise<void> {
  if (!isCodexSession("codex", sessionId)) throw new Error("invalid_session_id");
  await invoke("return_to_codex", { sessionId });
}

/** 宿主会话 ID 只在对应来源内唯一。旧事件缺少来源时回到普通看板。 */
export interface SessionTarget {
  clientId: string;
  sourceId: string;
  host: string;
  sessionId: string;
  phase?: "waiting_input" | "thinking" | "working";
  selectionId?: string;
}

export function waitingTarget(payload: Record<string, unknown>): SessionTarget | undefined {
  const { clientId, sourceId, host, sessionId } = payload;
  if (typeof clientId === "string" && clientId && typeof sourceId === "string" && sourceId &&
      typeof host === "string" && host && typeof sessionId === "string" && sessionId) {
    return { clientId, sourceId, host, sessionId };
  }
  return undefined;
}

export function findCurrentSession(sources: SessionObservationSource[], target: SessionTarget) {
  const source = sources.find(row => row.clientId === target.clientId && row.sourceId === target.sourceId);
  return source?.connected ? source.sessions.find(session =>
    (session.host ?? source.host ?? "dsh") === target.host && session.sessionId === target.sessionId &&
    session.phase === (target.phase ?? "waiting_input") &&
    (!target.selectionId || session.selectionId === target.selectionId)) : undefined;
}
