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

/** 兼容已安装 Runtime 的不限额密钥记录。这一项只有消费金额，没有比例。 */
export const openRouterSpendLabel = "累计已用（无限额密钥）";

/** 模型池标签与桌宠紧凑显示共用这组周期文字，保留历史标签的写法。 */
export function antigravityPeriodText(minutes: number | null): string | undefined {
  if (minutes === null) return undefined;
  if (minutes === 300) return "5 小时";
  if (minutes === 10_080) return "每周";
  if (minutes === 1_440) return "24 小时";
  if (minutes === 43_200) return "每月";
  if (minutes % 1_440 === 0) return `${minutes / 1_440} 天`;
  if (minutes % 60 === 0) return `${minutes / 60} 小时`;
  return `${minutes} 分钟`;
}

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
