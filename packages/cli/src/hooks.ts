import { randomUUID } from "node:crypto";
import { basename } from "node:path";
import { parseArgs } from "node:util";
import {
  observationHosts,
  observationProjectParent,
  sessionPhases,
  type ObservationHost,
  type SessionObservationEventInput,
  type SessionPhase,
} from "@maneki-pet/core";
import { ManekiClientError, type ManekiClient } from "@maneki-pet/sdk";
import { createCliClient } from "./client.js";
import { recordHookDrop } from "./hook-diagnostics.js";

const HOOK_TIMEOUT_MS = 1_500;
const HOOK_MAX_BYTES = 1024 * 1024;
export const codexMcpHook = {
  type: "mcp_tool",
  server: "maneki-watchdog",
  tool: "maneki_codex_tool_finished",
  input: { sessionId: "${session_id}", cwd: "${cwd}", toolName: "${tool_name}", managedBy: "maneki" },
  timeout: 1,
} as const;

/** null 表示整条输入超限；任何前缀都不能作为完整事件解析。 */
async function readStdin(): Promise<string | null> {
  if (process.stdin.isTTY) return "";
  const chunks: Buffer[] = [];
  let total = 0;
  for await (const chunk of process.stdin) {
    const buf = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
    total += buf.length;
    if (total > HOOK_MAX_BYTES) return null;
    chunks.push(buf);
  }
  return Buffer.concat(chunks).toString("utf8").trim();
}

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
      phase = host === "claude-code" ? "cancelled" : "completed";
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
    ...(host === "claude-code" && eventName === "SessionEnd" ? { eventKind: "session_ended" as const } : {}),
    ...(summary ? { summary } : {}),
    observedAt: now,
  };
}

export function mapClaudeCodeHook(raw: Record<string, unknown>, now = Date.now()): SessionObservationEventInput | null {
  return mapLifecycleHook("claude-code", raw, now);
}

/** Codex 支持生命周期 Hook 输入及旧版回合完成 notify JSON。 */
export function mapCodexHook(raw: Record<string, unknown>, now = Date.now()): SessionObservationEventInput | null {
  if (typeof raw.hook_event_name === "string") {
    if (raw.hook_event_name === "PermissionRequest" && raw.permission_mode === "bypassPermissions") return null;
    return mapLifecycleHook("codex", raw, now);
  }
  if (raw.type !== "agent-turn-complete") return null;
  return {
    host: "codex",
    sessionId: safeSessionId(raw["thread-id"] ?? raw.session_id, "codex"),
    projectName: projectFromCwd(raw.cwd ?? process.cwd()),
    phase: "completed",
    summary: "Codex 回合已完成",
    observedAt: now,
  };
}

export async function reportHookSession(
  client: Pick<ManekiClient, "reportSession">,
  event: SessionObservationEventInput,
  cwd: unknown,
  signal?: AbortSignal,
): Promise<void> {
  const projectParent = observationProjectParent(cwd);
  if (projectParent || event.eventKind) {
    try {
      await client.reportSession({ ...event, ...(projectParent ? { projectParent } : {}) }, signal);
      return;
    } catch (error) {
      if (!(error instanceof ManekiClientError) || error.status !== 400) throw error;
      // 旧 Runtime 严格拒绝未知字段，仅再发送一次基础事件。
      const { eventKind: _kind, projectParent: _parent, ...legacy } = event;
      await client.reportSession(legacy, signal);
      return;
    }
  }
  await client.reportSession(event, signal);
}

/**
 * Hook 入口：严格遵守短超时与静默降级（Runtime 离线或未配置时静默退出 0，绝不阻塞宿主）。
 */
export async function runHookCommand(argv: string[]): Promise<void> {
  const target = argv[0];
  if (target !== "claude-code" && target !== "codex") {
    process.stderr.write("用法：maneki hook <claude-code|codex>\n");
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
    const rawText = positionals[0] ?? await readStdin();
    if (rawText === null || (positionals.length && Buffer.byteLength(rawText) > HOOK_MAX_BYTES)) {
      await recordHookDrop(target, "input_too_large");
      return;
    }
    const parsed = JSON.parse(rawText) as unknown;
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      await recordHookDrop(target, "invalid_input");
      return;
    }
    const event =
      target === "claude-code"
        ? mapClaudeCodeHook(parsed as Record<string, unknown>)
        : mapCodexHook(parsed as Record<string, unknown>);
    if (!event) return;
    failure = "report_failed";
    const client = createCliClient({ tokenFile, timeoutMs: HOOK_TIMEOUT_MS });
    await reportHookSession(client, event, (parsed as Record<string, unknown>).cwd);
  } catch {
    await recordHookDrop(target, failure);
  } finally {
    clearTimeout(deadline);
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
  const client = createCliClient();
  const result = await client.reportSession({
    host,
    sessionId: values.session,
    projectName,
    phase,
    ...(summary ? { summary } : {}),
  });
  process.stdout.write(`${JSON.stringify({ accepted: true, session: result })}\n`);
}
