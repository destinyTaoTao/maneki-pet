import { spawn } from "node:child_process";
import { accessSync, constants, statSync } from "node:fs";
import { homedir } from "node:os";
import { delimiter, isAbsolute, join } from "node:path";
import { performance } from "node:perf_hooks";
import { antigravityPeriodText, type AgentUsageReason, type AgentUsageView, type AgentUsageWindow } from "@maneki-pet/core";

const REFRESH_INTERVAL_MS = 30_000;
const READ_TIMEOUT_MS = 12_000;
const OUTPUT_LIMIT_BYTES = 256 * 1024;
const MAX_DATE_MS = 8_640_000_000_000_000;

export interface AntigravityReadResult {
  windows: AgentUsageWindow[];
  plan?: string;
  sourceTag?: string;
  reason?: AgentUsageReason;
}

export type ReadAntigravityUsage = (signal: AbortSignal) => Promise<AntigravityReadResult>;

export class AntigravityUsage {
  private view: AgentUsageView = { status: "idle", snapshot: null };
  private pending: Promise<AgentUsageView> | undefined;
  private nextRefresh = 0;
  private readonly lifetime = new AbortController();

  constructor(
    private readonly read: ReadAntigravityUsage = readLocalAntigravityUsage,
    private readonly monotonicNow = () => performance.now(),
  ) {}

  current(): AgentUsageView {
    return this.view;
  }

  refresh(): Promise<AgentUsageView> {
    if (this.pending) return this.pending;
    const now = this.monotonicNow();
    if (this.lifetime.signal.aborted || now < this.nextRefresh) return Promise.resolve(this.view);
    this.nextRefresh = now + REFRESH_INTERVAL_MS;
    this.pending = this.update().finally(() => { this.pending = undefined; });
    return this.pending;
  }

  close(): void {
    this.lifetime.abort();
  }

  private async update(): Promise<AgentUsageView> {
    try {
      const result = await this.read(this.lifetime.signal);
      if (result.windows.length === 0) {
        this.view = {
          status: "unavailable",
          ...(result.reason ? { reason: result.reason } : {}),
          ...(result.plan ? { plan: result.plan } : {}),
          ...(result.sourceTag ? { sourceTag: result.sourceTag } : {}),
          snapshot: this.view.snapshot,
        };
      } else {
        this.view = {
          status: "ready",
          ...(result.plan ? { plan: result.plan } : {}),
          ...(result.sourceTag ? { sourceTag: result.sourceTag } : {}),
          snapshot: { observedAt: Date.now(), windows: result.windows },
        };
      }
    } catch {
      this.view = { status: "unavailable", reason: "network_error", snapshot: this.view.snapshot };
    }
    return this.view;
  }
}

