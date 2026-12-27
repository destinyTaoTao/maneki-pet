import { expect,it,vi } from "vitest";
import { createDesktop } from "../src/native/desktop.ts";

function fixture() {
  const output=[];
  const storage=new Map();
  const api={
    storage:{getItem:k=>storage.get(k)??null,setItem:(k,v)=>storage.set(k,v)},
    version:"test",trial:true,send:value=>output.push(value),system:vi.fn(),pair:vi.fn(),reconnect:vi.fn(),
    exchange:vi.fn(async (method,path,payload)=>path==="/v1/dnd"?{enabled:payload?.enabled??false}:{state:"idle"}),
  };
  const desktop=createDesktop(api);
  const last=kind=>output.filter(item=>item.kind===kind).at(-1);
  const event=(kind,payload)=>desktop.event({kind,payload,eventId:crypto.randomUUID()});
  return {api,desktop,last,event,storage};
}
it("启动只读显示授权，工作状态和人机交互均暂停游走，断线后不主动打扰",async()=>{
 const {api,desktop,last,event}=fixture();
 try {
  await desktop.connected({},false);
  expect(api.pair).not.toHaveBeenCalled();
  expect(last("display").available).toBe(true);
  event("expression.state",{state:"working"});
  expect(last("display")).toMatchObject({clip:"working",available:false});
  event("expression.state",{state:"idle"});
  await desktop.input({action:"open",target:"home"});
  expect(last("page").rows).toHaveLength(5);
  expect(last("display").available).toBe(false);
  await desktop.input({action:"close"});
  expect(last("display").available).toBe(true);
  desktop.disconnected();
  expect(last("display").available).toBe(false);
 } finally { desktop.dispose(); }
});

it("提醒优先，勿扰清理主动气泡，仍可以手动摸摸和更换角色",async()=>{
 const {desktop,last,event,storage}=fixture();
 try {
  await desktop.connected({},false);
  event("expression.say",{text:"进度",ttlMs:5000});
  event("notification.sent",{title:"喝水",body:"两分钟"});
  expect(last("bubble").text).toContain("喝水");
  event("dnd.changed",{enabled:true});
  event("expression.say",{text:"静音",ttlMs:4000});
  expect(last("bubble").text).not.toContain("静音");
  await desktop.input({action:"tap"});
  expect(last("play").clip).toBeTruthy();
  await desktop.input({action:"open",target:"settings"});
  for (const index of [0,1]) await desktop.input({action:"choose",rev:last("page").rev,index});
  expect(storage.get("maneki.selectedPack")).toBe("momo-monkey");
  expect(last("display").character).toBe("momo-monkey");
 } finally {desktop.dispose();}
});

it("过期快照不能覆盖新事件，异常路径和未知操作不发送给系统",async()=>{
 const {api,desktop,event,last}=fixture();
 try{
  const ready=desktop.connected({},false);
  event("expression.state",{state:"waiting_input"});
  event("dnd.changed",{enabled:true});
  await ready;
  expect(last("display")).toMatchObject({clip:"waiting",dnd:true});
  await desktop.input({action:"system",op:"setup",host:"codex"});
  event("expression.play",{action:"../../evil"});
  expect(api.system).not.toHaveBeenCalled();
  expect(last("play")).toBeUndefined();
 } finally {desktop.dispose();}
});
