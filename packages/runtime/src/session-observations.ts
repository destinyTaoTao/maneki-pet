import { randomUUID } from "node:crypto";
import { isDeepStrictEqual } from "node:util";
import {
  MAX_BRIEFING_ITEMS,
  MAX_PROJECT_PARENT_LENGTH,
  isFocusHintApp,
  isFocusHintPid,
  isObservationProjectParent,
  isObservationProjectName,
  observationHosts,
  sessionPhases,
  type ObservationHost,
  type ObservedSession,
  type PetState,
  type SessionFocusHint,
  type SessionObservationSource,
  type SessionPhase,
  type WorkBriefing,
} from "@maneki-pet/core";
import { validateObject } from "./validate.js";

const SNAPSHOT_TTL_MS = 15_000;
const EVENT_ACTIVE_TTL_MS = 30 * 60_000;
const EVENT_WAITING_TTL_MS = 8 * 60 * 60_000;
const EVENT_TERMINAL_TTL_MS = 10 * 60_000;
const MAX_SOURCES = 64;
const MAX_SESSIONS_PER_SOURCE = 64;

interface Source extends SessionObservationSource {
  mode: "snapshot" | "event";
  reportSequence: number;
}

interface Observation {
  source: Source;
  row: ObservedSession;
  host: ObservationHost;
  online: boolean;
  waitChange?: "repeat" | "replace";
}

interface ObservationView {
  rows: Map<string, Observation>;
  online: Set<Source>;
}

type WaitingIdentity = {
  waitingId: string;
  host: ObservationHost;
  clientId: string;
  sourceId: string;
  sessionId: string;
};

type WaitingNotice = WaitingIdentity & { selectionId: string; projectName: string; summary?: string };

interface LocalDisposition {
  phase: SessionPhase;
  action: "dismiss" | "ack";
}

export class ObservationReportError extends Error {
  constructor(readonly status: number, message: string) {
    super(message);
  }
}

const invalid = (): never => {
  throw new ObservationReportError(400, "observation_report_invalid");
};

function isTerminal(phase: SessionPhase): boolean {
  return phase === "completed" || phase === "failed" || phase === "cancelled";
}

function isCurrent(row: ObservedSession, now: number): boolean {
  const ttl = row.phase === "waiting_input" ? EVENT_WAITING_TTL_MS
    : isTerminal(row.phase) ? EVENT_TERMINAL_TTL_MS : EVENT_ACTIVE_TTL_MS;
  return now - row.observedAt < ttl;
}

const canonicalUuid = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/;

function observationKey(source: Pick<Source, "clientId" | "sourceId" | "profileId">, host: ObservationHost, sessionId: string): string {
  const shared = (host === "dsh" || host === "codex" || host === "claude-code") && canonicalUuid.test(sessionId);
  return JSON.stringify([source.clientId, shared ? "profile" : "source",
    shared ? source.profileId : source.sourceId, host, sessionId]);
}

// 同毫秒跨源观测以固定来源顺序决胜。各来源的 sequence 只在本来源内有意义。
function laterObservation(a: Observation, b: Observation): boolean {
  return a.row.observedAt > b.row.observedAt ||
    (a.row.observedAt === b.row.observedAt && a.source.sourceId > b.source.sourceId);
}

function sanitizeSummary(raw: unknown): string | undefined {
  if (raw === undefined) return undefined;
  if (typeof raw !== "string") return invalid();
  const clean = raw.replace(/[\x00-\x1f\x7f-\x9f]/g, " ").replace(/\s+/g, " ").trim();
  if (!clean) return undefined;
  return clean.slice(0, 120);
}

