import { describe, expect, it, vi } from "vitest";
import { performance } from "node:perf_hooks";
import {
  AntigravityUsage,
  parseAntigravityUsagePayload,
  parseAntigravityUsageText,
  readAntigravityUsageFromBinary,
  runAgyCommand,
} from "../src/antigravity-usage.js";

describe("Antigravity 订阅额度读取与解析", () => {
  it("旧版回退仅使用剩余时间，超时即使有完整的部分输出也不计成成功", async () => {
    const budgets: number[] = [];
    const clock = vi.spyOn(performance, "now").mockReturnValue(100);
    try {
      const result = await readAntigravityUsageFromBinary("agy.exe", new AbortController().signal, 12_000,
        async (_bin, args, _signal, timeout) => {
          budgets.push(timeout!);
          if (args[0] === "usage") {
            clock.mockReturnValue(9_100);
            return { stdout: "", stderr: "unknown command", exitCode: 2, authRequired: false, timedOut: false };
          }
          const stdout = JSON.stringify({ groups: [{ id: "gemini", buckets: [{ id: "gemini-5h", remaining_fraction: 0.4 }] }] });
          return { stdout, stderr: "", exitCode: null, authRequired: false, timedOut: true };
        });
      expect(budgets).toEqual([12_000, 3_000]);
      expect(result).toEqual({ windows: [], reason: "network_error" });
    } finally { clock.mockRestore(); }
  });

  it("解析标准 command.data.groups 多池额度，把未启动纪元时间归一为 null", () => {
    const parsed = parseAntigravityUsagePayload({
      command: {
        data: {
          plan: "Google AI Pro",
          groups: [
            {
              name: "Gemini",
              buckets: [
                { id: "gemini-5h", remaining_fraction: 0.725, reset_time: "2026-12-20T15:00:00Z" },
                { id: "gemini-weekly", remaining_fraction: 1.0, reset_time: "1970-01-01T00:00:00Z" },
              ],
            },
            {
              name: "Third-Party Models",
              buckets: [
                { id: "3p-5h", remaining_fraction: 0.08, reset_time: "2026-12-20T16:30:00Z" },
              ],
            },
          ],
        },
      },
    });
    expect(parsed).toEqual({
      plan: "Google AI Pro",
      sourceTag: "agy CLI",
      windows: [
        {
          durationMinutes: 300,
          usedPercent: 27.5,
          resetsAt: Date.parse("2026-12-20T15:00:00Z"),
          label: "Gemini · 5 小时",
        },
        {
          durationMinutes: 10_080,
          usedPercent: 0,
          resetsAt: null,
          label: "Gemini · 每周",
        },
        {
          durationMinutes: 300,
          usedPercent: 92,
          resetsAt: Date.parse("2026-12-20T16:30:00Z"),
          label: "第三方模型 · 5 小时",
        },
      ],
    });
  });

  it("相同显示名、时长和重置点下按原始组和桶去重，保留最低余量的模型池", () => {
    const base = { id: "weekly", remaining_fraction: 0.6 };
    const parsed = parseAntigravityUsagePayload({ groups: [
      { id: "g1", name: "Gemini", buckets: [base, base] },
      { id: "g2", name: "Gemini", buckets: [
        { ...base, remaining_fraction: 0.08 },
        { ...base, id: "secondary-weekly", remaining_fraction: 0.32 },
      ] },
      { id: "g1", name: "Gemini", buckets: [base] },
    ] });
    expect(parsed.windows).toEqual([
      { durationMinutes: 10_080, usedPercent: 40, resetsAt: null, label: "Gemini · 每周" },
      { durationMinutes: 10_080, usedPercent: 92, resetsAt: null, label: "Gemini (2) · 每周" },
      { durationMinutes: 10_080, usedPercent: 68, resetsAt: null, label: "Gemini (3) · 每周" },
    ]);
  });

  it("同名前缀超过展示上限时也保留独立窗口，不把额外标识放进显示名", () => {
    const prefix = "gemini-" + "x".repeat(48);
    const parsed = parseAntigravityUsagePayload({ buckets: ["A", "B", "A"].map((id, i) => ({
      id: prefix + id, durationMinutes: 300, usedPercent: i === 1 ? 96 : 17, reset_time: 1_950_000_000,
    })) });
    expect(parsed.windows.map(w => [w.label, w.usedPercent])).toEqual([
      ["Gemini · 5 小时", 17], ["Gemini (2) · 5 小时", 96],
    ]);
  });

  it("兼容 NDJSON 流式输出并忽略无效 JSON 行", () => {
    const raw = [
      "loading quota...",
      JSON.stringify({ event: "progress" }),
      JSON.stringify({
        groups: [{ id: "gemini", buckets: [{ id: "gemini-5h", remaining_fraction: 0.5, reset_time: "2026-12-20T18:00:00Z" }] }],
      }),
    ].join("\n");
    const parsed = parseAntigravityUsageText(raw);
    expect(parsed.windows).toHaveLength(1);
    expect(parsed.windows[0]).toMatchObject({ durationMinutes: 300, usedPercent: 50, label: "Gemini · 5 小时" });
  });

  it("检测到 OAuth 登录提示时立即终止子进程，不阻塞等待超时", async () => {
    const fakeAuth = `
      process.stdout.write("Authentication required. Please visit the URL to log in:\\nhttps://accounts.google.com/o/oauth2/auth\\n");
      setInterval(() => {}, 5000);
    `;
    const started = Date.now();
    const res = await runAgyCommand(process.execPath, ["-e", fakeAuth], new AbortController().signal, 5_000);
    expect(res.authRequired).toBe(true);
    expect(res.timedOut).toBe(false);
    expect(Date.now() - started).toBeLessThan(2_000);
  });

  it("优先执行 usage --json，旧版 CLI 报未知子命令时回退 -p /usage --output-format json", async () => {
    const calls: string[][] = [];
    const res = await readAntigravityUsageFromBinary("agy.exe", new AbortController().signal, 3_000, async (_bin, args) => {
      calls.push(args);
      if (args[0] === "usage") {
        return { stdout: "", stderr: "unknown command usage", exitCode: 2, authRequired: false, timedOut: false };
      }
      return {
        stdout: JSON.stringify({
          command: { data: { groups: [{ name: "Gemini", buckets: [{ id: "gemini-5h", remaining_fraction: 0.4, reset_time: "2026-12-20T19:00:00Z" }] }] } },
        }),
        stderr: "",
        exitCode: 0,
        authRequired: false,
        timedOut: false,
      };
    });
    expect(calls).toEqual([["usage", "--json"], ["-p", "/usage", "--output-format", "json"]]);
    expect(res.windows[0]).toMatchObject({ usedPercent: 60, durationMinutes: 300, label: "Gemini · 5 小时" });
  });

  it("合并并发刷新、遵守 30 秒节流并在失败时保留上次有效快照", async () => {
    let epoch = 0;
    const read = vi.fn()
      .mockResolvedValueOnce({
        plan: "Google AI Pro",
        sourceTag: "agy CLI",
        windows: [{ durationMinutes: 300, usedPercent: 40, resetsAt: 1_900_000_000_000, label: "Gemini · 5 小时" }],
      })
      .mockResolvedValueOnce({ windows: [], reason: "auth_required" });
    const usage = new AntigravityUsage(read, () => epoch);
    const first = usage.refresh();
    expect(usage.refresh()).toBe(first);
    const ready = await first;
    expect(ready.status).toBe("ready");
    expect(ready.plan).toBe("Google AI Pro");
    epoch = 29_999;
    expect(await usage.refresh()).toBe(ready);
    expect(read).toHaveBeenCalledTimes(1);
    epoch = 30_000;
    const failed = await usage.refresh();
    expect(failed.status).toBe("unavailable");
    expect(failed.reason).toBe("auth_required");
    expect(failed.snapshot).toEqual(ready.snapshot);
  });
});
