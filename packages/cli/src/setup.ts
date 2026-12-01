import { randomUUID } from "node:crypto";
import { readFileSync, mkdirSync, writeFileSync, renameSync, rmSync, existsSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, isAbsolute, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { clientCredential } from "@maneki-pet/runtime/client-management";
import { codexMcpHook } from "./hooks.js";
import { cliInvocation, isInstalledInvocation } from "./invocation.js";
import { defaultConfigDir } from "./client.js";
import { dropReasons, latestHookDrop } from "./hook-diagnostics.js";
import { defaultPort } from "./pair.js";

type Host = "claude-code" | "codex";
type JsonObject = Record<string, unknown>;
const WINDOWS_CMD_ARGS = " /d /c call ";
const QUESTION_MATCHER: Record<Host, string> = {
  codex: "^(request_user_input|AskUserQuestion)$",
  "claude-code": "^AskUserQuestion$",
};

function object(value: unknown): JsonObject {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("Hook 配置必须是 JSON 对象");
  }
  return value as JsonObject;
}

function isManagedCodexMcpHook(handler: unknown): boolean {
  const { type, server, tool, input } = object(handler);
  return type === codexMcpHook.type && server === codexMcpHook.server && tool === codexMcpHook.tool &&
    !!input && typeof input === "object" && Object.hasOwn(input, "managedBy") &&
    (input as JsonObject).managedBy === codexMcpHook.input.managedBy;
}

function readConfig(path: string): Buffer | undefined {
  try { return readFileSync(path); }
  catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
}

function hostConfig(host: Host): string {
  return host === "codex"
    ? resolve(process.env.CODEX_HOME || join(homedir(), ".codex"), "hooks.json")
    : resolve(process.env.CLAUDE_CONFIG_DIR || join(homedir(), ".claude"), "settings.json");
}

