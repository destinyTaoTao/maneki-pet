import { fork } from "node:child_process";
import { once } from "node:events";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { DatabaseSync } from "node:sqlite";
import { expect, it, vi } from "vitest";
import { startRuntime, type StartedRuntime } from "../src/runtime.js";

it("认领后进程中断，重启沿用原批次；受理记账后再次重启不重投", async () => {
  const dir = mkdtempSync(join(tmpdir(), "maneki-reminder-crash-"));
  const worker = fork(join(import.meta.dirname, "fixtures/reminder-interrupted.mjs"), [dir], {
    stdio: ["ignore", "ignore", "inherit", "ipc"], windowsHide: true,
  });
  const exited = once(worker, "exit");
  let runtime: StartedRuntime | undefined;
  const notify = vi.fn(async (_input: { id: string; title: string; body: string }) => ({ status: "accepted" as const }));
  try {
    const [message] = await Promise.race([
      once(worker, "message", { signal: AbortSignal.timeout(10000) }),
      exited.then(([code]) => { throw new Error(`fixture exited before delivery: ${code}`); }),
    ]);
    const { receipt, delivery } = message;
    expect(delivery.body).toContain("重启后投递");
    expect(worker.kill("SIGKILL")).toBe(true);
    await exited;

    const db = new DatabaseSync(join(dir, "runtime.db"), { readOnly: true });
    try {
      expect(db.prepare("PRAGMA integrity_check").get()).toMatchObject({ integrity_check: "ok" });
      expect(db.prepare("SELECT status, attempts, delivery_id FROM assistant_reminders WHERE id=?").get(receipt.reminderId))
        .toMatchObject({ status: "sending", attempts: 1, delivery_id: delivery.id });
    } finally { db.close(); }

    runtime = await startRuntime({ configDir: dir, port: 0, notifier: { notify } });
    const recovered = runtime.store.assistantStore();
    await vi.waitFor(() => expect(recovered.reminder(receipt.reminderId)).toMatchObject({ status: "accepted", attempts: 2 }));
    expect(notify.mock.calls.map(([input]) => input)).toEqual([delivery]);
    await runtime.stop();
    runtime = undefined;

    runtime = await startRuntime({ configDir: dir, port: 0, notifier: { notify } });
    expect(runtime.assistant.createAgentReminder("crash-fixture", {
      requestId: "interrupted", afterSeconds: 1, message: "重启后投递",
    })).toEqual(receipt);
    const fresh = runtime.assistant.createAgentReminder("crash-fixture", {
      requestId: "fresh", afterSeconds: 1, message: "另一条提醒",
    });
    const store = runtime.store.assistantStore();
    await vi.waitFor(() => expect(store.reminder(String(fresh.reminderId))).toMatchObject({ status: "accepted", attempts: 1 }), { timeout: 5000 });
    expect(store.reminder(receipt.reminderId)).toMatchObject({ status: "accepted", attempts: 2 });
    expect(notify).toHaveBeenCalledTimes(2);
    expect(notify.mock.calls[1]![0].id).not.toBe(delivery.id);
    expect(notify.mock.calls[1]![0].body).toContain("另一条提醒");
  } finally {
    if (worker.exitCode === null && worker.signalCode === null) worker.kill("SIGKILL");
    await exited;
    try { await runtime?.stop(); }
    finally { rmSync(dir, { recursive: true, force: true }); }
  }
}, 20000);
