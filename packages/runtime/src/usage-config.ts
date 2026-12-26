import { randomUUID } from "node:crypto";
import { closeSync, existsSync, fsyncSync, mkdirSync, openSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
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
  private lastUpdateMs = 0;
  // 只保留启动时读到的几个版本。回拨后避免复用旧版本，也不让异常的未来时间推迟所有写入。
  private readonly loadedVersions = new Set<number>();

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
        targetBalance = Math.round(patch.targetBalance * 100) / 100 || patch.targetBalance;
      }
    }

    if (existing && existing.apiKey === apiKey && existing.region === region &&
        existing.targetBalance === targetBalance) {
      // 同值提交也须确认落盘，文件被移走或目录不可写时不能误报保存成功。
      this.save(this.configs);
      return this.summary(provider);
    }

    let updated = Math.max(Date.now(), this.lastUpdateMs + 1);
    while (this.loadedVersions.has(updated)) updated++;
    const next: StoredUsageProviderConfig = {
      apiKey,
      ...(region ? { region } : {}),
      ...(targetBalance !== undefined ? { targetBalance } : {}),
      updatedAt: new Date(updated).toISOString(),
    };
    this.save({ ...this.configs, [provider]: next });
    this.lastUpdateMs = updated;
    return this.summary(provider);
  }

  deleteConfig(provider: ApiUsageProvider): UsageProviderConfigSummary {
    if (this.configs[provider]) {
      const next = { ...this.configs };
      delete next[provider];
      this.save(next);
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
        const parsedTime = typeof candidate.updatedAt === "string" ? Date.parse(candidate.updatedAt) : NaN;
        const updated = Number.isFinite(parsedTime) ? parsedTime : Date.now();
        this.lastUpdateMs = Math.max(this.lastUpdateMs, Math.min(Date.now(), updated));
        this.loadedVersions.add(updated);
        this.configs[key] = {
          apiKey: candidate.apiKey,
          ...(region ? { region } : {}),
          ...(targetBalance !== undefined ? { targetBalance } : {}),
          updatedAt: new Date(updated).toISOString(),
        };
      }
    } catch {
      // 损坏的本地配置不影响 Runtime 启动，用户可在设置页重新填写。
      this.configs = {};
    }
  }

  private save(providers: StoredFile["providers"]): void {
    const temp = `${this.filePath}.tmp-${randomUUID()}`;
    const payload: StoredFile = { version: 1, providers };
    let owned = false;
    try {
      mkdirSync(dirname(this.filePath), { recursive: true });
      const fd = openSync(temp, "wx", 0o600);
      owned = true;
      try {
        writeFileSync(fd, `${JSON.stringify(payload, null, 2)}\n`, "utf8");
        fsyncSync(fd);
      } finally {
        closeSync(fd);
      }
      renameSync(temp, this.filePath);
    } catch {
      if (owned) {
        try { unlinkSync(temp); } catch { /* 清理失败也不暴露临时文件路径。 */ }
      }
      throw new UsageConfigError("usage_config_write_failed", 503);
    }
    this.configs = providers;
  }
}
