import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { StartedRuntime } from "../src/index.js";
import { startFetchCompatibleRuntime } from "./fetch-compatible-runtime.js";

const runtimes: StartedRuntime[] = [];
const dirs: string[] = [];

afterEach(async () => {
  for (const rt of runtimes.splice(0)) await rt.stop();
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

async function makeRuntime() {
  const dir = mkdtempSync(join(tmpdir(), "maneki-v2-rem-"));
  dirs.push(dir);
  const rt = await startFetchCompatibleRuntime({
    configDir: dir,
    notifier: { notify: async () => ({ status: "accepted" }) },
  });
  runtimes.push(rt);
  return { rt, base: `http://127.0.0.1:${rt.port}` };
}

describe("Maneki v2 提醒、重复调度与确定性快捷指令", () => {
  it("活动提醒独立计数，历史不阻塞创建，满员时发送中占用名额且失败重试不能绕过上限", async () => {
    const { rt } = await makeRuntime();
    const db = rt.store.assistantStore();
    const now = Date.now();
    const seed = (id: string, status: "accepted" | "failed" | "cancelled" | "sending" | "pending", remindAt: number) =>
      db.saveReminder({ id, status, remindAt, message: id, timeZone: "Asia/Shanghai", version: 1, todoId: null,
        code: null, attempts: status === "pending" ? 0 : 1 });
    db.transaction(() => {
      seed("failed", "failed", now - 500);
      for (let i = 1; i <= 200; i++) seed("history-" + i, i % 2 ? "accepted" : "cancelled", now - i);
    });
    const create = { requestId: "first", message: "新提醒", afterSeconds: 3600 };
    const receipt = rt.assistant.createAgentReminder("agent", create);
    expect(rt.assistant.listAgentReminders("agent").reminders).toMatchObject([{ reminderId: receipt.reminderId }]);
    db.transaction(() => {
      for (let i = 1; i <= 198; i++) seed("active-" + i, "pending", now + 60_000);
      seed("sending", "sending", now);
    });
    const snapshot = rt.assistant.snapshot().reminders;
    expect(snapshot).toHaveLength(400);
    expect(snapshot.filter(r => r.status === "pending" || r.status === "sending")).toHaveLength(200);
    expect(snapshot.some(r => r.id === "failed")).toBe(false);
    expect(rt.assistant.createAgentReminder("agent", create)).toEqual(receipt);
    expect(() => rt.assistant.createAgentReminder("agent", { ...create, requestId: "second" })).toThrow("reminder_limit");
    const retry = { requestId: "retry", action: "reminder.retry", id: "failed", version: 1 };
    expect(() => rt.assistant.mutation("desktop", retry)).toThrow("reminder_limit");
    db.finishDelivery("sending", "accepted", null);
    expect(rt.assistant.mutation("desktop", retry)).toEqual({ reminderId: "failed", retried: true });
    expect(rt.assistant.mutation("desktop", retry)).toEqual({ reminderId: "failed", retried: true });
    expect(db.reminder("failed")).toMatchObject({ version: 2, status: "pending" });
  });

  // 下面两项包括独立 Runtime 冷启动、SQLite 落盘和连续回环调用。只为整场集成测试留出余量。
  it("无 LLM 确定性快捷指令可创建待办/提醒并查询跨宿主会话进度", { timeout: 15_000 }, async () => {
    const { rt, base } = await makeRuntime();
    const call = (path: string, body?: unknown) =>
      fetch(`${base}/v1/assistant${path}`, {
        method: body === undefined ? "GET" : "POST",
        headers: { authorization: `Bearer ${rt.rootToken}`, "content-type": "application/json" },
        ...(body === undefined ? {} : { body: JSON.stringify(body) }),
      });

    const todoReply = await (await call("/chat", { requestId: "q1", text: "待办：整理发布清单" })).json() as { reply: { text: string } };
    expect(todoReply.reply.text).toContain("整理发布清单");

    const remReply = await (await call("/chat", { requestId: "q2", text: "半小时后提醒我休息" })).json() as { reply: { text: string } };
    expect(remReply.reply.text).toContain("已安排提醒");

    rt.observations.reportEvent("root", {
      host: "codex",
      sessionId: "cx-1",
      projectName: "maneki-pet",
      phase: "waiting_input",
      summary: "等待确认 PR",
    });
    const progress = await (await call("/chat", { requestId: "q3", text: "哪个会话在等我" })).json() as { reply: { text: string } };
    expect(progress.reply.text).toContain("Codex");
    expect(progress.reply.text).toContain("maneki-pet");
  });

  it("remind scope 按客户端隔离管理单次与重复（每日/工作日/指定星期）提醒及改期", { timeout: 15_000 }, async () => {
    const { rt, base } = await makeRuntime();
    const pair = async (name: string) => {
      const res = await fetch(`${base}/v1/pair`, {
        method: "POST",
        headers: { authorization: `Bearer ${rt.rootToken}`, "content-type": "application/json" },
        body: JSON.stringify({ name, scopes: "remind" }),
      });
      return (await res.json()) as { clientId: string; token: string };
    };
    const botA = await pair("bot-a");
    const botB = await pair("bot-b");

    const post = (token: string, path: string, body: unknown) =>
      fetch(`${base}${path}`, {
        method: "POST",
        headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
        body: JSON.stringify(body),
      });

    // botA 创建单次提醒，botB 看不见也删不掉
    const created = await (await post(botA.token, "/v1/reminders", { requestId: "r1", afterSeconds: 1800, message: "喝水" })).json() as { reminderId: string };
    const listB = await (await fetch(`${base}/v1/reminders/pending`, { headers: { authorization: `Bearer ${botB.token}` } })).json() as { reminders: unknown[] };
    expect(listB.reminders).toHaveLength(0);
    expect((await post(botB.token, "/v1/reminders/cancel", { requestId: "c1", reminderId: created.reminderId, version: 1 })).status).toBe(404);

    // 幂等重放返回原回执，改参数冲突返回 409
    const replay = await (await post(botA.token, "/v1/reminders", { requestId: "r1", afterSeconds: 1800, message: "喝水" })).json() as { reminderId: string };
    expect(replay.reminderId).toBe(created.reminderId);
    expect((await post(botA.token, "/v1/reminders", { requestId: "r1", afterSeconds: 900, message: "喝水" })).status).toBe(409);

    // 指定星期创建、换星期与取消
    const weekly = await (
      await post(botA.token, "/v1/recurring-reminders/weekly", {
        requestId: "w1",
        localTime: "09:00",
        daysOfWeek: [1, 3, 5],
        message: "站起来活动",
      })
    ).json() as { seriesId: string };
    const targets = await (
      await fetch(`${base}/v1/recurring-reminders/weekly/reschedule/targets`, { headers: { authorization: `Bearer ${botA.token}` } })
    ).json() as { reminders: Array<{ seriesId: string; version: number; daysOfWeek: number[] }> };
    expect(targets.reminders[0]?.daysOfWeek).toEqual([1, 3, 5]);

    const changed = await (
      await post(botA.token, "/v1/recurring-reminders/weekly/reschedule", {
        requestId: "w2",
        seriesId: weekly.seriesId,
        version: targets.reminders[0]!.version,
        localTime: "10:00",
        daysOfWeek: [2, 4],
      })
    ).json() as { daysOfWeek: number[]; localTime: string };
    expect(changed.daysOfWeek).toEqual([2, 4]);
    expect(changed.localTime).toBe("10:00");

    const cancelWeekly = await post(botA.token, "/v1/recurring-reminders/weekly/cancel", {
      requestId: "w3",
      seriesId: weekly.seriesId,
    });
    expect(cancelWeekly.status).toBe(200);
  });
});
