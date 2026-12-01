import assert from "node:assert/strict";
import { once } from "node:events";
import { randomUUID } from "node:crypto";
import { runProbe, send } from "./dsh-tool-probe.mjs";

export const inject = ["tools", "agents", "agentLoop", "userQuestions"];

export function apply(ctx) {
  return runProbe(ctx, async (_ctx, _revoked, signal) => {
    const sessionId = "dsh-desktop-" + randomUUID();
    const { agent } = await ctx.agents.create({
      sessionId, meta: { cwd: process.cwd() }, agentOptions: { provider: "fixture", model: "fixture" },
    });
    const deadline = AbortSignal.any([signal, AbortSignal.timeout(45000)]);
    async function rendezvous(type, reply) {
      const response = once(process, "message", { signal: deadline });
      await send({ type, sessionId });
      assert.equal((await response)[0], reply);
    }
    ctx.on("user-questions/request", async () => {
      await rendezvous("question", "answer");
      return { answers: [{ id: "fixture-q", selected: [], custom: "继续" }] };
    });
    await rendezvous("ready", "ask");
    const log = { turn: 0, step: 0 };
    agent.session.append("turn/start", { turn: 0 });
    agent.session.append("step/start", log);
    const batch = await ctx.tools.execute({
      agent, log, signal: deadline,
      calls: [{ type: "tool-call", id: "desktop-question", name: "ask_user_question",
        arguments: JSON.stringify({ questions: [{ id: "fixture-q", question: "继续本次隔离验收？" }] }) }],
    });
    assert.equal(batch.results[0].result.isError, false);
    agent.session.append("step/end", log);
    agent.session.append("turn/end", { turn: 0, reason: { kind: "completed" } });
    // 保持宿主在线，确保看板清除等待来自回答和结束事件。
    await rendezvous("completed", "finish");
    return { sessionId };
  });
}
