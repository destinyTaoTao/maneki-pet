import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { ServerResponse } from "node:http";
import { afterEach, describe, expect, it, vi } from "vitest";
import { clientCredential, revokeNamedClient, startRuntime } from "@maneki-pet/runtime";
import { createTransport } from "../src/transport.js";
import { createManekiClient, ManekiClientError } from "../src/index.js";

const cleanups: Array<() => Promise<void> | void> = [];

afterEach(async () => {
  while (cleanups.length) {
    await cleanups.pop()?.();
  }
});

describe("Maneki v2 unified SDK", () => {
  it("仅已授权的城市搜索接受地点列表，响应不含原始坐标", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-sdk-weather-"));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
    const runtime = await startRuntime({ configDir: dir, port: 0 });
    cleanups.push(() => runtime.stop());
    await clientCredential(dir, runtime.port, "assistant-client", "desktop-assistant", "desktop,assistant,settings,express,briefing", true);
    const assistant = createTransport({ tokenFile: join(dir, "assistant-client.json") });
    const request = vi.spyOn(globalThis, "fetch").mockResolvedValue(Response.json({
      results: [{id: 123, name: "测试", admin1: "北区", country:"中国", latitude: 30, longitude: 120}],
    }));
    try {
      await expect(assistant("POST", "/v1/assistant/weather/search", {name:"测试"})).resolves.toEqual([
        {id:123, name:"测试", region:"北区", country:"中国"},
      ]);
      await expect(assistant("POST", "/v1/assistant/weather/search", {name:"x"})).rejects.toMatchObject({status:400});
      expect(request).toHaveBeenCalledTimes(1);
    } finally { request.mockRestore(); }
  }, 15_000);

  it("配置读写与删除仍校验同一连接和桌面权限，不返回密钥", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-sdk-native-"));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
    const runtime = await startRuntime({ configDir: dir, port: 0 });
    cleanups.push(() => runtime.stop());
    const path = "/v1/usage/glm/config";
    await clientCredential(dir, runtime.port, "assistant-client", "desktop-assistant", "desktop,assistant,settings,express,briefing", true);
    await clientCredential(dir, runtime.port, "reader", "reader", "observe", true);
    const assistant = createTransport({ tokenFile: join(dir, "assistant-client.json") });
    const reader = createTransport({ tokenFile: join(dir, "reader.json") });
    const patch = { apiKey: "fixture-only" };
    await expect(reader("PUT", path, patch)).rejects.toMatchObject({ status: 403 });
    const result = await assistant("PUT", path, patch);
    expect(result).toMatchObject({ config: { configured: true } });
    expect(JSON.stringify(result)).not.toContain(patch.apiKey);
    await expect(reader("DELETE", path)).rejects.toMatchObject({ status: 403 });
    await expect(assistant("DELETE", path)).resolves.toMatchObject({ config: { configured: false } });
  });

  it("单个凭证按 scope 完成跨宿主观察、表达、简报、提醒与撤销隔离", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-sdk-v2-"));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));

    const runtime = await startRuntime({
      configDir: dir,
      port: 0,
      notifier: { notify: async () => ({ status: "accepted" }) },
    });
    cleanups.push(() => runtime.stop());

    await clientCredential(dir, runtime.port, "clients/full-agent", "full-agent", "observe,express,briefing,remind", true);
    const tokenFile = join(dir, "clients", "full-agent.json");
    const client = createManekiClient({ tokenFile });

    const id = await client.identity();
    expect(id.name).toBe("full-agent");
    expect(id.scopes).toEqual(["observe", "express", "briefing", "remind"]);

    // 上报多个不同宿主的会话状态
    await client.reportSession({
      host: "claude-code",
      sessionId: "claude-1",
      projectName: "maneki-pet",
      phase: "waiting_input",
      summary: "等待确认执行 pnpm test",
    });
    await client.reportSession({
      host: "codex",
      sessionId: "codex-1",
      projectName: "api-server",
      phase: "working",
      summary: "正在重构路由",
    });

    // 简报应同时看到 Claude 等待和 Codex 活跃计数
    const briefing = await client.getBriefing();
    expect(briefing.waiting).toHaveLength(1);
    expect(briefing.waiting[0]?.host).toBe("claude-code");
    expect(briefing.waiting[0]?.projectName).toBe("maneki-pet");
    expect(briefing.waiting[0]?.summary).toBe("等待确认执行 pnpm test");
    expect(briefing.activeCount).toBe(1);

    // 外部表达：状态、气泡与动作
    expect(await client.getState()).toBe("waiting_input");
    const sayEvents: Array<Record<string, unknown>> = [];
    const playEvents: Array<Record<string, unknown>> = [];
    const unsub = runtime.feed.subscribe((evt) => {
      if (evt.kind === "expression.say") sayEvents.push(evt.payload);
      if (evt.kind === "expression.play") playEvents.push(evt.payload);
    });
    cleanups.push(unsub);

    const say = await client.say("测试全部通过啦！", { ttlMs: 4000 });
    expect(say.accepted).toBe(true);
    expect(sayEvents[0]?.text).toBe("测试全部通过啦！");

    const play = await client.play("wave");
    expect(play).toEqual({ accepted: true, action: "wave" });
    expect(playEvents[0]?.action).toBe("wave");

    // 提醒创建、查询、改期、取消全闭环
    const created = await client.createReminder({ requestId: "req-1", afterSeconds: 1800, message: "喝水休息" });
    expect(created.reminderId).toBeTruthy();
    const list = await client.listReminders();
    expect(list.reminders).toHaveLength(1);
    const rescheduled = await client.rescheduleReminder({
      requestId: "req-2",
      reminderId: created.reminderId,
      version: list.reminders[0]!.version,
      afterSeconds: 3600,
    });
    expect(rescheduled.version).toBe(list.reminders[0]!.version + 1);
    const cancelled = await client.cancelReminder({
      requestId: "req-3",
      reminderId: created.reminderId,
      version: rescheduled.version,
    });
    expect(cancelled.cancelled).toBe(true);

    // 撤销后立刻失效且清理其观察来源
    await revokeNamedClient(dir, runtime.port, "full-agent");
    await expect(client.getBriefing()).rejects.toBeInstanceOf(ManekiClientError);
    expect(runtime.observations.snapshot()).toHaveLength(0);
  });

  it("按本次健康检查选择是否发送 PID，旧版能保留父目录和 SessionEnd 终态", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-sdk-compat-"));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));
    const runtime = await startRuntime({ configDir: dir, port: 0 });
    cleanups.push(() => runtime.stop());
    await clientCredential(dir, runtime.port, "clients/observer", "observer", "observe", true);
    const client = createManekiClient({ tokenFile: join(dir, "clients", "observer.json") });
    const report = vi.spyOn(runtime.observations, "reportEvent");
    const original = ServerResponse.prototype.setHeader;
    let advertise = true;
    // 仅模拟旧版本没有能力响应头，仍用真实连接与逐次身份验证。
    const header = vi.spyOn(ServerResponse.prototype, "setHeader").mockImplementation(function (
      this: ServerResponse, name, value,
    ) {
      if (name.toLowerCase() === "x-maneki-focus-hint" && !advertise) return this;
      return original.call(this, name, value);
    });
    try {
      const event = { host: "codex", projectName: "repo", projectParent: "one", focusHint: { pid: 987 } } as const;
      const live = await client.reportSession({ ...event, sessionId: "live", phase: "working" });
      expect(live).not.toHaveProperty("focusHint");
      expect(report.mock.calls[0]?.[1]).toMatchObject(event);
      advertise = false;
      await client.reportSession({ ...event, sessionId: "old", phase: "completed" });
      const ended = await client.reportSession({ ...event, sessionId: "old", phase: "cancelled", eventKind: "session_ended" });
      expect(ended).toMatchObject({ phase: "completed", projectParent: "one" });
      expect(report.mock.calls[1]?.[1]).not.toHaveProperty("focusHint");
      expect(report.mock.calls[2]?.[1]).not.toHaveProperty("focusHint");
      expect(report.mock.calls[2]?.[1]).toMatchObject({ eventKind: "session_ended", projectParent: "one" });
      advertise = true;
      await client.reportSession({ ...event, sessionId: "new", phase: "working" });
      expect(report.mock.calls[3]?.[1]).toMatchObject(event);
      expect(report).toHaveBeenCalledTimes(4);
    } finally { header.mockRestore(); }
  });

  it("未授权的 scope 明确返回 403", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-sdk-scope-"));
    cleanups.push(() => rmSync(dir, { recursive: true, force: true }));

    const runtime = await startRuntime({
      configDir: dir,
      port: 0,
      notifier: { notify: async () => ({ status: "accepted" }) },
    });
    cleanups.push(() => runtime.stop());

    await clientCredential(dir, runtime.port, "clients/watchdog-only", "watchdog-only", "observe", true);
    const client = createManekiClient({ tokenFile: join(dir, "clients", "watchdog-only.json") });

    await client.reportSession({ host: "zcode", sessionId: "z-1", projectName: "demo", phase: "working" });
    await expect(client.say("越权说话")).rejects.toThrow(/express scope required/);
    await expect(client.getBriefing()).rejects.toThrow(/briefing scope required/);
    await expect(client.listReminders()).rejects.toThrow(/remind scope required/);
  });
});
