import { spawnSync } from "node:child_process";
import { existsSync } from "node:fs";
import { homedir } from "node:os";
import { isAbsolute, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { CLAUDE_CODE_USAGE_CLIENT } from "@maneki-pet/core";
import { clientCredential } from "@maneki-pet/runtime/client-management";
import { defaultConfigDir } from "./client.js";
import { cliInvocation } from "./invocation.js";
import { defaultPort } from "./pair.js";
import { readSetupFile, writeSetupFile } from "./setup-config.js";

const fileId = "clients/" + CLAUDE_CODE_USAGE_CLIENT;
const owner = "# Maneki Claude Code usage v1\n";
const wrapperStart = "tee -p >(\n";
const wrapperMiddle = " >/dev/null 2>&1\n) | (\n";
const wrapperEnd = "\n)";
const reporterMarker = " --maneki-managed";
const powerShell = "powershell.exe -NoProfile -NonInteractive -EncodedCommand ";

function object(value: unknown): Record<string, unknown> | undefined {
  return typeof value === "object" && value !== null && !Array.isArray(value) ? value as Record<string, unknown> : undefined;
}

function findGitBash(): string | undefined {
  if (process.platform !== "win32") return undefined;
  const explicit = process.env.CLAUDE_CODE_GIT_BASH_PATH;
  if (explicit) return isAbsolute(explicit) && existsSync(explicit) ? explicit : undefined;
  return [process.env.ProgramFiles, process.env["ProgramFiles(x86)"], process.env.LOCALAPPDATA && join(process.env.LOCALAPPDATA, "Programs")]
    .filter((root): root is string => Boolean(root))
    .map(root => join(root, "Git", "bin", "bash.exe"))
    .find(path => existsSync(path));
}

function supportsWrapper(bash: string | undefined): boolean {
  if (!bash) return false;
  // 只运行固定探测命令，用户原来的状态栏仍由 Claude Code 自己执行。
  return spawnSync(bash, ["--noprofile", "--norc", "-c", "tee -p >(cat >/dev/null) </dev/null >/dev/null"], {
    stdio: "ignore", windowsHide: true, timeout: 2500,
  }).status === 0;
}

function bashArg(value: string): string {
  const path = process.platform === "win32" ? value.replaceAll("\\", "/") : value;
  return "'" + path.replaceAll("'", "'\"'\"'") + "'";
}

function powerShellArg(value: string): string {
  return "'" + value.replaceAll("'", "''") + "'";
}

function reporterCommand(tokenFile: string, port: number, usePowerShell: boolean): string {
  const { command, entryPoint } = cliInvocation();
  const quote = usePowerShell ? powerShellArg : bashArg;
  const executable = quote(command);
  const args = [quote(entryPoint), "claude-usage", "--token-file", quote(tokenFile), "--port", port, "--maneki-managed"].join(" ");
  if (!usePowerShell) return executable + " " + args;
  // 原生子进程直接继承 stdin，避免 PowerShell 在限时上报进程启动前缓冲整条输入。
  const script = "$ProgressPreference = 'SilentlyContinue'; & " + executable + " " + args;
  return powerShell + Buffer.from(script, "utf16le").toString("base64");
}

function isReporter(command: string): boolean {
  const script = command.startsWith(powerShell)
    ? Buffer.from(command.slice(powerShell.length), "base64").toString("utf16le")
    : command;
  return script.endsWith(reporterMarker) && script.includes(" claude-usage --token-file ");
}

/** 管理标记只识别本 CLI 生成的独立入口或外包层。退出时保留原命令字节。 */
function managed(command: string): { original?: string } | undefined {
  if (!command.startsWith(owner)) return undefined;
  const owned = command.slice(owner.length);
  if (!owned.startsWith(wrapperStart)) return isReporter(owned) ? {} : undefined;
  const marker = owned.indexOf(wrapperMiddle, wrapperStart.length);
  if (marker < 0 || !owned.endsWith(wrapperEnd) || !isReporter(owned.slice(wrapperStart.length, marker))) return undefined;
  return { original: owned.slice(marker + wrapperMiddle.length, -wrapperEnd.length) };
}

async function prepareReporter(configDir: string, usePowerShell: boolean): Promise<string> {
  if (!isAbsolute(configDir)) throw new Error("Runtime 配置目录必须使用绝对路径");
  const port = defaultPort();
  const credential = await clientCredential(configDir, port, fileId, CLAUDE_CODE_USAGE_CLIENT, "observe", true);
  if (credential.scopes.length !== 1 || credential.scopes[0] !== "observe") {
    throw new Error("已有 Claude Code 用量凭证的授权与预期不符");
  }
  return reporterCommand(join(configDir, fileId + ".json"), port, usePowerShell);
}

export async function runClaudeUsageSetup(argv: string[]): Promise<void> {
  const { values } = parseArgs({ args: argv, options: {
    uninstall: { type: "boolean" }, "print-command": { type: "boolean" }, wrap: { type: "boolean" },
  } });
  if (Object.values(values).filter(Boolean).length > 1) {
    throw new Error("用法：maneki setup-claude-usage [--uninstall|--print-command|--wrap]");
  }
  const gitBash = findGitBash();
  const usePowerShell = process.platform === "win32" && !gitBash;
  const configDir = defaultConfigDir();
  if (values["print-command"]) {
    process.stdout.write(await prepareReporter(configDir, usePowerShell) + "\n");
    return;
  }

  const path = resolve(process.env.CLAUDE_CONFIG_DIR || join(homedir(), ".claude"), "settings.json");
  const original = readSetupFile(path);
  const settings = original ? object(JSON.parse(original.toString("utf8").replace(/^\uFEFF/, ""))) : {};
  if (!settings) throw new Error("Claude Code 设置必须是 JSON 对象");
  const statusLine = object(settings.statusLine);
  const current = statusLine?.type === "command" && typeof statusLine.command === "string" ? statusLine.command : undefined;
  const installed = current ? managed(current) : undefined;

  if (values.uninstall) {
    if (!installed) {
      process.stdout.write("当前没有 Maneki 管理的 Claude Code 用量入口。\n");
      return;
    }
    if (installed.original === undefined) delete settings.statusLine;
    else settings.statusLine = { ...statusLine, command: installed.original };
  } else {
    const hasStatusLine = Object.hasOwn(settings, "statusLine");
    if (hasStatusLine && !installed && !values.wrap) {
      throw new Error("已保留现有 Claude Code 状态栏。Git Bash 环境可加 --wrap，或用 --print-command 获取上报命令。");
    }
    if (hasStatusLine && !current) throw new Error("现有状态栏格式不可合并，请用 --print-command 手动接入。");
    const previous = installed ? installed.original : current;
    if (previous !== undefined && !supportsWrapper(gitBash)) {
      throw new Error("自动合并需要 Windows Git Bash，请用 --print-command 手动接入。");
    }
    const reporter = await prepareReporter(configDir, usePowerShell);
    const command = previous === undefined ? reporter : wrapperStart + reporter + wrapperMiddle + previous + wrapperEnd;
    settings.statusLine = { ...statusLine, type: "command", command: owner + command };
  }

  const backup = writeSetupFile(path, original, JSON.stringify(settings, null, 2) + "\n");
  if (backup) process.stdout.write("备份：" + backup + "\n");
  process.stdout.write(values.uninstall ? "已移除 Maneki 的 Claude Code 用量入口。\n" : "已接入 Claude Code 终端用量。\n");
}
