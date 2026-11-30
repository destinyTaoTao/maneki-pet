import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { afterEach, describe, expect, it } from "vitest";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import { startRuntime } from "@maneki-pet/runtime";
import { clientCredential } from "@maneki-pet/runtime/client-management";
import { mapClaudeCodeHook, mapCodexHook } from "../src/hooks.js";

const execFileAsync = promisify(execFile);
const CLI_BIN = resolve(import.meta.dirname, "../dist/main.js");

const cleanups: Array<() => Promise<void> | void> = [];

afterEach(async () => {
  while (cleanups.length) {
    await cleanups.pop()?.();
  }
});

describe("Hook 事件映射", () => {
  it("Claude Code 仅接受等待通知且不转发通知正文", () => {
    const raw = { hook_event_name: "Notification", session_id: "s1", message: "private" };
    expect(mapClaudeCodeHook({ ...raw, notification_type: "auth_success" })).toBeNull();
    for (const notification_type of ["permission_prompt", "idle_prompt", "elicitation_dialog", undefined]) {
      expect(mapClaudeCodeHook({ ...raw, notification_type })).toMatchObject({ phase: "waiting_input", summary: "等待你关注" });
    }
    expect(mapCodexHook(raw)).toBeNull();
  });
  it("正确映射 Claude Code 与 Codex 生命周期事件", () => {
    const waiting = mapClaudeCodeHook({
      hook_event_name: "PermissionRequest",
      session_id: "sess-abc",
      cwd: "C:\\myProject\\maneki-pet",
      tool_name: "Bash",
    }, 1000);
    expect(waiting).toEqual({
      host: "claude-code",
      sessionId: "sess-abc",
      projectName: "maneki-pet",
      phase: "waiting_input",
      summary: "等待确认 Bash",
      observedAt: 1000,
    });

    const codexDone = mapCodexHook({
      type: "agent-turn-complete",
      "thread-id": "thr-42",
      cwd: "C:\\work\\backend",
      "last-assistant-message": "已完成单测修复",
    }, 2000);
    expect(codexDone).toEqual({
      host: "codex",
      sessionId: "thr-42",
      projectName: "backend",
      phase: "completed",
      summary: "Codex 回合已完成",
      observedAt: 2000,
    });
  });

  it("Codex 禁止审批时不把 PermissionRequest 映射为等待", () => {
    const event = { hook_event_name: "PermissionRequest", session_id: "cx-fixture", cwd: "C:/fixture", tool_name: "mcp__fixture__ping" };
    expect(mapCodexHook({ ...event, permission_mode: "bypassPermissions" })).toBeNull();
    expect(mapCodexHook({ ...event, permission_mode: "default" })?.phase).toBe("waiting_input");
    expect(mapCodexHook(event)?.phase).toBe("waiting_input");
    expect(mapCodexHook({ ...event, hook_event_name: "PostToolUse", permission_mode: "default" })?.phase).toBe("working");
  });

  it("Codex 在真正回答原生提问前显示等待", () => {
    const event = { session_id: "cx-question", cwd: "C:/fixture", tool_name: "request_user_input" };
    expect(mapCodexHook({ ...event, hook_event_name: "PreToolUse" })).toMatchObject({
      phase: "waiting_input", summary: "等待你回答问题",
    });
    expect(mapClaudeCodeHook({ ...event, tool_name: "AskUserQuestion", hook_event_name: "PreToolUse" })).toMatchObject({
      phase: "waiting_input", summary: "等待你回答问题",
    });
    expect(mapCodexHook({ ...event, hook_event_name: "PostToolUse" })).toMatchObject({
      phase: "working", summary: "使用工具 request_user_input",
    });
  });
});

