import { randomUUID } from "node:crypto";
import { basename } from "node:path";
import { parseArgs } from "node:util";
import {
  hookHosts,
  isFocusHintPid,
  observationHosts,
  isHookHost,
  observationProjectParent,
  sessionPhases,
  type FocusHintApp,
  type ObservationHost,
  type SessionFocusHint,
  type SessionObservationEventInput,
  type SessionPhase,
} from "@maneki-pet/core";
import { ManekiClientError, type ManekiClient } from "@maneki-pet/sdk";
import { createCliClient } from "./client.js";
import { recordHookDrop } from "./hook-diagnostics.js";
import { readBoundedStdin } from "./bounded-stdin.js";

export const HOOK_TIMEOUT_MS = 1_500;
const HOOK_MAX_BYTES = 1024 * 1024;
export const codexMcpHook = {
  type: "mcp_tool",
  server: "maneki-watchdog",
  tool: "maneki_codex_tool_finished",
  input: { sessionId: "${session_id}", cwd: "${cwd}", toolName: "${tool_name}", managedBy: "maneki" },
  timeout: 1,
} as const;

function projectFromCwd(cwd: unknown): string {
  if (typeof cwd !== "string" || !cwd.trim()) return "unknown-project";
  const cleaned = cwd.trim().replace(/[\\/]+$/, "");
  const name = basename(cleaned).replace(/[\\/\r\n\x00-\x1f]/g, " ").trim();
  return (name || "unknown-project").slice(0, 80);
}

function safeSessionId(raw: unknown, prefix: string): string {
  if (typeof raw === "string") {
    const clean = raw.trim().replace(/[^A-Za-z0-9_.:-]/g, "-").slice(0, 160);
    if (clean) return clean;
  }
  return `${prefix}-${randomUUID().slice(0, 8)}`;
}

function cleanText(raw: unknown): string | undefined {
  if (typeof raw !== "string") return undefined;
  const text = raw.replace(/[\x00-\x1f\x7f]/g, " ").replace(/\s+/g, " ").trim();
  return text ? text.slice(0, 120) : undefined;
}

/** 两个宿主共用的生命周期字段。摘要只包含阶段和工具名。 */
function mapLifecycleHook(host: "claude-code" | "codex", raw: Record<string, unknown>, now: number): SessionObservationEventInput | null {
  const eventName = typeof raw.hook_event_name === "string" ? raw.hook_event_name : "";
  let phase: SessionPhase | null = null;
  let summary: string | undefined;

  switch (eventName) {
    case "SessionStart":
    case "UserPromptSubmit":
      phase = "thinking";
      summary = "开始处理请求";
      break;
    case "PreToolUse":
    case "PostToolUse": {
      const toolName = cleanText(raw.tool_name);
      const asksUser = toolName === "AskUserQuestion" || (host === "codex" && toolName === "request_user_input");
      if (eventName === "PreToolUse" && asksUser) {
        phase = "waiting_input";
        summary = "等待你回答问题";
      } else {
        phase = "working";
        summary = toolName ? `使用工具 ${toolName}` : "执行工具中";
      }
      break;
    }
    case "PermissionRequest":
      phase = "waiting_input";
      summary = cleanText(raw.tool_name) ? `等待确认 ${cleanText(raw.tool_name)}` : "等待权限确认";
      break;
    case "Notification": {
      if (host !== "claude-code" || typeof raw.notification_type !== "string" ||
        !["permission_prompt", "elicitation_dialog", "elicitation_url_dialog"].includes(raw.notification_type)) return null;
      phase = "waiting_input";
      summary = "等待你关注";
      break;
    }
    case "Interrupt":
      phase = "cancelled";
      summary = "本轮已中断";
      break;
    case "Stop":
      phase = "completed";
      summary = "本轮任务已完成";
      break;
    case "StopFailure":
      if (host !== "claude-code") return null;
      phase = "failed";
      summary = "本轮任务失败";
      break;
    case "SessionEnd":
      phase = "cancelled";
      summary = "会话已结束";
      break;
    default:
      return null;
  }

  return {
    host,
    sessionId: safeSessionId(raw.session_id, host),
    projectName: projectFromCwd(raw.cwd),
    phase,
    ...(eventName === "SessionEnd" ? { eventKind: "session_ended" as const } : {}),
    ...(summary ? { summary } : {}),
    observedAt: now,
  };
}

