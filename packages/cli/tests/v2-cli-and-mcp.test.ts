import { execFile } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { promisify } from "node:util";
import { afterEach, describe, expect, it, vi } from "vitest";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StdioClientTransport } from "@modelcontextprotocol/sdk/client/stdio.js";
import { startRuntime } from "@maneki-pet/runtime";
import { clientCredential } from "@maneki-pet/runtime/client-management";
import { ManekiClientError } from "@maneki-pet/sdk";
import { mapClaudeCodeHook, mapCodexHook, mapGeminiHook, reportHookSession } from "../src/hooks.js";

const execFileAsync = promisify(execFile);
const CLI_BIN = resolve(import.meta.dirname, "../dist/main.js");

const cleanups: Array<() => Promise<void> | void> = [];

afterEach(async () => {
  while (cleanups.length) {
    await cleanups.pop()?.();
  }
});

describe("Hook 事件映射", () => {
  it("Gemini 不以普通通知、缺失或无效会话 ID 生成等待", () => {
    const input = { hook_event_name: "Notification", notification_type: "ToolPermission" };
    expect(mapGeminiHook(input)).toBeNull();
    expect(mapGeminiHook({ ...input, session_id: "a/b" })).toBeNull();
    expect(mapGeminiHook({ ...input, session_id: "abc", notification_type: "other" })).toBeNull();
  });
  it("Claude Code 仅接受等待通知且不转发通知正文", () => {
    const raw = { hook_event_name: "Notification", session_id: "s1", message: "private" };
    for (const notification_type of ["idle_prompt", "auth_success", undefined, null, ["permission_prompt"]]) {
      expect(mapClaudeCodeHook({ ...raw, notification_type })).toBeNull();
    }
    for (const notification_type of ["permission_prompt", "elicitation_dialog", "elicitation_url_dialog"]) {
      expect(mapClaudeCodeHook({ ...raw, notification_type })).toMatchObject({ phase: "waiting_input", summary: "等待你关注" });
    }
    expect(mapCodexHook(raw)).toBeNull();
  });
  it("Claude 正常结束、失败和关闭会话分别上报固定的终态摘要", () => {
    const raw = { session_id: "s-1", last_assistant_message: "PRIVATE", error_details: "PRIVATE" };
    expect(mapClaudeCodeHook({ ...raw, hook_event_name: "Stop" })).toMatchObject({ phase: "completed", summary: "本轮任务已完成" });
    expect(mapClaudeCodeHook({ ...raw, hook_event_name: "StopFailure" })).toMatchObject({ phase: "failed", summary: "本轮任务失败" });
    expect(mapClaudeCodeHook({ ...raw, hook_event_name: "SessionEnd" })).toMatchObject({ phase: "cancelled", summary: "会话已结束", eventKind: "session_ended" });
    expect(mapCodexHook({ ...raw, hook_event_name: "SessionEnd" })).toMatchObject({ phase: "cancelled", summary: "会话已结束", eventKind: "session_ended" });
    expect(mapCodexHook({ ...raw, hook_event_name: "StopFailure" })).toBeNull();
  });
  it("Claude 批次结束只向同一会话报告工作，不读取工具结果", () => {
    const raw = {
      hook_event_name: "PostToolBatch", session_id: "batch-1", cwd: "C:/private/project",
      tool_name: "private", tool_calls: [{ tool_response: "private" }],
    };
    expect(mapClaudeCodeHook(raw, 50)).toEqual({
      host: "claude-code", sessionId: "batch-1", phase: "working", projectName: "project",
      summary: "工具批次结束，继续处理", observedAt: 50,
    });
    expect(mapCodexHook(raw, 50)).toBeNull();
  });

  it.each([mapClaudeCodeHook, mapCodexHook])("旧 Runtime 拒绝扩展字段时，用同一会话重发基础关停事件 %p", async map => {
    const event = map({ hook_event_name: "SessionEnd", session_id: "fixture", cwd: "/" })!;
    const reportSession = vi.fn().mockRejectedValueOnce(new ManekiClientError("unknown field", 400)).mockResolvedValue({});
    await reportHookSession({ reportSession }, event, "/");
    expect(reportSession).toHaveBeenCalledTimes(2);
    const { eventKind: _, ...legacy } = event;
    expect(reportSession.mock.calls.map(([body]) => body)).toEqual([event, legacy]);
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

  it("Codex 缺失或非法会话标识不能制造不可清除的待答或冒充另一会话", () => {
    for (const id of [undefined, null, 42, "", "abc/def", "uuid\n", "a".repeat(161)]) {
      expect(mapCodexHook({ hook_event_name: "PreToolUse", tool_name: "request_user_input", session_id: id })).toBeNull();
      expect(mapCodexHook({ hook_event_name: "Interrupt", session_id: id })).toBeNull();
      expect(mapCodexHook({ type: "agent-turn-complete", "thread-id": id })).toBeNull();
    }
    expect(mapCodexHook({ type: "agent-turn-complete", session_id: "legacy:abc_1" })?.sessionId).toBe("legacy:abc_1");
  });
});

describe("统一 CLI 配对、Hook 上报与单 MCP 桥集成", () => {
  it("缺少凭证时 maneki hook 静默退出 0", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-hook-no-credential-"));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
    const { stdout, stderr } = await execFileAsync(process.execPath, [CLI_BIN, "hook", "codex", JSON.stringify({ type: "agent-turn-complete" })], {
      env: { ...process.env, MANEKI_TOKEN_FILE: "", MANEKI_CONFIG_DIR: dir },
    });
    expect(stdout).toBe("");
    expect(stderr).toBe("");
    expect(readdirSync(join(dir, "hook-diagnostics", "codex"))).toEqual(["missing_credential"]);
  });

  it("大 Hook 的元数据可以在正文后；超限整条丢弃，在本机核对原因", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-hook-input-"));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
    const runtime = await startRuntime({ configDir: dir, port: 0, notifier: { notify: async () => ({ status: "accepted" }) } });
    cleanups.push(() => runtime.stop());
    const env = { ...process.env, MANEKI_RUNTIME_PORT: String(runtime.port), MANEKI_CONFIG_DIR: dir, CLAUDE_CONFIG_DIR: join(dir, "host") };
    await execFileAsync(process.execPath, [CLI_BIN, "setup", "claude-code"], { env });
    const tokenFile = join(dir, "clients", "claude-code-watchdog.json");
    const send = (input: string) => new Promise<void>((resolveHook, rejectHook) => {
      const child = execFile(process.execPath, [CLI_BIN, "hook", "claude-code", "--token-file", tokenFile], { env, timeout: 3000 },
        (error, stdout, stderr) => {
          if (error || stdout || stderr) rejectHook(error ?? new Error("Hook 未静默退出"));
          else resolveHook();
        });
      child.stdin!.on("error", (error: NodeJS.ErrnoException) => { if (error.code !== "EPIPE") rejectHook(error); });
      child.stdin!.end(input);
    });
    const raw = { hook_event_name: "PostToolUse", session_id: "large", cwd: "C:/projects/fixture", tool_name: "Read" };
    const secret = "PRIVATE_FIXTURE".repeat(4096);
    const snapshot = () => runtime.observations.snapshot().flatMap((source) => source.sessions);
    await send(JSON.stringify({ tool_response: { text: secret }, ...raw }));
    expect(snapshot()).toContainEqual(expect.objectContaining({ sessionId: "large", phase: "working", summary: "使用工具 Read" }));
    await send(JSON.stringify({ ...raw, hook_event_name: "Stop", last_assistant_message: secret }).padEnd(1024 * 1024, " "));
    await send(JSON.stringify({ ...raw, hook_event_name: "Notification", notification_type: "idle_prompt" }));
    expect(snapshot()).toContainEqual(expect.objectContaining({ sessionId: "large", phase: "completed" }));
    expect(JSON.stringify(snapshot())).not.toContain("PRIVATE_FIXTURE");

    // 输入有效且可解析的前缀已经包含全部字段，填充空白后才越过上限。
    const prefix = JSON.stringify({ ...raw, session_id: "oversize", tool_response: secret });
    await send(prefix.padEnd(1024 * 1024 + 1, " "));
    expect(snapshot().some((session) => session.sessionId === "oversize")).toBe(false);
    const diagnostic = join(dir, "hook-diagnostics", "claude-code");
    expect(readdirSync(diagnostic)).toEqual(["input_too_large"]);
    expect(readFileSync(join(diagnostic, "input_too_large"))).toHaveLength(0);
    const check = await execFileAsync(process.execPath, [CLI_BIN, "setup", "claude-code", "--check"], { env });
    expect(check.stdout).toContain("input_too_large");
    expect(check.stdout).not.toContain("PRIVATE_FIXTURE");
    const json = await execFileAsync(process.execPath, [CLI_BIN, "setup", "claude-code", "--check", "--json"], { env });
    expect(JSON.parse(json.stdout)).toEqual({
      configured: true, installedEvents: 8, totalEvents: 8, legacyPreToolUse: false, mode: "command",
      lastDrop: { at: expect.stringMatching(/^\d{4}-.+Z$/), reason: "input_too_large" },
    });
    await runtime.stop();
    await send(JSON.stringify(raw));
    expect(readFileSync(join(diagnostic, "report_failed"))).toHaveLength(0);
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
          env: { ...process.env, MANEKI_CONFIG_DIR: dir, MANEKI_TOKEN_FILE: "unused-inherited-credential.json" },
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
    ], { env: { ...process.env, MANEKI_CONFIG_DIR: dir, MANEKI_TOKEN_FILE: "" } });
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

it("Gemini CLI 独立配对、按真实配置执行 Hook、保留终态并可无损卸载", async () => {
  const home = mkdtempSync(join(tmpdir(), "maneki gemini fixture-"));
  cleanups.push(() => rmSync(home, { recursive: true, force: true }));
  const configDir = join(home, "runtime");
  const settings = join(home, ".gemini", "settings.json");
  mkdirSync(join(home, ".gemini"));
  const existing = { hooks: { BeforeAgent: [{ hooks: [{ type: "command", command: "echo existing" }] }] }, ui: { hideTips: true } };
  writeFileSync(settings, JSON.stringify(existing));
  const runtime = await startRuntime({ configDir, port: 0 });
  cleanups.push(() => runtime.stop());
  const env = { ...process.env, GEMINI_CLI_HOME: home, MANEKI_RUNTIME_PORT: String(runtime.port), MANEKI_CONFIG_DIR: configDir };
  const setup = (...args: string[]) => execFileAsync(process.execPath, [CLI_BIN, "setup", "gemini-cli", ...args], { env });
  const check = async () => JSON.parse((await setup("--check", "--json")).stdout);
  expect(await check()).toMatchObject({ configured: false, totalEvents: 5, installedEvents: 0 });
  await setup();
  const installed = readFileSync(settings, "utf8");
  const config = JSON.parse(installed);
  expect(config.hooks.BeforeAgent[0]).toEqual(existing.hooks.BeforeAgent[0]);
  expect(JSON.parse(readFileSync(join(configDir, "clients", "gemini-cli-watchdog.json"), "utf8")).scopes).toEqual(["observe"]);
  await setup();
  expect(readFileSync(settings, "utf8")).toBe(installed);
  expect(readdirSync(join(home, ".gemini")).filter(file => file.endsWith(".bak"))).toHaveLength(1);
  expect(await check()).toMatchObject({ configured: true, installedEvents: 5, mode: "command" });
  const send = async (event: string, sessionId = "fixture") => {
    const handler = config.hooks[event].at(-1).hooks[0];
    expect(handler.timeout).toBe(1500);
    const shell = process.platform === "win32" ? "powershell.exe" : "/bin/sh";
    const args = process.platform === "win32" ? ["-NoProfile", "-NonInteractive", "-Command"] : ["-c"];
    const call = execFileAsync(shell, [...args, handler.command], { env, timeout: 5000 });
    call.child.stdin!.end(JSON.stringify({
      hook_event_name: event, session_id: sessionId, cwd: "C:/projects/sample", notification_type: "ToolPermission",
      message: "PRIVATE", prompt: "PRIVATE", prompt_response: "PRIVATE", tool_response: { text: "PRIVATE" },
    }));
    const { stdout, stderr } = await call;
    expect(stdout.trim()).toBe("{}");
    expect(stderr).toBe("");
    const session = runtime.observations.snapshot().flatMap(source => source.sessions).find(item => item.sessionId === sessionId);
    expect(session).toMatchObject({ host: "gemini-cli", projectName: "sample" });
    expect(JSON.stringify(session)).not.toContain("PRIVATE");
    return session!.phase;
  };
  expect(await send("BeforeAgent")).toBe("thinking");
  expect(await send("Notification")).toBe("waiting_input");
  expect(await send("AfterTool")).toBe("working");
  expect(await send("AfterAgent")).toBe("completed");
  expect(await send("SessionEnd")).toBe("completed");
  expect(await send("Notification", "early")).toBe("waiting_input");
  expect(await send("SessionEnd", "early")).toBe("cancelled");
  await setup("--uninstall");
  expect(JSON.parse(readFileSync(settings, "utf8"))).toEqual(existing);
  expect(await check()).toMatchObject({ configured: false, installedEvents: 0 });
}, 25_000);

it("Claude 批次接入保留第三方配置、更新幂等并可修复重复项和切回", async () => {
  const dir = mkdtempSync(join(tmpdir(), "maneki batch fixture-"));
  cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
  const configDir = join(dir, "runtime");
  const settings = join(dir, "settings.json");
  const external = { hooks: [{ type: "command", command: "echo existing" }] };
  const original = { hooks: { PostToolUse: [external], PostToolBatch: [external] } };
  writeFileSync(settings, JSON.stringify(original));
  const runtime = await startRuntime({ configDir });
  cleanups.push(() => runtime.stop());
  const run = (...args: string[]) => execFileAsync(process.execPath, [CLI_BIN, "setup", "claude-code", ...args], {
    env: { ...process.env, CLAUDE_CONFIG_DIR: dir, MANEKI_RUNTIME_PORT: String(runtime.port), MANEKI_CONFIG_DIR: configDir },
  });
  const read = () => JSON.parse(readFileSync(settings, "utf8"));
  const status = async () => JSON.parse((await run("--check", "--json")).stdout);
  await expect(run("--post-tool-use", "mcp")).rejects.toMatchObject({ code: 1 });
  expect(read()).toEqual(original);
  await run();
  const single = read();
  expect(single.hooks.PostToolUse).toHaveLength(2);
  expect(single.hooks.PostToolBatch).toEqual([external]);
  await run("--post-tool-use", "batch");
  const saved = read();
  expect(saved.hooks.PostToolUse).toEqual([external]);
  expect(saved.hooks.PostToolBatch).toEqual([external, single.hooks.PostToolUse[1]]);
  expect(await status()).toMatchObject({
    configured: true, installedEvents: 8, totalEvents: 8, mode: "command", postToolEvent: "PostToolBatch",
  });
  expect((await run("--check")).stdout).toContain("PostToolBatch");
  await run();
  expect(read()).toEqual(saved);
  const constrained = read();
  constrained.hooks.PostToolBatch[1].matcher = "^Bash$";
  writeFileSync(settings, JSON.stringify(constrained));
  await expect(run("--check")).rejects.toMatchObject({ code: 1 });
  expect(await status()).toMatchObject({ configured: false, staleManaged: true, installedEvents: 7, legacyPreToolUse: false });
  await run();
  expect(read()).toEqual(saved);
  const mixed = read();
  mixed.hooks.PostToolBatch[0].matcher = "^Read$";
  mixed.hooks.PostToolUse.push(single.hooks.PostToolUse[1]);
  mixed.hooks.PostToolBatch[0].hooks.push(single.hooks.PostToolUse[1].hooks[0]);
  writeFileSync(settings, JSON.stringify(mixed));
  expect(await status()).toMatchObject({ configured: false, staleManaged: true, installedEvents: 8 });
  await run();
  const repaired = read();
  expect(repaired.hooks.PostToolUse).toEqual([external]);
  expect(repaired.hooks.PostToolBatch).toEqual([{ ...external, matcher: "^Read$" }, single.hooks.PostToolUse[1]]);
  expect(repaired.hooks.PostToolBatch.flatMap((g: typeof external) => g.hooks))
    .toEqual([...external.hooks, ...single.hooks.PostToolUse[1].hooks]);
  expect((await status()).configured).toBe(true);
  await run("--post-tool-use", "command");
  single.hooks.PostToolBatch[0].matcher = "^Read$";
  expect(read()).toEqual(single);
  expect(await status()).not.toHaveProperty("postToolEvent");
  await run("--post-tool-use", "batch");
  await run("--uninstall");
  expect(read()).toEqual({ hooks: { ...original.hooks, PostToolBatch: [{ ...external, matcher: "^Read$" }] } });
}, 20_000);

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
  const status = async () => JSON.parse((await run("--check", "--json")).stdout);
  const empty = { configured: false, installedEvents: 0, totalEvents: host === "codex" ? 7 : 8, legacyPreToolUse: false, mode: null, lastDrop: null };
  expect(await status()).toEqual({ ...empty, legacyPreToolUse: true });
  expect(readdirSync(hostDir)).toEqual([configName]);
  expect(readFileSync(settings, "utf8")).toBe(original);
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
  const coverage = host === "claude-code" ? "8/8" : "7/7";
  expect((await run("--check")).stdout).toContain(coverage);
  await run();
  expect(readFileSync(settings, "utf8")).toBe(installed);
  expect(readdirSync(hostDir).filter((file) => file.endsWith(".bak"))).toHaveLength(1);

  const mixed = JSON.parse(installed);
  mixed.hooks.PreToolUse[0].hooks.push(custom.hooks[0]);
  const mixedConfig = JSON.stringify(mixed, null, 2) + "\n";
  writeFileSync(settings, mixedConfig);
  expect((await run("--check")).stdout).toContain(coverage);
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
    expect(await status()).toMatchObject({ configured: true, mode: "mcp", installedEvents: 7 });
    await run();
    expect(readFileSync(settings, "utf8")).toBe(fast);
    await run("--post-tool-use", "command");
    expect(JSON.parse(readFileSync(settings, "utf8")).hooks.PostToolUse[0].hooks[0].type).toBe("command");
    await run("--post-tool-use", "mcp");
  }
  await run("--uninstall");
  expect(await status()).toEqual(empty);
  expect(JSON.parse(readFileSync(settings, "utf8"))).toEqual({
    ...existing, hooks: {
      ...existing.hooks, PreToolUse: [{ matcher: PreToolUse[0].matcher, ...custom }, custom],
      ...(host === "codex" ? { PostToolUse: [{ hooks: [{ type: "mcp_tool", server: "sample", tool: "example" }] }] } : {}),
    },
  });
  writeFileSync(settings, "{PRIVATE_HOST_CONTENT}");
  await expect(run("--check", "--json")).rejects.toMatchObject({
    code: 1, stdout: "", stderr: "无法读取宿主 Hook 配置或诊断。\n",
  });
}, 15_000);
