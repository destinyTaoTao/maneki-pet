import type { AgentUsageWindow } from "@maneki-pet/core";

const MAX_DATE_MS = 8_640_000_000_000_000;

/** 接口只接受归一后的订阅窗口，不接收 statusLine 原文。 */
export function parseClaudeUsageReport(body: Record<string, unknown>): AgentUsageWindow[] | undefined {
  const { windows } = body;
  if (Object.keys(body).length !== 1 || !Array.isArray(windows) || windows.length < 1 || windows.length > 2) {
    return undefined;
  }

  const result: AgentUsageWindow[] = [];
  for (const window of windows) {
    if (!window || typeof window !== "object" || Array.isArray(window) || Object.keys(window).length !== 3) {
      return undefined;
    }
    const { durationMinutes, usedPercent, resetsAt } = window as Record<string, unknown>;
    if (durationMinutes !== 300 && durationMinutes !== 10_080) return undefined;
    if (result.some((entry) => entry.durationMinutes === durationMinutes)) return undefined;
    if (typeof usedPercent !== "number" || !Number.isFinite(usedPercent) || usedPercent < 0 || usedPercent > 100) {
      return undefined;
    }
    if (resetsAt !== null && (typeof resetsAt !== "number" || !Number.isSafeInteger(resetsAt) || resetsAt <= 0 || resetsAt > MAX_DATE_MS)) {
      return undefined;
    }
    result.push({ durationMinutes, usedPercent, resetsAt });
  }
  return result;
}
