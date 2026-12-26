import { homedir } from "node:os";
import { isAbsolute, join, resolve } from "node:path";
import { parseArgs } from "node:util";
import { clientCredential } from "@maneki-pet/runtime/client-management";
import { watchdogHosts, isHookHost, observationHostLabel, type HookHost } from "@maneki-pet/core";
import { directHandler, mergeDirectHandlers } from "./direct-hooks.js";
import { codexMcpHook, HOOK_TIMEOUT_MS } from "./hooks.js";
import { cliInvocation, directCodexHook, isDirectCodexHook, isInstalledInvocation } from "./invocation.js";
import { defaultConfigDir } from "./client.js";
import { dropReasons, latestHookDrop } from "./hook-diagnostics.js";
import { defaultPort } from "./pair.js";
import { readSetupFile, writeSetupFile } from "./setup-config.js";

type JsonObject = Record<string, unknown>;
const WINDOWS_CMD_ARGS = " /d /c call ";
const QUESTION_MATCHER: Partial<Record<HookHost, string>> = {
  codex: "^(request_user_input|AskUserQuestion)$",
  "claude-code": "^AskUserQuestion$",
};
const lifecycle = ["UserPromptSubmit", "PreToolUse", "PermissionRequest", "PostToolUse", "Stop", "SessionEnd"];
const hookEvents: Record<HookHost, readonly string[]> = {
  codex: [...lifecycle, "Interrupt"],
  "claude-code": [...lifecycle, "Notification", "StopFailure"],
  "gemini-cli": ["BeforeAgent", "Notification", "AfterTool", "AfterAgent", "SessionEnd"],
  "copilot-cli": ["UserPromptSubmit", "PostToolUse", "Stop", "SessionEnd"],
  cursor: ["postToolUse", "stop"],
};

function object(value: unknown): JsonObject {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("Hook 配置必须是 JSON 对象");
  }
  return value as JsonObject;
}

function parseConfig(original: Buffer): JsonObject {
  let value: unknown;
  try { value = JSON.parse(original.toString("utf8").replace(/^\uFEFF/, "")); }
  catch {
    // JSON.parse 的异常可能包含配置原文。
    throw new Error("宿主 Hook 配置不是有效 JSON");
  }
  return object(value);
}

function isManagedCodexMcpHook(handler: unknown): boolean {
  const { type, server, tool, input } = object(handler);
  return type === codexMcpHook.type && server === codexMcpHook.server && tool === codexMcpHook.tool &&
    !!input && typeof input === "object" && Object.hasOwn(input, "managedBy") &&
    (input as JsonObject).managedBy === codexMcpHook.input.managedBy;
}

