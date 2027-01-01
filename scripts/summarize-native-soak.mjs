import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const day = 24 * 3600;
const round = n => Math.round(n*1000) / 1000;
// 采样精度为 0.001 MiB，偶数个读数的中位数和两段差值需要再保留一位。
const round4 = n => Math.round(n*10000) / 10000;
function stats(values) {
  const ordered = values.filter(Number.isFinite).sort((a,b)=>a-b);
  if (!ordered.length) return null;
  const n = ordered.length;
  const median = (ordered[Math.floor((n-1)/2)] + ordered[Math.floor(n/2)]) / 2;
  return {
    min:ordered[0], p50:round4(median), p95:ordered[Math.ceil(n*0.95)-1], max:ordered.at(-1),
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
  const v3 = meta.profile === "rust-v3";
  if (meta.profile !== undefined && !v3 && meta.profile !== "native") fail("采集版本类型无效");
  if (!meta.version || !/^[a-f0-9]{64}(\/[a-f0-9]{64}){2}$/i.test(meta.hashes) ||
      ![meta.desktop,meta.runtime].every(n=>Number.isSafeInteger(n)&&n>0) || meta.desktop===meta.runtime ||
      !Number.isInteger(meta.interval) || meta.interval<5 || meta.interval>60 ||
      !Number.isInteger(meta.seconds) || meta.seconds<10 || meta.seconds>90000) {
    fail("采集标识无效");
  }
  if (!end) fail("尚未结束");
  else {
    if (meta.hashes!==end.hashes || meta.version!==end.version) fail("程序发生变化");
    if (end.samples!==rows.length || end.missed!==0 || !Number.isFinite(end.gapMs) ||
        end.gapMs<=0 || end.gapMs>meta.interval*1500) fail("样本不完整");
  }

  const first=rows[0], last=rows.at(-1);
  if (!(Date.parse(meta.at)<=Date.parse(first.at)) ||
      (end && !(Date.parse(end.at)>=Date.parse(last.at)))) fail("采集起止时间无效");
  const elapsed=last.data.ElapsedSeconds-first.data.ElapsedSeconds;
  const awake=round(last.awake-first.awake);
  const wall=(Date.parse(last.at)-Date.parse(first.at))/1000;
  if (![elapsed,awake,wall].every(n=>Number.isFinite(n)&&n>=day)) fail("实际运行不足 24 小时");
  if (first.data.ElapsedSeconds!==0 || (end && elapsed < meta.seconds)) fail("采集未覆盖完整时段");

  // 采样以起点为基准。相邻间隔都在容差内也可能跨过整个周期。
  const slot = t => t>=meta.seconds ? Math.ceil(meta.seconds/meta.interval) : Math.floor(t/meta.interval);
  let maxGap=0;
  const phases = { idle:[], action:[], overlay:[], other:[] };
  const idleRates = [];
  for (const [i,row] of rows.entries()) {
    const d=row.data;
    if (row.healthy!==true || row.responsive!==true) fail("窗口或服务未正常响应");
    if (d.MissedReads!==0 || d.RuntimeProcesses!==1 || d.Processes<2 || d.WebView2MiB!==0) fail("进程树异常");
    if (![d.Processes,row.gdi,row.user,row.desktopHandles,row.runtimeHandles].every(n=>Number.isSafeInteger(n)&&n>=0) ||
        ![d.TotalMiB,d.DesktopMiB,d.RuntimeMiB,d.ElapsedSeconds,row.awake].every(n=>Number.isFinite(n)&&n>=0) ||
        (i && !(Number.isFinite(d.CpuPercent)&&d.CpuPercent>=0&&d.CpuPercent<=100)) ||
        d.DesktopMiB<=0 || d.RuntimeMiB<=0 || d.TotalMiB+0.002<d.DesktopMiB+d.RuntimeMiB) fail("指标不完整");
    if (v3) {
      if (!["starlight-neko","momo-monkey","taro-dragon"].includes(row.character) ||
          !Number.isInteger(row.edge) || row.edge<112 || row.edge>1120 ||
          !Number.isInteger(row.presented) || row.presented<0 || row.presented>=4096 ||
          !Object.hasOwn(phases,row.phase)) {
        fail("场景信息缺失或未播放真实动画");
      } else {
        phases[row.phase].push(d.TotalMiB);
      }
      if (row.phase==="idle" && (d.TotalMiB>30 || d.RuntimeMiB>12)) fail("待机内存超出预算");
      if (d.TotalMiB>300 || d.RuntimeMiB>75) fail("进程树超出安全红线");
    } else if (d.TotalMiB>=100 || d.RuntimeMiB>75) fail("待机内存超出预算");
    if (!i) continue;
    const before=rows[i-1];
    if (slot(d.ElapsedSeconds)>slot(before.data.ElapsedSeconds)+1) fail("缺少采样周期");
    const gap=d.ElapsedSeconds-before.data.ElapsedSeconds;
    if (v3 && gap>0 && row.phase==="idle" && before.phase==="idle" &&
        row.edge===before.edge && row.character===before.character) {
      // 最长有效间隔 90 秒，30 fps 最多 2700 帧。只统计窗口提交，不能替代显示器的实测。
      const frames=(row.presented-before.presented+4096)%4096;
      if (!frames) fail("空闲动画未推进");
      idleRates.push(round(frames/gap));
    }
    const delta=(Date.parse(row.at)-Date.parse(before.at))/1000;
    maxGap=Math.max(maxGap,gap);
    if (!(gap>0 && gap<=meta.interval*1.5 && delta>0 && Math.abs(delta-gap)<5 &&
        row.awake>before.awake && Math.abs(gap-(row.awake-before.awake))<1)) fail("采样间隙异常或系统睡眠");
  }
  const scenes = new Set();
  const select = fn => {
    const window = rows.filter(row=>fn(row.data.ElapsedSeconds));
    const stable = v3 ? window.filter(row=>row.phase==="idle") : window;
    if (v3) {
      if (stable.length*2<=window.length) fail("稳定段空闲样本不足");
      for (const row of stable) scenes.add(row.character+"/"+row.edge);
    }
    return stats(stable.map(row=>row.data.TotalMiB));
  };
  const warm=select(t=>t>=900 && t<2700), final=select(t=>t>elapsed-1800);
  if (v3 && scenes.size>1) fail("稳定段的角色或尺寸发生变化");
  if (v3 && !idleRates.length) fail("缺少连续空闲帧样本");
  const growthMiB=warm&&final ? round4(final.p50-warm.p50) : null;
  const growthLimit = v3 ? 5 : 10;
  if (growthMiB===null || growthMiB>growthLimit) fail("缺少稳定段或增长超过 " + growthLimit + " MiB");
  const metrics = {};
  for (const key of ["TotalMiB","DesktopMiB","RuntimeMiB","CpuPercent","Processes","gdi","user","desktopHandles","runtimeHandles"]) {
    metrics[key]=stats(rows.map(row=>row.data[key]??row[key]));
  }
  return {passed:reasons.size===0,reasons:[...reasons],version:meta.version,start:first.at,last:last.at,
    samples:rows.length,elapsedSeconds:round(elapsed),awakeSeconds:awake,wallSeconds:wall,maxGapSeconds:round(maxGap),
    warm,final,growthMiB,metrics,
    ...(v3 && {
      within30MiBAtEverySample: rows.every(row=>row.data.TotalMiB<=30),
      idlePresentedFps:{samples:idleRates.length,...stats(idleRates)},
      stableScenes:[...scenes],
      phases:Object.fromEntries(Object.entries(phases).map(([phase,values])=>
        [phase,{samples:values.length,totalMiB:stats(values)}])),
    })};
}
if (process.argv[1] && resolve(process.argv[1])===fileURLToPath(import.meta.url)) {
  const report=summarize(readFileSync(process.argv[2],"utf8").trim().split(/\r?\n/).map(line=>JSON.parse(line)));
  console.log(JSON.stringify(report,null,2));
  if (!report.passed) process.exitCode=1;
}
