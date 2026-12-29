import { expect,it,vi } from "vitest";
import { createDesktop } from "../src/native/desktop.ts";

function fixture(initial=[]) {
  const output=[];
  const storage=new Map(initial);
  const api={
    storage:{getItem:k=>storage.get(k)??null,setItem:(k,v)=>storage.set(k,v)},
    version:"test",trial:true,send:value=>output.push(value),system:vi.fn(),pair:vi.fn(),reconnect:vi.fn(),
    canReadAssistant:async()=>true,readMenu:vi.fn(async()=>{}),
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
  expect(last("page").quick).toBe(true);
  expect(last("display").available).toBe(false);
  await desktop.input({action:"close"});
  expect(last("display").available).toBe(true);
  desktop.disconnected();
  expect(last("display").available).toBe(false);
 } finally { desktop.dispose(); }
});

it("工作与思考连续计时，状态标识给提醒和菜单让位，结束即清除",async()=>{
 vi.useFakeTimers({toFake:["Date","performance","setInterval","clearInterval","setTimeout","clearTimeout"]});
 const {desktop,last,event}=fixture();
 try {
  await desktop.connected({},false);
  event("expression.state",{state:"working"});
  expect(last("bubble")?.compact).toBe(true);
  await vi.advanceTimersByTimeAsync(4*60_000);
  event("expression.state",{state:"thinking"});
  await vi.advanceTimersByTimeAsync(60_000);
  expect(last("bubble")?.text).toContain("5 分钟");
  event("notification.sent",{title:"喝水"});
  expect(last("bubble").text).toBe("喝水");
  await vi.advanceTimersByTimeAsync(5000);
  expect(last("bubble").text).toContain("5 分钟");
  await desktop.input({action:"bubble",id:last("bubble").id});
  expect(last("bubble").text).toBe("");
  await desktop.input({action:"close"});
  expect(last("bubble").compact).toBe(true);
  event("expression.state",{state:"idle"});
  expect(last("bubble").text).toBe("");
 } finally {desktop.dispose();vi.useRealTimers();}
});

it("全局快捷键直达成功保留穿透，失败才恢复交互",async()=>{
 const {desktop,last,api}=fixture();
 try {
  await desktop.connected({},false);
  await desktop.input({action:"through"});
  const original=api.exchange.getMockImplementation();
  api.exchange.mockImplementation(async(...args)=>args[1].includes("snapshot") ? {observations:[
    {clientId:"demo",sourceId:"dsh",connected:true,sessions:[{host:"dsh",sessionId:"one",phase:"working",projectName:"测试",observedAt:1}]}
  ]}:original(...args));
  api.system.mockResolvedValue(true);
  await desktop.input({action:"open",target:"locate"});
  await vi.waitFor(()=>expect(last("close")).toBeTruthy());
  expect(last("page")).toBeUndefined();
  expect(last("display").through).toBe(true);
  api.system.mockResolvedValue(false);
  await desktop.input({action:"open",target:"locate"});
  await vi.waitFor(()=>expect(last("page")?.title).toBe("测试"));
  expect(last("display").through).toBe(false);
 }finally {desktop.dispose();}
});

it("实际投递事件显示气泡，日常变更重新读取，外部动作让位于任务",async()=>{
 const {api,desktop,last,event}=fixture();
 try {
  await desktop.connected({},true);
  api.exchange.mockClear();
  event("assistant.reminder",{body:"喝水",status:"accepted"});
  expect(last("bubble")?.text).toContain("喝水");
  event("assistant.changed",{routine:true});
  expect(api.exchange.mock.calls.some(([,p])=>p==="/v1/assistant/routine")).toBe(true);
  event("expression.state",{state:"working"});
  event("expression.play",{action:"dance"});
  expect(last("play")).toBeUndefined();
 } finally {desktop.dispose();}
});

it("告急点击先核对原气泡的时效，再打开该平台",async()=>{
 const {desktop,last,api}=fixture([["maneki.codexUsageAlerts","true"]]);
 try {
  const original=api.exchange.getMockImplementation();
  api.exchange.mockImplementation(async(...args)=>args[1]==="/v1/usage/codex/refresh" ?
    {status:"ready",snapshot:{observedAt:Date.now(),windows:[{durationMinutes:300,usedPercent:98,resetsAt:Date.now()+3600000}]}} : original(...args));
  await desktop.connected({},true);
  await vi.waitFor(()=>expect(last("bubble")?.heading).toContain("额度"));
  await desktop.input({action:"bubble",id:last("bubble").id});
  await vi.waitFor(()=>expect(last("page")?.title).toBe("Codex"));
 } finally {desktop.dispose();}
});

