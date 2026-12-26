export const CLAUDE_CODE_USAGE_CLIENT = "claude-code-usage";

export const localUsageProviders = ["codex", "claude-code", "antigravity"] as const;
export const apiUsageProviders = ["kimi-code", "glm", "deepseek", "openrouter"] as const;
export const usageProviders = [...localUsageProviders, ...apiUsageProviders] as const;

export type LocalUsageProvider = typeof localUsageProviders[number];
export type ApiUsageProvider = typeof apiUsageProviders[number];
export type UsageProvider = typeof usageProviders[number];
export type UsageRegion = "auto" | "cn" | "global";

export function isUsageProvider(value: unknown): value is UsageProvider {
  return typeof value === "string" && usageProviders.some((item) => item === value);
}

export function isApiUsageProvider(value: unknown): value is ApiUsageProvider {
  return typeof value === "string" && apiUsageProviders.some((item) => item === value);
}

export const usageProviderLabel: Record<UsageProvider, string> = {
  codex: "Codex",
  "claude-code": "Claude Code",
  antigravity: "Antigravity",
  "kimi-code": "Kimi Code",
  glm: "智谱 GLM",
  deepseek: "DeepSeek",
  openrouter: "OpenRouter",
};

export type AgentUsageReason =
  | "not_installed"
  | "auth_required"
  | "not_configured"
  | "invalid_key"
  | "rate_limited"
  | "network_error";

export interface AgentUsageWindow {
  durationMinutes: number | null;
  usedPercent: number;
  resetsAt: number | null;
  /** 可选窗口标签（如 Antigravity 多模型池或余额项名称）。 */
  label?: string;
  /** 可选可读数值文本（如余额 "¥42.50" 或 "$12.40 / $50.00"）。 */
  valueText?: string;
  /** 可选补充说明（如赠金或今日消费）。 */
  detail?: string;
}

export interface AgentUsageView {
  status: "idle" | "ready" | "unavailable";
  /** API 读数对应的配置版本，与配置摘要的 updatedAt 相同。 */
  configUpdatedAt?: string;
  balanceTargetConfigured?: boolean;
  reason?: AgentUsageReason;
  plan?: string;
  sourceTag?: string;
  snapshot: { observedAt: number; windows: AgentUsageWindow[] } | null;
}

export interface UsageProviderConfigSummary {
  provider: ApiUsageProvider;
  configured: boolean;
  region?: UsageRegion;
  targetBalance?: number;
  updatedAt?: string;
}
