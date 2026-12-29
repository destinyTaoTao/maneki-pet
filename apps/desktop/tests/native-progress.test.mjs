import { it, expect, vi } from "vitest";
import { NativeMenu } from "../src/native/menu.ts";
import { progressScreens } from "../src/native/progress.ts";

const session = { host:"codex",sessionId:"019f21ba-5b4f-7a78-8fca-483298120007", projectName:"订单", phase:"waiting_input",
 selectionId:"e520bee2-9bff-40b4-b146-12c9387fa2ec",sequence:4, observedAt:11,summary:"请检查" };
function open(locate = false, revision = () => 0) {
  const items = [{ clientId:"client-abc", sourceId:"codex", connected:true, sessions:[session] }];
  const api = { pair:async()=>{}, system:vi.fn(async()=>true), exchange:vi.fn(async()=>({observations:items, reminders:[]})) };
  const messages = [];
  const menu = new NativeMenu(item=>messages.push(item),()=>{});
  const view = ()=>messages.at(-1);
  const presented = vi.fn();
  const screens = progressScreens(api,()=>{},presented,revision);
  menu.open(locate ? screens.locate() : screens.progress);
  const pick = async label => {
    await vi.waitFor(()=>expect(view().rows.some(r=>r.label.includes(label))).toBe(true));
    await menu.choose(view().rev,view().rows.findIndex(r=>r.label.includes(label)));
  };
  return { items, api, menu, pick, view, presented, messages };
}

it("翻页只撤下真正显示的待答，过期回执和越界范围都无效，后台刷新不插入加载页", async () => {
  const { items,menu,view,presented,messages } = open();
  items[0].sessions = Array.from({length:8}, (_,i)=>({...session,sessionId:"item"+i,projectName:"项目"+i}));
  await vi.waitFor(()=>expect(view().rows.length).toBeGreaterThan(8));
  expect(presented).not.toHaveBeenCalled();
  const {rev} = view();
  menu.presented(rev, -1, 3);
  menu.presented(rev, 0, 99);
  menu.presented(rev-1, 0, 3);
  expect(presented).not.toHaveBeenCalled();
  menu.presented(rev, 5, 5);
  expect(presented.mock.calls.flat(2).map(row=>row.sessionId).sort()).toEqual(
    view().rows.slice(5,8).map(r=>r.label.replace(/.*项目/,"item")).sort());
  const before = messages.length;
  menu.refresh();
  await vi.waitFor(()=>expect(view().rev).toBeGreaterThan(rev));
  expect(messages).toHaveLength(before+1);
  expect(view().keepPage).toBe(true);
  presented.mockClear();
  menu.presented(rev,0,2);
  expect(presented).not.toHaveBeenCalled();
});

it("失败提醒须确认才按原版本重试，不能重试已接收的通知",async()=>{
  const {api,pick,view,menu}=open();
  const recent={id:"failed",version:4,status:"failed",remindAt:1,message:"检查通知"};
  api.exchange.mockImplementation(async()=>({observations:[],reminders:[
    recent,{...recent,id:"delivered",status:"accepted",message:"已送达"},
  ]}));
  await pick("提醒记录");
  await pick("已送达");
  expect(view().rows.some(row=>row.label==="重试提醒")).toBe(false);
  menu.back();
  await pick("检查通知");
  await pick("重试提醒");
  const updates=()=>api.exchange.mock.calls.filter(([method])=>method==="POST");
  expect(updates()).toHaveLength(0);
  await pick("确认操作");
  expect(updates()).toEqual([["POST","/v1/assistant/mutations",{
    action:"reminder.retry",requestId:expect.any(String),id:"failed",version:4,
  },{}]]);
});

it("结束的会话不能直达，缺少选择标识时不能提交忽略",async()=>{
  const {items,pick,view}=open();
  items[0].sessions=[{...session,phase:"completed",selectionId:undefined}];
  await pick("订单");
  expect(view().rows.map(row=>row.label)).not.toContain("返回宿主");
  expect(view().rows.map(row=>row.label)).not.toContain("从列表移除");
});

