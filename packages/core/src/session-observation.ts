export const hookHosts = ["codex", "claude-code", "gemini-cli", "copilot-cli", "cursor"] as const;
export type HookHost = typeof hookHosts[number];
export function isHookHost(value: unknown): value is HookHost {
  return hookHosts.some(host => host === value);
}
/** 桌面可管理的宿主包括命令 Hook 与独立的 OpenCode 2 插件。 */
export const watchdogHosts = [...hookHosts, "opencode"] as const;
export type WatchdogHost = typeof watchdogHosts[number];
export const observationHosts = [...watchdogHosts, "dsh", "zcode", "orca", "custom"] as const;
export type ObservationHost = typeof observationHosts[number];

export const observationHostLabel: Record<ObservationHost, string> = {
  "claude-code": "Claude Code",
  codex: "Codex",
  "gemini-cli": "Gemini CLI",
  "copilot-cli": "GitHub Copilot CLI",
  cursor: "Cursor",
  opencode: "OpenCode",
  dsh: "dsh",
  zcode: "ZCode",
  orca: "Orca",
  custom: "外部来源",
};

export const sessionPhases = ["thinking", "working", "waiting_input", "completed", "failed", "cancelled"] as const;
export type SessionPhase = typeof sessionPhases[number];

export const MAX_PROJECT_PARENT_LENGTH = 64;

export const focusHintApps = [
  "windows-terminal",
  "vscode",
  "cursor",
  "windsurf",
  "codex",
  "dsh",
  "terminal",
] as const;
export type FocusHintApp = typeof focusHintApps[number];

export interface SessionFocusHint {
  pid?: number;
  app?: FocusHintApp;
}

export function isFocusHintApp(value: unknown): value is FocusHintApp {
  return typeof value === "string" && focusHintApps.some((item) => item === value);
}

export function isFocusHintPid(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 1 && value <= 0xffff_ffff;
}

/** 仅返回固定枚举和进程号，不转发环境变量内容。 */
export function inferFocusHint(
  host: ObservationHost, env: Readonly<Record<string, string | undefined>>, processId: number,
): SessionFocusHint | undefined {
  let app: FocusHintApp | undefined;
  const termProgram = (env.TERM_PROGRAM ?? "").trim().toLowerCase();
  if (host === "cursor" || env.CURSOR_TRACE_ID || env.CURSOR_CLI || termProgram === "cursor") {
    app = "cursor";
  } else if (env.WINDSURF_PID || termProgram === "windsurf") {
    app = "windsurf";
  } else if (termProgram === "vscode" || env.VSCODE_PID || env.VSCODE_IPC_HOOK_CLI) {
    app = "vscode";
  } else if (env.WT_SESSION) {
    app = "windows-terminal";
  } else if (host === "codex") {
    app = "codex";
  } else if (host === "dsh") {
    app = "dsh";
  } else if (termProgram || env.COMSPEC || env.PSModulePath || env.SHELL) {
    app = "terminal";
  }
  const pid = isFocusHintPid(processId) ? processId : undefined;
  if (!app && pid === undefined) return undefined;
  return { ...(pid !== undefined ? { pid } : {}), ...(app ? { app } : {}) };
}

export function isObservationProjectName(value: string): boolean {
  return value.length <= 80 && value.trim().length > 0 && !/[\\/\x00-\x1f\x7f-\x9f]/.test(value);
}

export function isObservationProjectParent(value: string): boolean {
  return value.length > 0 && value.length <= MAX_PROJECT_PARENT_LENGTH && value === value.trim() &&
    value !== "." && value !== ".." && !/[\\/:\x00-\x1f\x7f-\x9f]/.test(value);
}

/** 只提取项目的直接父目录名，排除 Windows 盘符及 UNC 共享根。 */
export function observationProjectParent(cwd: unknown): string | undefined {
  if (typeof cwd !== "string") return undefined;
  const path = cwd.trim();
  const rootParts = /^[a-z]:[\\/]/i.test(path) ? 1 : /^[\\/]{2}/.test(path) ? 2 : path.startsWith("/") ? 0 : undefined;
  if (rootParts === undefined) return undefined;
  const parts = path.split(/[\\/]+/).filter(Boolean);
  if (parts.length < rootParts + 2 || parts[0] === "?" ||
      parts.some((part) => part === "." || part === "..")) return undefined;
  const parent = parts.at(-2)!.trim();
  return isObservationProjectParent(parent) ? parent : undefined;
}

