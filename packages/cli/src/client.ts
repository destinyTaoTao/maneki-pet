import { createManekiClient, ManekiClientError, type ManekiClient } from "@maneki-pet/sdk";
import { homedir } from "node:os";
import { join } from "node:path";

export function defaultConfigDir(): string {
  if (process.env.MANEKI_CONFIG_DIR) return process.env.MANEKI_CONFIG_DIR;
  if (process.platform === "win32" && process.env.APPDATA) {
    return join(process.env.APPDATA, "com.manekipet.desktop", "runtime");
  }
  return join(homedir(), ".maneki-pet", "runtime");
}

export function safeError(error: unknown): string {
  if (error instanceof ManekiClientError) return error.message;
  if (error instanceof Error && error.message) return error.message;
  return "操作失败";
}

export function createCliClient(options?: { sourceId?: string; timeoutMs?: number; tokenFile?: string }): ManekiClient {
  const tokenFile = options?.tokenFile ?? process.env.MANEKI_TOKEN_FILE;
  if (!tokenFile) {
    throw new ManekiClientError("缺少环境变量 MANEKI_TOKEN_FILE（请先运行 maneki pair 获取凭证文件）");
  }
  const baseUrl = process.env.MANEKI_RUNTIME_URL;
  return createManekiClient({
    tokenFile,
    ...(baseUrl ? { baseUrl } : {}),
    ...(options?.sourceId ? { sourceId: options.sourceId } : {}),
    ...(options?.timeoutMs !== undefined ? { timeoutMs: options.timeoutMs } : {}),
  });
}
