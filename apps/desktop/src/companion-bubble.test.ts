import { afterEach,expect,it,vi } from "vitest";
import { CompanionBubble } from "./companion-bubble.js";
import type { CompanionUtterance } from "@maneki-pet/core";
afterEach(()=>vi.useRealTimers());
it("换角色撤下自动和手动台词，不打断系统提醒或外部消息", () => {
  vi.useFakeTimers();
  const render = vi.fn();
  const bubble = new CompanionBubble({ render, playAction: vi.fn(), restoreLatest: vi.fn() });
  for (const mode of ["manual", "automatic"] as const) {
    bubble.show({ ...sample(mode), mode });
    bubble.dropCharacterLine();
    expect(render.mock.lastCall?.[0]).toBeNull();
  }
  bubble.showExternal("bot", "外部消息", 6000);
  bubble.dropCharacterLine();
  expect(render.mock.lastCall?.[0]?.text).toBe("外部消息");
  bubble.showImportant("reminder", "提醒");
  bubble.dropCharacterLine();
  expect(render.mock.lastCall?.[0]?.text).toBe("提醒");
  bubble.dispose();
});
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

it("失败时歪头，不播放庆祝，待答可以立刻抢占", () => {
  vi.useFakeTimers();
  const render = vi.fn(), playAction = vi.fn(), restoreLatest = vi.fn();
  const bubble = new CompanionBubble({ render, playAction, restoreLatest });
  bubble.showExternal("failed", "这轮出错了。", 4000, "session_failed");
  expect(playAction.mock.calls).toEqual([["head-tilt", "look-around"]]);
  expect(bubble.showWaiting("wait", "等待确认", { label: "查看", source: "dsh", activate: vi.fn(), others: undefined })).toBe(true);
  expect(restoreLatest).toHaveBeenCalledOnce();
  vi.advanceTimersByTime(4000);
  expect(render.mock.lastCall?.[0]?.utteranceId).toBe("wait");
  bubble.dispose();
});

it("只有已显示且有完成标记的气泡触发庆祝，旧消息与同文案的外部消息保持纯文字", () => {
  vi.useFakeTimers();
  const render = vi.fn(), playAction = vi.fn(), restoreLatest = vi.fn();
  const bubble = new CompanionBubble({ render, playAction, restoreLatest });
  bubble.showExternal("old", "有会话已完成。", 4000);
  bubble.showExternal("bot", "有会话已完成。", 4000, "other");
  expect(playAction).not.toHaveBeenCalled();
  bubble.showExternal("done", "完成了", 4000, "session_completed");
  expect(render.mock.lastCall?.[0]?.utteranceId).toBe("done");
  expect(playAction).toHaveBeenCalledWith("clap", "jump");
  bubble.showImportant("alarm", "系统提醒");
  expect(restoreLatest).toHaveBeenCalledOnce();
  bubble.showExternal("done2", "完成了", 4000, "session_completed");
  expect(render.mock.lastCall?.[0]?.utteranceId).toBe("alarm");
  bubble.setUserBusy(true);
  expect(render.mock.lastCall?.[0]).toBeNull();
  expect(restoreLatest).toHaveBeenCalledTimes(2);
  bubble.showExternal("busy", "完成了", 4000, "session_completed");
  expect(playAction).toHaveBeenCalledOnce();
  bubble.setUserBusy(false);
  bubble.showExternal("done3", "完成了", 4000, "session_completed");
  expect(playAction).toHaveBeenCalledTimes(2);
  vi.advanceTimersByTime(4000);
  expect(render.mock.lastCall?.[0]).toBeNull();
  expect(restoreLatest).toHaveBeenCalledTimes(3);
  bubble.dispose();
});

