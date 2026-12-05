import type { CodexUsageWindow } from "@maneki-pet/core";
import { describe, expect, it, vi } from "vitest";
import { CodexUsage, parseCodexUsage, readCodexUsageFromProcess } from "../src/codex-usage.js";

const window: CodexUsageWindow = { durationMinutes: 300, usedPercent: 68, resetsAt: 1_750_000_000_000 };
const payload = { usedPercent: 68, windowDurationMins: 300, resetsAt: 1_750_000_000 };

describe("Codex 额度的读取和缓存", () => {
  it("优先使用 Codex 主档位，保留缺少可选字段的窗口且忽略无效值", () => {
    expect(parseCodexUsage({
      rateLimits: { primary: { usedPercent: 32 } },
      rateLimitsByLimitId: {
        other: { primary: { usedPercent: 90 } },
        codex: { primary: payload, secondary: { usedPercent: 0, windowDurationMins: -1, resetsAt: 1e12 * 10 } },
      },
    })).toEqual([window, { durationMinutes: null, usedPercent: 0, resetsAt: null }]);
    expect(parseCodexUsage({ rateLimits: { primary: payload } })).toEqual([window]);
    expect(parseCodexUsage({ rateLimits: { limitId: "other", primary: payload } })).toEqual([]);
    expect(parseCodexUsage({ rateLimits: { primary: { usedPercent: 101 }, secondary: { usedPercent: "5" } } })).toEqual([]);
  });

  it("合并并发刷新、限制查询频率，暂时失败时保留旧结果", async () => {
    let epoch = 0;
    const read = vi.fn().mockResolvedValueOnce([window]).mockRejectedValueOnce(new Error("RPC unavailable"));
    const usage = new CodexUsage(read, () => epoch);
    expect(usage.current()).toEqual({ status: "idle", snapshot: null });
    const first = usage.refresh();
    expect(usage.refresh()).toBe(first);
    const ready = await first;
    expect(ready).toEqual({ status: "ready", snapshot: { observedAt: expect.any(Number), windows: [window] } });
    expect(usage.current()).toBe(ready);
    epoch = 29_999;
    expect(await usage.refresh()).toBe(ready);
    expect(read).toHaveBeenCalledTimes(1);
    epoch = 30_000;
    expect(await usage.refresh()).toEqual({ status: "unavailable", snapshot: ready.snapshot });
    expect(read).toHaveBeenCalledTimes(2);
  });

  it("完成 stdio 握手后只发送订阅查询并读取分段响应", async () => {
    const fakeCodex = `
      const lines = require('node:readline').createInterface({ input: process.stdin });
      let stage = 0;
      lines.on('line', line => {
        const request = JSON.parse(line);
        if (stage === 0 && request.method === 'initialize' && request.params.clientInfo.name === 'maneki') {
          process.stdout.write(JSON.stringify({ id: request.id, result: {} }) + '\\n');
        } else if (stage === 1 && request.method === 'initialized' && !('id' in request)) {
          process.stdout.write(JSON.stringify({ method: 'irrelevant/notification' }) + '\\n');
        } else if (stage === 2 && request.method === 'account/rateLimits/read') {
          const response = JSON.stringify({ id: request.id, result: { rateLimits: { primary: ${JSON.stringify(payload)} } } });
          process.stdout.write(response.slice(0, 13));
          setTimeout(() => process.stdout.write(response.slice(13) + '\\n'), 10);
        } else {
          process.exit(9);
        }
        stage++;
      });`;
    await expect(readCodexUsageFromProcess(process.execPath, ["-e", fakeCodex], new AbortController().signal))
      .resolves.toEqual([window]);
  });

  it("拒绝超限输出并中止不响应的子进程", async () => {
    const signal = new AbortController().signal;
    const oversized = "process.stdout.write('x'.repeat(150000)); setInterval(() => {}, 1000);";
    await expect(readCodexUsageFromProcess(process.execPath, ["-e", oversized], signal)).resolves.toEqual([]);
    const hangs = "setInterval(() => {}, 1000);";
    await expect(readCodexUsageFromProcess(process.execPath, ["-e", hangs], signal, 100)).resolves.toEqual([]);
    const abort = new AbortController();
    const pending = readCodexUsageFromProcess(process.execPath, ["-e", hangs], abort.signal);
    abort.abort();
    await expect(pending).resolves.toEqual([]);
  });
});
