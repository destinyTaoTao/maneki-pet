import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { copyFileSync, mkdirSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { rm } from "node:fs/promises";
import { createRequire } from "node:module";
import { join } from "node:path";

const require = createRequire(new URL("../../packages/cli/package.json", import.meta.url));
const { Client } = require("@modelcontextprotocol/sdk/client/index.js");
const { StdioClientTransport } = require("@modelcontextprotocol/sdk/client/stdio.js");

export async function provisionInstalledCli(install, config, env, run) {
  const sidecar = join(install, "maneki-runtime.exe");
  const bundle = join(install, "resources", "maneki-cli-bundle.mjs");
  const launcher = join(install, "maneki.cmd");
  const codexHome = join(env.APPDATA, "test Codex");
  const claudeHome = join(env.APPDATA, "test Claude");
  const project = join(env.APPDATA, "test project");
  const cmd = join(env.SystemRoot, "System32", "cmd.exe");
  const powerShell = join(env.SystemRoot, "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
  const isolated = {
    APPDATA: env.APPDATA,
    CLAUDE_CONFIG_DIR: claudeHome,
    CODEX_HOME: codexHome,
    COMSPEC: cmd,
    ERRORLEVEL: "7",
    PATH: join(env.SystemRoot, "System32"),
    PATHEXT: ".COM;.EXE;.BAT;.CMD",
    SystemRoot: env.SystemRoot,
  };
  const cli = (...args) => run(cmd, ["/d", "/s", "/c", `""${launcher}" ${args.join(" ")}"`], isolated, {
    windowsVerbatimArguments: true,
  });
  const configPaths = {
    codex: join(codexHome, "hooks.json"),
    "claude-code": join(claudeHome, "settings.json"),
  };
  const original = { hooks: { Stop: [{ hooks: [{ type: "command", command: "echo custom" }] }] } };
  mkdirSync(codexHome, { recursive: true });
  mkdirSync(claudeHome, { recursive: true });
  mkdirSync(project, { recursive: true });
  // 若 Hook 从项目目录解析 cmd.exe，这个替身会让真实会话上报缺失。
  copyFileSync(join(env.SystemRoot, "System32", "where.exe"), join(project, "cmd.exe"));
  await assert.rejects(cli("setup", "invalid-host"), { code: 1 });
  for (const [host, file] of Object.entries(configPaths)) {
    const legacy = structuredClone(original);
    legacy.hooks.Stop.unshift({ hooks: [{
      type: "command",
      command: `node "C:/old checkout/dist/main.js" hook ${host} --token-file "C:/old token.json" --maneki-managed`,
    }] });
    legacy.hooks.PreToolUse = [legacy.hooks.Stop[0]];
    writeFileSync(file, JSON.stringify(legacy));
    await cli("setup", host);
    await cli("setup", host, "--check");
    const installed = readFileSync(file, "utf8");
    assert.equal(JSON.parse(installed).hooks.Stop.length, 2);
    assert.deepEqual(JSON.parse(installed).hooks.Stop[1], original.hooks.Stop[0]);
    assert.equal(JSON.parse(installed).hooks.PreToolUse[0].matcher,
      host === "codex" ? "^(request_user_input|AskUserQuestion)$" : "^AskUserQuestion$");
    assert(!installed.includes("old checkout"));
    await cli("setup", host);
    assert.equal(readFileSync(file, "utf8"), installed);
  }

  const { stdout, stderr } = await cli("pair", "acceptance-installed-bot", "--preset", "bot", "--mcp-config");
  assert.equal(stderr, "");
  const mcp = JSON.parse(stdout);
  assert.deepEqual(mcp, {
    command: sidecar,
    args: [bundle, "mcp"],
    env: { MANEKI_TOKEN_FILE: join(config, "clients", "acceptance-installed-bot.json") },
  });

  function reportHook(command, args, payload, windowsVerbatimArguments = false) {
    return new Promise((resolve, reject) => {
      const child = execFile(command, args, { cwd: project, env: isolated, windowsHide: true, windowsVerbatimArguments, timeout: 5000 },
        (error, hookStdout, hookStderr) => {
          if (error || hookStdout || hookStderr) reject(error ?? new Error(hookStderr || hookStdout));
          else resolve();
        });
      child.stdin.on("error", reject);
      child.stdin.end(JSON.stringify(payload));
    });
  }

  const simplePath = (path) => /^[A-Za-z]:\\[A-Za-z0-9_.\\-]+$/.test(path) && !/\.(?:\\|$)/.test(path);
  async function check(suffix, codexDir = install) {
    for (const [host, file] of Object.entries(configPaths)) {
      const { hooks } = JSON.parse(readFileSync(file, "utf8"));
      const handler = hooks.PermissionRequest[0].hooks[0];
      const tokenFile = join(config, "clients", `${host}-watchdog.json`);
      const args = [bundle, "hook", host, "--token-file", tokenFile, "--maneki-managed"];
      const payload = { hook_event_name: "PermissionRequest", session_id: `${host}-${suffix}`, cwd: install };
      if (host === "codex") {
        const quoted = (path) => `"${path.replaceAll("\\", "/")}"`;
        const runtime = join(codexDir, "maneki-runtime.exe");
        const entry = join(codexDir, "resources/maneki-cli-bundle.mjs");
        const start = simplePath(codexDir) && simplePath(config) ? runtime : `${cmd} /d /c call ${quoted(runtime)}`;
        assert.equal(handler.command, `${start} ${quoted(entry)} hook codex --token-file ${quoted(tokenFile)} --maneki-managed`);
        await reportHook(cmd, ["/C", `"${handler.command}"`], payload, true);
        await reportHook(powerShell, ["-NoProfile", "-NonInteractive", "-Command", handler.command], {
          ...payload, session_id: `codex-powershell-${suffix}`,
        });
      } else {
        assert.deepEqual(handler, { type: "command", command: sidecar, args });
        await reportHook(handler.command, handler.args, payload);
      }
    }
    const transport = new StdioClientTransport({ ...mcp, env: { ...isolated, ...mcp.env } });
    const client = new Client({ name: "installed-cli-acceptance", version: "1.0.0" });
    try {
      await client.connect(transport, { timeout: 10000 });
      const { tools } = await client.listTools({}, { timeout: 10000 });
      assert(tools.some((tool) => tool.name === "maneki_get_briefing"));
      assert(!tools.some((tool) => tool.name === "maneki_report_session"));
      const reply = await client.callTool({ name: "maneki_get_briefing", arguments: {} }, undefined, { timeout: 10000 });
      assert(!reply.isError);
      const { waiting } = JSON.parse(reply.content[0].text);
      for (const host of Object.keys(configPaths)) {
        assert(waiting.some((row) => row.host === host && row.sessionId === `${host}-${suffix}`), `missing installed Hook report for ${host}`);
      }
      assert(waiting.some((row) => row.host === "codex" && row.sessionId === `codex-powershell-${suffix}`), "missing Codex Hook report through PowerShell");
    } finally {
      await client.close();
    }
  }

  // 主安装目录固定为中文且含空格，另在可直接执行的路径验证一次主动更新。
  async function checkDirectCodex() {
    if (!simplePath(config)) return false;
    const dir = mkdtempSync(join(env.APPDATA, "direct-cli-"));
    try {
      mkdirSync(join(dir, "resources"));
      for (const file of ["maneki-runtime.exe", "resources/maneki-instance-lock.node",
        "resources/maneki-cli-bundle.mjs", "resources/maneki-cli-commands.mjs"]) {
        copyFileSync(join(install, file), join(dir, file));
      }
      const setup = (...args) => run(join(dir, "maneki-runtime.exe"),
        [join(dir, "resources/maneki-cli-bundle.mjs"), "setup", "codex", ...args], isolated);
      const readConfig = () => readFileSync(configPaths.codex, "utf8");
      const readCredential = () => readFileSync(join(config, "clients/codex-watchdog.json"));
      const before = readConfig();
      const credential = readCredential();
      await setup("--check");
      assert.equal(readConfig(), before);
      await setup();
      const updated = readConfig();
      assert.notEqual(updated, before);
      const { hooks } = JSON.parse(updated);
      assert.deepEqual(hooks.Stop[1], original.hooks.Stop[0]);
      assert.equal(Object.keys(hooks).length, 7);
      for (const [event, groups] of Object.entries(hooks)) {
        assert.equal(groups.length, event === "Stop" ? 2 : 1);
        assert.deepEqual(groups[0].hooks, [hooks.Stop[0].hooks[0]]);
      }
      await setup("--check");
      await setup();
      assert.equal(readConfig(), updated);
      assert(credential.equals(readCredential()), "updating the Codex command changed its credential");
      await check("direct", dir);
      return true;
    } finally {
      await rm(dir, { recursive: true, force: true, maxRetries: 5 });
    }
  }

  async function removeHooks() {
    for (const [host, file] of Object.entries(configPaths)) {
      await cli("setup", host, "--uninstall");
      assert.deepEqual(JSON.parse(readFileSync(file, "utf8")), original);
    }
  }

  return { check, checkDirectCodex, removeHooks };
}
