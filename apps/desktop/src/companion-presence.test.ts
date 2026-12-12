import { expect,it,vi } from "vitest";
import { bindCompanionInputFocus, canAnimateBubble, companionDisplayState, CompanionPresence } from "./companion-presence.js";

it("工作或状态未同步时只暂停自动闲聊，不改变真实交互和待答气泡的判断", () => {
  const presence = new CompanionPresence(vi.fn(), vi.fn());
  presence.setVisible(true);
  const state = presence.snapshot();
  expect(companionDisplayState(state, false).busyReasons).toEqual(["important"]);
  expect(companionDisplayState(state, true).busyReasons).toEqual([]);
  expect(state.busyReasons).toEqual([]);
  presence.setBusy("important", true);
  expect(companionDisplayState(presence.snapshot(), false).busyReasons).toEqual(["important"]);
});

it("完成和轻陪伴动作只在可见、空闲、无交互且允许动态效果时播放", () => {
  const presence = new CompanionPresence(vi.fn(), vi.fn());
  expect(canAnimateBubble(presence.snapshot(), true, false)).toBe(false);
  presence.setVisible(true);
  expect(canAnimateBubble(presence.snapshot(), false, false)).toBe(false);
  expect(canAnimateBubble(presence.snapshot(), true, true)).toBe(false);
  expect(canAnimateBubble(presence.snapshot(), true, false)).toBe(true);
  presence.setBusy("important", true);
  expect(canAnimateBubble(presence.snapshot(), true, false)).toBe(true);
  for (const reason of ["input", "panel", "drag"] as const) {
    presence.setBusy(reason, true);
    expect(canAnimateBubble(presence.snapshot(), true, false)).toBe(false);
    presence.setBusy(reason, false);
  }
});
it("combines independent interaction reasons and increments only for interaction",()=>{const change=vi.fn(),resume=vi.fn();const p=new CompanionPresence(change,resume);expect(p.snapshot()).toEqual({visible:false,busyReasons:[],activitySeq:0});p.setVisible(true);p.setBusy("drag",true);p.setBusy("panel",true);p.setBusy("drag",false);expect(p.snapshot()).toEqual({visible:true,busyReasons:["panel"],activitySeq:0});p.noteInteraction();expect(p.snapshot().activitySeq).toBe(1);p.resume();expect(resume).toHaveBeenCalledOnce();p.dispose();});

it("input focus follows window focus even when activeElement remains unchanged",()=>{
 let focused=true;const active={tagName:"INPUT"};const root=Object.assign(new EventTarget(),{contains:(element:unknown)=>element===active}) as unknown as HTMLElement;
 const doc={hasFocus:()=>focused,activeElement:active} as unknown as Document;const win=new EventTarget() as Window;
 const presence=new CompanionPresence(()=>undefined,()=>undefined);presence.setBusy("important",true);presence.setBusy("panel",true);presence.setBusy("drag",true);
 const stop=bindCompanionInputFocus(root,doc,win,value=>presence.setBusy("input",value));root.dispatchEvent(new Event("focusin"));expect(presence.snapshot().busyReasons).toContain("input");
 focused=false;win.dispatchEvent(new Event("blur"));expect(presence.snapshot().busyReasons).toEqual(["drag","important","panel"]);
 focused=true;win.dispatchEvent(new Event("focus"));expect(presence.snapshot().busyReasons).toEqual(["drag","important","input","panel"]);
 stop();presence.dispose();
});
