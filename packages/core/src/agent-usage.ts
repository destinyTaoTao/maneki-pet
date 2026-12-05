export interface AgentUsageWindow {
  durationMinutes: number | null;
  usedPercent: number;
  resetsAt: number | null;
}

export interface AgentUsageView {
  status: "idle" | "ready" | "unavailable";
  snapshot: { observedAt: number; windows: AgentUsageWindow[] } | null;
}