function parseFocusHint(raw: unknown): SessionFocusHint | undefined {
  if (raw === undefined) return undefined;
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return invalid();
  const record = raw as Record<string, unknown>;
  for (const key of Object.keys(record)) {
    if (key !== "pid" && key !== "app") return invalid();
  }
  let pid: number | undefined;
  if (record.pid !== undefined) {
    if (!isFocusHintPid(record.pid)) return invalid();
    pid = record.pid;
  }
  let app: SessionFocusHint["app"];
  if (record.app !== undefined) {
    if (!isFocusHintApp(record.app)) return invalid();
    app = record.app;
  }
  if (pid === undefined && app === undefined) return invalid();
  return { ...(pid !== undefined ? { pid } : {}), ...(app ? { app } : {}) };
}

/**
 * 跨宿主有界会话观察表：
 * - snapshot 模式：面向 dsh 等常驻插件（15 秒心跳租约 + 单调序号）
 * - event 模式：面向 Claude Code / Codex / ZCode 等 Hook 短进程（增量 upsert + 30 分钟活跃租约 / 10 分钟终态保留）
 */
export class SessionObservations {
  private readonly sources = new Map<string, Source>();
  private readonly selections = new Map<string, { id: string; sourceId: string; online: boolean; phase: SessionPhase }>();
  private readonly dispositions = new Map<string, LocalDisposition>();
  private waiting = new Map<string, { identity: WaitingIdentity; acknowledged: boolean }>();
  // 只在尚有物理观测时保留水位，防止短租约的终态过期后旧等待复活。
  private readonly latest = new Map<string, { observedAt: number; phase: SessionPhase; sourceId: string; sequence?: number; expiredTerminal?: true }>();
  private timer: ReturnType<typeof setInterval> | undefined;
  private lastReport: { host: ObservationHost; receivedAt: number } | undefined;
  private readonly now: () => number;

  constructor(
    private readonly deps: {
      active(clientId: string): boolean;
      publish(): void;
      onAggregateState?: (state: PetState | null) => void;
      onCompleted?: (host: ObservationHost, count: number) => void;
      onFailed?: (host: ObservationHost, count: number) => void;
      onWaitingInput?: (notice: WaitingNotice & { waitingCount: number }) => void;
      onWaitingCleared?: (notice: WaitingIdentity & { waitingCount: number }) => void;
      now?: () => number;
    },
  ) {
    this.now = deps.now ?? Date.now;
  }

