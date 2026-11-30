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