function quoteArg(path: string, nestedCmd = false): string {
  if (/["'%!$`\x00-\x1f]/.test(path) ||
      (nestedCmd && (/[&^<>|]/.test(path) || (/[()]/.test(path) && !path.includes(" "))))) {
    throw new Error("Hook 路径含有不支持的命令字符");
  }
  return process.platform === "win32" ? '"' + path.replaceAll("\\", "/") + '"' : "'" + path + "'";
}

export async function runSetupCommand(argv: string[]): Promise<void> {
  const { values, positionals: [host, ...rest] } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: { uninstall: { type: "boolean" }, check: { type: "boolean" }, json: { type: "boolean" }, "post-tool-use": { type: "string" } },
  });
  const postToolMode = values["post-tool-use"];
  if ((host !== "claude-code" && host !== "codex") || rest.length || (values.uninstall && values.check) || (values.json && !values.check) ||
      (postToolMode !== undefined && (host !== "codex" || values.uninstall || values.check ||
        (postToolMode !== "command" && postToolMode !== "mcp")))) {
    throw new Error("用法：maneki setup <claude-code|codex> [--uninstall|--check [--json]|--post-tool-use <command|mcp>]");
  }

  const path = hostConfig(host);
  const original = readConfig(path);
  const config = original ? object(JSON.parse(original.toString("utf8").replace(/^﻿/, ""))) : {};
  const hooks = Object.hasOwn(config, "hooks") ? object(config.hooks) : {};
  const events = ["UserPromptSubmit", "PreToolUse", "PermissionRequest", "PostToolUse", "Stop", "SessionEnd",
    ...(host === "claude-code" ? ["Notification", "StopFailure"] : ["Interrupt"])];

  const install = !values.check && !values.uninstall;
  const configDir = defaultConfigDir();
  const name = `${host}-watchdog`;
  const fileId = `clients/${name}`;
  let replacement: JsonObject | undefined;
  if (install) {
    if (!isAbsolute(configDir)) throw new Error("Runtime 配置目录必须使用绝对路径");
    const tokenFile = join(configDir, `${fileId}.json`);
    const { command, entryPoint } = cliInvocation();
    const bundled = command !== "node";
    if (host === "claude-code" && bundled) {
      replacement = { type: "command", command, args: [entryPoint, "hook", host, "--token-file", tokenFile, "--maneki-managed"] };
    } else {
      let executable = command;
      if (bundled) {
        const systemRoot = process.env.SystemRoot;
        // 无需外层引号，PowerShell 和 cmd 都可以直接调用系统目录中的可执行文件。
        if (!systemRoot || !/^[a-z]:\\(?:[a-z0-9_.-]+\\)*[a-z0-9_.-]+$/i.test(systemRoot)) {
          throw new Error("无法从 SystemRoot 安全定位 Windows 命令解释器");
        }
        executable = join(systemRoot, "System32", "cmd.exe") + WINDOWS_CMD_ARGS + quoteArg(command, true);
      }
      const args = `${quoteArg(entryPoint, bundled)} hook ${host} --token-file ${quoteArg(tokenFile, bundled)} --maneki-managed`;
      replacement = { type: "command", command: `${executable} ${args}` };
    }
  }

  // 管理标记仅识别 Maneki 自己的 Hook 命令，其他组及处理器保持原样。
  const matches = (handler: unknown): boolean => {
    const { type, command, args } = object(handler);
    if (type !== "command" || typeof command !== "string") return false;
    if (Array.isArray(args)) {
      return args.length === 6 && typeof args[0] === "string" && isInstalledInvocation(command, args[0]) &&
        args[1] === "hook" && args[2] === host && args[3] === "--token-file" &&
        typeof args[4] === "string" && args[5] === "--maneki-managed";
    }
    if (!command.includes(` hook ${host} --token-file `) || !command.endsWith(" --maneki-managed")) return false;
    if (command.startsWith("node ")) return true;
    const marker = command.indexOf(WINDOWS_CMD_ARGS);
    if (marker < 0 || !/^(?:[a-z]:\\(?:[a-z0-9_.-]+\\)*System32\\)?cmd\.exe$/i.test(command.slice(0, marker))) return false;
    const prefix = /^"([^"]+)" "([^"]+)" /.exec(command.slice(marker + WINDOWS_CMD_ARGS.length));
    return prefix !== null && isInstalledInvocation(prefix[1]!, prefix[2]!);
  };
  let installedEvents = 0;
  let legacyPreToolUse = false;
  let usesMcpPostTool = false;
  let mode: "command" | "mcp" | null = null;
  const cleaned = { ...hooks };
  for (const event of events) {
    const matcher = event === "PreToolUse" ? QUESTION_MATCHER[host] : undefined;
    const groups = Object.hasOwn(hooks, event) ? hooks[event] : [];
    if (!Array.isArray(groups)) throw new Error(`无法合并 ${event}，预期为数组`);
    const isCodexPostTool = host === "codex" && event === "PostToolUse";
    if (isCodexPostTool) {
      usesMcpPostTool = postToolMode === "mcp" || (postToolMode === undefined && groups.some((group) => {
        const handlers = object(group).hooks;
        return Array.isArray(handlers) && handlers.some(isManagedCodexMcpHook);
      }));
    }
    const eventReplacement = replacement && isCodexPostTool && usesMcpPostTool ? codexMcpHook : replacement;
    let configured = false;
    let replaced = false;
    const remaining = groups.flatMap((group) => {
      const entry = object(group);
      if (!Array.isArray(entry.hooks)) throw new Error(`无法合并 ${event}，缺少 hooks 数组`);
      const owned = new Set(entry.hooks.filter((handler) => matches(handler) ||
        (isCodexPostTool && isManagedCodexMcpHook(handler))));
      if (!owned.size) return [entry];
      const other = entry.hooks.filter((handler) => !owned.has(handler));
      const matcherChanged = matcher !== undefined && entry.matcher !== matcher;
      if (matcherChanged) legacyPreToolUse = true;
      else configured = true;
      // 混合组保留原匹配规则，Maneki 会单独添加带专用匹配规则的组。
      if (!eventReplacement || replaced || (matcherChanged && other.length)) {
        return other.length ? [{ ...entry, hooks: other }] : [];
      }
      const handlers = entry.hooks.flatMap((handler) => {
        if (!owned.has(handler)) return [handler];
        // 原位更新，保留 Codex 对后续处理器的索引。
        if (replaced) return [];
        replaced = true;
        return [eventReplacement];
      });
      return [{ ...entry, ...(matcher ? { matcher } : {}), hooks: handlers }];
    });
    if (configured) installedEvents++;
    if (event === "PostToolUse" && configured) mode = usesMcpPostTool ? "mcp" : "command";
    if (eventReplacement && !replaced) remaining.push({ ...(matcher ? { matcher } : {}), hooks: [eventReplacement] });
    if (remaining.length) cleaned[event] = remaining;
    else delete cleaned[event];
  }

  if (values.check) {
    const configured = installedEvents === events.length && !legacyPreToolUse;
    if (values.json) {
      const lastDrop = await latestHookDrop(host);
      process.stdout.write(JSON.stringify({ configured, installedEvents, totalEvents: events.length, legacyPreToolUse, mode, lastDrop }) + "\n");
      return;
    }
    process.stdout.write(`${path}：已配置 ${installedEvents}/${events.length} 个 Maneki Hook。\n`);
    try {
      const drop = await latestHookDrop(host);
      if (drop) process.stdout.write(`最近一次丢弃（${drop.at}）：${dropReasons[drop.reason]}（${drop.reason}）。\n`);
    } catch { process.stdout.write("无法读取 Hook 诊断。\n"); }
    if (usesMcpPostTool) process.stdout.write("Codex PostToolUse 使用 maneki-watchdog MCP。\n");
    if (legacyPreToolUse) process.stdout.write(`检测到旧版 Maneki PreToolUse，请重新执行 setup ${host}。\n`);
    if (!configured) process.exitCode = 1;
    return;
  }
  if (values.uninstall && !installedEvents && !legacyPreToolUse) {
    process.stdout.write("当前没有 Maneki 管理的 Hook。\n");
    return;
  }
  if (install) {
    const credential = await clientCredential(configDir, defaultPort(), fileId, name, "observe", true);
    if (credential.scopes.length !== 1 || credential.scopes[0] !== "observe") {
      throw new Error("已有同名凭证的授权与守夜预设不符");
    }
  }

  if (Object.keys(cleaned).length) config.hooks = cleaned;
  else delete config.hooks;
  const next = JSON.stringify(config, null, 2) + "\n";
  if (original?.toString("utf8") !== next) {
    mkdirSync(dirname(path), { recursive: true });
    const suffix = randomUUID();
    const staged = `${path}.maneki-${suffix}.tmp`;
    try {
      writeFileSync(staged, next, { flag: "wx", mode: 0o600 });
      const current = readConfig(path);
      if (original ? !current?.equals(original) : current !== undefined) {
        throw new Error("配置已被其他程序更新，请重新执行");
      }
      if (original) {
        const backup = `${path}.maneki-${suffix}.bak`;
        writeFileSync(backup, original, { flag: "wx", mode: 0o600 });
        process.stdout.write(`备份：${backup}\n`);
      }
      renameSync(staged, path);
    } finally { if (existsSync(staged)) rmSync(staged); }
  }
  process.stdout.write(values.uninstall ? `已移除 Maneki Hook：${path}\n` :
    `已配置：${path}\n在本次 setup 命令末尾加 --check 可核对配置。\n`);
  if (!values.uninstall && host === "codex") process.stdout.write("在 Codex /hooks 审阅并信任新增的 Hook。\n");
  if (install && usesMcpPostTool) process.stdout.write("请确认 Codex 已连接 maneki-watchdog MCP，并在 Codex 配置中隐藏其模型工具。\n");
}