  /** 常驻插件全量快照上报（POST /v1/observations/sessions）。 */
  report(clientId: string, raw: unknown): void {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return invalid();
    const { sessions, ...header } = raw as Record<string, unknown>;
    const checked = validateObject(header, {
      host: { type: "string", required: false, maxLength: 24, enumValues: observationHosts },
      sourceId: { type: "string", required: true, maxLength: 36 },
      reportSequence: { type: "number", required: true, min: 0, max: Number.MAX_SAFE_INTEGER },
      profileId: { type: "string", required: true, maxLength: 64 },
      connected: { type: "boolean", required: true },
      truncated: { type: "boolean", required: true },
    });
    if (!checked.ok || !Array.isArray(sessions) || sessions.length > MAX_SESSIONS_PER_SOURCE) return invalid();
    const h = checked.value;
    const host = (h.host as ObservationHost | undefined) ?? "dsh";
    if (
      !canonicalUuid.test(String(h.sourceId)) ||
      !/^[A-Za-z0-9_-]{1,64}$/.test(String(h.profileId)) ||
      !Number.isSafeInteger(h.reportSequence)
    ) {
      return invalid();
    }
    const key = `${clientId}:${h.sourceId}`;
    const latestAllowed = this.now() + 60_000;
    const rows: ObservedSession[] = [];
    const ids = new Set<string>();
    for (const row of sessions) {
      if (!row || typeof row !== "object" || Array.isArray(row)) return invalid();
      const { focusHint: rawFocusHint, ...rowFields } = row as Record<string, unknown>;
      const parsedHint = parseFocusHint(rawFocusHint);
      const focusHint = h.connected ? parsedHint : undefined;
      const item = validateObject(rowFields, {
        sessionId: { type: "string", required: true, maxLength: 160 },
        projectName: { type: "string", required: true, maxLength: 80 },
        projectParent: { type: "string", required: false, maxLength: MAX_PROJECT_PARENT_LENGTH },
        phase: { type: "string", required: true, maxLength: 20, enumValues: sessionPhases },
        sequence: { type: "number", required: true, min: 0, max: Number.MAX_SAFE_INTEGER },
        waitStartSequence: { type: "number", required: false, min: 0, max: Number.MAX_SAFE_INTEGER },
        observedAt: { type: "number", required: true, min: 0, max: Number.MAX_SAFE_INTEGER },
        summary: { type: "string", required: false, maxLength: 200 },
      });
      if (!item.ok) return invalid();
      const rawRow = item.value;
      const summary = sanitizeSummary(rawRow.summary);
      const projectParent = rawRow.projectParent as string | undefined;
      const start = rawRow.waitStartSequence as number | undefined;
      if (start !== undefined && (host !== "dsh" || rawRow.phase !== "waiting_input" ||
          !Number.isSafeInteger(start) || start > Number(rawRow.sequence))) return invalid();
      const value: ObservedSession = {
        sessionId: String(rawRow.sessionId),
        projectName: String(rawRow.projectName),
        phase: rawRow.phase as SessionPhase,
        sequence: Number(rawRow.sequence),
        ...(start !== undefined ? { waitStartSequence: start } : {}),
        observedAt: Number(rawRow.observedAt),
        host,
        ...(projectParent !== undefined ? { projectParent } : {}),
        ...(summary ? { summary } : {}),
        ...(focusHint ? { focusHint } : {}),
        ...(focusHint?.pid ? { focusPidAt: Math.min(this.now(), Number(rawRow.observedAt)) } : {}),
      };
      if (
        !/^[A-Za-z0-9_.:-]{1,160}$/.test(value.sessionId) ||
        (!(host === "dsh" && value.projectName === "") && !isObservationProjectName(value.projectName)) ||
        (projectParent !== undefined && !isObservationProjectParent(projectParent)) ||
        !Number.isSafeInteger(value.sequence) ||
        !Number.isSafeInteger(value.observedAt) ||
        ids.has(value.sessionId)
      ) {
        return invalid();
      }
      if (value.observedAt > latestAllowed) {
        // 回拨后，其他会话的老心跳仍在同一批里。只复用该来源已验证过的原行。
        const source = this.sources.get(key);
        if (host !== "dsh" || source?.mode !== "snapshot" || source.profileId !== h.profileId) return invalid();
        const prior = source.sessions.find(item => item.sessionId === value.sessionId);
        if (!prior) return invalid();
        const { focusPidAt, ...expected } = prior;
        const { focusPidAt: _time, ...received } = value;
        if (!h.connected) delete expected.focusHint;
        if (!isDeepStrictEqual(received, expected)) return invalid();
        if (h.connected && focusPidAt !== undefined) value.focusPidAt = focusPidAt;
      }
      ids.add(value.sessionId);
      rows.push(value);
    }
    this.refresh();
    const previous = this.sources.get(key);
    if (previous && previous.mode !== "snapshot") return invalid();
    if (previous && Number(h.reportSequence) <= previous.reportSequence) return;
    if (previous && previous.profileId !== h.profileId) return invalid();
    const priorRows = new Map(previous?.sessions.filter((row) => row.host === host).map((row) => [row.sessionId, row]));
    for (const row of rows) {
      const older = priorRows.get(row.sessionId);
      if (
        older &&
        (row.sequence < older.sequence ||
          (row.sequence === older.sequence && (older.phase !== row.phase || older.observedAt !== row.observedAt ||
            (older.waitStartSequence !== undefined && row.waitStartSequence !== undefined &&
              older.waitStartSequence !== row.waitStartSequence))))
      ) {
        throw new ObservationReportError(409, "observation_sequence_conflict");
      }
    }
    this.ensureSourceCapacity(previous);
    const next: Source = {
      mode: "snapshot",
      clientId,
      sourceId: String(h.sourceId),
      host,
      profileId: String(h.profileId),
      reportSequence: Number(h.reportSequence),
      connected: Boolean(h.connected),
      truncated: Boolean(h.truncated),
      lastSeenAt: this.now(),
      sessions: rows,
    };
    this.sources.set(key, next);
    const changed =
      !previous ||
      previous.connected !== next.connected ||
      previous.truncated !== next.truncated ||
      JSON.stringify(previous.sessions) !== JSON.stringify(rows);
    if (changed) {
      const results = previous?.connected && next.connected ? rows.filter((row) => {
        const prior = priorRows.get(row.sessionId);
        return (row.phase === "completed" || row.phase === "failed") && prior && !isTerminal(prior.phase);
      }) : [];
      this.notifyReport(host, next, results);
    }
  }

