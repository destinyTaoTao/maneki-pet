import { describe, expect, it } from "vitest";
import { summarizeResources } from "../../../scripts/summarize-windows-resources.mjs";

const header = '"ElapsedSeconds","Processes","TotalMiB","DesktopMiB","WebView2MiB","RuntimeMiB","RuntimeProcesses","CpuPercent"';
const roles = ',"WebView2BrowserMiB","WebView2GpuMiB","WebView2RendererMiB","WebView2OtherMiB"';
const row = (seconds, total = 300, runtime = 32, cpu = "", count = 1) =>
  [seconds, 9, total, 15, total - runtime - 15, runtime, count, cpu].map(v => v === "" ? "" : '"' + v + '"').join(",");
const csv = (...rows) => [header, ...rows, ""].join("\r\n");

describe("Windows 进程树长测", () => {
  it("Win32 短测兼容带读取失败计数的导出，缺读和非法计数均不能通过", () => {
    const sample = [
      header.replace('"DesktopMiB"', '"MissedReads","DesktopMiB"'),
      '"0","3","52","0","15.387","0","35.375","1",',
      '"2.012","3","52.1","0","15.387","0","35.475","1","0.073"',
    ].join("\r\n");
    expect(summarizeResources(sample, 2, 2, "native")).toMatchObject({
      complete: true, cpuComplete: true, samples: 2, total: { peak: 52.1 },
    });
    for (const count of ["1", "0.1", "", "-1"]) {
      const incomplete = sample.replace('"52.1","0"', '"52.1","' + count + '"');
      expect(() => summarizeResources(incomplete, 2, 2, "native")).toThrow();
    }
  });

  it("原生预览必须显式选择，不能把日用版丢失 WebView 或预览漏计 Runtime 当成达标", () => {
    const log = csv(row(0, 47), row(30, 47, 32, 0.1), row(45, 100, 85, 0.4));
    expect(summarizeResources(log, 45, 30).complete).toBe(false);
    expect(summarizeResources(log, 45, 30, "native")).toMatchObject({
      complete: true, cpuComplete: true, webView2: { peak: 0 }, desktop: { median: 15 }, atLeast100: 1,
      cpu: { valid: 2, mean: 0.25, weightedMean: 0.2, validSeconds: 45 },
    });
    expect(summarizeResources(csv(row(0, 47), row(30)), 30, 30, "native").complete).toBe(false);
    expect(summarizeResources(csv(row(0, 47), row(30, 15, 0, "", 0)), 30, 30, "native").complete).toBe(false);
    expect(() => summarizeResources(log, 45, 30, "other")).toThrow();
  });

  it("按实际采样时间统计，CPU 缺失不按零计，包含临界值和短尾段", () => {
    const log = csv(row(0), row(30.5, 301, 75, 0), row(60.6, 290, 76), row(75.5, 291, 31, 2));
    const report = summarizeResources("\ufeff" + log, 75, 30);
    expect(report).toMatchObject({
      complete: true, cpuComplete: false, samples: 4, elapsedSeconds: 75.5, missed: 0,
      cpu: { valid: 2, mean: 1 }, over300: 1, runtimeOver75: 1,
      total: { median: 295.5, p95: 301, peak: 301 }, runtime: { peak: 76 },
    });
    expect(report.gpu).toBeUndefined();
  });

  it("进程更替时可完整采到内存，但不能将未知的 CPU 统计为零", () => {
    const report = summarizeResources(csv(row(0, 47), row(2, 47)), 2, 2, "native");
    expect(report).toMatchObject({
      complete: true, cpuComplete: false,
      cpu: { valid: 0, validSeconds: 0, weightedMean: null },
    });
  });

  it("识别按小时的增长、额外管理进程和 WebView2 分项，小时边界不重复计入", () => {
    const rows = Array.from({ length: 121 }, (_, i) =>
      row(i * 30, i < 120 ? 290 : 325, 35, "", i === 22 ? 2 : 1) + ',"45","120","50","' + (i < 120 ? 25 : 60) + '"');
    const report = summarizeResources([header + roles, ...rows].join("\n"), 86400, 30);
    expect(report).toMatchObject({
      complete: false, extraRuntimeSamples: 1, cpu: { valid: 0, mean: null },
      gpu: { median: 120 }, renderer: { peak: 50 },
    });
    expect(report.hours.map(h => [h.samples, h.total.median])).toEqual([[120, 290], [1, 325]]);
  });

  it("中途跳过采样时段或缺少进程时，时长达到目标也不能算连续全树样本", () => {
    const gap = summarizeResources(csv(row(0), row(60.1), row(90.4)), 90, 30);
    expect(gap).toMatchObject({ complete: false, missed: 1, maxGapSeconds: 60.1 });
    const missing = summarizeResources(csv(row(0), row(30, 210, 0, "", 0)), 30, 30);
    expect(missing).toMatchObject({ complete: false, incompleteTreeSamples: 1 });
    expect(summarizeResources(csv(row(0), row(29.999)), 30, 30).complete).toBe(false);
  });

  it("短尾样本不能同时补上缺失的整周期采样点", () => {
    expect(summarizeResources(csv(row(0), row(30.5), row(75.5)), 75, 30)).toMatchObject({
      complete: false, missed: 1,
    });
    expect(summarizeResources(csv(row(0), row(29.9), row(30.5), row(75.5)), 75, 30).complete).toBe(false);
    expect(summarizeResources(csv(row(0), row(1.1)), 1, 30).complete).toBe(true);
  });

  it("标出全树峰值时的进程和未归类内存，不假定额外开销来自常驻进程", () => {
    const probe = row(30.5, 320, 30).replace('"320"', '"480"');
    const log = csv(row(0), probe, row(60, 305, 29));
    const report = summarizeResources(log, 60, 30);
    expect(report.peakSample).toEqual({
      elapsedSeconds: 30.5, processes: 9, totalMiB: 480, desktopMiB: 15,
      runtimeMiB: 30, webView2MiB: 275, otherMiB: 160,
    });
  });

  it("处理实际长测导出的 UTC 列和 24 小时末样本", () => {
    const log = ['"Utc",' + header, ...Array.from({ length: 2881 }, (_, i) =>
      '"' + new Date(i * 30000).toISOString() + '",' + row(30 * i))].join("\n");
    const report = summarizeResources(log);
    expect(report).toMatchObject({ complete: true, missed: 0, samples: 2881, elapsedSeconds: 86400 });
    expect(report.hours).toHaveLength(24);
    expect(report.hours.at(-1).samples).toBe(121);
  });

  it("墙上时间中断时不把跨休眠样本计为连续驻留", () => {
    const log = ['"Utc",' + header, '"2026-01-01T00:00:00.0000000Z",' + row(0),
      '"2026-01-01T01:02:03.0000000Z",' + row(30)].join("\n");
    expect(summarizeResources(log, 30, 30)).toMatchObject({ complete: false, wallClockGaps: 1 });
  });

  it.each([
    csv(), csv(row(0), row(30), row(30)), csv(row(0), row(60), row(30)), csv(row(5)),
    csv(row(0), '"30","9","291"'), csv(row(0, 290, 35, "NaN")), csv(row(0)).replace('"300"', '""'),
    csv(row(0)).replace("DesktopMiB", "RuntimeMiB"), csv(row(0)).replace("WebView2MiB", "Bogus"),
    csv(row(0)).replace('"253"', '"260"'),
  ])("拒绝不完整或无效的输入 %#", log => {
    expect(() => summarizeResources(log)).toThrow();
  });
});
