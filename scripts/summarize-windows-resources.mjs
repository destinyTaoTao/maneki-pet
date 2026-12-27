import { readFileSync } from "node:fs";
import { pathToFileURL } from "node:url";

const columns = ["ElapsedSeconds", "Processes", "TotalMiB", "DesktopMiB", "WebView2MiB", "RuntimeMiB", "RuntimeProcesses", "CpuPercent"];
const roles = ["WebView2BrowserMiB", "WebView2GpuMiB", "WebView2RendererMiB", "WebView2OtherMiB"];
const round = value => Math.round(value * 1000) / 1000;

// 只接受采样器的数值列及可选的 UTC 时间。错误不回显文件正文。
function parseSamples(csv) {
  const lines = csv.replace(/^\uFEFF/, "").trimEnd().split(/\r?\n/);
  const header = lines.shift().split(",").map(v => v.replace(/^"([^"]+)"$/, "$1"));
  const required = [...columns];
  if (header.some(k => roles.includes(k))) required.push(...roles);
  if (header.includes("MissedReads")) required.push("MissedReads");
  if (!lines.length || !required.every(k => header.includes(k)) ||
      header.length !== new Set(header).size || header.some(k => k !== "Utc" && !required.includes(k))) {
    throw new Error("缺少采样数据或列名不匹配");
  }
  let previous;
  return lines.map((line, index) => {
    const fields = line.split(",");
    const row = {};
    const invalid = () => { throw new Error("第 " + (index + 2) + " 行采样无效"); };
    if (fields.length !== header.length) invalid();
    for (const [i, key] of header.entries()) {
      const value = fields[i].replace(/^"([^"]*)"$/, "$1");
      if (key === "Utc") {
        row.Utc = Date.parse(value);
        if (!value.endsWith("Z") || !Number.isFinite(row.Utc)) invalid();
        continue;
      }
      if (!value && key === "CpuPercent") continue;
      // Win32 与连续驻留共用采样器。历史 CSV 没有这一列，新数据必须全程无缺读。
      if (key === "MissedReads" && value !== "0") invalid();
      if (!/^\d+(?:\.\d+)?$/.test(value) || !Number.isFinite(Number(value))) invalid();
      row[key] = Number(value);
    }
    if (previous ? previous.ElapsedSeconds >= row.ElapsedSeconds : row.ElapsedSeconds !== 0) invalid();
    // 全树还可能包括瞬时 CLI 子进程。分项只应小于等于总量，允许 3 位小数舍入。
    if (!Number.isSafeInteger(row.Processes) || !Number.isSafeInteger(row.RuntimeProcesses) ||
        row.RuntimeProcesses >= row.Processes || row.CpuPercent > 100 ||
        row.DesktopMiB + row.RuntimeMiB + row.WebView2MiB > row.TotalMiB + .003 ||
        (row.WebView2GpuMiB !== undefined && Math.abs(roles.reduce((s, k) => s + row[k], 0) - row.WebView2MiB) > .003)) invalid();
    previous = row;
    return row;
  });
}

function stats(rows, key) {
  const values = rows.map(r => r[key]).sort((a, b) => a - b);
  const n = values.length;
  return {
    median: round((values[Math.floor((n - 1) / 2)] + values[Math.floor(n / 2)]) / 2),
    p95: values[Math.ceil(n * .95) - 1],
    peak: values.at(-1),
  };
}

function metrics(rows) {
  const cpu = rows.map(r => r.CpuPercent).filter(Number.isFinite);
  // 首次采样、进程更替等情况下没有有效的差分，不把空档当作 0%。
  const validSeconds = rows.reduce((t, r) => t + r.cpuSeconds, 0);
  const weighted = rows.reduce((sum, r) => sum + (r.CpuPercent ?? 0) * r.cpuSeconds, 0);
  return {
    samples: rows.length, total: stats(rows, "TotalMiB"), runtime: stats(rows, "RuntimeMiB"),
    desktop: stats(rows, "DesktopMiB"), webView2: stats(rows, "WebView2MiB"),
    ...(rows[0].WebView2GpuMiB !== undefined && {
      gpu: stats(rows, "WebView2GpuMiB"), renderer: stats(rows, "WebView2RendererMiB"),
    }),
    cpu: {
      valid: cpu.length, mean: cpu.length ? round(cpu.reduce((a, b) => a + b, 0) / cpu.length) : null,
      validSeconds: round(validSeconds), weightedMean: validSeconds > 0 ? round(weighted / validSeconds) : null,
    },
    atLeast100: rows.filter(r => r.TotalMiB >= 100).length,
    over300: rows.filter(r => r.TotalMiB > 300).length,
    runtimeOver75: rows.filter(r => r.RuntimeMiB > 75).length,
  };
}