  /** Hook / CLI 增量事件上报（POST /v1/observations/event）。 */
  reportEvent(clientId: string, raw: unknown): ObservedSession {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return invalid();
    const now = this.now();
    const { focusHint: rawFocusHint, ...eventFields } = raw as Record<string, unknown>;
    const focusHint = parseFocusHint(rawFocusHint);
    const checked = validateObject(eventFields, {
      eventKind: { type: "string", required: false, maxLength: 16, enumValues: ["session_ended"] },
      host: { type: "string", required: true, maxLength: 24, enumValues: observationHosts },
      sourceId: { type: "string", required: false, maxLength: 64 },
      profileId: { type: "string", required: false, maxLength: 64 },
      sessionId: { type: "string", required: true, maxLength: 160 },
      projectName: { type: "string", required: true, maxLength: 80 },
      projectParent: { type: "string", required: false, maxLength: MAX_PROJECT_PARENT_LENGTH },
      phase: { type: "string", required: true, maxLength: 20, enumValues: sessionPhases },
      summary: { type: "string", required: false, maxLength: 200 },
      observedAt: { type: "number", required: false, min: 0, max: now + 60_000 },
    });
    if (!checked.ok) return invalid();
    const v = checked.value;
    const host = v.host as ObservationHost;
    const sessionId = String(v.sessionId);
    const projectName = String(v.projectName).trim();
    const projectParent = v.projectParent as string | undefined;
    const phase = v.phase as SessionPhase;
    const summary = sanitizeSummary(v.summary);
    const observedAt = v.observedAt !== undefined ? Number(v.observedAt) : now;
    const sourceId = v.sourceId ? String(v.sourceId) : `hook-${host}`;
    const profileId = v.profileId ? String(v.profileId) : host;
    if (
      !/^[A-Za-z0-9_.:-]{1,160}$/.test(sessionId) ||
      (v.eventKind !== undefined && (phase !== "cancelled" ||
        (host !== "codex" && host !== "claude-code" && host !== "gemini-cli" && host !== "copilot-cli"))) ||
      !isObservationProjectName(String(v.projectName)) ||
      (projectParent !== undefined && !isObservationProjectParent(projectParent)) ||
      !/^[A-Za-z0-9_-]{1,64}$/.test(sourceId) ||
      !/^[A-Za-z0-9_-]{1,64}$/.test(profileId) ||
      !Number.isSafeInteger(observedAt)
    ) {
      return invalid();
    }

    this.refresh();
    const key = `${clientId}:${sourceId}`;
    const previous = this.sources.get(key);
    if (previous && (previous.mode !== "event" || (v.profileId !== undefined && previous.profileId !== profileId))) return invalid();

    const existingSessions = previous ? [...previous.sessions] : [];
    const index = existingSessions.findIndex((item) => item.sessionId === sessionId && item.host === host);
    const existing = existingSessions[index];
    if (existing && observedAt < existing.observedAt) return existing;
    const logicalKey = observationKey({ clientId, sourceId, profileId: previous?.profileId ?? profileId }, host, sessionId);
    if (v.eventKind === "session_ended") {
      const current = this.view().rows.get(logicalKey);
      if (current?.online && isTerminal(current.row.phase)) return current.row;
    }
    const nextSequence = (existing?.sequence ?? 0) + 1;
    const mergedFocusHint: SessionFocusHint | undefined = focusHint
      ? { ...(existing?.focusHint ?? {}), ...focusHint }
      : existing?.focusHint;
    const focusPidAt = focusHint?.pid ? Math.min(observedAt, now) : existing?.focusPidAt;
    const updated: ObservedSession = {
      sessionId,
      projectName,
      phase,
      sequence: nextSequence,
      observedAt,
      host,
      ...(projectParent !== undefined ? { projectParent } : {}),
      ...(summary ? { summary } : {}),
      ...(mergedFocusHint ? { focusHint: mergedFocusHint } : {}),
      ...(focusPidAt !== undefined ? { focusPidAt } : {}),
    };

    if (!isCurrent(updated, now)) {
      // 迟到的终态不再展示，仍可结束早于它的长租约等待。保留原始行直到其租约到期，
      // 水位因此仍能拦下同源或其他来源重放的旧观测。
      const latest = this.latest.get(logicalKey);
      if (isTerminal(phase) && latest &&
          (observedAt > latest.observedAt || (observedAt === latest.observedAt && sourceId >= latest.sourceId)) &&
          !(latest.expiredTerminal && observedAt === latest.observedAt && sourceId === latest.sourceId)) {
        this.latest.set(logicalKey, { phase, observedAt, sourceId, expiredTerminal: true });
        this.dispositions.delete(logicalKey);
        this.lastReport = { host, receivedAt: now };
        this.notifyChange();
      }
      return updated;
    }
    this.ensureSourceCapacity(previous);
    let truncated = previous?.truncated ?? false;
    if (index >= 0) {
      existingSessions[index] = updated;
    } else {
      if (existingSessions.length >= MAX_SESSIONS_PER_SOURCE) {
        const oldestTerminal = existingSessions
          .filter((item) => isTerminal(item.phase))
          .sort((a, b) => a.observedAt - b.observedAt)[0];
        if (oldestTerminal) {
          existingSessions.splice(existingSessions.indexOf(oldestTerminal), 1);
          existingSessions.push(updated);
        } else {
          truncated = true;
          const oldest = [...existingSessions].sort((a, b) => a.observedAt - b.observedAt)[0]!;
          existingSessions.splice(existingSessions.indexOf(oldest), 1);
          existingSessions.push(updated);
        }
      } else {
        existingSessions.push(updated);
      }
    }

    const next: Source = {
      mode: "event",
      clientId,
      sourceId,
      host,
      profileId: previous?.profileId ?? profileId,
      reportSequence: (previous?.reportSequence ?? 0) + 1,
      connected: true,
      truncated,
      lastSeenAt: now,
      sessions: existingSessions,
    };
    this.sources.set(key, next);
    this.notifyReport(host, next, phase === "completed" || phase === "failed" ? [updated] : []);
    return updated;
  }

