export interface CodexUsageWindow {
  durationMinutes: number | null;
  usedPercent: number;
  resetsAt: number | null;
}

export interface CodexUsageView {
  status: "idle" | "ready" | "unavailable";
  snapshot: { observedAt: number; windows: CodexUsageWindow[] } | null;
}
