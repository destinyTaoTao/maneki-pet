import { spawn } from "node:child_process";
import { accessSync, constants, statSync } from "node:fs";
import { performance } from "node:perf_hooks";
import { homedir } from "node:os";
import { delimiter, isAbsolute, join } from "node:path";
import type { CodexUsageView, CodexUsageWindow } from "@maneki-pet/core";
import { RELEASE_VERSION } from "./release-version.js";

const REFRESH_INTERVAL_MS = 30_000;
const READ_TIMEOUT_MS = 7_000;
const STDOUT_LIMIT_BYTES = 128 * 1024;

interface CodexReport {
  windows: CodexUsageWindow[];
  plan?: string;
  reason?: "not_installed";
}

// 保留 Runtime 宿主原有的纯窗口注入方式。
export type ReadCodexUsage = (signal: AbortSignal) => Promise<CodexReport | CodexUsageWindow[]>;

export class CodexUsage {
  private view: CodexUsageView = { status: "idle", snapshot: null };
  private pending: Promise<CodexUsageView> | undefined;
  private nextRefresh = 0;
  private readonly lifetime = new AbortController();

  constructor(
    private readonly read: ReadCodexUsage = readLocalCodexUsage,
    private readonly monotonicNow = () => performance.now(),
  ) {}

  current(): CodexUsageView {
    return this.view;
  }

