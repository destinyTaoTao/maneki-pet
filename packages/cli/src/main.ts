#!/usr/bin/env node
/** 统一 CLI。宿主频繁拉起的 Hook 不需要加载设置、配对或 MCP 服务器。 */
import { safeError } from "./client.js";
import { runHookCommand } from "./hooks.js";

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  if (args[0] === "hook") return runHookCommand(args.slice(1));
  const { runCommand } = await import("./maneki-cli-commands.mjs");
  return runCommand(args);
}

void main().catch((error: unknown) => {
  process.stderr.write(`${safeError(error)}\n`);
  process.exitCode = 1;
});