export function summarizeResources(csv, duration = 86400, interval = 30, desktop = "webview") {
  if (!["native", "webview"].includes(desktop)) throw new Error("请选择正确的桌面进程类型");
  if (!Number.isInteger(duration) || duration < 1 || duration > 604800 ||
      !Number.isInteger(interval) || interval < 2 || interval > 3600) throw new Error("请确认目标秒数和采样间隔");
  const rows = parseSamples(csv);
  const elapsedSeconds = rows.at(-1).ElapsedSeconds;
  const endSlot = Math.ceil(duration / interval);
  let missed = 0, maxGapSeconds = 0, lastSlot = 0, wallClockGaps = 0;
  const hours = new Map();
  for (const [i, row] of rows.entries()) {
    const t = row.ElapsedSeconds;
    row.cpuSeconds = i && Number.isFinite(row.CpuPercent) ? t - rows[i - 1].ElapsedSeconds : 0;
    if (i) {
      maxGapSeconds = Math.max(maxGapSeconds, t - rows[i - 1].ElapsedSeconds);
      if (row.Utc !== undefined) {
        const gap = (row.Utc - rows[i - 1].Utc) / 1000;
        if (gap <= 0 || gap > interval * 2) wallClockGaps++;
      }
    }
    // 采样器从起点对齐，越过整段的间隔绝不补齐。不能仅凭行数或最后时刻验收。
    // 总时长不整除时，末样本与最后一个整周期分属两个时段。
    const scheduled = Math.floor(t / interval);
    const slot = t >= duration ? Math.max(endSlot, scheduled) : scheduled;
    missed += Math.max(0, slot - lastSlot - 1);
    lastSlot = slot;
    const endpoint = i === rows.length - 1 && t >= duration && t < duration + interval;
    const hour = endpoint ? Math.ceil(duration / 3600) : Math.floor(t / 3600) + 1;
    if (!hours.has(hour)) hours.set(hour, []);
    hours.get(hour).push(row);
  }
  // 不能从 WebView2 缺失自动推断为原生版，避免日用版渲染进程崩溃时误报通过。
  const incompleteTreeSamples = rows.filter(r => !r.DesktopMiB || !r.RuntimeProcesses || !r.RuntimeMiB ||
    (desktop === "native" ? r.WebView2MiB !== 0 : !r.WebView2MiB || r.WebView2RendererMiB === 0)).length;
  const peak = rows.reduce((a, b) => b.TotalMiB > a.TotalMiB ? b : a);
  const complete = elapsedSeconds >= duration && !missed && !wallClockGaps && !incompleteTreeSamples;
  return {
    peakSample: {
      elapsedSeconds: peak.ElapsedSeconds, processes: peak.Processes, totalMiB: peak.TotalMiB,
      desktopMiB: peak.DesktopMiB, runtimeMiB: peak.RuntimeMiB, webView2MiB: peak.WebView2MiB,
      otherMiB: Math.max(0, round(peak.TotalMiB - peak.DesktopMiB - peak.RuntimeMiB - peak.WebView2MiB)),
    },
    complete, cpuComplete: complete && rows.every((r, i) => i === 0 || r.cpuSeconds > 0),
    elapsedSeconds, maxGapSeconds: round(maxGapSeconds), missed, wallClockGaps, incompleteTreeSamples,
    extraRuntimeSamples: rows.filter(r => r.RuntimeProcesses > 1).length,
    ...metrics(rows), hours: Array.from(hours, ([hour, group]) => ({ hour, ...metrics(group) })),
  };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [, , path, duration = "86400", interval = "30", mode] = process.argv;
  if (!path || process.argv.length > 6 || (mode !== undefined && mode !== "--native")) {
    throw new Error("请提供 CSV 文件和可选的目标秒数、间隔秒数，原生预览在末尾加 --native");
  }
  const report = summarizeResources(readFileSync(path, "utf8"), Number(duration), Number(interval),
    mode === "--native" ? "native" : "webview");
  console.log(JSON.stringify(report, null, 2));
  if (!report.complete) process.exitCode = 1;
}