export function mapClaudeCodeHook(raw: Record<string, unknown>, now = Date.now()): SessionObservationEventInput | null {
  return mapLifecycleHook("claude-code", raw, now);
}

/** Gemini 的提示、工具结果和通知详情不离开 Hook 进程。 */
export function mapGeminiHook(raw: Record<string, unknown>, now = Date.now()): SessionObservationEventInput | null {
  if (typeof raw.session_id !== "string" || !/^[A-Za-z0-9_.:-]{1,160}$/.test(raw.session_id)) return null;
  const base = {
    host: "gemini-cli" as const, sessionId: raw.session_id,
    projectName: projectFromCwd(raw.cwd), observedAt: now,
  };
  switch (raw.hook_event_name) {
    case "BeforeAgent": return { ...base, phase: "thinking", summary: "开始处理请求" };
    case "Notification":
      return raw.notification_type === "ToolPermission"
        ? { ...base, phase: "waiting_input", summary: "等待权限确认" } : null;
    case "AfterTool": return { ...base, phase: "working", summary: "工具执行结束，继续处理" };
    case "AfterAgent": return { ...base, phase: "completed", summary: "本轮已回复" };
    case "SessionEnd": return { ...base, phase: "cancelled", eventKind: "session_ended", summary: "会话已结束" };
    default: return null;
  }
}

/** Copilot CLI 的 PascalCase 事件自带时间，保留宿主顺序，忽略子代理和提示正文。 */
export function mapCopilotHook(raw: Record<string, unknown>, now = Date.now()): SessionObservationEventInput | null {
  if (Object.hasOwn(raw, "agent_id") || Object.hasOwn(raw, "agent_type") || Object.hasOwn(raw, "parent_agent_id") ||
      typeof raw.session_id !== "string" || !/^[A-Za-z0-9_.:-]{1,160}$/.test(raw.session_id) ||
      typeof raw.timestamp !== "string" ||
      !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:\d\d)$/.test(raw.timestamp)) return null;
  const observedAt = Date.parse(raw.timestamp);
  if (!Number.isFinite(observedAt) || observedAt < 0 || observedAt > now) return null;
  const base = {
    host: "copilot-cli" as const, sessionId: raw.session_id,
    projectName: projectFromCwd(raw.cwd), observedAt,
  };
  switch (raw.hook_event_name) {
    case "UserPromptSubmit": return { ...base, phase: "thinking", summary: "开始处理请求" };
    case "PostToolUse": return { ...base, phase: "working", summary: "工具执行结束，继续处理" };
    case "Stop": return { ...base, phase: "completed", summary: "本轮已回复" };
    case "SessionEnd":
      switch (raw.reason) {
        case "complete": return { ...base, phase: "completed", summary: "会话已完成" };
        case "error":
        case "timeout": return { ...base, phase: "failed", summary: "会话异常结束" };
        case "abort":
        case "user_exit": return { ...base, phase: "cancelled", eventKind: "session_ended", summary: "会话已结束" };
        default: return null;
      }
    default: return null;
  }
}

// 用户级 Hook 的进程目录是 ~/.cursor，工具 cwd 也可能与工作区不同。
function cursorWorkspaceRoot(raw: Record<string, unknown>): string | undefined {
  const roots = raw.workspace_roots;
  if (!Array.isArray(roots) || roots.length !== 1 || typeof roots[0] !== "string") return undefined;
  const root = roots[0].replaceAll("\\", "/").replace(/^\/(?=[a-z]:\/)/i, "").replace(/\/+$/, "");
  if (!/^(?:[a-z]:)?\/[^/]/i.test(root) || /[\x00-\x1f\x7f-\x9f]/.test(root) ||
      root.split("/").some(part => part === "." || part === "..")) return undefined;
  return root;
}