  latestReport(): { host: ObservationHost; receivedAt: number } | undefined {
    return this.lastReport ? { ...this.lastReport } : undefined;
  }

  dismiss(raw: unknown): void {
    this.applyDisposition(raw, "dismiss");
  }

  acknowledge(raw: unknown): void {
    this.applyDisposition(raw, "ack");
  }

  private applyDisposition(raw: unknown, action: LocalDisposition["action"]): void {
    const checked = validateObject(raw, {
      selectionId: { type: "string", required: action === "ack", maxLength: 36 },
      clientId: { type: "string", required: true, maxLength: 64 },
      sourceId: { type: "string", required: true, maxLength: 64 },
      sessionId: { type: "string", required: true, maxLength: 160 },
      host: { type: "string", required: true, maxLength: 24, enumValues: observationHosts },
      sequence: { type: "number", required: true, min: 0, max: Number.MAX_SAFE_INTEGER },
    });
    if (!checked.ok || !Number.isSafeInteger(checked.value.sequence)) return invalid();
    this.refresh();
    const { clientId, sourceId, sessionId, sequence, host } = checked.value;
    const source = this.sources.get(`${clientId}:${sourceId}`);
    const row = source?.sessions.find((item) => item.sessionId === sessionId && (item.host ?? source.host) === host);
    if (!source || !row) throw new ObservationReportError(404, "observation_not_found");
    const key = observationKey(source, host as ObservationHost, row.sessionId);
    const selected = this.view().rows.get(key);
    if (row.sequence !== sequence || selected?.row !== row ||
        (checked.value.selectionId !== undefined && checked.value.selectionId !== this.selectionId(key, selected)) ||
        (action === "ack" && (!selected.online || row.phase !== "waiting_input" || this.hidden(key, row)))) {
      throw new ObservationReportError(409, "observation_changed");
    }
    this.dispositions.set(key, { action, phase: row.phase });
    this.notifyChange();
  }

