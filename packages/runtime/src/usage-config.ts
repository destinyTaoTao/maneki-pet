import { chmodSync, existsSync, mkdirSync, readFileSync, renameSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import {
  apiUsageProviders,
  isApiUsageProvider,
  type ApiUsageProvider,
  type UsageProviderConfigSummary,
  type UsageRegion,
} from "@maneki-pet/core";

export interface StoredUsageProviderConfig {
  apiKey: string;
  region?: UsageRegion;
  targetBalance?: number;
  updatedAt: string;
}

export interface UsageProviderConfigPatch {
  apiKey?: unknown;
  region?: unknown;
  targetBalance?: unknown;
}

interface StoredFile {
  version: 1;
  providers: Partial<Record<ApiUsageProvider, StoredUsageProviderConfig>>;
}

const VALID_REGIONS = new Set<UsageRegion>(["auto", "cn", "global"]);
const REGION_PROVIDERS = new Set<ApiUsageProvider>(["kimi-code", "glm"]);
const TARGET_BALANCE_PROVIDERS = new Set<ApiUsageProvider>(["deepseek"]);
const API_KEY_PATTERN = /^[\x21-\x7e]{8,512}$/;

export class UsageConfigError extends Error {
  constructor(readonly code: string, readonly status = 400) {
    super(code);
  }
}

export class UsageConfigStore {
  private readonly filePath: string;
  private configs: Partial<Record<ApiUsageProvider, StoredUsageProviderConfig>> = {};

  constructor(configDir: string) {
    this.filePath = join(configDir, "usage-providers.json");
    this.load();
  }

  listSummaries(): UsageProviderConfigSummary[] {
    return apiUsageProviders.map((provider) => this.summary(provider));
  }

  summary(provider: ApiUsageProvider): UsageProviderConfigSummary {
    const entry = this.configs[provider];
    if (!entry) return { provider, configured: false };
    return {
      provider,
      configured: true,
      ...(entry.region ? { region: entry.region } : {}),
      ...(entry.targetBalance !== undefined ? { targetBalance: entry.targetBalance } : {}),
      updatedAt: entry.updatedAt,
    };
  }

  /** 仅限 Runtime 内部发起官方 HTTPS 请求时调用，绝不透传给桌面或日志。 */
  getSecret(provider: ApiUsageProvider): StoredUsageProviderConfig | undefined {
    const entry = this.configs[provider];
    return entry ? { ...entry } : undefined;
  }

  setConfig(provider: ApiUsageProvider, patch: UsageProviderConfigPatch): UsageProviderConfigSummary {
    const existing = this.configs[provider];
    let apiKey = existing?.apiKey;
    if (patch.apiKey !== undefined) {
      if (typeof patch.apiKey !== "string") throw new UsageConfigError("invalid_api_key");
      const trimmed = patch.apiKey.trim();
      if (!API_KEY_PATTERN.test(trimmed)) throw new UsageConfigError("invalid_api_key");
      apiKey = trimmed;
    }
    if (!apiKey) throw new UsageConfigError("api_key_required");

    let region = existing?.region;
    if (patch.region !== undefined) {
      if (!REGION_PROVIDERS.has(provider)) throw new UsageConfigError("unsupported_region");
      if (typeof patch.region !== "string" || !VALID_REGIONS.has(patch.region as UsageRegion)) {
        throw new UsageConfigError("invalid_region");
      }
      region = patch.region as UsageRegion;
    } else if (REGION_PROVIDERS.has(provider) && !region) {
      region = "auto";
    }

    let targetBalance = existing?.targetBalance;
    if (patch.targetBalance !== undefined) {
      if (!TARGET_BALANCE_PROVIDERS.has(provider)) throw new UsageConfigError("unsupported_target_balance");
      if (patch.targetBalance === null) {
        targetBalance = undefined;
      } else if (
        typeof patch.targetBalance !== "number" ||
        !Number.isFinite(patch.targetBalance) ||
        patch.targetBalance <= 0 ||
        patch.targetBalance > 1_000_000
      ) {
        throw new UsageConfigError("invalid_target_balance");
      } else {
        targetBalance = Math.round(patch.targetBalance * 100) / 100;
      }
    }

    this.configs[provider] = {
      apiKey,
      ...(region ? { region } : {}),
      ...(targetBalance !== undefined ? { targetBalance } : {}),
      updatedAt: new Date().toISOString(),
    };
    this.save();
    return this.summary(provider);
  }

  deleteConfig(provider: ApiUsageProvider): UsageProviderConfigSummary {
    if (this.configs[provider]) {
      delete this.configs[provider];
      this.save();
    }
    return this.summary(provider);
  }

  private load(): void {
    if (!existsSync(this.filePath)) return;
    try {
      const parsed = JSON.parse(readFileSync(this.filePath, "utf8")) as Partial<StoredFile>;
      if (parsed.version !== 1 || !parsed.providers || typeof parsed.providers !== "object") return;
      for (const [key, value] of Object.entries(parsed.providers)) {
        if (!isApiUsageProvider(key) || !value || typeof value !== "object") continue;
        const candidate = value as Partial<StoredUsageProviderConfig>;
        if (typeof candidate.apiKey !== "string" || !API_KEY_PATTERN.test(candidate.apiKey)) continue;
        const region = REGION_PROVIDERS.has(key) && candidate.region && VALID_REGIONS.has(candidate.region)
          ? candidate.region
          : REGION_PROVIDERS.has(key) ? "auto" : undefined;
        const targetBalance = TARGET_BALANCE_PROVIDERS.has(key) &&
          typeof candidate.targetBalance === "number" &&
          Number.isFinite(candidate.targetBalance) &&
          candidate.targetBalance > 0 &&
          candidate.targetBalance <= 1_000_000
          ? candidate.targetBalance
          : undefined;
        this.configs[key] = {
          apiKey: candidate.apiKey,
          ...(region ? { region } : {}),
          ...(targetBalance !== undefined ? { targetBalance } : {}),
          updatedAt: typeof candidate.updatedAt === "string" ? candidate.updatedAt : new Date().toISOString(),
        };
      }
    } catch {
      // 损坏的本地配置不影响 Runtime 启动，用户可在设置页重新填写。
      this.configs = {};
    }
  }

  private save(): void {
    mkdirSync(dirname(this.filePath), { recursive: true });
    const temp = `${this.filePath}.tmp-${process.pid}-${Date.now()}`;
    const payload: StoredFile = { version: 1, providers: this.configs };
    writeFileSync(temp, `${JSON.stringify(payload, null, 2)}\n`, { encoding: "utf8", mode: 0o600 });
    try { chmodSync(temp, 0o600); } catch { /* Windows 忽略 POSIX mode */ }
    renameSync(temp, this.filePath);
    try { chmodSync(this.filePath, 0o600); } catch { /* Windows 忽略 POSIX mode */ }
  }
}
