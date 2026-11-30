import {
  MAX_BRIEFING_ITEMS,
  MAX_PROJECT_PARENT_LENGTH,
  isObservationProjectParent,
  observationHosts,
  sessionPhases,
  type ObservationHost,
  type ObservedSession,
  type PetState,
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
  dismissed: Set<string>;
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

function waitingKey(host: ObservationHost, sessionId: string): string {
  return `${host}:${sessionId}`;
}

function sanitizeSummary(raw: unknown): string | undefined {
  if (raw === undefined) return undefined;
  if (typeof raw !== "string") return invalid();
  const clean = raw.replace(/[\x00-\x1f\x7f]/g, " ").replace(/\s+/g, " ").trim();
  if (!clean) return undefined;
  return clean.slice(0, 120);
}

/**
 * 跨宿主有界会话观察表：
 * - snapshot 模式：面向 dsh 等常驻插件（15 秒心跳租约 + 单调序号）
 * - event 模式：面向 Claude Code / Codex / ZCode 等 Hook 短进程（增量 upsert + 30 分钟活跃租约 / 10 分钟终态保留）
 */
export class SessionObservations {
  private readonly sources = new Map<string, Source>();
  private timer: ReturnType<typeof setInterval> | undefined;
  private lastReport: { host: ObservationHost; receivedAt: number } | undefined;
  private readonly now: () => number;

  constructor(
    private readonly deps: {
      active(clientId: string): boolean;
      publish(): void;
      onAggregateState?: (state: PetState | null) => void;
      onCompleted?: () => void;
      onWaitingInput?: (notice: {
        host: ObservationHost; projectName: string; sessionId: string; summary?: string; waitingCount: number;
      }) => void;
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
      !/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/.test(String(h.sourceId)) ||
      !/^[A-Za-z0-9_-]{1,64}$/.test(String(h.profileId)) ||
      !Number.isSafeInteger(h.reportSequence)
    ) {
      return invalid();
    }
    const rows: ObservedSession[] = [];
    const ids = new Set<string>();
    for (const row of sessions) {
      const item = validateObject(row, {
        sessionId: { type: "string", required: true, maxLength: 160 },
        projectName: { type: "string", required: true, maxLength: 80 },
        projectParent: { type: "string", required: false, maxLength: MAX_PROJECT_PARENT_LENGTH },
        phase: { type: "string", required: true, maxLength: 20, enumValues: sessionPhases },
        sequence: { type: "number", required: true, min: 0, max: Number.MAX_SAFE_INTEGER },
        observedAt: { type: "number", required: true, min: 0, max: this.now() + 60_000 },
        summary: { type: "string", required: false, maxLength: 200 },
      });
      if (!item.ok) return invalid();
      const rawRow = item.value;
      const summary = sanitizeSummary(rawRow.summary);
      const projectParent = rawRow.projectParent as string | undefined;
      const value: ObservedSession = {
        sessionId: String(rawRow.sessionId),
        projectName: String(rawRow.projectName),
        phase: rawRow.phase as SessionPhase,
        sequence: Number(rawRow.sequence),
        observedAt: Number(rawRow.observedAt),
        host,
        ...(projectParent !== undefined ? { projectParent } : {}),
        ...(summary ? { summary } : {}),
      };
      if (
        !/^[A-Za-z0-9_.:-]{1,160}$/.test(value.sessionId) ||
        /[\\/\r\n]/.test(value.projectName) ||
        (projectParent !== undefined && !isObservationProjectParent(projectParent)) ||
        !Number.isSafeInteger(value.sequence) ||
        !Number.isSafeInteger(value.observedAt) ||
        ids.has(value.sessionId)
      ) {
        return invalid();
      }
      ids.add(value.sessionId);
      rows.push(value);
    }
    this.refresh();
    const key = `${clientId}:${h.sourceId}`;
    const previous = this.sources.get(key);
    if (previous && previous.mode !== "snapshot") return invalid();
    if (previous && Number(h.reportSequence) <= previous.reportSequence) return;
    if (previous && previous.profileId !== h.profileId) return invalid();
    for (const row of rows) {
      const older = previous?.sessions.find((item) => item.sessionId === row.sessionId);
      if (
        older &&
        (row.sequence < older.sequence ||
          (row.sequence === older.sequence && (older.phase !== row.phase || older.observedAt !== row.observedAt)))
      ) {
        throw new ObservationReportError(409, "observation_sequence_conflict");
      }
    }
    this.ensureSourceCapacity(previous);
    const beforeWaiting = this.waitingRows();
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
      dismissed: new Set(rows.filter((row) => previous?.dismissed.has(row.sessionId) &&
        previous.sessions.some((prior) => prior.sessionId === row.sessionId && prior.phase === row.phase))
        .map((row) => row.sessionId)),
    };
    this.sources.set(key, next);
    const changed =
      !previous ||
      previous.connected !== next.connected ||
      previous.truncated !== next.truncated ||
      JSON.stringify(previous.sessions) !== JSON.stringify(rows);
    this.ensureTimer();
    if (changed) {
      this.notifyReport(host, beforeWaiting);
      if (previous?.connected && next.connected) {
        const phases = new Map(previous.sessions.map((row) => [row.sessionId, row.phase]));
        if (rows.some((row) => {
          const before = phases.get(row.sessionId);
          return row.phase === "completed" && before !== undefined && !isTerminal(before);
        })) this.deps.onCompleted?.();
      }
    }
  }

  /** Hook / CLI 增量事件上报（POST /v1/observations/event）。 */
  reportEvent(clientId: string, raw: unknown): ObservedSession {
    if (!raw || typeof raw !== "object" || Array.isArray(raw)) return invalid();
    const now = this.now();
    const checked = validateObject(raw, {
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
      !projectName ||
      /[\\/\r\n]/.test(projectName) ||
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
    if (previous && previous.mode !== "event") return invalid();
    this.ensureSourceCapacity(previous);
    const beforeWaiting = this.waitingRows();

    const existingSessions = previous ? [...previous.sessions] : [];
    const index = existingSessions.findIndex((item) => item.sessionId === sessionId && item.host === host);
    const existing = existingSessions[index];
    if (existing && observedAt < existing.observedAt) return existing;
    const nextSequence = (existing?.sequence ?? 0) + 1;
    const updated: ObservedSession = {
      sessionId,
      projectName,
      phase,
      sequence: nextSequence,
      observedAt,
      host,
      ...(projectParent !== undefined ? { projectParent } : {}),
      ...(summary ? { summary } : {}),
    };

    if (!isCurrent(updated, now)) return updated;
    const dismissed = new Set(previous?.dismissed);
    if (existing?.phase !== phase) dismissed.delete(waitingKey(host, sessionId));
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
      profileId,
      reportSequence: (previous?.reportSequence ?? 0) + 1,
      connected: true,
      truncated,
      lastSeenAt: now,
      sessions: existingSessions,
      dismissed: new Set(existingSessions.map((row) => waitingKey(row.host ?? host, row.sessionId))
        .filter((id) => dismissed.has(id))),
    };
    this.sources.set(key, next);
    this.ensureTimer();
    this.notifyReport(host, beforeWaiting);
    if (phase === "completed" && existing?.phase !== "completed" &&
      now - observedAt < EVENT_TERMINAL_TTL_MS) this.deps.onCompleted?.();
    return updated;
  }

  latestReport(): { host: ObservationHost; receivedAt: number } | undefined {
    return this.lastReport ? { ...this.lastReport } : undefined;
  }

  dismiss(raw: unknown): void {
    const checked = validateObject(raw, {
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
    if (row.sequence !== sequence) throw new ObservationReportError(409, "observation_changed");
    source.dismissed.add(this.rowKey(source, row));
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
    return [...this.sources.values()]
      .sort((a, b) => b.lastSeenAt - a.lastSeenAt)
      .map((source) => ({
        clientId: source.clientId, sourceId: source.sourceId, profileId: source.profileId,
        connected: source.connected, truncated: source.truncated, lastSeenAt: source.lastSeenAt,
        ...(source.host ? { host: source.host } : {}),
        sessions: this.visibleRows(source, this.now()).map((row) => ({ ...row })),
      }));
  }

  briefing(): Pick<WorkBriefing, "waiting" | "activeCount" | "onlineSources" | "offlineSources" | "partialSessions"> {
    const now = this.now();
    let onlineSources = 0;
    let activeCount = 0;
    let partialSessions = false;
    const waiting: WorkBriefing["waiting"] = [];
    for (const source of this.sources.values()) {
      if (!this.isOnline(source, now)) continue;
      onlineSources++;
      partialSessions ||= source.truncated;
      for (const row of this.visibleRows(source, now)) {
        if (row.phase === "working" || row.phase === "thinking") activeCount++;
        if (row.phase !== "waiting_input") continue;
        if (waiting.length === MAX_BRIEFING_ITEMS) {
          partialSessions = true;
          if (row.observedAt <= waiting[MAX_BRIEFING_ITEMS - 1]!.observedAt) continue;
          waiting.pop();
        }
        const entry: WorkBriefing["waiting"][number] = {
          host: row.host ?? source.host ?? "dsh",
          clientId: source.clientId,
          profileId: source.profileId,
          sourceId: source.sourceId,
          projectName: row.projectName,
          sessionId: row.sessionId,
          ...(row.summary ? { summary: row.summary } : {}),
          observedAt: row.observedAt,
        };
        const index = waiting.findIndex((item) => item.observedAt < row.observedAt);
        if (index < 0) waiting.push(entry);
        else waiting.splice(index, 0, entry);
      }
    }
    return {
      waiting,
      activeCount,
      onlineSources,
      offlineSources: this.sources.size - onlineSources,
      partialSessions,
    };
  }

  aggregatePetState(): PetState | null {
    const now = this.now();
    let hasWorking = false;
    let hasThinking = false;
    for (const source of this.sources.values()) {
      if (!this.isOnline(source, now)) continue;
      for (const row of this.visibleRows(source, now)) {
        if (row.phase === "waiting_input") return "waiting_input";
        if (row.phase === "working") hasWorking = true;
        if (row.phase === "thinking") hasThinking = true;
      }
    }
    if (hasWorking) return "working";
    if (hasThinking) return "thinking";
    return null;
  }

  close(): void {
    clearInterval(this.timer);
    this.timer = undefined;
    this.sources.clear();
  }

  private ensureSourceCapacity(previous: Source | undefined): void {
    if (previous || this.sources.size < MAX_SOURCES) return;
    const offline = [...this.sources]
      .filter(([, source]) => !source.connected)
      .sort((a, b) => a[1].lastSeenAt - b[1].lastSeenAt)[0];
    if (!offline) throw new ObservationReportError(429, "observation_source_limit");
    this.sources.delete(offline[0]);
  }

  private ensureTimer(): void {
    if (!this.timer) {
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
        if (source.sessions.length !== before && source.dismissed.size) {
          source.dismissed = new Set(source.sessions.map((row) => this.rowKey(source, row))
            .filter((id) => source.dismissed.has(id)));
        }
        if (source.sessions.length !== before) changed = true;
        if (!source.sessions.length || !this.deps.active(source.clientId)) {
          this.sources.delete(key);
          changed = true;
          continue;
        }
      } else if (source.connected && !this.isOnline(source, now)) {
        source.connected = false;
        changed = true;
      }
    }
    if (changed) this.notifyChange();
  }

  private rowKey(source: Source, row: ObservedSession): string {
    return source.mode === "snapshot" ? row.sessionId : waitingKey(row.host ?? source.host ?? "dsh", row.sessionId);
  }

  private visibleRows(source: Source, now: number): ObservedSession[] {
    return source.sessions.filter((row) => !source.dismissed.has(this.rowKey(source, row)) &&
      (source.mode === "snapshot" || isCurrent(row, now)));
  }

  private waitingRows(): Map<string, ObservedSession & { host: ObservationHost }> {
    const rows = new Map<string, ObservedSession & { host: ObservationHost }>();
    const now = this.now();
    for (const source of this.sources.values()) {
      if (!this.isOnline(source, now)) continue;
      for (const row of this.visibleRows(source, now)) {
        if (row.phase !== "waiting_input") continue;
        const host = row.host ?? source.host ?? "dsh";
        rows.set(waitingKey(host, row.sessionId), { ...row, host });
      }
    }
    return rows;
  }

  private notifyReport(host: ObservationHost, previous: Map<string, ObservedSession>): void {
    this.lastReport = { host, receivedAt: this.now() };
    this.notifyChange();
    const waiting = this.waitingRows();
    for (const [key, row] of waiting) {
      if (!previous.has(key)) {
        this.deps.onWaitingInput?.({
          host: row.host, projectName: row.projectName, sessionId: row.sessionId,
          ...(row.summary ? { summary: row.summary } : {}), waitingCount: waiting.size,
        });
      }
    }
  }

  private notifyChange(): void {
    this.deps.onAggregateState?.(this.aggregatePetState());
    this.deps.publish();
  }
}