it("悬停时原位更新待答数，底部打开概览，不会误切宿主",async()=>{
 const {desktop,last,event,api}=fixture();
 try {
  await desktop.connected({},false);
  const first={waitingId:"one",host:"codex",projectName:"测试",summary:"查看",waitingCount:1};
  event("observations.waiting",first);
  const id=last("bubble").id;
  await desktop.input({action:"reading",id,value:true});
  event("observations.waiting",{...first,waitingId:"two",waitingCount:2});
  expect(last("bubble")).toMatchObject({id,more:"另有 1 项待答",text:"查看"});
  const normal=api.exchange.getMockImplementation();
  api.exchange.mockImplementation(async(...args)=>args[1].includes("snapshot") ? {observations:[]} : normal(...args));
  await desktop.input({action:"bubble",id,more:true});
  await vi.waitFor(()=>expect(last("page")?.rows.some(r=>r.label.includes("全部进度"))).toBe(true));
  expect(api.system).not.toHaveBeenCalled();
 } finally {desktop.dispose();}
});

it("无效待答标识不能跳转其他会话，点击后也能收到下一条待答",async()=>{
 const {desktop,last,event,api}=fixture();
 try {
  await desktop.connected({},false);
  const first={waitingId:"first",host:"codex",selectionId:"bad",projectName:"测试",summary:"第一次"};
  const normal=api.exchange.getMockImplementation();
  api.exchange.mockImplementation(async(...args)=>args[1].includes("snapshot") ? {observations:[
    {clientId:"demo",sourceId:"codex",connected:true,sessions:[{host:"codex",sessionId:"other",phase:"working",projectName:"另一个项目",observedAt:1}]}
  ]}:normal(...args));
  event("observations.waiting",first);
  const id=last("bubble").id;
  await desktop.input({action:"reading",id,value:true});
  await desktop.input({action:"bubble",id});
  await vi.waitFor(()=>expect(last("page")?.rows.some(r=>r.label.includes("另一个项目"))).toBe(true));
  expect(api.system).not.toHaveBeenCalled();
  await desktop.input({action:"close"});
  event("observations.waiting",{...first,waitingId:"second",summary:"第二次"});
  await vi.waitFor(()=>expect(last("bubble")?.text).toContain("第二次"),{timeout:1800});
 } finally {desktop.dispose();}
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

it.each(["重连","重新显示","离开全屏","再次打开菜单","首次配对"])("在途定位只对原连接和可见页面有效 · %s",async change=>{
 const {api,desktop,last}=fixture();
 const reply=Promise.withResolvers();
 try {
  await desktop.connected({},false);
  const normal=api.exchange.getMockImplementation();
  api.exchange.mockImplementation(async(...args)=>args[1].includes("snapshot") ? {observations:[{
   clientId:"a",sourceId:"b",connected:true,sessions:[{host:"codex",sessionId:"019f21ba-5b4f-7a78-8fca-483298120007",
    projectName:"订单",phase:"waiting_input",sequence:4,observedAt:11,selectionId:"e520bee2-9bff-40b4-b146-12c9387fa2ec"}],
  }]}:normal(...args));
  const reconnect=async()=>{desktop.disconnected();await desktop.connected({},false);};
  if(change==="首次配对") api.pair.mockImplementationOnce(reconnect);
  api.system.mockReturnValueOnce(reply.promise).mockResolvedValue(true);
  await desktop.input({action:"open",target:"locate"});
  await vi.waitFor(()=>expect(api.system).toHaveBeenCalledWith("codex",expect.anything()));
  if(change==="重连") await reconnect();
  if(change==="重新显示"||change==="离开全屏"){
   const fullscreen=change==="离开全屏";
   await desktop.input({action:"presence",visible:fullscreen,fullscreen});
   await desktop.input({action:"presence",visible:true});
  }
  if(change==="再次打开菜单") await desktop.input({action:"open",target:"home"});
  reply.resolve(false);
  await new Promise(resolve=>setImmediate(resolve));
  expect(api.system.mock.calls.map(([op])=>op)).toEqual(change==="首次配对"?["codex","focus"]:["codex"]);
  if(change==="再次打开菜单") expect(last("page").quick).toBe(true);
  else expect(last("close")).toBeDefined();
 } finally {reply.resolve(false);desktop.dispose();}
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