it("碎碎念配合短动作，待答抢占后不重放", () => {
  vi.useFakeTimers();
  const render = vi.fn(), playAction = vi.fn(), restoreLatest = vi.fn();
  const bubble = new CompanionBubble({ render, playAction, restoreLatest });
  expect(bubble.show({ ...sample("auto"), actionId: "stretch" })).toBe(true);
  expect(playAction).toHaveBeenCalledWith("stretch");
  const waiting = { source: "Codex", label: "去回应", activate: vi.fn(), others: undefined };
  expect(bubble.showWaiting("pending", "请确认", waiting)).toBe(true);
  expect(restoreLatest).toHaveBeenCalledOnce();
  expect(bubble.show({ ...sample("blocked"), actionId: "wave" })).toBe(false);
  expect(playAction).toHaveBeenCalledOnce();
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
  const notice = { provider: "codex" as const, expiresAt: Date.now() + 60_000,
    windows: [{ durationMinutes: 300, usedPercent: 93, resetsAt: Date.now() + 120_000 }] };
  expect(bubble.showUsage("usage", notice, open)).toBe(true);
  expect(render.mock.lastCall?.[0]?.text).toContain("仅剩 7%");
  render.mock.lastCall?.[0]?.openUsage();
  expect(open).toHaveBeenCalledOnce();
  expect(open).toHaveBeenCalledWith("codex");
  expect(bubble.show(sample("chatter"))).toBe(false);
  expect(bubble.showWaiting("pending", "需确认", waiting)).toBe(true);
  expect(bubble.showUsage("next", notice, open)).toBe(false);
  bubble.dropUsage();
  expect(render.mock.lastCall?.[0]?.utteranceId).toBe("pending");
  bubble.dropWaiting();
  expect(bubble.showUsage("later", notice, open)).toBe(true);
  bubble.showImportant("system", "到点提醒");
  bubble.dropUsage();
  expect(render.mock.lastCall?.[0]?.utteranceId).toBe("system");
  bubble.setUserBusy(true);
  expect(bubble.showUsage("busy", notice, open)).toBe(false);
  bubble.dispose();
});

it("额度气泡按较早的来源截止时间撤下，勿扰或主动交互可提前撤回", () => {
  vi.useFakeTimers();
  const render = vi.fn(), open = vi.fn();
  const bubble = new CompanionBubble({ render, playAction: vi.fn(), restoreLatest: vi.fn() });
  const resetsAt = Date.now() + 120_000;
  const first = { provider: "claude-code" as const, expiresAt: Date.now() + 60_000,
    windows: [{ durationMinutes: 300, usedPercent: 93, resetsAt }, { durationMinutes: 10080, usedPercent: 99, resetsAt }] };
  const second = { provider: "codex" as const, expiresAt: Date.now() + 1000,
    windows: [{ durationMinutes: 300, usedPercent: 95, resetsAt }] };
  expect(bubble.showUsage("first", first, open)).toBe(true);
  const all = render.mock.lastCall?.[0];
  expect(all?.text).toContain("7%");
  expect(all?.text).toContain("1%");
  all?.openUsage();
  expect(open).toHaveBeenCalledWith("claude-code");
  bubble.dropUsage("codex");
  expect(bubble.showingUsage).toBe(true);
  expect(bubble.showUsage("second", second, open)).toBe(true);
  vi.advanceTimersByTime(1000);
  expect(bubble.showingUsage).toBe(false);
  expect(bubble.showUsage("expired", second, open)).toBe(false);
  expect(bubble.showUsage("new", first, open)).toBe(true);
  expect(bubble.showUsage("new2", { ...second, expiresAt: first.expiresAt }, open)).toBe(true);
  bubble.dropUsage("claude-code");
  expect(bubble.showingUsage).toBe(false);
  expect(bubble.showUsage("last", first, open)).toBe(true);
  expect(bubble.show({ ...sample("speak"), mode: "manual" })).toBe(true);
  expect(bubble.showingUsage).toBe(false);
  expect(render.mock.lastCall?.[0]?.mode).toBe("manual");
  bubble.dispose();
});
