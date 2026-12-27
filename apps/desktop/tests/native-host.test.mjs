import { expect,it,vi } from "vitest";
import { mkdtempSync, rmSync, existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import { startRuntime } from "../../../packages/runtime/src/runtime.ts";
import { attachNativeDesktop, readCommands } from "../native/host.mjs";

it("一条已配对的事件连接支持手动陪伴，显示端关闭后共享提醒服务仍在线",async()=>{
  const configDir=mkdtempSync(join(tmpdir(),"maneki-host-"));
  let runtime,host;
  try{
    runtime=await startRuntime({configDir,port:0,notifier:{notify:async()=>({status:"accepted"})}});
    const sent=[];
    const last=kind=>sent.filter(item=>item.kind===kind).at(-1);
    host=attachNativeDesktop({configDir,port:runtime.port,trial:true,send:message=>sent.push(message)});
    await vi.waitFor(()=>expect(last("display")?.connected).toBe(true),{timeout:6000});
    expect(existsSync(join(configDir,"assistant-client.json"))).toBe(false);
    await host.input({action:"open",target:"usage"});
    await vi.waitFor(()=>expect(last("page").rows[0].label).toContain("配对"));
    expect(existsSync(join(configDir,"assistant-client.json"))).toBe(false);
    await host.input({action:"close"});
    await host.input({action:"open",target:"home"});
    await host.input({action:"choose",rev:last("page").rev,index:2});
    await vi.waitFor(()=>expect(last("bubble")?.text).toBeTruthy(),{timeout:4000});
    expect(existsSync(join(configDir,"assistant-client.json"))).toBe(true);
    await host.input({action:"open",target:"home"});
    await host.input({action:"choose",rev:last("page").rev,index:2});
    expect(last("bubble").text).toContain("稍等");
    await host.input({action:"dnd"});
    await vi.waitFor(()=>expect(last("display")?.dnd).toBe(true));
    expect(JSON.stringify(sent)).not.toMatch(/token|ticket|leaseId|clientId|runtimeEpoch|root-token/i);
    host.close();
    const health=await fetch("http://127.0.0.1:"+runtime.port+"/v1/health");
    expect(health.status).toBe(200);
  }finally{
    host?.close();
    await runtime?.stop();
    rmSync(configDir,{recursive:true,force:true});
  }
},15000);

it("桌面管道只收完整的 UTF-8 对象行，超限时立即放弃残留内容",()=>{
 const input=new PassThrough();
 const seen=[];
 const end=vi.fn();
 readCommands(input,data=>seen.push(data),end);
 const bytes=Buffer.from('{"action":"输入"}\n');
 input.write(bytes.subarray(0,12));
 input.write(bytes.subarray(12));
 input.write("null\n[]\n{broken}\n");
 expect(seen).toEqual([{action:"输入"}]);
 input.write("x".repeat(256*1024+1));
 input.end('\n{"action":"later"}\n');
 expect(seen).toHaveLength(1);
 expect(end).toHaveBeenCalledOnce();
});
