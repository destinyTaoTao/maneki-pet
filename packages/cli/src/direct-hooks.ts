import { basename, isAbsolute } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { HOOK_TIMEOUT_MS } from "./hooks.js";
import { cliInvocation, isInstalledInvocation } from "./invocation.js";

type DirectHost = "copilot-cli" | "cursor";
type Handler = Record<string, unknown>;
const windows = process.platform === "win32";
const unsafeLiteral = /[\u2018-\u201b\x00-\x1f\x7f\u0085\u2028\u2029]/;

// Cursor Windows 桌面以 PowerShell 运行命令。固定单引号字面量，拒绝弯引号和换行。
function literal(path: string): string {
  if (!isAbsolute(path) || unsafeLiteral.test(path) ||
      (!windows && path.includes("'"))) throw new Error("Cursor Hook 路径含有不支持的字符");
  return "'" + path.replaceAll("'", "''") + "'";
}

export function directHandler(host: DirectHost, entryPoint: string, tokenFile: string): Handler {
  const timeout = Math.ceil(HOOK_TIMEOUT_MS / 1000);
  if (host === "cursor") {
    const command = (windows ? "& " : "") + literal(process.execPath) + " " + literal(entryPoint)
      + " hook cursor --token-file " + literal(tokenFile) + " --maneki-managed";
    return { type: "command", command, timeout, failClosed: false };
  }
  return {
    type: "command", exec: process.execPath, timeoutSec: timeout,
    args: [entryPoint, "hook", host, "--token-file", tokenFile, "--maneki-managed"],
  };
}

function managedInvocation(host: DirectHost, executable: string, entry: string, token: string): boolean {
  if (!isAbsolute(executable) || !isAbsolute(entry) || !isAbsolute(token) ||
      basename(token) !== host + "-watchdog.json") return false;
  return (executable === process.execPath && entry === cliInvocation().entryPoint) ||
    isInstalledInvocation(executable, entry) ||
    (basename(entry) === "main.js" && /^node(?:js)?(?:\.exe)?$/i.test(basename(executable)));
}

function managedByManeki(host: DirectHost, { type, command, exec, args }: Handler): boolean {
  if (type !== "command") return false;
  if (host === "cursor") {
    if (typeof command !== "string" || command.startsWith("& ") !== windows || unsafeLiteral.test(command)) return false;
    const match = /^'((?:[^']|'')+)' '((?:[^']|'')+)' hook cursor --token-file '((?:[^']|'')+)' --maneki-managed$/
      .exec(windows ? command.slice(2) : command);
    if (!match) return false;
    const unquote = (index: number) => match[index]!.replaceAll("''", "'");
    return managedInvocation(host, unquote(1), unquote(2), unquote(3));
  }
  return typeof exec === "string" && Array.isArray(args) && args.length === 6 &&
    typeof args[0] === "string" && args[1] === "hook" && args[2] === host && args[3] === "--token-file" &&
    typeof args[4] === "string" && args[5] === "--maneki-managed" && managedInvocation(host, exec, args[0], args[4]);
}

// 两个宿主都直接列出处理器。旧路径和重复命令仍可原位修复或移除。
export function mergeDirectHandlers(host: DirectHost, handlers: Handler[], expected: Handler, install: boolean) {
  let owned = 0;
  let configured = false;
  const remaining = handlers.flatMap((handler) => {
    if (!managedByManeki(host, handler)) return [handler];
    owned++;
    configured = isDeepStrictEqual(handler, expected);
    return install && owned === 1 ? [expected] : [];
  });
  if (install && !owned) remaining.push(expected);
  return { remaining, configured: owned === 1 && configured, owned: owned > 0 };
}
