import { execFile } from "node:child_process";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

export const desktop = fileURLToPath(new URL("../", import.meta.url));

// 编码可能超过 30 秒。保持测试进程的事件循环可用，以便正常确认 Vitest 的进度消息。
export function packCli(timeout) {
  return (script, args, env = process.env) => new Promise((resolve, reject) => {
    execFile(process.execPath, [join(desktop, "scripts", script), ...args], {
      cwd: desktop, encoding: "utf8", timeout, env, windowsHide: true,
    }, (error, stdout, stderr) => {
      if (error && (error.killed || typeof error.code !== "number")) reject(error);
      else resolve({ status: error?.code ?? 0, stdout, stderr });
    });
  });
}
