import type { SessionFocusHint, SessionObservationSource, SessionPhase } from "@maneki-pet/core";
import { sessionBoard, type SessionRow } from "./session-board.js";
import { invoke } from "@tauri-apps/api/core";

const uuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

export function isCodexSession(host: string, id: string): boolean {
  return host === "codex" && id.length === 36 && uuid.test(id);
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

export async function canFocusHostWindow(): Promise<boolean> {
  try {
    return Boolean(await invoke<boolean>("can_focus_host_window"));
  } catch {
    return false;
  }
}

export interface HostFocusRequest {
  host: string;
  projectName?: string;
  pid?: number;
  focusPidAt?: number;
  app?: SessionFocusHint["app"];
}

export async function focusHostWindow(request: HostFocusRequest): Promise<boolean> {
  return Boolean(await invoke<boolean>("focus_host_window", { request }));
}

export async function focusOrReturnSession(
  session: { host: string; sessionId: string; projectName?: string; focusHint?: SessionFocusHint; focusPidAt?: number },
  codexAvailable: boolean,
  hostFocusAvailable: boolean,
  isCurrent = () => true,
): Promise<boolean> {
  if (!isCurrent()) return false;
  if (codexAvailable && isCodexSession(session.host, session.sessionId)) {
    try {
      await returnToCodex(session.sessionId);
      return true;
    } catch (error) {
      if (!hostFocusAvailable) throw error;
    }
  }
  if (!hostFocusAvailable || !isCurrent()) return false;
  return focusHostWindow({
    host: session.host,
    ...(session.projectName ? { projectName: session.projectName } : {}),
    ...(session.focusHint?.pid !== undefined ? { pid: session.focusHint.pid } : {}),
    ...(session.focusHint?.pid && session.focusPidAt !== undefined ? { focusPidAt: session.focusPidAt } : {}),
    ...(session.focusHint?.app ? { app: session.focusHint.app } : {}),
  });
}

/** 宿主会话 ID 只在对应来源内唯一。旧事件缺少来源时回到普通看板。 */
export interface SessionTarget {
  clientId: string;
  sourceId: string;
  host: string;
  sessionId: string;
  phase?: SessionPhase;
  selectionId?: string;
}

export function waitingTarget(payload: Record<string, unknown>): SessionTarget | undefined {
  const { clientId, sourceId, host, sessionId, selectionId } = payload;
  if (selectionId !== undefined && (typeof selectionId !== "string" || selectionId.length !== 36 || !uuid.test(selectionId))) return;
  if (typeof clientId === "string" && clientId && typeof sourceId === "string" && sourceId &&
      typeof host === "string" && host && typeof sessionId === "string" && sessionId) {
    return { clientId, sourceId, host, sessionId, ...(selectionId && { selectionId }) };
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

export interface ReturnCapabilities {
  codexAvailable: boolean;
  hostFocusAvailable: boolean;
}

export function sessionTarget({ source, session, host }: SessionRow): SessionTarget {
  return {
    clientId: source.clientId, sourceId: source.sourceId,
    host, sessionId: session.sessionId, phase: session.phase,
    ...(session.selectionId && { selectionId: session.selectionId }),
  };
}

/** 卡片、概览、快捷键和待答气泡共用同一份快照复核。断线、换轮或新导航都会使在途结果失效。 */
export function createSessionActions(
  read: (signal?: AbortSignal, current?: () => boolean) => Promise<SessionObservationSource[]>,
  revision: () => number,
  disposed: () => boolean,
) {
  async function locate(
    options: ReturnCapabilities, current: () => boolean, requested?: SessionTarget,
  ): Promise<{ focused: boolean; target?: SessionTarget }> {
    if (disposed() || !current()) return { focused: false };
    const start = revision();
    const valid = () => !disposed() && current() && start === revision();
    const sources = await read(undefined, valid);
    if (!valid()) return { focused: false };
    const first = requested ? undefined : sessionBoard(sources).rows.find(row => row.rank <= 1);
    const target = requested ?? (first && sessionTarget(first));
    const match = target && findCurrentSession(sources, target);
    if (!target || !match) return target?.selectionId ? { focused: false, target } : { focused: false };
    // 旧气泡没有轮次。宿主切窗也可能耗时，回退到看板时仍须使用此刻核对过的那一轮。
    const pinned = !target.selectionId && match.selectionId ? { ...target, selectionId: match.selectionId } : target;
    const focused = await focusOrReturnSession(
      { ...match, host: target.host }, options.codexAvailable, options.hostFocusAvailable, valid,
    ).catch(() => false);
    return { focused, target: pinned };
  }
  return {
    readSessions: read,
    focusSession: locate,
    async returnIfCurrent(
      target: SessionTarget, current = () => true,
      options: ReturnCapabilities = { codexAvailable: true, hostFocusAvailable: false },
    ) {
      if (!options.hostFocusAvailable && !(options.codexAvailable && isCodexSession(target.host, target.sessionId))) {
        return false;
      }
      return (await locate(options, current, target)).focused;
    },
    focusLatestActionable(options: ReturnCapabilities, current = () => true) {
      return locate(options, current);
    },
  };
}
