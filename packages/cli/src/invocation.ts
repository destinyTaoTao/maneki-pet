import { resolve, win32 } from "node:path";
import type { HookHost } from "@maneki-pet/core";

export const WINDOWS_CMD_ARGS = " /d /c call ";

export function isInstalledInvocation(command: string, entryPoint: string): boolean {
  return win32.isAbsolute(command) && win32.basename(command).toLowerCase() === "maneki-runtime.exe" &&
    win32.isAbsolute(entryPoint) && win32.basename(entryPoint).toLowerCase() === "maneki-cli-bundle.mjs";
}

export function cliInvocation(): { command: string; entryPoint: string } {
  const entryPoint = resolve(process.argv[1]!);
  const command = process.platform === "win32" && isInstalledInvocation(process.execPath, entryPoint)
    ? process.execPath
    : "node";
  return { command, entryPoint };
}

// 两个 Windows shell 都能把不含特殊字符的绝对路径用作首个命令。
// 路径不符合要求时继续使用原有的系统 cmd 入口。
function simpleWindowsPath(path: string): boolean {
  return /^[A-Za-z]:\\(?:[a-zA-Z0-9_.-]+\\)*[a-zA-Z0-9_.-]+$/.test(path) &&
    !/\.(?:\\|$)/.test(path);
}

export function systemCommandInterpreter(): string | undefined {
  const root = process.env.SystemRoot;
  return root && simpleWindowsPath(root) ? win32.join(root, "System32", "cmd.exe") : undefined;
}

export function directCodexHook(executable: string, entry: string, token: string): string | undefined {
  if (![executable, entry, token].every(simpleWindowsPath) ||
      !installedHook("codex", executable, entry, token)) return undefined;
  return executable + ' "' + entry.replaceAll("\\", "/") + '" hook codex --token-file "' +
    token.replaceAll("\\", "/") + '" --maneki-managed';
}

// 重新生成后逐字比对，不能只凭运行器名称或行尾标记删除用户命令。
function isDirectCodexHook(command: string): boolean {
  const match = /^(\S+) "([^"]+)" hook codex --token-file "([^"]+)" --maneki-managed$/.exec(command);
  return !!match && directCodexHook(match[1]!, match[2]!.replaceAll("/", "\\"), match[3]!.replaceAll("/", "\\")) === command;
}

function watchdogCredential(host: HookHost, token: string): boolean {
  return win32.isAbsolute(token) && token.replaceAll("\\", "/").endsWith("/clients/" + host + "-watchdog.json");
}

function installedHook(host: HookHost, executable: string, entry: string, token: string): boolean {
  const adjacent = win32.join(win32.dirname(executable), "resources", "maneki-cli-bundle.mjs");
  return isInstalledInvocation(executable, entry) &&
    entry.replaceAll("/", "\\").toLowerCase() === adjacent.toLowerCase() && watchdogCredential(host, token);
}

// 检查、更新、卸载共用归属判断。只认旧版实际生成的参数顺序和引号，不执行命令。
export function isManagedHookCommand(host: HookHost, command: string, args: unknown): boolean {
  if (args !== undefined) {
    return host === "claude-code" && Array.isArray(args) && args.length === 6 &&
      args[1] === "hook" && args[2] === host && args[3] === "--token-file" && args[5] === "--maneki-managed" &&
      typeof args[0] === "string" && typeof args[4] === "string" && installedHook(host, command, args[0], args[4]);
  }
  if (host === "codex" && isDirectCodexHook(command)) return true;
  const source = /^node (["'])([^"'\r\n]+)\1 hook ([a-z-]+) --token-file \1([^"'\r\n]+)\1 --maneki-managed$/.exec(command);
  if (source) {
    // 保留历史入口和旧凭证文件名；用户重命名的 CLI 仍须指向对应宿主的专用凭证。
    const entry = source[2]!, token = source[4]!;
    if (source[3] !== host || !win32.isAbsolute(entry) || !win32.isAbsolute(token)) return false;
    if (watchdogCredential(host, token)) return true;
    if (win32.basename(win32.dirname(token)).toLowerCase() === "clients" || /-watchdog\.json$/i.test(token)) return false;
    return /^(?:main\.[jt]s|cli\.js|maneki)$/.test(win32.basename(entry)) && token.endsWith(".json");
  }
  const marker = command.indexOf(WINDOWS_CMD_ARGS);
  if (marker < 0) return false;
  const interpreter = command.slice(0, marker).toLowerCase();
  if (interpreter !== "cmd.exe" && interpreter !== systemCommandInterpreter()?.toLowerCase()) return false;
  const shell = /^"([^"\r\n]+)" "([^"\r\n]+)" hook ([a-z-]+) --token-file "([^"\r\n]+)" --maneki-managed$/
    .exec(command.slice(marker + WINDOWS_CMD_ARGS.length));
  return !!shell && shell[3] === host && installedHook(host, shell[1]!, shell[2]!, shell[4]!);
}