  refresh(): Promise<CodexUsageView> {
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

  private async update(): Promise<CodexUsageView> {
    try {
      const report = await this.read(this.lifetime.signal);
      const { windows, plan, reason }: CodexReport = Array.isArray(report) ? { windows: report } : report;
      if (windows.length) {
        this.view = { status: "ready", ...(plan && { plan }), snapshot: { observedAt: Date.now(), windows } };
      } else if (plan) {
        // 本次只报告了套餐，不能把历史窗口挂到可能不同的账号上。
        this.view = { status: "unavailable", plan, snapshot: null };
      } else {
        this.view = { status: "unavailable", ...(reason && { reason }), snapshot: this.view.snapshot };
      }
    } catch {
      this.view = { status: "unavailable", snapshot: this.view.snapshot };
    }
    return this.view;
  }
}

function record(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

function positiveInteger(value: unknown, max = Number.MAX_SAFE_INTEGER): number | null {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0 && value <= max ? value : null;
}

// 仅接收 App Server 的已知 planType。额外字段和未知类型不得进入页面或缓存。
const plans = new Map([
  ["free", "Free"], ["go", "Go"], ["plus", "Plus"], ["pro", "Pro"], ["prolite", "Pro Lite"],
  ["promax", "Pro Max"], ["team", "Team"], ["business", "Business"], ["enterprise", "Enterprise"],
  ["edu", "Edu"], ["edu_plus", "Edu Plus"], ["edu_pro", "Edu Pro"], ["sci", "Sci"], ["sci_plus", "Sci Plus"],
  ["self_serve_business_prolite", "Business Pro Lite"], ["self_serve_business_usage_based", "Business"],
  ["enterprise_cbp_automation", "Enterprise"], ["enterprise_cbp_usage_based", "Enterprise"],
  ["ent26", "Ent26"], ["hc_consumption", "HC Consumption"], ["law", "Law"], ["finserv", "FinServ"],
]);

export function parseCodexUsage(value: unknown): CodexReport {
  const response = record(value);
  const legacy = record(response?.rateLimits);
  const bucket = record(record(response?.rateLimitsByLimitId)?.codex)
    ?? (legacy?.limitId == null || legacy.limitId === "codex" ? legacy : undefined);
  const windows: CodexUsageWindow[] = [];
  for (const key of ["primary", "secondary"] as const) {
    const source = record(bucket?.[key]);
    const percent = source?.usedPercent;
    if (typeof percent !== "number" || !Number.isFinite(percent) || percent < 0 || percent > 100) continue;
    const resetSeconds = positiveInteger(source?.resetsAt, 8_640_000_000_000);
    windows.push({
      durationMinutes: positiveInteger(source?.windowDurationMins),
      usedPercent: percent,
      resetsAt: resetSeconds === null ? null : resetSeconds * 1000,
    });
  }
  const plan = typeof bucket?.planType === "string" ? plans.get(bucket.planType) : undefined;
  return { windows, ...(plan && { plan }) };
}

function executable(path: string): boolean {
  try {
    accessSync(path, constants.X_OK);
    return statSync(path).isFile();
  } catch {
    return false;
  }
}

function resolveCodex(): string | undefined {
  const windows = process.platform === "win32";
  const vendorArch = process.arch === "x64" ? "x86_64" : process.arch === "arm64" ? "aarch64" : undefined;
  const directories = (process.env.PATH ?? "").split(delimiter)
    .map((directory) => directory.replace(/^"(.*)"$/, "$1"))
    .filter(isAbsolute);
  if (windows && process.env.APPDATA && isAbsolute(process.env.APPDATA)) {
    directories.push(join(process.env.APPDATA, "npm"));
  }

  for (const directory of directories) {
    const binary = join(directory, windows ? "codex.exe" : "codex");
    if (executable(binary)) return binary;
    // npm 的 .cmd 需要 Shell，直接启动同一安装包内的原生程序。
    if (!windows || !vendorArch) continue;
    const modules = join(directory, "node_modules");
    const codex = join(modules, "@openai", "codex");
    const platform = join("@openai", `codex-win32-${process.arch}`);
    const packageRoots = [join(codex, "node_modules", platform), join(modules, platform), codex];
    for (const root of packageRoots) {
      const vendorBinary = join(root, "vendor", `${vendorArch}-pc-windows-msvc`, "bin", "codex.exe");
      if (executable(vendorBinary)) return vendorBinary;
    }
  }
  return undefined;
}

async function readLocalCodexUsage(signal: AbortSignal): Promise<CodexReport> {
  const binary = resolveCodex();
  return binary ? readCodexUsageFromProcess(binary, ["app-server", "--listen", "stdio://"], signal) : { windows: [], reason: "not_installed" };
}

export async function readCodexUsageFromProcess(
  binary: string,
  args: string[],
  signal: AbortSignal,
  timeoutMs = READ_TIMEOUT_MS,
): Promise<CodexReport> {
  if (signal.aborted) return { windows: [] };
  return new Promise((resolve) => {
    const child = spawn(binary, args, { cwd: homedir(), windowsHide: true, stdio: ["pipe", "pipe", "ignore"] });
    let pending = "";
    let bytes = 0;
    let initialized = false;
    let finished = false;
    const timer = setTimeout(stop, timeoutMs);

    function finish(report: CodexReport): void {
      if (finished) return;
      finished = true;
      clearTimeout(timer);
      signal.removeEventListener("abort", stop);
      child.stdin.destroy();
      child.stdout.destroy();
      child.kill();
      resolve(report);
    }

    function stop(): void { finish({ windows: [] }); }

    function send(value: object): void {
      child.stdin.write(`${JSON.stringify(value)}\n`);
    }

    signal.addEventListener("abort", stop, { once: true });
    child.on("error", stop);
    child.on("close", stop);
    child.stdin.on("error", stop);
    child.stdout.on("error", stop);
    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk: string) => {
      bytes += Buffer.byteLength(chunk);
      if (bytes > STDOUT_LIMIT_BYTES) { stop(); return; }
      const lines = (pending + chunk).split("\n");
      pending = lines.pop()!;
      for (const line of lines) {
        if (!line.trim()) continue;
        let message: Record<string, unknown> | undefined;
        try { message = record(JSON.parse(line)); } catch { stop(); return; }
        if (!message || "method" in message) continue;
        if (message.id === 1 && !initialized) {
          if (!record(message.result)) { stop(); return; }
          initialized = true;
          send({ method: "initialized", params: {} });
          send({ method: "account/rateLimits/read", id: 2 });
        } else if (message.id === 2 && initialized) {
          finish(parseCodexUsage(message.result));
          return;
        }
      }
    });
    send({ method: "initialize", id: 1, params: { clientInfo: { name: "maneki", title: "Maneki", version: RELEASE_VERSION } } });
  });
}
