import { afterEach,expect,it,vi } from "vitest";
import { CompanionBubble } from "./companion-bubble.js";
import type { CompanionUtterance } from "@maneki-pet/core";
afterEach(()=>vi.useRealTimers());
function sample(id:string):CompanionUtterance{return {utteranceId:id,mode:"automatic",protocolVersion:1,runtimeEpoch:"e",displayInstanceId:"d",leaseId:"l",templateId:"a",theme:"b",text:id,actionId:null,createdAt:0,expiresAt:15000,replyExpiresAt:600000,displayStateSeq:0,policyRevision:0,settingsVersion:0,historyEpoch:0,displayDurationMs:6000};}
it("old timers cannot hide a newer bubble",()=>{vi.useFakeTimers();const render=vi.fn();const b=new CompanionBubble({render,playAction:()=>undefined,restoreLatest:()=>undefined});b.show(sample("a"));vi.advanceTimersByTime(3000);b.show(sample("b"));vi.advanceTimersByTime(3000);expect(render.mock.lastCall?.[0]?.utteranceId).toBe("b");vi.advanceTimersByTime(3000);expect(render.mock.lastCall?.[0]).toBeNull();b.dispose();});
it("busy and important messages preempt automatic chatter",()=>{vi.useFakeTimers();const render=vi.fn(),restore=vi.fn();const b=new CompanionBubble({render,playAction:()=>undefined,restoreLatest:restore});b.show(sample("a"));b.setUserBusy(true);expect(render.mock.lastCall?.[0]).toBeNull();expect(b.show(sample("b"))).toBe(false);b.setUserBusy(false);b.showImportant("reminder","提醒");expect(b.show(sample("c"))).toBe(false);expect(render.mock.lastCall?.[0]?.text).toBe("提醒");expect(restore).toHaveBeenCalled();b.dispose();});

it("user interaction prevents an important visual interruption",()=>{vi.useFakeTimers();const render=vi.fn();const b=new CompanionBubble({render,playAction:()=>undefined,restoreLatest:()=>undefined});b.setUserBusy(true);b.showImportant("reminder","提醒");expect(render).not.toHaveBeenCalled();b.setUserBusy(false);expect(render).not.toHaveBeenCalled();b.dispose();});
it("automatic expression cannot displace a manual bubble",()=>{vi.useFakeTimers();const render=vi.fn();const b=new CompanionBubble({render,playAction:()=>undefined,restoreLatest:()=>undefined});expect(b.show({...sample("manual"),mode:"manual"})).toBe(true);expect(b.show(sample("automatic"))).toBe(false);expect(render.mock.lastCall?.[0]?.utteranceId).toBe("manual");b.dispose();});
it("an already visible important message yields as soon as a user starts interacting",()=>{vi.useFakeTimers();const render=vi.fn();const b=new CompanionBubble({render,playAction:()=>undefined,restoreLatest:()=>undefined});b.showImportant("r","提醒");b.setUserBusy(true);expect(render.mock.lastCall?.[0]).toBeNull();b.dispose();});

it("local feedback for an explicit user action remains visible while busy",()=>{vi.useFakeTimers();const render=vi.fn();const b=new CompanionBubble({render,playAction:()=>undefined,restoreLatest:()=>undefined});b.setUserBusy(true);b.showFeedback("f","请重试");expect(render.mock.lastCall?.[0]?.text).toBe("请重试");b.dispose();});

it("an important reminder cannot displace an active user-requested bubble",()=>{vi.useFakeTimers();const render=vi.fn();const b=new CompanionBubble({render,playAction:()=>undefined,restoreLatest:()=>undefined});b.show({...sample("manual"),mode:"manual"});b.showImportant("r","提醒");expect(render.mock.lastCall?.[0]?.utteranceId).toBe("manual");b.dispose();});

it("外部气泡按指定时长展示，系统提醒优先", () => {
  vi.useFakeTimers();
  const render = vi.fn();
  const bubble = new CompanionBubble({ render, playAction: vi.fn(), restoreLatest: vi.fn() });
  bubble.showExternal("bot", "外部消息", 9000);
  vi.advanceTimersByTime(6000);
  expect(render.mock.lastCall?.[0]?.text).toBe("外部消息");
  bubble.showImportant("reminder", "本机提醒");
  bubble.showExternal("bot-2", "外部消息", 9000);
  expect(render.mock.lastCall?.[0]?.text).toBe("本机提醒");
  vi.advanceTimersByTime(4000);
  expect(render.mock.lastCall?.[0]).toBeNull();
  bubble.dispose();
});

it("阅读待答时暂停收起，移开后恢复；提醒抢占时仍按自己的时限收起", () => {
  vi.useFakeTimers();
  const render = vi.fn();
  const bubble = new CompanionBubble({ render, playAction: vi.fn(), restoreLatest: vi.fn() });
  const waiting = { source: "Codex", label: "去回应", activate: vi.fn(), others: undefined };
  bubble.showWaiting("first", "选哪个方案？", waiting);
  vi.advanceTimersByTime(5500);
  bubble.setWaitingReading(true);
  vi.advanceTimersByTime(8000);
  expect(render.mock.lastCall?.[0]?.utteranceId).toBe("first");
  bubble.setWaitingReading(false);
  vi.advanceTimersByTime(6000);
  expect(render.mock.lastCall?.[0]).toBeNull();
  bubble.showWaiting("next", "还需要确认吗？", waiting);
  bubble.setWaitingReading(true);
  bubble.showImportant("alarm", "到点提醒");
  bubble.setWaitingReading(false);
  vi.advanceTimersByTime(4000);
  expect(render.mock.lastCall?.[0]).toBeNull();
  bubble.dispose();
});

it("额度气泡让位给待答、系统提醒和用户操作", () => {
  vi.useFakeTimers();
  const render = vi.fn();
  const bubble = new CompanionBubble({ render, playAction: vi.fn(), restoreLatest: vi.fn() });
  const waiting = { source: "Codex", label: "去回应", activate: vi.fn(), others: undefined };
  const open = vi.fn();
  expect(bubble.showUsage("usage", "额度告急", open)).toBe(true);
  render.mock.lastCall?.[0]?.openUsage();
  expect(open).toHaveBeenCalledOnce();
  expect(bubble.show(sample("chatter"))).toBe(false);
  expect(bubble.showWaiting("pending", "需确认", waiting)).toBe(true);
  expect(bubble.showUsage("next", "额度告急", open)).toBe(false);
  bubble.dropUsage();
  expect(render.mock.lastCall?.[0]?.utteranceId).toBe("pending");
  bubble.dropWaiting();
  expect(bubble.showUsage("later", "额度告急", open)).toBe(true);
  bubble.showImportant("system", "到点提醒");
  bubble.dropUsage();
  expect(render.mock.lastCall?.[0]?.utteranceId).toBe("system");
  bubble.setUserBusy(true);
  expect(bubble.showUsage("busy", "额度告急", open)).toBe(false);
  bubble.dispose();
});
