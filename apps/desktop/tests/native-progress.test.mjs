import { it, expect, vi } from "vitest";
import { NativeMenu } from "../src/native/menu.ts";
import { progressScreens } from "../src/native/progress.ts";

const session = { host:"codex",sessionId:"019f21ba-5b4f-7a78-8fca-483298120007", projectName:"订单", phase:"waiting_input",
 selectionId:"e520bee2-9bff-40b4-b146-12c9387fa2ec",sequence:4, observedAt:11,summary:"请检查" };
function open() {
  const items = [{ clientId:"client-abc", sourceId:"codex", connected:true, sessions:[session] }];
  const api = { pair:async()=>{}, system:vi.fn(async()=>true), exchange:vi.fn(async()=>({observations:items, reminders:[]})) };
  const messages = [];
  const menu = new NativeMenu(item=>messages.push(item),()=>{});
  const view = ()=>messages.at(-1);
  const {progress} = progressScreens(api,()=>{},()=>{},()=>0);
  menu.open(progress);
  const pick = async label => {
    await vi.waitFor(()=>expect(view().rows.some(r=>r.label.includes(label))).toBe(true));
    await menu.choose(view().rev,view().rows.findIndex(r=>r.label.includes(label)));
  };
  return { items, api, menu, pick, view };
}

it("待答切换前重读同一来源与轮次，旧选择不能跳到新会话",async()=>{
  const {items,api,pick,view}=open();
  await pick("订单");
  items[0].sessions=[{...session,selectionId:crypto.randomUUID()}];
  await pick("返回宿主");
  expect(api.system).not.toHaveBeenCalled();
  expect(view().title).toContain("变化");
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
