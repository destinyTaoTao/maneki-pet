#!/usr/bin/env node
/** Maneki v2 统一 CLI：`maneki <pair|revoke|mcp|hook|report|state|say|play|briefing|remind|...>` */
import { randomUUID } from "node:crypto";
import { parseArgs } from "node:util";
import { hookHosts, watchdogHosts } from "@maneki-pet/core";
import { isExpressionState } from "@maneki-pet/sdk";
import { createCliClient, safeError } from "./client.js";
import { runHookCommand, runReportCommand } from "./hooks.js";

const usage = `Maneki v2 CLI
用法：
  maneki setup <${watchdogHosts.join("|")}> [--uninstall|--check [--json]|--post-tool-use <command|mcp|batch>]
  maneki setup-claude-usage [--uninstall|--print-command|--wrap]
  maneki claude-usage --token-file <path> [--port <n>]
  maneki pair <name> [--preset watchdog|bot|full | --scopes ...] [--config-dir <dir>] [--port <n>] [--mcp-config] [--unique-name]
  maneki revoke <name|clientId> [--config-dir <dir>] [--port <n>]
  maneki mcp [--codex-hook]
  maneki hook <${hookHosts.join("|")}> [--token-file <path>]
  maneki report --host <host> --session <id> [--project <name>] --phase <phase> [--summary <text>]
  maneki state get | set <state> [--source-id <uuid>]
  maneki say <text> [--ttl <ms>]
  maneki play <action>
  maneki briefing
  maneki remind --after-seconds <n> --message <text> [--request-id <id>]
  maneki reminders
`;

async function main(): Promise<void> {
  const [command, ...rest] = process.argv.slice(2);
  if (!command || command === "--help" || command === "-h") {
    process.stdout.write(usage);
    return;
  }

  switch (command) {
    case "setup-claude-usage": {
      const { runClaudeUsageSetup } = await import("./setup-claude-usage.js");
      return runClaudeUsageSetup(rest);
    }
    case "claude-usage": {
      const { runClaudeUsageReporter } = await import("./claude-usage.js");
      return runClaudeUsageReporter(rest);
    }
    case "opencode-event": {
      const { runOpenCodeEvent } = await import("./opencode-setup.js");
      return runOpenCodeEvent(rest);
    }
    case "setup": {
      const { runSetupCommand } = await import("./setup.js");
      try { return await runSetupCommand(rest); }
      catch (error) {
        if (rest.includes("--check") && rest.includes("--json")) throw new Error("无法读取宿主 Hook 配置或诊断。");
        throw error;
      }
    }
    case "pair": {
      const { runPairCommand } = await import("./pair.js");
      return runPairCommand(rest);
    }
    case "revoke": {
      const { runRevokeCommand } = await import("./pair.js");
      return runRevokeCommand(rest);
    }
    case "mcp": {
      if (rest.length && (rest.length !== 1 || rest[0] !== "--codex-hook")) {
        throw new Error("用法：maneki mcp [--codex-hook]");
      }
      const { runMcpServer } = await import("./mcp.js");
      return runMcpServer(rest[0] === "--codex-hook");
    }
    case "hook":
      return runHookCommand(rest);
    case "report":
      return runReportCommand(rest);
    case "state": {
      const sub = rest[0];
      const { values, positionals } = parseArgs({
        args: rest.slice(1),
        allowPositionals: true,
        options: { "source-id": { type: "string" } },
      });
      const client = createCliClient(values["source-id"] ? { sourceId: values["source-id"] } : undefined);
      if (sub === "get") {
        process.stdout.write(`${JSON.stringify({ state: await client.getState() })}\n`);
        return;
      }
      if (sub === "set" && isExpressionState(positionals[0])) {
        process.stdout.write(`${JSON.stringify({ state: await client.setState(positionals[0]) })}\n`);
        return;
      }
      process.stderr.write("用法：maneki state get | set <idle|thinking|working|waiting_input|celebrating|error> [--source-id <uuid>]\n");
      process.exitCode = 2;
      return;
    }
    case "say": {
      const { values, positionals } = parseArgs({
        args: rest,
        allowPositionals: true,
        options: { ttl: { type: "string" } },
      });
      const text = positionals.join(" ").trim();
      if (!text) {
        process.stderr.write("用法：maneki say <text> [--ttl <ms>]\n");
        process.exitCode = 2;
        return;
      }
      const client = createCliClient();
      const res = await client.say(text, {
        ...(values.ttl ? { ttlMs: Number(values.ttl) } : {}),
      });
      process.stdout.write(`${JSON.stringify(res)}\n`);
      return;
    }
    case "play": {
      const action = rest[0];
      if (!action) {
        process.stderr.write("用法：maneki play <action>\n");
        process.exitCode = 2;
        return;
      }
      const client = createCliClient();
      process.stdout.write(`${JSON.stringify(await client.play(action))}\n`);
      return;
    }
    case "briefing": {
      const client = createCliClient();
      process.stdout.write(`${JSON.stringify(await client.getBriefing(), null, 2)}\n`);
      return;
    }
    case "remind": {
      const { values } = parseArgs({
        args: rest,
        options: {
          "request-id": { type: "string" },
          "after-seconds": { type: "string" },
          message: { type: "string" },
        },
      });
      if (!values["after-seconds"] || !values.message) {
        process.stderr.write("用法：maneki remind --after-seconds <n> --message <text> [--request-id <id>]\n");
        process.exitCode = 2;
        return;
      }
      const client = createCliClient();
      const res = await client.createReminder({
        requestId: values["request-id"] ?? randomUUID(),
        afterSeconds: Number(values["after-seconds"]),
        message: values.message,
      });
      process.stdout.write(`${JSON.stringify(res)}\n`);
      return;
    }
    case "reminders": {
      const client = createCliClient();
      process.stdout.write(`${JSON.stringify(await client.listReminders(), null, 2)}\n`);
      return;
    }
    default:
      process.stderr.write(`未知命令：${command}\n${usage}`);
      process.exitCode = 2;
  }
}

void main().catch((error: unknown) => {
  process.stderr.write(`${safeError(error)}\n`);
  process.exitCode = 1;
});
