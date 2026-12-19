import { describe, expect, it, vi } from "vitest";
import { ManekiClientError } from "@maneki-pet/sdk";
import { detectFocusHint, reportHookSession } from "../src/hooks.js";

describe("detectFocusHint and reportHookSession compatibility", () => {
  it("从环境变量与父 PID 识别 IDE 与终端类型，不泄露路径", () => {
    expect(detectFocusHint("cursor", {}, 4200)).toEqual({ pid: 4200, app: "cursor" });
    expect(detectFocusHint("claude-code", { TERM_PROGRAM: "vscode" }, 1200)).toEqual({
      pid: 1200,
      app: "vscode",
    });
    expect(detectFocusHint("claude-code", { CURSOR_TRACE_ID: "abc", TERM_PROGRAM: "vscode" }, 1300)).toEqual({
      pid: 1300,
      app: "cursor",
    });
    expect(detectFocusHint("gemini-cli", { WT_SESSION: "guid" }, 2200)).toEqual({
      pid: 2200,
      app: "windows-terminal",
    });
    expect(detectFocusHint("copilot-cli", { COMSPEC: "C:\\Windows\\System32\\cmd.exe" }, 3300)).toEqual({
      pid: 3300,
      app: "terminal",
    });
    expect(detectFocusHint("custom", {}, 0)).toBeUndefined();
  });

  it("旧 Runtime 拒绝 focusHint 返回 400 时自动剥离扩展字段重试一次", async () => {
    const calls: unknown[] = [];
    const client = {
      reportSession: vi.fn(async (event: unknown) => {
        calls.push(event);
        if (calls.length === 1) {
          throw new ManekiClientError("observation_report_invalid", 400);
        }
        return {} as never;
      }),
    };
    await reportHookSession(
      client,
      {
        host: "claude-code",
        sessionId: "s-1",
        projectName: "maneki-pet",
        phase: "waiting_input",
      },
      "C:\\example\\maneki-pet",
      undefined,
      { pid: 9999, app: "windows-terminal" },
    );
    expect(calls).toHaveLength(2);
    expect(calls[0]).toMatchObject({
      projectParent: "example",
      focusHint: { pid: 9999, app: "windows-terminal" },
    });
    expect(calls[1]).not.toHaveProperty("focusHint");
    expect(calls[1]).not.toHaveProperty("projectParent");
  });
});