function asRecord(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

function cleanText(value: unknown, maxLength = 48): string | undefined {
  if (typeof value !== "string") return undefined;
  const trimmed = value.replace(/[\x00-\x1f\x7f]/g, " ").replace(/\s+/g, " ").trim();
  return trimmed ? trimmed.slice(0, maxLength) : undefined;
}

function clampPercent(value: number): number {
  return Math.round(Math.min(100, Math.max(0, value)) * 10) / 10;
}

function parseTimestamp(value: unknown): number | null {
  if (typeof value === "number" && Number.isFinite(value)) {
    if (value <= 0) return null;
    const ms = value < 1e12 ? Math.round(value * 1000) : Math.round(value);
    return ms > 0 && ms <= MAX_DATE_MS ? ms : null;
  }
  if (typeof value === "string") {
    const trimmed = value.trim();
    if (!trimmed) return null;
    const parsed = Date.parse(trimmed);
    if (!Number.isFinite(parsed) || parsed <= 0 || parsed > MAX_DATE_MS) return null;
    return parsed;
  }
  return null;
}

const namedPeriods = [
  [/\bfive[\s-]?hour\b/i, 300],
  [/\b(weekly|week|seven[\s-]?day)\b|每周/i, 10_080],
  [/\b(daily|day)\b|每日/i, 1_440],
  [/\b(monthly|month)\b|每月/i, 43_200],
] as const;

function periodMarker(value: string) {
  // 只替换分隔符，保留标记在原文中的位置，池名去后缀时也用这套规则。
  const hint = value.replaceAll("_", " ");
  const token = /(?<![a-z\d.,])(\d+(?:[.,]\d+)?)[\s-]*(hours?\b|hr?\b|小时|days?\b|d\b|天)/i.exec(hint);
  if (token?.[2]) {
    const n = Number(token[1]);
    if (token[2] === "天" || /^d/i.test(token[2])) {
      if (n === 1 || n === 7 || n === 30) return { minutes: n * 1_440, token };
    } else if (Number.isInteger(n) && n > 0 && n <= 720) return { minutes: n * 60, token };
    return { minutes: null, token };
  }
  for (const [pattern, minutes] of namedPeriods) {
    const word = pattern.exec(hint);
    if (!word) continue;
    // “2_week” 不能按单周去重，否则会吞掉同池另一项更低的余量。
    if (/^(day|week|month)$/i.test(word[0]) && /\d[\s-]*$/.test(hint.slice(0, word.index))) {
      return { minutes: null, token: word };
    }
    return { minutes, token: word };
  }
  return undefined;
}

function inferDurationMinutes(raw: Record<string, unknown>): number | null {
  const explicit = raw.durationMinutes ?? raw.duration_minutes ?? raw.windowDurationMins ?? raw.window_duration_mins;
  if (typeof explicit === "number" && Number.isSafeInteger(explicit) && explicit > 0) return explicit;
  // 先取周期字段，再看桶名。分别匹配，避免把一个字段末尾的数字和另一个字段的单位拼起来。
  for (const value of [raw.period, raw.window, raw.id, raw.name, raw.label]) {
    if (typeof value !== "string") continue;
    const marker = periodMarker(value);
    if (marker) return marker.minutes;
  }
  return null;
}

function extractUsedPercent(raw: Record<string, unknown>): number | undefined {
  const remainingFraction = raw.remaining_fraction ?? raw.remainingFraction;
  if (typeof remainingFraction === "number" && Number.isFinite(remainingFraction) && remainingFraction >= 0 && remainingFraction <= 1) {
    return clampPercent((1 - remainingFraction) * 100);
  }
  const usedFraction = raw.used_fraction ?? raw.usedFraction;
  if (typeof usedFraction === "number" && Number.isFinite(usedFraction) && usedFraction >= 0 && usedFraction <= 1) {
    return clampPercent(usedFraction * 100);
  }
  const usedPercent = raw.used_percent ?? raw.usedPercent ?? raw.percentage;
  if (typeof usedPercent === "number" && Number.isFinite(usedPercent) && usedPercent >= 0 && usedPercent <= 100) {
    return clampPercent(usedPercent);
  }
  const remainingPercent = raw.remaining_percent ?? raw.remainingPercent;
  if (typeof remainingPercent === "number" && Number.isFinite(remainingPercent) && remainingPercent >= 0 && remainingPercent <= 100) {
    return clampPercent(100 - remainingPercent);
  }
  return undefined;
}

function formatGroupLabel(
  groupName: string | undefined, bucketId: string | undefined, minutes: number | null,
): string | undefined {
  const raw = groupName ?? bucketId;
  if (!raw) return undefined;
  const lower = raw.toLowerCase();
  if (lower.startsWith("gemini") || lower.includes("gemini")) return "Gemini";
  if (lower.startsWith("3p") || /third[\s_-]*party/i.test(lower)) return "第三方模型";
  if (lower.includes("claude") || lower.includes("gpt")) return cleanText(raw, 32);
  const marker = minutes === null ? undefined : periodMarker(raw);
  if (marker && marker.minutes === minutes) {
    const { token } = marker;
    const { index } = token;
    if (index > 1 && index + token[0].length === raw.length && /[-_]/.test(raw.charAt(index - 1))) {
      return cleanText(raw.slice(0, index - 1), 32);
    }
  }
  return cleanText(raw, 32);
}

function sourceId(raw: Record<string, unknown> | undefined): string | number | undefined {
  if (raw) {
    for (const value of [raw.id, raw.name, raw.title, raw.label]) {
      if (typeof value === "string" && value.trim()) return value.trim();
      if (typeof value === "number" && Number.isFinite(value)) return value;
    }
  }
  return undefined;
}

interface QuotaPools {
  windows: AgentUsageWindow[];
  buckets: Map<ReturnType<typeof sourceId>, Set<string>>;
  labels: Map<string, number>;
}

function collectBuckets(pools: QuotaPools, items: unknown[], group?: Record<string, unknown>): void {
  const groupId = sourceId(group);
  const groupName = group && cleanText(group.name ?? group.title ?? group.label ?? group.id, 36);
  const seen = pools.buckets.get(groupId) ?? new Set<string>();
  pools.buckets.set(groupId, seen);
  for (const item of items) {
    const raw = asRecord(item);
    if (!raw) continue;
    const usedPercent = extractUsedPercent(raw);
    if (usedPercent === undefined) continue;
    const durationMinutes = inferDurationMinutes(raw);
    const resetsAt = parseTimestamp(raw.reset_time ?? raw.resetTime ?? raw.resets_at ?? raw.resetsAt);
    // 先按原始标识去重，避免同名或被截短的模型池丢掉最紧张的窗口。
    const id = sourceId(raw);
    // 未识别的周期不参与展示推算，但仍能区分同一个桶下的两条来源记录。
    const periodKey = durationMinutes ?? [raw.period, raw.window].map(v => typeof v === "string" ? v.trim() : null);
    const key = JSON.stringify([id, periodKey, resetsAt, id === undefined ? usedPercent : null]);
    if (seen.has(key)) continue;
    seen.add(key);

    const bucketId = cleanText(raw.id ?? raw.label ?? raw.name, 48);
    let pool = formatGroupLabel(groupName, bucketId, durationMinutes);
    const period = antigravityPeriodText(durationMinutes);
    if (pool) {
      const name = JSON.stringify([pool, period]);
      const count = (pools.labels.get(name) ?? 0) + 1;
      pools.labels.set(name, count);
      if (count > 1) pool += ` (${count})`;
    }
    const label = pool && period ? `${pool} · ${period}` : pool ?? bucketId;
    pools.windows.push({ durationMinutes, usedPercent, resetsAt, ...(label ? { label } : {}) });
  }
}

export function parseAntigravityUsagePayload(value: unknown): AntigravityReadResult {
  const root = asRecord(value);
  if (!root) return { windows: [] };
  const command = asRecord(root.command);
  const data = asRecord(command?.data) ?? asRecord(root.data) ?? asRecord(root.result) ?? root;
  const plan = cleanText(
    data.plan ?? data.plan_name ?? data.planName ?? data.tier ?? data.subscription_tier ?? root.plan,
    40,
  );
  const windows: AgentUsageWindow[] = [];
  const pools: QuotaPools = { windows, buckets: new Map(), labels: new Map() };

  const groups = Array.isArray(data.groups) ? data.groups : Array.isArray(root.groups) ? root.groups : undefined;
  if (groups) {
    for (const entry of groups) {
      const group = asRecord(entry);
      if (!group) continue;
      collectBuckets(pools, Array.isArray(group.buckets) ? group.buckets : [group], group);
    }
  }

  for (const candidate of [data.buckets, data.quotas, data.models, root.buckets, root.quotas]) {
    if (Array.isArray(candidate) && windows.length === 0) {
      collectBuckets(pools, candidate);
    }
  }

  return {
    windows,
    ...(plan ? { plan } : {}),
    ...(windows.length > 0 ? { sourceTag: "agy CLI" } : {}),
  };
}

export function parseAntigravityUsageText(text: string): AntigravityReadResult {
  const trimmed = text.trim();
  if (!trimmed) return { windows: [] };
  try {
    return parseAntigravityUsagePayload(JSON.parse(trimmed));
  } catch {
    // 兼容 stream-json / 含前置提示行的 NDJSON 输出，倒序查找最后一个有效 JSON 对象。
    const lines = trimmed.split(/\r?\n/).reverse();
    for (const line of lines) {
      const candidate = line.trim();
      if (!candidate.startsWith("{") || !candidate.endsWith("}")) continue;
      try {
        const parsed = parseAntigravityUsagePayload(JSON.parse(candidate));
        if (parsed.windows.length > 0 || parsed.plan) return parsed;
      } catch {
        continue;
      }
    }
    return { windows: [] };
  }
}

function isAuthRequiredText(text: string): boolean {
  return /authentication required|accounts\.google\.com\/o\/oauth2|please visit the url to log in|run\s+`?agy login`?/i.test(text);
}

function executable(path: string): boolean {
  try {
    accessSync(path, constants.X_OK);
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

export function resolveAgyBinary(env: NodeJS.ProcessEnv = process.env): string | undefined {
  const windows = process.platform === "win32";
  const filename = windows ? "agy.exe" : "agy";
  const directories = (env.PATH ?? "")
    .split(delimiter)
    .map((dir) => dir.replace(/^"(.*)"$/, "$1"))
    .filter(isAbsolute);
  if (windows && env.LOCALAPPDATA && isAbsolute(env.LOCALAPPDATA)) {
    directories.push(join(env.LOCALAPPDATA, "agy", "bin"));
  }
  const home = homedir();
  if (home && isAbsolute(home)) {
    directories.push(join(home, ".local", "bin"));
    if (windows) directories.push(join(home, "AppData", "Local", "agy", "bin"));
  }
  for (const directory of directories) {
    const candidate = join(directory, filename);
    if (executable(candidate)) return candidate;
  }
  return undefined;
}

export async function runAgyCommand(
  binary: string,
  args: string[],
  signal: AbortSignal,
  timeoutMs = READ_TIMEOUT_MS,
): Promise<{ stdout: string; stderr: string; exitCode: number | null; authRequired: boolean; timedOut: boolean }> {
  if (signal.aborted) return { stdout: "", stderr: "", exitCode: null, authRequired: false, timedOut: false };
  return new Promise((resolve) => {
    const child = spawn(binary, args, {
      cwd: homedir(),
      // 只读额度查询无需启动 CLI 更新任务。只设置本次子进程的默认值。
      env: process.platform === "win32" ? {
        ...process.env,
        AGY_CLI_DISABLE_AUTO_UPDATE: process.env.AGY_CLI_DISABLE_AUTO_UPDATE ?? "true",
        GOMEMLIMIT: process.env.GOMEMLIMIT ?? "96MiB",
        GOMAXPROCS: process.env.GOMAXPROCS ?? "2",
      } : process.env,
      windowsHide: true,
      stdio: ["ignore", "pipe", "pipe"],
    });
    let stdout = "";
    let stderr = "";
    let bytes = 0;
    let finished = false;
    let authRequired = false;
    let timedOut = false;

    function finish(exitCode: number | null): void {
      if (finished) return;
      finished = true;
      clearTimeout(timer);
      signal.removeEventListener("abort", onAbort);
      child.stdout.destroy();
      child.stderr.destroy();
      try { child.kill(); } catch { /* 已退出 */ }
      resolve({ stdout, stderr, exitCode, authRequired, timedOut });
    }

    function onAbort(): void { finish(null); }
    const timer = setTimeout(() => { timedOut = true; finish(null); }, timeoutMs);
    signal.addEventListener("abort", onAbort, { once: true });

    const consume = (target: "stdout" | "stderr", chunk: string) => {
      bytes += Buffer.byteLength(chunk);
      if (bytes > OUTPUT_LIMIT_BYTES) {
        finish(null);
        return;
      }
      if (target === "stdout") stdout += chunk;
      else stderr += chunk;
      if (isAuthRequiredText(stdout) || isAuthRequiredText(stderr)) {
        authRequired = true;
        finish(null);
      }
    };

    child.stdout.setEncoding("utf8");
    child.stderr.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => consume("stdout", chunk));
    child.stderr.on("data", (chunk: string) => consume("stderr", chunk));
    child.on("error", () => finish(null));
    child.on("close", (code) => finish(code));
  });
}

export async function readAntigravityUsageFromBinary(
  binary: string,
  signal: AbortSignal,
  timeoutMs = READ_TIMEOUT_MS,
  run: typeof runAgyCommand = runAgyCommand,
): Promise<AntigravityReadResult> {
  // 优先使用 v1.5.22+ 专用子命令 `agy usage --json`；旧版 CLI 不支持时回退 `-p /usage --output-format json`。
  if (signal.aborted || timeoutMs <= 0) return { windows: [], reason: "network_error" };
  const deadline = performance.now() + timeoutMs;
  function failure(result: Awaited<ReturnType<typeof run>>): AntigravityReadResult | undefined {
    if (signal.aborted || result.timedOut || performance.now() >= deadline) return { windows: [], reason: "network_error" };
    if (result.authRequired) return { windows: [], reason: "auth_required" };
    return result.exitCode === null ? { windows: [], reason: "network_error" } : undefined;
  }
  const primary = await run(binary, ["usage", "--json"], signal, timeoutMs);
  const primaryFailure = failure(primary);
  if (primaryFailure) return primaryFailure;
  const parsedPrimary = parseAntigravityUsageText(primary.stdout);
  if (parsedPrimary.windows.length > 0) return parsedPrimary;

  const unknownCommand = primary.exitCode !== 0 &&
    /unknown|unrecognized|flag provided but not defined|usage of agy/i.test(`${primary.stderr}\n${primary.stdout}`);
  if (!unknownCommand) {
    return { windows: [], reason: isAuthRequiredText(`${primary.stdout}\n${primary.stderr}`) ? "auth_required" : "network_error" };
  }

  const remaining = Math.floor(deadline - performance.now());
  if (remaining <= 0) return { windows: [], reason: "network_error" };
  const fallback = await run(binary, ["-p", "/usage", "--output-format", "json"], signal, remaining);
  const fallbackFailure = failure(fallback);
  if (fallbackFailure) return fallbackFailure;
  const parsedFallback = parseAntigravityUsageText(fallback.stdout);
  if (parsedFallback.windows.length > 0) return parsedFallback;
  return { windows: [], reason: "network_error" };
}

export function runLocalAgyUsage(
  binary: string,
  signal: AbortSignal,
  platform: NodeJS.Platform = process.platform,
  run: typeof runAgyCommand = runAgyCommand,
): Promise<AntigravityReadResult> {
  return readAntigravityUsageFromBinary(binary, signal, READ_TIMEOUT_MS, async (file, args, stop, budget = READ_TIMEOUT_MS) => {
    if (platform !== "win32" || args[0] !== "usage") return run(file, args, stop, budget);
    const deadline = performance.now() + budget;
    const result = await run(file, ["--no-server", ...args], stop, budget);
    if (result.timedOut || result.authRequired || stop.aborted || !result.exitCode) return result;
    // 旧版可能既没有 --no-server 也没有 usage。仅不认识该选项时重试普通子命令。
    if (!/(?:unknown|unrecognized|not defined|unsupported)[^\r\n]{0,80}\bno-server\b/i.test(result.stderr + "\n" + result.stdout)) {
      return result;
    }
    const remaining = Math.floor(deadline - performance.now());
    return remaining > 0 ? run(file, args, stop, remaining) : { ...result, timedOut: true };
  });
}

async function readLocalAntigravityUsage(signal: AbortSignal): Promise<AntigravityReadResult> {
  const binary = resolveAgyBinary();
  if (!binary) return { windows: [], reason: "not_installed" };
  return runLocalAgyUsage(binary, signal);
}