export interface ObservedSession {
  sessionId: string;
  projectName: string;
  projectParent?: string;
  phase: SessionPhase;
  selectionId?: string;
  acknowledged?: true;
  sequence: number;
  /** dsh 当前连续等待的起始事件序号，仅在协商后随等待快照上报。 */
  waitStartSequence?: number;
  observedAt: number;
  host?: ObservationHost;
  summary?: string;
  focusHint?: SessionFocusHint;
  /** Runtime 生成，仅供本机桌面核对进程生命周期。 */
  focusPidAt?: number;
}

export interface SessionObservationSource {
  clientId: string;
  sourceId: string;
  host?: ObservationHost;
  profileId: string;
  connected: boolean;
  truncated: boolean;
  lastSeenAt: number;
  sessions: ObservedSession[];
}

export interface SessionObservationEventInput {
  eventKind?: "session_ended";
  host: ObservationHost;
  sourceId?: string;
  sessionId: string;
  projectName: string;
  projectParent?: string;
  phase: SessionPhase;
  summary?: string;
  observedAt?: number;
  focusHint?: SessionFocusHint;
}

export const sessionPhaseText: Record<SessionPhase, string> = {
  thinking: "思考中",
  working: "工作中",
  waiting_input: "等待你回应",
  completed: "已完成",
  failed: "失败",
  cancelled: "已取消",
};

/** 跨宿主只读进度摘要，每条来源信息均按纯数据转义。 */
export function describeObservedSessions(sources: SessionObservationSource[], waitingOnly = false): string {
  if (!sources.length) return "尚未观察到任何本地 Agent 来源。请配置 Hook 或连接插件。";
  const lines: string[] = [];
  for (const source of sources) {
    const hostTag = observationHostLabel[source.host ?? "dsh"];
    const origin = `[${hostTag}] ${JSON.stringify(source.profileId)}`;
    if (!source.connected) {
      lines.push(`${origin}：来源已失联，当前进度不可用，最后联系 ${new Date(source.lastSeenAt).toISOString()}。`);
      if (!waitingOnly) {
        for (const row of source.sessions) {
          lines.push(`${origin} / ${JSON.stringify(row.projectName || "目录未知")} / ${row.sessionId}：上次观测为${sessionPhaseText[row.phase]}，${new Date(row.observedAt).toISOString()}，当前状态未知。`);
        }
      }
      continue;
    }
    const sessions = waitingOnly ? source.sessions.filter((row) => row.phase === "waiting_input") : source.sessions;
    if (!source.sessions.length && !waitingOnly) lines.push(`${origin}：已连接，尚未观察到会话。`);
    for (const row of sessions) {
      const rowHost = row.host ? `[${observationHostLabel[row.host]}] ` : `${origin} / `;
      const note = row.summary ? `（${JSON.stringify(row.summary)}）` : "";
      lines.push(`${rowHost}${JSON.stringify(row.projectName || "目录未知")} / ${row.sessionId}：${sessionPhaseText[row.phase]}${note}，最后观测 ${new Date(row.observedAt).toISOString()}。`);
    }
    if (source.truncated) lines.push(`${origin}：会话超过观察上限，部分未展示。`);
  }
  if (!lines.length) return "当前没有已确认正在等待你回应的会话。";
  return lines.slice(0, 20).join("\n") + (lines.length > 20 ? "\n仅显示前 20 项，请在对应宿主核查其余会话。" : "");
}

export function sessionProgressReply(input: string, sources: SessionObservationSource[]): string | null {
  const traditional: Record<string, string> = { 會: "会", 話: "话", 進: "进", 個: "个", 輸: "输" };
  const query = input.trim().replace(/[？?。！!]$/, "").replace(/[會話進個輸]/g, (character) => traditional[character]!);
  if (query === "查看会话进度" || query === "查看会话" || query === "查看进度") return describeObservedSessions(sources);
  if (query === "哪个会话在等我" || query === "哪个会话在等输入") return describeObservedSessions(sources, true);
  return null;
}
