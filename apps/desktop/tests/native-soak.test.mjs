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
  it("短测或拼接两次短测均不能认定满 24 小时",()=>{
    const short=records(43200);
    expect(summarize(short).passed).toBe(false);
    expect(()=>summarize([...short,...records(43200)])).toThrow();
    expect(summarize(records()).passed).toBe(true);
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
});
