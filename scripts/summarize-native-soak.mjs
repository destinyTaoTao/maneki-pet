import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const day = 24 * 3600;
const round = n => Math.round(n*1000) / 1000;
function stats(values) {
  const ordered = values.filter(Number.isFinite).sort((a,b)=>a-b);
  if (!ordered.length) return null;
  const pick = q => ordered[Math.ceil(ordered.length*q)-1];
  return {
    min:ordered[0], p50:pick(0.5), p95:pick(0.95), max:ordered.at(-1),
    mean:round(ordered.reduce((a,b)=>a+b,0)/ordered.length),
  };
}

// 支持读取中的临时报告，只有带单一结束记录的完整实测才允许验收通过。
export function summarize(records) {
  const meta=records[0], end=records.at(-1)?.kind==="end" ? records.at(-1) : null;
  const rows=records.slice(1,end?-1:undefined);
  if (meta?.kind!=="start" || !rows.length || rows.some(row=>row.kind!=="sample" || !row.data)) {
    throw new Error("需要同一次采集的连续记录");
  }
  const reasons = new Set();
  const fail = message => reasons.add(message);
  if (!meta.version || !/^[a-f0-9]{64}(\/[a-f0-9]{64}){2}$/i.test(meta.hashes) ||
      ![meta.desktop,meta.runtime].every(n=>Number.isSafeInteger(n)&&n>0) || meta.desktop===meta.runtime ||
      !Number.isInteger(meta.interval) || meta.interval<5 || meta.interval>60 || !Number.isInteger(meta.seconds)) {
    fail("采集标识无效");
  }
  if (!end) fail("尚未结束");
  else {
    if (meta.hashes!==end.hashes || meta.version!==end.version) fail("程序发生变化");
    if (end.samples!==rows.length || end.missed!==0 || !(end.gapMs<=meta.interval*1500)) fail("样本不完整");
  }

  const first=rows[0], last=rows.at(-1);
  const elapsed=last.data.ElapsedSeconds-first.data.ElapsedSeconds;
  const awake=round(last.awake-first.awake);
  const wall=(Date.parse(last.at)-Date.parse(first.at))/1000;
  if (![elapsed,awake,wall].every(n=>Number.isFinite(n)&&n>=day)) fail("实际运行不足 24 小时");
  if (first.data.ElapsedSeconds!==0 || (end && elapsed < meta.seconds)) fail("采集未覆盖完整时段");

  let maxGap=0;
  for (const [i,row] of rows.entries()) {
    const d=row.data;
    if (row.healthy!==true || row.responsive!==true) fail("窗口或服务未正常响应");
    if (d.MissedReads!==0 || d.RuntimeProcesses!==1 || d.Processes<2 || d.WebView2MiB!==0) fail("进程树异常");
    if (![d.TotalMiB,d.DesktopMiB,d.RuntimeMiB,d.ElapsedSeconds,row.awake,d.Processes,row.gdi,row.user,
          row.desktopHandles,row.runtimeHandles,...(i?[d.CpuPercent]:[])].every(n=>Number.isFinite(n)&&n>=0) ||
        d.DesktopMiB<=0 || d.RuntimeMiB<=0 || d.TotalMiB+0.002<d.DesktopMiB+d.RuntimeMiB) fail("指标不完整");
    if (d.TotalMiB>=100 || d.RuntimeMiB>75) fail("待机内存超出预算");
    if (!i) continue;
    const before=rows[i-1];
    const gap=d.ElapsedSeconds-before.data.ElapsedSeconds;
    const delta=(Date.parse(row.at)-Date.parse(before.at))/1000;
    maxGap=Math.max(maxGap,gap);
    if (!(gap>0 && gap<=meta.interval*1.5 && delta>0 && Math.abs(delta-gap)<5 &&
        row.awake>before.awake && Math.abs(gap-(row.awake-before.awake))<1)) fail("采样间隙异常或系统睡眠");
  }
  const select = fn => stats(rows.filter(row=>fn(row.data.ElapsedSeconds)).map(row=>row.data.TotalMiB));
  const warm=select(t=>t>=900 && t<2700), final=select(t=>t>elapsed-1800);
  const growthMiB=warm&&final ? round(final.p50-warm.p50) : null;
  if (growthMiB===null || growthMiB>10) fail("缺少稳定段或增长超过 10 MiB");
  const metrics = {};
  for (const key of ["TotalMiB","DesktopMiB","RuntimeMiB","CpuPercent","Processes","gdi","user","desktopHandles","runtimeHandles"]) {
    metrics[key]=stats(rows.map(row=>row.data[key]??row[key]));
  }
  return {passed:reasons.size===0,reasons:[...reasons],version:meta.version,start:first.at,last:last.at,
    samples:rows.length,elapsedSeconds:round(elapsed),awakeSeconds:awake,wallSeconds:wall,maxGapSeconds:round(maxGap),
    warm,final,growthMiB,metrics};
}
if (process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const report=summarize(readFileSync(process.argv[2],"utf8").trim().split(/\r?\n/).map(line=>JSON.parse(line)));
  console.log(JSON.stringify(report,null,2));
  if (!report.passed) process.exitCode=1;
}