it("快捷定位没有目标时回落到普通进度，从提醒记录返回不会自动跳转后来出现的会话",async()=>{
  const { items,api,menu,pick,view }=open(true);
  items[0].sessions=[];
  await pick("提醒记录");
  items[0].sessions=[session];
  menu.back();
  await vi.waitFor(()=>expect(view().rows?.some(row=>row.label.includes("订单"))).toBe(true),{timeout:500});
  expect(api.system).not.toHaveBeenCalled();
});

it("快捷定位失败时可复制对应会话，不会在返回时再次尝试切窗",async()=>{
  const {api,menu,view}=open(true);
  api.system.mockResolvedValue(false);
  await vi.waitFor(()=>expect(view().rows.some(row=>row.label==="复制定位信息")).toBe(true));
  const calls=api.system.mock.calls.length;
  expect(calls).toBeGreaterThan(0);
  menu.back();
  expect(api.system).toHaveBeenCalledTimes(calls);
});

it("定位在途换轮时保留同一来源的最新待答，不复用旧菜单或继续切窗",async()=>{
  let revision=0;
  const {items,api,view,pick,menu}=open(true,()=>revision);
  const lookup=Promise.withResolvers();
  api.system.mockReturnValueOnce(lookup.promise);
  await vi.waitFor(()=>expect(api.system).toHaveBeenCalledWith("codex",{sessionId:session.sessionId}));
  const next={...session,selectionId:crypto.randomUUID(),sequence:5,summary:"新的待答"};
  items[0].sessions=[next];
  items.unshift({...items[0],clientId:"another",sessions:[{...session,observedAt:12,summary:"其他来源"}]});
  revision++;
  lookup.resolve(false);
  await vi.waitFor(()=>expect(view()?.rows?.[0].label).toBe("待答已更新"));
  expect(view().rows[1].detail).toContain("新的待答");
  expect(view().rows.some(row=>["标记已看见","从列表移除","返回宿主"].includes(row.label))).toBe(false);
  const rev=view().rev;
  menu.refresh();
  await vi.waitFor(()=>expect(view().rev).toBeGreaterThan(rev));
  expect(view().rows[0]).toMatchObject({label:"待答已更新",enabled:false});
  expect(view().rows[1].detail).toContain("新的待答");
  expect(api.system).toHaveBeenCalledTimes(1);
  await pick("订单");
  await pick("已看见");
  expect(api.exchange).toHaveBeenCalledWith("POST","/v1/observations/ack",expect.objectContaining({
    clientId:"client-abc",selectionId:next.selectionId,sequence:5,
  }));
});

it("待答切换前重读同一来源与轮次，旧选择不能跳到新会话",async()=>{
  const {items,api,pick,view}=open();
  await pick("订单");
  items[0].sessions=[{...session,selectionId:crypto.randomUUID()}];
  await pick("返回宿主");
  expect(api.system).not.toHaveBeenCalled();
  expect(view().title).toContain("变化");
});

it.each([true,false])("换轮事件尚未到达，协议定位返回 %s 仍保留新卡片且不继续切窗",async focused=>{
  const {items,api,view}=open(true);
  api.system.mockImplementationOnce(async()=>{
    items[0].sessions=[{...session,selectionId:crypto.randomUUID(),summary:"稍后收到事件"}];
    return focused;
  });
  await vi.waitFor(()=>expect(view()?.rows?.[0].label).toBe("待答已更新"));
  expect(view().rows[1].detail).toContain("稍后收到事件");
  expect(api.system).toHaveBeenCalledTimes(1);
});

it("读取期间其他项目更新，复核后同一轮仍能返回宿主",async()=>{
  let revision=0;
  const {api,pick,view}=open(false,()=>revision);
  await pick("订单");
  const reply=api.exchange.getMockImplementation();
  api.exchange.mockImplementationOnce((...args)=>{
    revision++;
    return reply(...args);
  });
  await pick("返回宿主");
  expect(view().kind).toBe("close");
  expect(api.system).toHaveBeenCalledTimes(1);
});

it("只标记已看见，携带快照身份与序号，禁止代批",async()=>{
  const {api,pick}=open();
  await pick("订单");
  await pick("已看见");
  expect(api.exchange.mock.calls.filter(([m])=>m==="POST")).toEqual([["POST","/v1/observations/ack",{
    clientId:"client-abc", sourceId:"codex", host:"codex", sessionId:session.sessionId,
    sequence:4,selectionId:session.selectionId,
  }]]);
});
