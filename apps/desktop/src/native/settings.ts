import {
  petStates, routineBreakMinutes, type RoutineChanges, type RoutineView, type WeatherPlace,
} from "@maneki-pet/core";
import { uiText } from "../ui-text.js";
import { assistantText as t } from "../assistant-text.js";
import type { AssistantSettingsView } from "../assistant-client.js";
import { desktopMotionModes, type MotionMode } from "../desktop-physics.js";
import { routineText as r } from "../routine-text.js";
import { assistant, type NativeApi } from "./api.js";
import { type Row, type Screen } from "./menu.js";

export const characters = { "starlight-neko":"星夜小招", "momo-monkey":"桃桃猴", "taro-dragon":"青团龙" };
export type Character = keyof typeof characters;
export const actions = [
  "wave","click-response","nose-boop","stretch","knead","rub-face","scratch-ear","head-tilt","look-around",
  "clap","jump","dance","spin","yawn","bow","finger-heart","walk","run","skip","scout",
] as const;
export const playback = (state: string) => state === "waiting_input" ? "waiting" : state;

export interface Preferences {
  character: Character;
  motion: MotionMode;
  music: boolean;
  top: boolean;
  through: boolean;
}
export interface Model extends Preferences {
  dnd: boolean | undefined;
  update(changes: Partial<Preferences>): void;
  syncDaily(view: RoutineView):void;
  toggleDnd(): Promise<void>;
}
const toggle = (value: boolean) => value ? "开" : "关";
export function settingsScreens(api: NativeApi, model: Model, connections: Screen, providers: Screen) {
  const appearance: Screen = page => {
    const rows:Row[] = (Object.keys(characters) as Character[]).map(id => ({
      label:characters[id] + (id===model.character ? "    ✓" : ""), pick:() => { model.update({character:id}); page.reload(); },
    }));
    rows.push({label:uiText.tryMotion,pick:()=>page.go(sub => sub.show(uiText.tryMotion,actions.map(clip => ({
      label:uiText.actions[clip] ?? clip,pick:()=>api.send({kind:"play",clip}),
    }))))});
    rows.push({label:uiText.previewState,detail:uiText.previewHint,pick:()=>page.go(sub => {
      sub.signal.addEventListener("abort",()=>api.send({kind:"preview",clip:""}),{once:true});
      sub.show(uiText.previewState,petStates.map(state => ({
        label:uiText.states[state], pick:()=>api.send({kind:"preview",clip:playback(state)}),
      })));
    })});
    page.show("形象与动作",rows);
  };
  const motion: Screen = page => page.show(r.movement,desktopMotionModes.map(mode=>({
    label:r.movementOptions[mode]+(model.motion===mode ? "   ✓":""),pick:()=>{model.update({motion:mode});page.back();},
  })));

  async function save(view:RoutineView, changes: RoutineChanges) {
    const next = await assistant<RoutineView>(api,"/routine",{version:view.version,...changes},undefined,"PUT");
    model.syncDaily(next);
    return next;
  }
  const weather: Screen = async page => {
    page.show(r.weather,[{label:r.loading}]);
    const view = await assistant<RoutineView>(api,"/routine",undefined,page.signal);
    const {place, forecast} = view;
    const refresh = async (value:RoutineView) => {
      const next = await assistant<RoutineView>(api,"/weather/refresh",{version:value.version},page.signal);
      model.syncDaily(next);
      page.reload();
    };
    const rows: Row[] = [{label:"搜索城市",detail:r.consent, pick:async input=>{
      const name = input.trim();
      if (name.length < 2) return page.show(r.weather,[{label:"请输入完整城市名称",pick:page.reload}]);
      const found = await assistant<WeatherPlace[]>(api,"/weather/search",{name},page.signal);
      if (!found.length) return page.show(r.weather,[{label:r.noResults,pick:page.reload}]);
      page.show(r.select,found.slice(0,5).map(item=>({
        label:r.place(item),pick:async()=>{
          const next=await save(view,{placeId:item.id});
          if (!page.signal.aborted) await refresh(next);
        },
      })));
    }}];
    if (place) {
      rows.push({label:r.place(place),detail:forecast ? r.forecast(forecast,Date.now()-forecast.updatedAt>3_600_000) : r.noForecast},
        {label:r.refresh,pick:()=>refresh(view)},
        {label:r.morning+"   "+toggle(view.morning),detail:r.morningHint,pick:async()=>{await save(view,{morning:!view.morning});page.reload();}},
        {label:r.clear,pick:async()=>{await save(view,{placeId:null});page.back();}});
    }
    rows.push({label:r.sources});
    page.show(r.weather,rows,{hint:r.placeholder,max:64});
  };

  const daily:Screen = async page => {
    page.show(r.title,[{label:r.loading}]);
    await api.pair();
    const [view,settings] = await Promise.all([
      assistant<RoutineView>(api,"/routine",undefined,page.signal),
      assistant<AssistantSettingsView>(api,"/settings",undefined,page.signal),
    ]);
    if (page.signal.aborted) return;
    model.syncDaily(view);
    const active = !!settings.companion?.murmurEnabled;
    const version = settings.version;
    const rows: Row[] = [
      {label:r.movement+"   "+r.movementOptions[model.motion],detail:r.movementHint,pick:()=>page.go(motion)},
      {label:t.musicDance+"   "+toggle(model.music),detail:t.musicHint,pick:()=>{ model.update({music:!model.music}); page.reload(); }},
      {label:r.frequency+"   "+toggle(active),detail:r.frequencyHint,pick:async()=>{
        await assistant(api,"/settings",{version,companion:{murmurEnabled:!active}},undefined,"PUT");
        page.reload();
      }},
    ];
    if (active) {
      rows.push({label:"间隔   "+r.frequencyOptions[view.frequency],pick:()=>page.go(next => {
        next.show("自动陪伴间隔",(["often","normal","quiet"] as const).map(frequency=>({
          label:r.frequencyOptions[frequency],pick:async()=>{await save(view,{frequency});next.back();},
        })));
      })});
      const until = settings.companion?.murmurSnoozedUntil;
      if (until && until > Date.now()) rows.push({label:"暂停至 " + new Date(until).toLocaleTimeString("zh-CN")});
      else rows.push({label:"暂停两小时",pick:async()=>{
        await assistant(api,"/mutations",{version,requestId:crypto.randomUUID(),action:"companion.snooze"});
        page.reload();
      }});
    }
    rows.push({label:r.hourly+"   "+toggle(view.hourly),detail:r.hourlyHint,pick:async()=>{await save(view,{hourly:!view.hourly});page.reload();}},
      {label:r.break+"   "+r.interval(view.breakMinutes),detail:r.breakHint,pick:()=>page.go(next=>{
        next.show(r.break,routineBreakMinutes.map(breakMinutes=>({
          label:r.interval(breakMinutes),pick:async()=>{await save(view,{breakMinutes});next.back();},
        })));
      })},
      {label:r.weather,detail:view.place?.name ?? r.disabled,pick:()=>page.go(weather)});
    page.show(r.title,rows);
  };
  const desktop:Screen = async page => {
    const [enabled,shortcut] = await Promise.all([
      api.trial ? undefined : api.system<boolean>("autostart").catch(()=>undefined),
      api.system<string>("shortcut").catch(()=>""),
    ]);
    const rows:Row[] = [
      {label:"总在最前   "+toggle(model.top),pick:()=>{ model.update({top:!model.top}); page.reload(); }},
      {label:"鼠标穿透   "+toggle(model.through),detail:"可通过托盘右键恢复",pick:()=>{ model.update({through:!model.through}); page.close(); }},
    ];
    if (enabled !== undefined) rows.push({label:"开机启动   "+toggle(enabled),pick:async()=>{
      await api.system("startup",{enabled:!enabled});page.reload();
    }});
    else rows.push({label:api.trial ? "试用实例不登记开机启动" : "暂时无法读取开机启动状态"});
    rows.push({label:"切回会话",detail:shortcut || "快捷键未注册"},
      {label:"Maneki   "+api.version,detail:api.trial?"独立试用 · 127.0.0.1  18110":"本机服务 · 127.0.0.1  18100"});
    page.show("桌面偏好",rows);
  };
  const settings:Screen = page=>page.show("设置",[
    {label:"形象与动作",detail:characters[model.character],pick:()=>page.go(appearance)},
    {label:"日常陪伴",detail:r.movementOptions[model.motion]+" · 碎碎念、休息与天气",pick:()=>page.go(daily)},
    {label:"用量与提醒",detail:"来源、顺序和告急提示",pick:()=>page.go(providers)},
    {label:"连接 Agent",detail:"本机接入与配对管理",pick:()=>page.go(connections)},
    {label:"桌面偏好",detail:"置顶、穿透与开机启动",pick:()=>page.go(desktop)},
  ]);
  return {settings,appearance,daily,motion};
}
