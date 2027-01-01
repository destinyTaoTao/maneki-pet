import { describe, expect, it } from "vitest";
import { summarize } from "../../../scripts/summarize-native-soak.mjs";

// 仅校验分析器逻辑，正式报告必须来自同一候选进程的实测记录。
function records(seconds=86400) {
  const hashes = Array(3).fill("a".repeat(64)).join("/");
  const version = "test";
  const stamp = s => new Date(s*1000).toISOString();
  const rows = Array.from({length:seconds/30+1}, (_,i) => ({
    kind:"sample",at:stamp(i*30),awake:i*30,responsive:true,healthy:true,
    desktopHandles:180,runtimeHandles:205,gdi:10,user:11,
    data:{TotalMiB:51,DesktopMiB:15,RuntimeMiB:35,WebView2MiB:0,CpuPercent:i?0.1:null,
      ElapsedSeconds:i*30,RuntimeProcesses:1,MissedReads:0,Processes:3},
  }));
  return [
    {kind:"start",version,desktop:2,runtime:3,hashes,at:stamp(0),seconds,interval:30},
    ...rows,
    {kind:"end",version,hashes,at:stamp(seconds),samples:rows.length,missed:0,gapMs:30010},
  ];
}

describe("Windows 常驻验收",()=>{
  it("Rust v3 对全树、Runtime 和稳定段增长分别执行 30、12、5 MiB 预算",()=>{
    const rows=records();
    rows[0].profile="rust-v3";
    for (const row of rows.slice(1,-1)) {
      Object.assign(row, {character:"starlight-neko",edge:336,phase:"idle",presented:row.data.ElapsedSeconds*30%4096});
      const end=row.data.ElapsedSeconds>86400-1800;
      Object.assign(row.data, {TotalMiB:end?30:25,DesktopMiB:end?18:13,RuntimeMiB:12,Processes:2});
    }
    expect(summarize(rows)).toMatchObject({
      passed:true,growthMiB:5,
      idlePresentedFps:{samples:2880,min:30,p50:30,max:30},
    });
    // 计数器多次回绕应持续计帧，但不能把响应消息的静态窗口算作动画。
    const saved=rows[9].presented;
    rows[9].presented=rows[8].presented;
    expect(summarize(rows).reasons).toContain("空闲动画未推进");
    rows[9].presented=saved;
    for (const key of ["TotalMiB","RuntimeMiB"]) {
      const row=rows.at(-2).data;
      row[key]+=0.001;
      expect(summarize(rows).reasons).toContain("待机内存超出预算");
      row[key]-=0.001;
    }
    for (const row of rows.slice(31,91)) row.data.TotalMiB=24.999;
    expect(summarize(rows)).toMatchObject({passed:false,growthMiB:5.001});
    rows[0].profile="unknown";
    expect(summarize(rows).passed).toBe(false);
  });

  it("分场景报告互动峰值，拒绝换装、缺少空闲对照或静态头像冒充长测",()=>{
    const rows=records();
    rows[0].profile="rust-v3";
    for (const row of rows.slice(1,-1)) {
      Object.assign(row, {character:"momo-monkey",edge:336,phase:"idle",presented:row.data.ElapsedSeconds*30%4096});
      Object.assign(row.data, {TotalMiB:24,DesktopMiB:21,RuntimeMiB:3,Processes:2});
    }
    const sample=rows[45];
    sample.phase="overlay";
    Object.assign(sample.data, {TotalMiB:50,DesktopMiB:47});
    expect(summarize(rows)).toMatchObject({
      passed:true,within30MiBAtEverySample:false,growthMiB:0,
      idlePresentedFps:{samples:2878,min:30,max:30},
      phases:{overlay:{samples:1,totalMiB:{max:50}}},metrics:{TotalMiB:{max:50}},
    });
    sample.data.TotalMiB=301;
    expect(summarize(rows).reasons).toContain("进程树超出安全红线");
    sample.data.TotalMiB=50;
    for (const change of [{character:"taro-dragon"},{edge:224},{phase:"fallback"},{phase:undefined},
      {presented:undefined},{presented:4096},{presented:-1},{presented:0.5}]) {
      const row=rows.at(-2);
      const copy={...row};
      Object.assign(row,change);
      expect(summarize(rows).passed).toBe(false);
      Object.assign(row,copy);
    }
    for (const row of rows.slice(-61,-2)) row.phase="action";
    expect(summarize(rows).reasons).toContain("稳定段空闲样本不足");
  });

  it("短测或拼接两次短测均不能认定满 24 小时",()=>{
    const short=records(43200);
    expect(summarize(short).passed).toBe(false);
    expect(()=>summarize([...short,...records(43200)])).toThrow();
    expect(summarize(records()).passed).toBe(true);
  });
  it("每段 60 次采样取中间两项均值，不能把增长 11 MiB 误判成 9 MiB",()=>{
    const rows=records(86520);
    for (const row of rows.slice(1,-1)) row.data.TotalMiB=50;
    for (const row of rows.slice(-61,-31)) row.data.TotalMiB=59;
    for (const row of rows.slice(-31,-1)) row.data.TotalMiB=63;
    expect(summarize(rows)).toMatchObject({
      warm:{p50:50},final:{p50:61},growthMiB:11,passed:false,
    });
    for (const row of rows.slice(-31,-1)) row.data.TotalMiB=61;
    expect(summarize(rows)).toMatchObject({final:{p50:60},growthMiB:10,passed:true});
    for (const row of rows.slice(-31,-1)) row.data.TotalMiB=61.001;
    expect(summarize(rows)).toMatchObject({growthMiB:10.0005,passed:false});
  });
  it.each([
    rows=>rows.splice(20,1),
    rows=>rows[11].healthy=false,
    rows=>rows[12].responsive=false,
    rows=>rows.at(-1).hashes="b".repeat(64),
    rows=>rows.at(-2).awake-=45,
    rows=>rows[80].data.WebView2MiB=0.5,
    rows=>rows[700].data.RuntimeProcesses=2,
    rows=>rows[500].data.TotalMiB=101,
    rows=>rows[600].data.RuntimeMiB=76,
    rows=>rows[700].data.MissedReads=1,
    rows=>rows.slice(-64,-1).forEach(row=>row.data.TotalMiB+=11),
  ])("缺测、休眠、故障、程序变化、进程不符或超预算不能通过 %#",change=>{
    const rows=records();
    change(rows);
    expect(summarize(rows).passed).toBe(false);
  });
  it("相邻间隔看似合规且结束记录数量匹配时，仍识别缺失的采样周期",()=>{
    const rows=records();
    rows[2].data.ElapsedSeconds=rows[2].awake=45;
    rows[2].at=new Date(45000).toISOString();
    rows.splice(3,1);
    rows.at(-1).samples--;
    rows.at(-1).gapMs=45000;
    expect(summarize(rows).passed).toBe(false);
  });
  it.each([
    rows=>rows.at(-1).at=rows[1].at,
    rows=>rows.at(-1).gapMs=-1,
    rows=>rows[1].desktopHandles=0.5,
    rows=>rows[2].data.CpuPercent=105,
    rows=>rows[2].data.Processes=2.5,
  ])("时间、系统计数器或整机占比无效不能通过 %#", change=>{
    const rows=records();
    change(rows);
    expect(summarize(rows).passed).toBe(false);
  });
});
