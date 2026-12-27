import { settingsText as copy } from "./text.js";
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

export const characters = { "starlight-neko":copy.cat, "momo-monkey":copy.monkey, "taro-dragon":copy.dragon };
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
const toggle = (value: boolean) => value ? copy.on : copy.off;
export function settingsScreens(api: NativeApi, model: Model, connections: Screen, providers: Screen) {
  const appearance: Screen = page => {
    const rows:Row[] = (Object.keys(characters) as Character[]).map(id => ({
      label:characters[id], value:id===model.character ? copy.selected : "", pick:() => { model.update({character:id}); page.reload(); },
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
    page.show(copy.appearance,rows);
  };
  const motion: Screen = page => page.show(r.movement,desktopMotionModes.map(mode=>({
    label:r.movementOptions[mode], value:model.motion===mode ? copy.selected : "",pick:()=>{model.update({motion:mode});page.back();},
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
    const rows: Row[] = [{label:copy.search,detail:r.consent, pick:async input=>{
      const name = input.trim();
      if (name.length < 2) return page.show(r.weather,[{label:copy.fullName,pick:page.reload}]);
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
        {label:r.morning, value:toggle(view.morning),detail:r.morningHint,pick:async()=>{await save(view,{morning:!view.morning});page.reload();}},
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
      {label:r.movement, value:r.movementOptions[model.motion],detail:r.movementHint,pick:()=>page.go(motion)},
      {label:t.musicDance, value:toggle(model.music),detail:t.musicHint,pick:()=>{ model.update({music:!model.music}); page.reload(); }},
      {label:r.frequency, value:toggle(active),detail:r.frequencyHint,pick:async()=>{
        await assistant(api,"/settings",{version,companion:{murmurEnabled:!active}},undefined,"PUT");
        page.reload();
      }},
    ];
    if (active) {
      rows.push({label:copy.interval, value:r.frequencyOptions[view.frequency],pick:()=>page.go(next => {
        next.show(copy.frequency,(["often","normal","quiet"] as const).map(frequency=>({
          label:r.frequencyOptions[frequency],pick:async()=>{await save(view,{frequency});next.back();},
        })));
      })});
      const until = settings.companion?.murmurSnoozedUntil;
      if (until && until > Date.now()) rows.push({label:copy.pausedUntil + new Date(until).toLocaleTimeString("zh-CN")});
      else rows.push({label:copy.pause,pick:async()=>{
        await assistant(api,"/mutations",{version,requestId:crypto.randomUUID(),action:"companion.snooze"});
        page.reload();
      }});
    }
    rows.push({label:r.hourly, value:toggle(view.hourly),detail:r.hourlyHint,pick:async()=>{await save(view,{hourly:!view.hourly});page.reload();}},
      {label:r.break, value:r.interval(view.breakMinutes),detail:r.breakHint,pick:()=>page.go(next=>{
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
      {label:copy.top, value:toggle(model.top),pick:()=>{ model.update({top:!model.top}); page.reload(); }},
      {label:copy.through, value:toggle(model.through),detail:copy.restore,pick:()=>{ model.update({through:!model.through}); page.close(); }},
    ];
    if (enabled !== undefined) rows.push({label:copy.startup, value:toggle(enabled),pick:async()=>{
      await api.system("startup",{enabled:!enabled});page.reload();
    }});
    else rows.push({label:api.trial ? copy.trial : copy.unknown});
    rows.push({label:copy.shortcut,detail:shortcut || copy.unavailable},
      {label:"Maneki", value:api.version,detail:api.trial?copy.trialService:copy.service});
    page.show(copy.desktop,rows);
  };
  const settings:Screen = page=>page.show(copy.settings,[
    {label:copy.appearance,detail:characters[model.character],pick:()=>page.go(appearance)},
    {label:copy.daily,detail:r.movementOptions[model.motion]+copy.dailyHint,pick:()=>page.go(daily)},
    {label:copy.alerts,detail:copy.alertHint,pick:()=>page.go(providers)},
    {label:copy.connect,detail:copy.connectionHint,pick:()=>page.go(connections)},
    {label:copy.desktop,detail:copy.desktopHint,pick:()=>page.go(desktop)},
  ]);
  return {settings,appearance,daily,motion};
}
