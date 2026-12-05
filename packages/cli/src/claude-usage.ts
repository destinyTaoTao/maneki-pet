import type { CodexUsageWindow } from "@maneki-pet/core";
import { createManekiClient } from "@maneki-pet/sdk";
import { parseArgs } from "node:util";
import { readBoundedStdin } from "./bounded-stdin.js";

const timeoutMs = 800;
const maxInputBytes = 1024 * 1024;
const maxResetSeconds = 8_640_000_000_000;

function record(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value)
    ? value as Record<string, unknown> : undefined;
}

export function parseClaudeUsage(input: unknown): CodexUsageWindow[] {
  const limits = record(record(input)?.rate_limits);
  const windows: CodexUsageWindow[] = [];
  for (const [key, durationMinutes] of [["five_hour", 300], ["seven_day", 10080]] as const) {
    const window = record(limits?.[key]);
    const usedPercent = window?.used_percentage;
    if (typeof usedPercent !== "number" || !Number.isFinite(usedPercent) || usedPercent < 0 || usedPercent > 100) continue;
    const reset = window?.resets_at;
    const resetsAt = typeof reset === "number" && Number.isSafeInteger(reset) && reset > 0 && reset <= maxResetSeconds
      ? reset * 1000 : null;
    windows.push({ durationMinutes, usedPercent, resetsAt });
  }
  return windows;
}

export async function runClaudeUsageReporter(argv: string[]): Promise<void> {
  const deadline = setTimeout(() => process.exit(0), timeoutMs);
  try {
    const { values } = parseArgs({ args: argv, options: {
      "token-file": { type: "string" }, port: { type: "string" }, "maneki-managed": { type: "boolean" },
    } });
    const tokenFile = values["token-file"] ?? process.env.MANEKI_TOKEN_FILE;
    const port = values.port;
    if (!tokenFile || (port !== undefined && (!/^[1-9]\d{0,4}$/.test(port) || Number(port) > 65535))) return;
    const raw = await readBoundedStdin(maxInputBytes);
    if (!raw) return;
    const windows = parseClaudeUsage(JSON.parse(raw));
    if (!windows.length) return;
    const client = createManekiClient({ tokenFile, timeoutMs, ...(port ? { baseUrl: `http://127.0.0.1:${port}` } : {}) });
    await client.reportClaudeUsage(windows);
  } catch {
    // 状态栏采集是尽力上报。离线、凭证失效和非法输入保持静默。
  } finally {
    clearTimeout(deadline);
  }
}
