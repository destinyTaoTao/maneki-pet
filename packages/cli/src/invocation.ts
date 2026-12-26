import { resolve, win32 } from "node:path";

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

export function directCodexHook(executable: string, entry: string, token: string): string | undefined {
  if (![executable, entry, token].every(simpleWindowsPath) || !isInstalledInvocation(executable, entry) ||
      entry !== win32.join(win32.dirname(executable), "resources", "maneki-cli-bundle.mjs") ||
      !token.endsWith("\\clients\\codex-watchdog.json")) return undefined;
  return executable + ' "' + entry.replaceAll("\\", "/") + '" hook codex --token-file "' +
    token.replaceAll("\\", "/") + '" --maneki-managed';
}

// 重新生成后逐字比对，不能只凭运行器名称或行尾标记删除用户命令。
export function isDirectCodexHook(command: string): boolean {
  const match = /^(\S+) "([^"]+)" hook codex --token-file "([^"]+)" --maneki-managed$/.exec(command);
  return !!match && directCodexHook(match[1]!, match[2]!.replaceAll("/", "\\"), match[3]!.replaceAll("/", "\\")) === command;
}