  revokeClient(clientId: string): void {
    let changed = false;
    for (const [key, source] of this.sources) {
      if (source.clientId === clientId) {
        this.sources.delete(key);
        changed = true;
      }
    }
    if (changed) this.notifyChange();
  }

  snapshot(): SessionObservationSource[] {
    this.refresh();
    const sessions = new Map<Source, ObservedSession[]>();
    for (const [key, observation] of this.view().rows) {
      const { source, row } = observation;
      if (this.hidden(key, row)) continue;
      const rows = sessions.get(source) ?? [];
      const ack = this.dispositions.get(key);
      rows.push({
        ...row, selectionId: this.selectionId(key, observation),
        ...(ack?.action === "ack" && ack.phase === row.phase ? { acknowledged: true as const } : {}),
      });
      sessions.set(source, rows);
    }
    return [...this.sources.values()]
      .sort((a, b) => b.lastSeenAt - a.lastSeenAt)
      .map((source) => ({
        clientId: source.clientId, sourceId: source.sourceId, profileId: source.profileId,
        connected: source.connected, truncated: source.truncated, lastSeenAt: source.lastSeenAt,
        ...(source.host ? { host: source.host } : {}),
        sessions: sessions.get(source) ?? [],
      }));
  }

  briefing(): Pick<WorkBriefing, "waiting" | "activeCount" | "onlineSources" | "offlineSources" | "partialSessions"> {
    const view = this.view();
    let activeCount = 0;
    let partialSessions = [...view.online].some((source) => source.truncated);
    const waiting: WorkBriefing["waiting"] = [];
    for (const [key, { source, row, online, host }] of view.rows) {
      if (!online || this.hidden(key, row)) continue;
      if (row.phase === "working" || row.phase === "thinking") activeCount++;
      if (row.phase !== "waiting_input") continue;
      if (waiting.length === MAX_BRIEFING_ITEMS) {
        partialSessions = true;
        if (row.observedAt <= waiting[MAX_BRIEFING_ITEMS - 1]!.observedAt) continue;
        waiting.pop();
      }
      const entry = {
        host, clientId: source.clientId, profileId: source.profileId, sourceId: source.sourceId,
        projectName: row.projectName, sessionId: row.sessionId,
        ...(row.summary ? { summary: row.summary } : {}), observedAt: row.observedAt,
      };
      const index = waiting.findIndex((item) => item.observedAt < row.observedAt);
      if (index < 0) waiting.push(entry);
      else waiting.splice(index, 0, entry);
    }
    return {
      waiting, activeCount, onlineSources: view.online.size,
      offlineSources: this.sources.size - view.online.size, partialSessions,
    };
  }

  aggregatePetState(): PetState | null {
    return this.aggregate(this.view());
  }

  private aggregate(view: ObservationView): PetState | null {
    let state: PetState | null = null;
    for (const [key, { row, online }] of view.rows) {
      if (!online || this.hidden(key, row)) continue;
      if (row.phase === "waiting_input") return "waiting_input";
      if (row.phase === "working") state = "working";
      if (row.phase === "thinking" && !state) state = "thinking";
    }
    return state;
  }

