import { randomUUID } from "node:crypto";
import { existsSync, mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname } from "node:path";

export function readSetupFile(path: string): Buffer | undefined {
  try { return readFileSync(path); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

export function writeSetupFile(path: string, original: Buffer | undefined, next: string): string | undefined {
  if (original?.toString("utf8") === next) return undefined;
  mkdirSync(dirname(path), { recursive: true });
  const suffix = randomUUID();
  const staged = `${path}.maneki-${suffix}.tmp`;
  try {
    writeFileSync(staged, next, { flag: "wx", mode: 0o600 });
    const current = readSetupFile(path);
    if (original ? !current?.equals(original) : current !== undefined) {
      throw new Error("配置已被其他程序更新，请重新执行");
    }
    const backup = original ? `${path}.maneki-${suffix}.bak` : undefined;
    if (backup) writeFileSync(backup, original!, { flag: "wx", mode: 0o600 });
    renameSync(staged, path);
    return backup;
  } finally {
    if (existsSync(staged)) unlinkSync(staged);
  }
}