/** Cursor 只观察工具成功和回合结束，不响应权限、上下文或后续消息请求。 */
export function mapCursorHook(raw: Record<string, unknown>, now = Date.now()): SessionObservationEventInput | null {
  if (typeof raw.conversation_id !== "string" || !/^[A-Za-z0-9_.:-]{1,160}$/.test(raw.conversation_id) ||
      raw.subagent_id != null || raw.subagent_type != null || raw.parent_conversation_id != null) return null;
  const root = cursorWorkspaceRoot(raw);
  const base = {
    host: "cursor" as const, sessionId: raw.conversation_id, observedAt: now,
    projectName: root ? projectFromCwd(root) : "Cursor 工作区",
  };
  if (raw.hook_event_name === "postToolUse") {
    return { ...base, phase: "working", summary: "工具执行结束，继续处理" };
  }
  if (raw.hook_event_name !== "stop") return null;
  switch (raw.status) {
    case "completed": return { ...base, phase: "completed", summary: "本轮任务已完成" };
    case "aborted": return { ...base, phase: "cancelled", summary: "本轮已中断" };
    case "error": return { ...base, phase: "failed", summary: "本轮任务失败" };
    default: return null;
  }
}

/** Codex 支持生命周期 Hook 输入及旧版回合完成 notify JSON。 */
export function mapCodexHook(raw: Record<string, unknown>, now = Date.now()): SessionObservationEventInput | null {
  // 提问与解除必须能原样关联。随机补 ID 会留下八小时的孤立待答，替换字符则可能合并两条会话。
  const lifecycle = typeof raw.hook_event_name === "string";
  const id = lifecycle ? raw.session_id : raw["thread-id"] ?? raw.session_id;
  if (typeof id !== "string" || !/^[A-Za-z0-9_.:-]{1,160}$/.test(id)) return null;
  if (lifecycle) {
    if (raw.hook_event_name === "PermissionRequest" && raw.permission_mode === "bypassPermissions") return null;
    return mapLifecycleHook("codex", raw, now);
  }
  if (raw.type !== "agent-turn-complete") return null;
  return {
    host: "codex",
    sessionId: id,
    projectName: projectFromCwd(raw.cwd ?? process.cwd()),
    phase: "completed",
    summary: "Codex 回合已完成",
    observedAt: now,
  };
}

/** 从本机短进程环境变量与父 PID 零开销采集内存态切窗线索，不启动子进程、不上报路径。 */
export function detectFocusHint(
  host: ObservationHost,
  env: NodeJS.ProcessEnv = process.env,
  ppid: number = process.ppid,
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
  const pid = isFocusHintPid(ppid) ? ppid : undefined;
  if (!app && pid === undefined) return undefined;
  return { ...(pid !== undefined ? { pid } : {}), ...(app ? { app } : {}) };
}

export async function reportHookSession(
  client: Pick<ManekiClient, "reportSession">,
  event: SessionObservationEventInput,
  cwd: unknown,
  signal?: AbortSignal,
  focusHint?: SessionFocusHint,
) {
  const projectParent = observationProjectParent(cwd);
  const resolvedHint = focusHint ?? event.focusHint;
  if (projectParent || event.eventKind || resolvedHint) {
    try {
      return await client.reportSession({
        ...event,
        ...(projectParent ? { projectParent } : {}),
        ...(resolvedHint ? { focusHint: resolvedHint } : {}),
      }, signal);
    } catch (error) {
      if (!(error instanceof ManekiClientError) || error.status !== 400) throw error;
      // 旧 Runtime 严格拒绝未知字段，仅再发送一次基础事件。
      const { eventKind: _kind, projectParent: _parent, focusHint: _hint, ...legacy } = event;
      return client.reportSession(legacy, signal);
    }
  }
  return client.reportSession(event, signal);
}

