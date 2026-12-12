import { mkdir, open, stat } from "node:fs/promises";
import { join } from "node:path";
import type { HookHost } from "@maneki-pet/core";
import { defaultConfigDir } from "./client.js";

export const dropReasons = {
  input_too_large: "输入超过 1 MiB",
  invalid_input: "输入格式无效",
  missing_credential: "未配置凭证路径",
  report_failed: "凭证读取或 Runtime 上报失败",
} as const;
type DropReason = keyof typeof dropReasons;

// 每种原因只有一个空文件，以修改时间记录最近一次发生时间。并行 Hook 不必读改写共享日志。
export async function recordHookDrop(host: HookHost, reason: DropReason): Promise<void> {
  try {
    const dir = join(defaultConfigDir(), "hook-diagnostics", host);
    await mkdir(dir, { recursive: true, mode: 0o700 });
    const marker = await open(join(dir, reason), "a", 0o600);
    try {
      const now = new Date();
      await marker.utimes(now, now);
    } finally {
      await marker.close();
    }
  } catch {
    // 诊断属于尽力记录，目录只读时宿主仍能继续。
  }
}

export async function latestHookDrop(host: HookHost): Promise<{ reason: DropReason; at: string } | null> {
  let latest: { reason: DropReason; at: Date } | undefined;
  for (const reason of Object.keys(dropReasons) as DropReason[]) {
    try {
      const { mtime } = await stat(join(defaultConfigDir(), "hook-diagnostics", host, reason));
      if (!latest || mtime > latest.at) latest = { reason, at: mtime };
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code !== "ENOENT") throw error;
    }
  }
  return latest ? { at: latest.at.toISOString(), reason: latest.reason } : null;
}