  close(): void {
    this.syncTimer(false);
    this.sources.clear();
    this.selections.clear();
    this.latest.clear();
    this.dispositions.clear();
    for (const { identity } of this.waiting.values()) this.deps.onWaitingCleared?.({ ...identity, waitingCount: 0 });
    this.waiting.clear();
  }

  private ensureSourceCapacity(previous: Source | undefined): void {
    if (previous || this.sources.size < MAX_SOURCES) return;
    const offline = [...this.sources]
      .filter(([, source]) => !source.connected)
      .sort((a, b) => a[1].lastSeenAt - b[1].lastSeenAt)[0];
    if (!offline) throw new ObservationReportError(429, "observation_source_limit");
    this.sources.delete(offline[0]);
  }

  private syncTimer(online: boolean): void {
    // 离线快照只用来展示最后事实，没有需要定期检查的租约。
    if (!online) {
      clearInterval(this.timer);
      this.timer = undefined;
    } else if (!this.timer) {
      this.timer = setInterval(() => this.refresh(), 1_000);
      this.timer.unref();
    }
  }

  private isOnline(source: Source, now: number): boolean {
    if (!source.connected || !this.deps.active(source.clientId)) return false;
    if (source.mode === "snapshot") {
      return now - source.lastSeenAt < SNAPSHOT_TTL_MS;
    }
    return source.sessions.some((row) => isCurrent(row, now));
  }

  private refresh(): void {
    let changed = false;
    const now = this.now();
    for (const [key, source] of this.sources) {
      if (source.mode === "event") {
        const before = source.sessions.length;
        source.sessions = source.sessions.filter((row) => isCurrent(row, now));
        if (source.sessions.length !== before) changed = true;
        if (!source.sessions.length || !this.deps.active(source.clientId)) {
          this.sources.delete(key);
          changed = true;
          continue;
        }
      } else if (source.connected && !this.isOnline(source, now)) {
        source.connected = false;
        source.sessions = source.sessions.map(({ focusHint: _hint, focusPidAt: _at, ...session }) => session);
        changed = true;
      }
    }
    if (changed) this.notifyChange();
  }

  private hidden(key: string, row: ObservedSession): boolean {
    const mark = this.dispositions.get(key);
    return mark?.action === "dismiss" && mark.phase === row.phase;
  }

  private view(updateHistory = false): ObservationView {
    const now = this.now();
    const rows = new Map<string, Observation>();
    const onlineSources = new Set<Source>();
    for (const source of this.sources.values()) {
      const online = this.isOnline(source, now);
      if (online) onlineSources.add(source);
      for (const row of source.sessions) {
        if (source.mode === "event" && !isCurrent(row, now)) continue;
        const host = row.host ?? source.host ?? "dsh";
        const key = observationKey(source, host, row.sessionId);
        const next = { row, source, online, host };
        const previous = rows.get(key);
        if (!previous || (online !== previous.online ? online : laterObservation(next, previous))) rows.set(key, next);
      }
    }
    if (updateHistory) {
      for (const key of this.latest.keys()) if (!rows.has(key)) this.latest.delete(key);
      for (const key of this.dispositions.keys()) if (!rows.has(key)) this.dispositions.delete(key);
    }
    for (const [key, observation] of rows) {
      const { row, source, online } = observation;
      const latest = this.latest.get(key);
      // 同源快照已经过序号校验。系统校时不能把下一轮待答、解除等待误当作旧事件。
      const advanced = source.mode === "snapshot" && latest?.sourceId === source.sourceId &&
        latest.sequence !== undefined && row.sequence > latest.sequence;
      const older = latest && !advanced && (row.observedAt < latest.observedAt ||
        (row.observedAt === latest.observedAt && source.sourceId < latest.sourceId));
      const staleTerminal = latest?.expiredTerminal && (row.observedAt < latest.observedAt ||
        (row.observedAt === latest.observedAt && source.sourceId <= latest.sourceId));
      if (staleTerminal || (online && older && latest.phase !== row.phase)) {
        rows.delete(key);
        continue;
      }
      if (updateHistory) {
        if (online && !older) {
          // 中间工作态可能被合并。起点越过上条序号才能确定换轮，旧插件仅在失联后按序号判断。
          if (source.mode === "snapshot" && row.phase === "waiting_input" && latest?.phase === row.phase &&
              latest.sourceId === source.sourceId && latest.sequence !== undefined) {
            const replaced = row.waitStartSequence !== undefined
              ? row.waitStartSequence > latest.sequence
              : observation.host === "dsh" && this.selections.get(key)?.online === false && row.sequence > latest.sequence;
            if (replaced) {
              this.dispositions.delete(key);
              this.selections.delete(key);
              observation.waitChange = "replace";
            } else if (row.waitStartSequence !== undefined ||
                (latest.sequence === row.sequence && latest.observedAt === row.observedAt)) {
              observation.waitChange = "repeat";
            }
          }
          this.latest.set(key, { phase: row.phase, observedAt: row.observedAt, sourceId: source.sourceId, sequence: row.sequence });
        }
        if (online && this.dispositions.get(key)?.phase !== row.phase) this.dispositions.delete(key);
      }
    }
    return { rows, online: onlineSources };
  }