/**
 * Hook 入口：严格遵守短超时与静默降级（Runtime 离线或未配置时静默退出 0，绝不阻塞宿主）。
 */
export async function runHookCommand(argv: string[]): Promise<void> {
  const target = argv[0];
  if (!isHookHost(target)) {
    process.stderr.write(`用法：maneki hook <${hookHosts.join("|")}>\n`);
    process.exitCode = 2;
    return;
  }
  // 与传输超时独立，覆盖未结束的 stdin 以及本地凭证读取。
  const deadline = setTimeout(() => process.exit(0), HOOK_TIMEOUT_MS);
  let failure: "invalid_input" | "report_failed" = "invalid_input";
  try {
    const { values, positionals } = parseArgs({
      args: argv.slice(1),
      allowPositionals: true,
      options: { "token-file": { type: "string" }, "maneki-managed": { type: "boolean" } },
    });
    const tokenFile = values["token-file"] ?? process.env.MANEKI_TOKEN_FILE;
    if (!tokenFile) {
      await recordHookDrop(target, "missing_credential");
      return;
    }
    if (positionals.length > (target === "codex" ? 1 : 0)) {
      await recordHookDrop(target, "invalid_input");
      return;
    }
    const rawText = positionals[0] ?? await readBoundedStdin(HOOK_MAX_BYTES);
    if (rawText === null || (positionals.length && Buffer.byteLength(rawText) > HOOK_MAX_BYTES)) {
      await recordHookDrop(target, "input_too_large");
      return;
    }
    const parsed = JSON.parse(rawText) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      await recordHookDrop(target, "invalid_input");
      return;
    }
    const mapEvent = {
      "claude-code": mapClaudeCodeHook, codex: mapCodexHook,
      "gemini-cli": mapGeminiHook, "copilot-cli": mapCopilotHook, cursor: mapCursorHook,
    }[target];
    const raw = parsed as Record<string, unknown>;
    const event = mapEvent(raw);
    if (!event) return;
    failure = "report_failed";
    const client = createCliClient({ tokenFile, timeoutMs: HOOK_TIMEOUT_MS });
    await reportHookSession(
      client,
      event,
      target === "cursor" ? cursorWorkspaceRoot(raw) : raw.cwd,
      undefined,
      detectFocusHint(target),
    );
  } catch {
    await recordHookDrop(target, failure);
  } finally {
    clearTimeout(deadline);
    if (target === "gemini-cli" || target === "cursor") process.stdout.write("{}\n");
  }
}

/** 通用单次会话状态上报命令，适用于 ZCode 或任何本地脚本。 */
export async function runReportCommand(argv: string[]): Promise<void> {
  const { values } = parseArgs({
    args: argv,
    options: {
      host: { type: "string", default: "custom" },
      session: { type: "string" },
      project: { type: "string" },
      phase: { type: "string" },
      summary: { type: "string" },
    },
  });
  const host = values.host as ObservationHost;
  const phase = values.phase as SessionPhase;
  if (
    !observationHosts.includes(host) ||
    !values.session ||
    !sessionPhases.includes(phase)
  ) {
    process.stderr.write(
      `用法：maneki report --host <${observationHosts.join("|")}> --session <id> [--project <name>] --phase <${sessionPhases.join("|")}> [--summary <text>]\n`,
    );
    process.exitCode = 2;
    return;
  }
  const projectName = values.project?.trim() || projectFromCwd(process.cwd());
  const summary = cleanText(values.summary);
  const focusHint = detectFocusHint(host);
  const client = createCliClient();
  const result = await reportHookSession(client, {
    host,
    sessionId: values.session,
    projectName,
    phase,
    ...(summary ? { summary } : {}),
    ...(focusHint ? { focusHint } : {}),
  }, undefined);
  process.stdout.write(`${JSON.stringify({ accepted: true, session: result })}\n`);
}