describe("统一 CLI 配对、Hook 上报与单 MCP 桥集成", () => {
  it("Runtime 离线时 maneki hook 静默退出 0，绝不阻塞宿主", async () => {
    const { stdout, stderr } = await execFileAsync(process.execPath, [CLI_BIN, "hook", "codex", JSON.stringify({ type: "agent-turn-complete" })], {
      env: { ...process.env, MANEKI_TOKEN_FILE: "" },
    });
    expect(stdout).toBe("");
    expect(stderr).toBe("");
  });

  it("一条命令配对后，统一 MCP 桥按 scope 暴露工具并打通全链路", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-cli-v2-"));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));

    const runtime = await startRuntime({
      configDir: dir,
      port: 0,
      notifier: { notify: async () => ({ status: "accepted" }) },
    });
    cleanups.push(() => runtime.stop());

    // 1. 一条命令配对 watchdog 给 Hook 使用
    const pairWatch = await execFileAsync(process.execPath, [
      CLI_BIN, "pair", "codex-watchdog", "--preset", "watchdog", "--config-dir", dir, "--port", String(runtime.port),
    ]);
    const watchCred = JSON.parse(pairWatch.stdout) as { tokenFile: string; scopes: string[] };
    expect(watchCred.scopes).toEqual(["observe"]);

    // 2. 通过 maneki report 上报 ZCode 等待状态
    await execFileAsync(
      process.execPath,
      [CLI_BIN, "report", "--host", "zcode", "--session", "z-99", "--project", "web-app", "--phase", "waiting_input", "--summary", "请确认构建"],
      { env: { ...process.env, MANEKI_TOKEN_FILE: watchCred.tokenFile } },
    );

    const reportHook = (host: string, payload: Record<string, unknown>) =>
      new Promise<void>((resolveHook, rejectHook) => {
        const child = execFile(process.execPath, [CLI_BIN, "hook", host, "--token-file", watchCred.tokenFile], {
          env: { ...process.env, MANEKI_TOKEN_FILE: "unused-inherited-credential.json" },
          timeout: 3000,
        }, (error) => error ? rejectHook(error) : resolveHook());
        child.stdin!.end(JSON.stringify(payload));
      });
    await Promise.all([
      reportHook("claude-code", {
        hook_event_name: "PermissionRequest", session_id: "c-1", cwd: "C:/src/claude",
      }),
      reportHook("codex", {
        hook_event_name: "PermissionRequest", session_id: "cx-1", cwd: "C:/src/codex",
      }),
    ]);

    await execFileAsync(process.execPath, [
      CLI_BIN, "hook", "codex", "--token-file", watchCred.tokenFile,
      JSON.stringify({ type: "agent-turn-complete", "thread-id": "notify-1", cwd: "C:/src/notify" }),
    ], { env: { ...process.env, MANEKI_TOKEN_FILE: "" } });
    expect(runtime.observations.snapshot().flatMap((source) => source.sessions)).toContainEqual(
      expect.objectContaining({ sessionId: "notify-1", phase: "completed", projectParent: "src" }),
    );

    // 3. 一条命令配对 bot 给 Orca bot / MCP 宿主使用
    const dsh = await clientCredential(dir, runtime.port, "dsh-client-web", "dsh-web", "observe,express", true);
    await expect(execFileAsync(process.execPath, [
      CLI_BIN, "pair", "dsh-web", "--preset", "bot", "--config-dir", dir, "--port", String(runtime.port),
      "--mcp-config", "--unique-name",
    ])).rejects.toMatchObject({ code: 1, stdout: "", stderr: expect.stringContaining("client_name_conflict") });
    expect(runtime.store.findActiveClientByName("dsh-web")?.clientId).toBe(dsh.clientId);
    const pairBot = await execFileAsync(process.execPath, [
      CLI_BIN, "pair", "orca-bot", "--preset", "bot", "--config-dir", dir, "--port", String(runtime.port),
    ]);
    const botCred = JSON.parse(pairBot.stdout) as { tokenFile: string; scopes: string[] };
    expect(botCred.scopes).toEqual(["express", "briefing", "remind"]);

    // 4. 启动唯一 MCP stdio 桥并调用工具
    await expect(execFileAsync(process.execPath, [
      CLI_BIN, "pair", "orca-bot", "--preset", "watchdog", "--config-dir", dir, "--port", String(runtime.port), "--mcp-config",
    ])).rejects.toMatchObject({ code: 1, stdout: "", stderr: expect.stringContaining("权限与本次请求不符") });
    const configured = await execFileAsync(process.execPath, [
      CLI_BIN, "pair", "orca-bot", "--preset", "bot", "--config-dir", dir, "--port", String(runtime.port), "--mcp-config", "--unique-name",
    ]);
    const serverConfig = JSON.parse(configured.stdout);
    expect(serverConfig).toEqual({
      command: "node",
      args: [CLI_BIN, "mcp"],
      env: { MANEKI_TOKEN_FILE: botCred.tokenFile },
    });
    const transport = new StdioClientTransport(serverConfig);
    const mcpClient = new Client({ name: "test-bot", version: "1.0.0" });
    cleanups.push(() => mcpClient.close());
    await mcpClient.connect(transport);

    const listed = await mcpClient.listTools();
    const names = listed.tools.map((t) => t.name);
    expect(names).toContain("maneki_set_state");
    expect(listed.tools.find((tool) => tool.name === "maneki_say")?.inputSchema.properties).not.toHaveProperty("mood");
    expect(names).toContain("maneki_say");
    expect(names).toContain("maneki_play");
    expect(names).toContain("maneki_get_briefing");
    expect(names).toContain("maneki_remind");
    expect(names).toContain("maneki_remind_recurring");
    // bot 预设不含 observe，不暴露 maneki_report_session
    expect(names).not.toContain("maneki_report_session");

    const briefingCall = await mcpClient.callTool({ name: "maneki_get_briefing", arguments: {} });
    const briefingText = (briefingCall.content as Array<{ text: string }>)[0]!.text;
    const briefing = JSON.parse(briefingText) as { waiting: Array<{ host: string; projectName: string }> };
    expect(briefing.waiting).toEqual(expect.arrayContaining([
      expect.objectContaining({ host: "zcode", projectName: "web-app" }),
      expect.objectContaining({ host: "claude-code", projectName: "claude" }),
      expect.objectContaining({ host: "codex", projectName: "codex" }),
    ]));
    expect(briefing.waiting.every((row) => !Object.hasOwn(row, "projectParent"))).toBe(true);

    const hookBridge = new Client({ name: "test-codex-hook", version: "1.0.0" });
    cleanups.push(() => hookBridge.close());
    await hookBridge.connect(new StdioClientTransport({
      command: process.execPath, args: [CLI_BIN, "mcp", "--codex-hook"],
      env: { MANEKI_TOKEN_FILE: watchCred.tokenFile },
    }));
    const hookTools = await hookBridge.listTools();
    expect(hookTools.tools.map((tool) => tool.name)).toEqual(["maneki_codex_tool_finished"]);
    const hookArgs = { sessionId: "cx-1", toolName: "request_user_input", cwd: "C:/src/codex", managedBy: "maneki" };
    const hookMeta = { threadId: "019d9000-0000-7000-8000-000000000001" };
    const invalidCompletion = await hookBridge.callTool({
      name: "maneki_codex_tool_finished", arguments: { ...hookArgs, tool_response: "fixture" }, _meta: hookMeta,
    });
    expect(invalidCompletion.isError).toBe(true);
    for (const _meta of [undefined, { threadId: "invalid-thread" }, { ...hookMeta, sessionId: "model-session", callId: "tool-1" }]) {
      const modelCompletion = await hookBridge.callTool({
        name: "maneki_codex_tool_finished", arguments: hookArgs, ...(_meta ? { _meta } : {}),
      });
      expect(modelCompletion.isError).toBe(true);
    }
    expect(runtime.observations.snapshot().flatMap((source) => source.sessions)).toContainEqual(
      expect.objectContaining({ sessionId: "cx-1", phase: "waiting_input" }),
    );
    const completion = await hookBridge.callTool({
      name: "maneki_codex_tool_finished", arguments: hookArgs, _meta: hookMeta,
    });
    expect(completion.content).toEqual([{ type: "text", text: "{}" }]);
    expect(runtime.observations.snapshot().flatMap((source) => source.sessions)).toContainEqual(
      expect.objectContaining({ sessionId: "cx-1", phase: "working", projectName: "codex", projectParent: "src" }),
    );

    const remindCall = await mcpClient.callTool({
      name: "maneki_remind_recurring",
      arguments: { cadence: "weekly", localTime: "09:00", daysOfWeek: [1, 3, 5], message: "站起来活动" },
    });
    expect(remindCall.isError).toBeFalsy();
    const sayCall = await mcpClient.callTool({
      name: "maneki_say",
      arguments: { text: "ZCode 那边在等你确认哦！" },
    });
    expect(sayCall.isError).toBeFalsy();

    // 5. 一键撤销
    const revoke = await execFileAsync(process.execPath, [
      CLI_BIN, "revoke", "orca-bot", "--config-dir", dir, "--port", String(runtime.port),
    ]);
    expect(JSON.parse(revoke.stdout).name).toBe("orca-bot");
  }, 15_000);
});