  private notifyReport(host: ObservationHost, source: Source, results: ObservedSession[]): void {
    this.lastReport = { host, receivedAt: this.now() };
    const candidates = results.map((row) => ({ row, key: observationKey(source, host, row.sessionId) }))
      .filter(({ key, row }) => this.latest.get(key)?.phase !== row.phase);
    const view = this.notifyChange();
    const visible = candidates.filter(({ key, row }) => view.rows.get(key)?.row === row && !this.hidden(key, row));
    const failed = visible.filter(({ row }) => row.phase === "failed").length;
    if (failed) this.deps.onFailed?.(host, failed);
    if (visible.length > failed) this.deps.onCompleted?.(host, visible.length - failed);
  }

  private selectionId(key: string, { source, row, online }: Observation): string {
    const prior = this.selections.get(key);
    if (prior && prior.sourceId === source.sourceId && prior.online === online && prior.phase === row.phase) return prior.id;
    const id = randomUUID();
    this.selections.set(key, { id, sourceId: source.sourceId, online, phase: row.phase });
    return id;
  }

  private notifyChange(): ObservationView {
    const view = this.view(true);
    this.syncTimer(view.online.size > 0);
    for (const key of this.selections.keys()) if (!view.rows.has(key)) this.selections.delete(key);
    for (const [key, observation] of view.rows) this.selectionId(key, observation);
    this.deps.onAggregateState?.(this.aggregate(view));
    const next = new Map<string, { identity: WaitingIdentity; acknowledged: boolean }>();
    const newNotices: WaitingNotice[] = [];
    for (const [waitingId, observation] of view.rows) {
      const { row, source, online, host, waitChange } = observation;
      if (!online || row.phase !== "waiting_input" || this.hidden(waitingId, row)) continue;
      const acknowledged = this.dispositions.get(waitingId)?.action === "ack";
      const identity = { waitingId, clientId: source.clientId, sourceId: source.sourceId, host, sessionId: row.sessionId };
      next.set(waitingId, { identity, acknowledged });
      if (!acknowledged && (waitChange === "replace" || (!waitChange && !this.waiting.has(waitingId)))) {
        newNotices.push({ ...identity, selectionId: this.selectionId(waitingId, observation),
          projectName: row.projectName, ...(row.summary ? { summary: row.summary } : {}) });
      }
    }
    const previous = this.waiting;
    this.waiting = next;
    const waitingCount = next.size;
    for (const [key, prior] of previous) {
      const current = next.get(key);
      if (!current || (!prior.acknowledged && (current.acknowledged || view.rows.get(key)?.waitChange === "replace"))) {
        this.deps.onWaitingCleared?.({ ...(current?.identity ?? prior.identity), waitingCount });
      }
    }
    for (const notice of newNotices) this.deps.onWaitingInput?.({ ...notice, waitingCount });
    this.deps.publish();
    return view;
  }
}