function hostConfig(host: HookHost): string {
  if (host === "cursor") {
    const home = homedir();
    if (!isAbsolute(home)) throw new Error("Cursor 用户目录必须使用绝对路径");
    return join(home, ".cursor", "hooks.json");
  }
  if (host === "copilot-cli") {
    const home = process.env.COPILOT_HOME || join(homedir(), ".copilot");
    if (!isAbsolute(home)) throw new Error("COPILOT_HOME 必须使用绝对路径");
    return resolve(home, "hooks", "maneki.json");
  }
  if (host === "gemini-cli") {
    const home = process.env.GEMINI_CLI_HOME || homedir();
    if (!isAbsolute(home)) throw new Error("GEMINI_CLI_HOME 必须使用绝对路径");
    return resolve(home, ".gemini", "settings.json");
  }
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
  const validPostToolMode = (host === "codex" && (postToolMode === "command" || postToolMode === "mcp")) ||
    (host === "claude-code" && (postToolMode === "command" || postToolMode === "batch"));
  if ((host !== "opencode" && !isHookHost(host)) || rest.length || (values.uninstall && values.check) || (values.json && !values.check) ||
      (postToolMode !== undefined && (!validPostToolMode || values.uninstall || values.check))) {
    throw new Error(`用法：maneki setup <${watchdogHosts.join("|")}> [--uninstall|--check [--json]|--post-tool-use <command|mcp|batch>]`);
  }

  if (host === "opencode") {
    const { runOpenCodeSetup } = await import("./opencode-setup.js");
    return runOpenCodeSetup(values);
  }

  const path = hostConfig(host);
  const original = readSetupFile(path);
  const config = original ? parseConfig(original) : {};
  const direct = host === "copilot-cli" || host === "cursor";
  if (direct) {
    if (original && config.version !== 1) throw new Error(observationHostLabel[host] + " Hook 文件必须使用 version 1");
    config.version = 1;
  }
  const hooks = Object.hasOwn(config, "hooks") ? object(config.hooks) : {};
  const events = hookEvents[host];

  const install = !values.check && !values.uninstall;
  const configDir = defaultConfigDir();
  const name = `${host}-watchdog`;
  const fileId = `clients/${name}`;
  let replacement: JsonObject | undefined;
  if (install || direct) {
    if (!isAbsolute(configDir)) throw new Error("Runtime 配置目录必须使用绝对路径");
    const tokenFile = join(configDir, `${fileId}.json`);
    const { command, entryPoint } = cliInvocation();
    const bundled = command !== "node";
    const codexCommand = host === "codex" && bundled && directCodexHook(command, entryPoint, tokenFile);
    if (direct) {
      replacement = directHandler(host, entryPoint, tokenFile);
    } else if (codexCommand) {
      replacement = { type: "command", command: codexCommand };
    } else if (host === "claude-code" && bundled) {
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
      if (host === "gemini-cli") replacement.timeout = HOOK_TIMEOUT_MS;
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
    if (host === "codex" && args === undefined && isDirectCodexHook(command)) return true;
    const marker = command.indexOf(WINDOWS_CMD_ARGS);
    if (marker < 0 || !/^(?:[a-z]:\\(?:[a-z0-9_.-]+\\)*System32\\)?cmd\.exe$/i.test(command.slice(0, marker))) return false;
    const prefix = /^"([^"]+)" "([^"]+)" /.exec(command.slice(marker + WINDOWS_CMD_ARGS.length));
    return prefix !== null && isInstalledInvocation(prefix[1]!, prefix[2]!);
  };
  // 仅由托管项决定上次选择。用户自有的批次命令不能让旧版 Claude 意外切换模式。
  const claudeBatch = host === "claude-code" && (postToolMode === "batch" ||
    (postToolMode === undefined && Array.isArray(hooks.PostToolBatch) && hooks.PostToolBatch.some((group) => {
      const handlers = object(group).hooks;
      return Array.isArray(handlers) && handlers.some(matches);
    })));
  const managedEvents = host === "claude-code" ? [...events, "PostToolBatch"] : events;
  let claudeCompletions = 0;
  let installedEvents = 0;
  let hasManagedHandlers = false;
  let staleManaged = false;
  let legacyPreToolUse = false;
  let usesMcpPostTool = false;
  let mode: "command" | "mcp" | null = null;
  const cleaned = { ...hooks };
  for (const event of managedEvents) {
    const matcher = event === "PreToolUse" ? QUESTION_MATCHER[host] : undefined;
    const groups = Object.hasOwn(hooks, event) ? hooks[event] : [];
    if (!Array.isArray(groups)) throw new Error(`无法合并 ${event}，预期为数组`);
    if (direct) {
      const { remaining, configured, owned } = mergeDirectHandlers(host, groups.map(object), replacement!, install);
      hasManagedHandlers ||= owned;
      staleManaged ||= owned && !configured;
      if (configured) {
        installedEvents++;
        if (event === "PostToolUse" || event === "postToolUse") mode = "command";
      }
      if (remaining.length) cleaned[event] = remaining;
      else if (owned) delete cleaned[event];
      continue;
    }
    const isCodexPostTool = host === "codex" && event === "PostToolUse";
    if (isCodexPostTool) {
      usesMcpPostTool = postToolMode === "mcp" || (postToolMode === undefined && groups.some((group) => {
        const handlers = object(group).hooks;
        return Array.isArray(handlers) && handlers.some(isManagedCodexMcpHook);
      }));
    }
    const claudeCompletion = host === "claude-code" && (event === "PostToolUse" || event === "PostToolBatch");
    const inactive = claudeCompletion && (event === "PostToolBatch") !== claudeBatch;
    const eventReplacement = !replacement || inactive ? undefined
      : isCodexPostTool && usesMcpPostTool ? codexMcpHook : replacement;
    let configured = false;
    let replaced = false;
    const remaining = groups.flatMap((group) => {
      const entry = object(group);
      if (!Array.isArray(entry.hooks)) throw new Error(`无法合并 ${event}，缺少 hooks 数组`);
      const owned = new Set(entry.hooks.filter((handler) => matches(handler) ||
        (isCodexPostTool && isManagedCodexMcpHook(handler))));
      if (!owned.size) return [entry];
      hasManagedHandlers = true;
      if (claudeCompletion) {
        claudeCompletions += owned.size;
        if (claudeCompletions > 1) staleManaged = true;
      }
      const other = entry.hooks.filter((handler) => !owned.has(handler));
      const matcherChanged = matcher !== undefined && entry.matcher !== matcher;
      const constrainedBatch = event === "PostToolBatch" && Object.hasOwn(entry, "matcher");
      if (constrainedBatch) staleManaged = true;
      else if (matcherChanged) legacyPreToolUse = true;
      else if (!inactive) configured = true;
      // 保留第三方匹配规则。批次事件必须独立于任何 matcher。
      if (!eventReplacement || replaced || constrainedBatch || (matcherChanged && other.length)) {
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
    if ((event === "PostToolUse" || event === "AfterTool" || event === "PostToolBatch") && configured) mode = usesMcpPostTool ? "mcp" : "command";
    if (eventReplacement && !replaced) remaining.push({ ...(matcher ? { matcher } : {}), hooks: [eventReplacement] });
    if (remaining.length) cleaned[event] = remaining;
    else if (groups.length) delete cleaned[event];
  }

  if (values.check) {
    const configured = installedEvents === events.length && !legacyPreToolUse && !staleManaged;
    if (values.json) {
      const lastDrop = await latestHookDrop(host);
      process.stdout.write(JSON.stringify({
        configured, installedEvents, totalEvents: events.length, legacyPreToolUse, mode, lastDrop,
        ...(claudeBatch ? { postToolEvent: "PostToolBatch" } : {}),
        ...(staleManaged ? { staleManaged: true } : {}),
      }) + "\n");
      return;
    }
    process.stdout.write(`${path}：已配置 ${installedEvents}/${events.length} 个 Maneki Hook。\n`);
    try {
      const drop = await latestHookDrop(host);
      if (drop) process.stdout.write(`最近一次丢弃（${drop.at}）：${dropReasons[drop.reason]}（${drop.reason}）。\n`);
    } catch { process.stdout.write("无法读取 Hook 诊断。\n"); }
    if (claudeBatch) process.stdout.write("Claude Code 使用 PostToolBatch。\n");
    if (usesMcpPostTool) process.stdout.write("Codex PostToolUse 使用 maneki-watchdog MCP。\n");
    if (legacyPreToolUse) process.stdout.write(`检测到旧版 Maneki PreToolUse，请重新执行 setup ${host}。\n`);
    if (staleManaged) process.stdout.write(`检测到失效或重复的 Maneki Hook，请重新执行 setup ${host}。\n`);
    if (!configured) process.exitCode = 1;
    return;
  }
  if (values.uninstall && !hasManagedHandlers) {
    process.stdout.write("当前没有 Maneki 管理的 Hook。\n");
    return;
  }
  if (install) {
    const credential = await clientCredential(configDir, defaultPort(), fileId, name, "observe", true);
    if (credential.scopes.length !== 1 || credential.scopes[0] !== "observe") {
      throw new Error("已有同名凭证的授权与守夜预设不符");
    }
  }

  if (Object.keys(cleaned).length || direct) config.hooks = cleaned;
  else delete config.hooks;
  const next = JSON.stringify(config, null, 2) + "\n";
  const backup = writeSetupFile(path, original, next);
  if (backup) process.stdout.write(`备份：${backup}\n`);
  process.stdout.write(values.uninstall ? `已移除 Maneki Hook：${path}\n` :
    `已配置：${path}\n在本次 setup 命令末尾加 --check 可核对配置。\n`);
  if (!values.uninstall && host === "codex") process.stdout.write("在 Codex /hooks 审阅并信任新增的 Hook。\n");
  if (host === "copilot-cli") process.stdout.write("重启 GitHub Copilot CLI 后生效。\n");
  if (install && claudeBatch) process.stdout.write("请确认 Claude Code 支持 PostToolBatch，旧版本可用 --post-tool-use command 切回。\n");
  if (install && usesMcpPostTool) process.stdout.write("请确认 Codex 已连接 maneki-watchdog MCP，并在 Codex 配置中隐藏其模型工具。\n");
}