it.each([
  { host: "codex", configName: "hooks.json", matcher: "^(request_user_input|AskUserQuestion)$" },
  { host: "claude-code", configName: "settings.json", matcher: "^AskUserQuestion$" },
])("setup $host 备份原始配置，重复安装幂等，卸载保留其他处理器", async ({ host, configName, matcher }) => {
  const dir = mkdtempSync(join(tmpdir(), "maneki setup fixture-"));
  cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
  const configDir = join(dir, "runtime"), hostDir = join(dir, "host");
  mkdirSync(hostDir);
  const settings = join(hostDir, configName);
  const custom = { hooks: [{ type: "command", command: "echo existing" }] };
  const existing = { description: "existing", hooks: { PreToolUse: [custom], Stop: [custom] } };
  const legacy = { hooks: [{ type: "command", command: `node "C:/old/cli.js" hook ${host} --token-file "C:/old/token.json" --maneki-managed` }] };
  const original = JSON.stringify({ ...existing, hooks: { ...existing.hooks, PreToolUse: [legacy, custom] } });
  writeFileSync(settings, original);
  const runtime = await startRuntime({ configDir });
  cleanups.push(() => runtime.stop());
  const run = (...args: string[]) => execFileAsync(process.execPath, [CLI_BIN, "setup", host, ...args], {
    env: { ...process.env, CODEX_HOME: hostDir, CLAUDE_CONFIG_DIR: hostDir, MANEKI_RUNTIME_PORT: String(runtime.port), MANEKI_CONFIG_DIR: configDir },
  });
  await expect(run("--check")).rejects.toMatchObject({ code: 1, stdout: expect.stringContaining("旧版") });
  await run();
  const installed = readFileSync(settings, "utf8");
  const { PreToolUse } = JSON.parse(installed).hooks;
  expect(PreToolUse).toHaveLength(2);
  expect(PreToolUse[0].matcher).toBe(matcher);
  expect(PreToolUse[1]).toEqual(custom);
  expect(JSON.parse(installed).hooks.Stop).toHaveLength(2);
  expect(JSON.parse(installed).hooks.Stop[1].hooks[0].command).toContain(" --maneki-managed");
  const backup = readdirSync(hostDir).find((file) => file.endsWith(".bak"))!;
  expect(readFileSync(join(hostDir, backup), "utf8")).toBe(original);
  expect((await run("--check")).stdout).toContain("7/7");
  await run();
  expect(readFileSync(settings, "utf8")).toBe(installed);
  expect(readdirSync(hostDir).filter((file) => file.endsWith(".bak"))).toHaveLength(1);

  const mixed = JSON.parse(installed);
  mixed.hooks.PreToolUse[0].hooks.push(custom.hooks[0]);
  const mixedConfig = JSON.stringify(mixed, null, 2) + "\n";
  writeFileSync(settings, mixedConfig);
  expect((await run("--check")).stdout).toContain("7/7");
  await run();
  expect(readFileSync(settings, "utf8")).toBe(mixedConfig);
  if (host === "codex") {
    const customMcp = { type: "mcp_tool", server: "sample", tool: "example" };
    mixed.hooks.PostToolUse[0].hooks.push(customMcp);
    writeFileSync(settings, JSON.stringify(mixed));
    await run("--post-tool-use", "mcp");
    const fast = readFileSync(settings, "utf8");
    const handlers = JSON.parse(fast).hooks.PostToolUse[0].hooks;
    expect(handlers).toEqual([expect.objectContaining({
      type: "mcp_tool", server: "maneki-watchdog", tool: "maneki_codex_tool_finished", timeout: 1,
    }), customMcp]);
    expect((await run("--check")).stdout).toContain("使用 maneki-watchdog MCP");
    await run();
    expect(readFileSync(settings, "utf8")).toBe(fast);
    await run("--post-tool-use", "command");
    expect(JSON.parse(readFileSync(settings, "utf8")).hooks.PostToolUse[0].hooks[0].type).toBe("command");
    await run("--post-tool-use", "mcp");
  }
  await run("--uninstall");
  expect(JSON.parse(readFileSync(settings, "utf8"))).toEqual({
    ...existing, hooks: {
      ...existing.hooks, PreToolUse: [{ matcher: PreToolUse[0].matcher, ...custom }, custom],
      ...(host === "codex" ? { PostToolUse: [{ hooks: [{ type: "mcp_tool", server: "sample", tool: "example" }] }] } : {}),
    },
  });
}, 15_000);
