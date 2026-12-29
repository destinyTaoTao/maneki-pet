import { desktopText as copy } from "./text.js";
import {
  observationHostLabel, observationHosts, petStates, usageProviders, type CompanionBusyReason,
  type ObservationHost, type PetState, type RoutineView, type UsageProvider,
} from "@maneki-pet/core";
import { CompanionClient } from "../companion-client.js";
import { CompanionBubble, type BubbleValue } from "../companion-bubble.js";
import { DailyCompanion } from "../daily-companion.js";
import { isMotionMode } from "../desktop-physics.js";
import { MusicDance } from "../music-dance.js";
import { idleBehavior, petBehavior } from "../pet-behavior.js";
import { petVariantForPack, preferredPackOrder } from "../pet-wardrobe.js";
import type { RuntimeEvent, WsReady } from "../runtime-client.js";
import { waitingTarget } from "../session-return.js";
import { UsageAlerts } from "../usage-alerts.js";
import { WaitingNotices } from "../waiting-notices.js";
import { uiText } from "../ui-text.js";
import { alertRead, assistant, type NativeApi } from "./api.js";
import { connectionsScreen } from "./connections.js";
import { NativeMenu, plain, type Screen } from "./menu.js";
import { progressScreens } from "./progress.js";
import { quotaScreens } from "./quota.js";
import { actions, playback, settingsScreens, type Character, type Model } from "./settings.js";

const choose = (names: string[]) => names[Math.floor(Math.random()*names.length)]!;
type Presence = {visible: boolean; reduced: boolean; fullscreen: boolean; drag: boolean; moving: boolean};

export function createDesktop(api: NativeApi) {
  const {send,storage} = api;
  let closed = false, paired = false, online = false;
  let activitySeq = 0, generation = 0, observations = 0, dndRevision = 0, stateRevision = 0;
  let previous = "", previousLeaseState = "";
  let expression: PetState | undefined;
  let lastIdle = performance.now(), lastApproach = -Infinity;
  let presence: Presence = {visible:true,reduced:false,fullscreen:false,drag:false,moving:false};
  let current: BubbleValue | null = null;
  let bubbleId = 0;
  let badge = "", runningSince: number | undefined;
  let revealOnFallback = false;
  let pending:ReturnType<typeof setTimeout>|undefined;
  const motion = storage.getItem("maneki.desktopMotion");
  const model: Model = {
    character: preferredPackOrder(storage.getItem("maneki.selectedPack"))[0] as Character,
    motion: isMotionMode(motion) ? motion : "off",
    music: storage.getItem("maneki.musicDance") === "true",
    top: storage.getItem("maneki.alwaysOnTop") !== "false",
    through:false, dnd:undefined,
    update(changes) {
      Object.assign(model,changes);
      if (changes.character) {
        storage.setItem("maneki.selectedPack",model.character);
        bubble.dropCharacterLine();
      }
      if (changes.motion) storage.setItem("maneki.desktopMotion",model.motion);
      if (changes.top !== undefined) storage.setItem("maneki.alwaysOnTop",String(model.top));
      if (changes.music !== undefined) music.setEnabled(model.music);
      sync();
    },
    syncDaily: view => daily.apply(view),
    async toggleDnd() {
      const revision = ++dndRevision;
      const enabled = model.dnd === undefined
        ? !(await api.exchange<{enabled:boolean}>("GET","/v1/dnd")).enabled : !model.dnd;
      if (revision !== dndRevision) return;
      const result = await api.exchange<{enabled:boolean}>("POST","/v1/dnd",{enabled});
      if (revision === dndRevision) setDnd(result.enabled);
    },
  };

  const menu = new NativeMenu(frame => {
    if (revealOnFallback && frame.kind === "page") {
      revealOnFallback = false;
      if (model.through) model.update({through:false});
    }
    send(frame);
  }, opened => {
    if (!opened) revealOnFallback = false;
    activitySeq++;
    lastIdle = performance.now();
    bubble.setUserBusy(opened || presence.drag);
    sync();
  });
  const visible = () => !closed && presence.visible && !presence.fullscreen;
  const available = () => visible() && online && model.dnd === false && !menu.visible && !presence.drag;
  const idle = () => available() && expression === "idle" && !current;
  function play(clip: string, auto = false) {
    if (actions.some(id=>id===clip)) send({kind:"play",clip,auto});
  }
  function sendBubble(value: BubbleValue | null) {
    send({kind:"bubble",id:bubbleId,text:plain(value?.text,220),
      heading:plain(value?.waiting?.source || (value?.usage ? copy.quotaAlert : value?.mode==="important" ? copy.reminder : ""),72),
      more:plain(value?.waiting?.others?.label,48),
      interactive:!!value?.waiting || !!value?.openUsage || value?.mode==="important"});
  }
  const bubble = new CompanionBubble({
    render(value) {
      const wasReading = current?.waiting;
      current = value;
      if (closed) return;
      badge = "";
      // 销毁被悬停的原生气泡后，旧 HWND 不会再发送移出消息。
      if (wasReading && !value?.waiting) queueMicrotask(() => {
        if (!closed && !current?.waiting) waiting.setReading(false);
      });
      bubbleId++;
      sendBubble(value);
      sync();
    },
    playAction(clip) { if (!presence.reduced && !presence.moving && expression === "idle") play(clip); },
    restoreLatest:()=>send({kind:"restore"}),
  });
  const companion = new CompanionClient({
    call:(path,body)=>assistant(api,path,body as object | undefined),
    beforeShow: async()=>visible(),
    show:utterance=>visible() && bubble.show(utterance),
    reconnect:()=>api.reconnect(),wallNow:Date.now,monoNow:()=>performance.now(),
    onDropAutomatic:()=>bubble.dropAutomatic(),
  });
  const daily = new DailyCompanion({
    storage,now:Date.now,visible,available:()=>idle() && !presence.moving,
    scene:readIdle=>api.system("scene",{readIdle}),
    weather:version=>assistant<RoutineView>(api,"/weather/refresh",{version}),
    show:text=>bubble.showDaily(crypto.randomUUID(),text),
  });
  const music = new MusicDance({
    storage,playing:()=>api.system("music"),
    canDance:()=>idle() && !presence.moving && !presence.reduced,
    dance:()=>play("dance",true),stop:()=>send({kind:"stopAutomatic"}),
  });

  const overviewLabel = (count:number) => count > 1 ? uiText.otherWaiting(count-1) : uiText.overview;
  const waiting = new WaitingNotices((event,count) => {
    if (!available() || count < 1) return false;
    const {host,projectName,summary} = event.payload;
    if (!observationHosts.includes(host as ObservationHost) || typeof projectName!=="string") return false;
    const target = waitingTarget(event.payload);
    return bubble.showWaiting(event.eventId,plain(summary) || uiText.waitingFallback(projectName),{
      source:observationHostLabel[host as ObservationHost]+" · "+projectName,
      label:uiText.viewWaiting, activate:()=>target
        ? menu.open(progress.locate(target),progress.progress) : menu.open(progress.progress,home),
      others: {label:overviewLabel(count),activate:()=>menu.open(progress.overview,home)},
    });
  },id=>bubble.dismiss(id),count=>{
    if (!current?.waiting?.others) return;
    current.waiting.others.label = overviewLabel(count);
    sendBubble(current);
  });

  const alerts = new Map<UsageProvider,UsageAlerts>();
  for (const provider of usageProviders) {
    alerts.set(provider,new UsageAlerts(provider,{
      storage,read:()=>alertRead(api,provider),
      show:notice=>available() && bubble.showUsage(crypto.randomUUID(),notice,target=>{
        menu.open(target==="overview" ? quota.usage : quota.single(target),home);
      }),
      hide:()=>bubble.dropUsage(provider),
    }));
  }
  const connections = connectionsScreen(api);
  const progress = progressScreens(api,connections,targets=>waiting.presented(targets),()=>observations);
  const quota = quotaScreens(api,id=>alerts.get(id)!);
  const {settings} = settingsScreens(api,model,connections,quota.providers);
  const home:Screen = page => page.show(copy.pet,[
    {label:copy.progress,detail:expression==="waiting_input"?copy.waiting: copy.sessions,pick:()=>page.go(progress.progress)},
    {label:copy.quota,detail:copy.plan,pick:()=>page.go(quota.usage)},
    {label:copy.say,pick:async()=>{
      await api.pair();
      if (page.signal.aborted) return;
      if (!companion.isReady()) {
        bubble.showFeedback(crypto.randomUUID(),copy.connecting);
      } else {
        try { await companion.say(); }
        catch (error) {
          if (page.signal.aborted) return;
          if ((error as {status?:number})?.status !== 429) throw error;
          bubble.showFeedback(crypto.randomUUID(),copy.slowDown);
        }
      }
      page.close();
    }},
    {label:uiText.dndLabel, value:(model.dnd===undefined?copy.syncing:model.dnd?copy.on:copy.off),pick:async()=>{await model.toggleDnd();page.close();}},
    {label:copy.settings,pick:()=>page.go(settings)},
  ], {quick:true});

  function syncBadge() {
    const now = performance.now();
    const running = expression === "working" || expression === "thinking";
    runningSince = running ? runningSince ?? now : undefined;
    if (current) return;
    const minutes = runningSince === undefined ? 0 : Math.floor((now-runningSince)/60_000);
    const free = visible() && online && !menu.visible && !presence.drag && !model.through;
    const label = !free ? "" : expression === "waiting_input" ? uiText.overviewWaiting :
      !running ? "" : minutes >= 5 ? uiText.overviewBusy(minutes) :
        expression === "thinking" ? uiText.overviewPhases.thinking : uiText.overviewPhases.working;
    if (label === badge) return;
    badge = label;
    send({kind:"bubble",id:++bubbleId,text:label,heading:"",interactive:true,compact:true});
  }
  function sync() {
    if (closed) return;
    const display = {
      kind:"display", character:model.character,motion:model.motion,clip:playback(expression ?? "idle"),
      available:idle() && !presence.reduced,top:model.top,through:model.through,dnd:model.dnd===true,
      connected:online && expression!==undefined && model.dnd!==undefined,
    };
    const json=JSON.stringify(display);
    if (previous!==json) { previous=json;send(display); }
    syncBadge();
    const reasons:CompanionBusyReason[] = [];
    if (menu.visible) reasons.push("panel");
    if (presence.drag) reasons.push("drag");
    if (expression!=="idle" || (current && current.mode!=="automatic")) reasons.push("important");
    const character = petVariantForPack(model.character);
    const state = {visible:visible(),busyReasons:reasons,activitySeq,...(character!=="custom" && {character})};
    const lease = JSON.stringify(state);
    if (lease !== previousLeaseState) {
      previousLeaseState = lease;
      companion.setDisplayState(state);
    }
    if (!available() || expression!=="idle") lastIdle = performance.now();
    for (const alert of alerts.values()) alert.setAvailable(paired && available() && !!expression && expression!=="waiting_input");
    music.setAvailable(idle() && !presence.reduced);
    if (available() && !current) queueMicrotask(()=>{if(!closed && available())waiting.resumePending();});
  }
  function setDnd(value:boolean) {
    model.dnd=value;
    if (value) {
      waiting.clear();
      bubble.dropExternal();
      bubble.dropAutomatic();
      bubble.dropUsage();
    }
    sync();
    if (menu.screen === home && !menu.submitting) menu.redraw();
  }
  function setState(value:unknown) {
    if (petStates.some(s=>s===value)) {
      expression = value as PetState;
      if (expression!=="idle") send({kind:"preview",clip:""});
      sync();
    }
  }

  async function connected(ready: WsReady, access: boolean) {
    const at = ++generation;
    const d = ++dndRevision, e = ++stateRevision;
    online = true;
    paired = access;
    model.dnd = undefined;
    expression = undefined;
    sync();
    const snapshots = Promise.all([
      api.exchange<{enabled:boolean}>("GET","/v1/dnd").then(reply=>{
        if (at===generation && d===dndRevision && typeof reply.enabled==="boolean") setDnd(reply.enabled);
      }),
      api.exchange<{state:string}>("GET","/v1/expressions/state").then(reply=>{
        if (at===generation && e===stateRevision) setState(reply.state);
      }),
    ]);
    if (paired) {
      void refreshDaily();
      await Promise.all([snapshots,companion.connected(ready)]);
    } else await snapshots;
  }
  async function refreshDaily() {
    const at = generation;
    const view = await assistant<RoutineView>(api,"/routine").catch(()=>undefined);
    if (at===generation && view) daily.apply(view);
  }

  function disconnected() {
    generation++;
    observations++;
    online = paired = false;
    expression = model.dnd = undefined;
    clearTimeout(pending);
    progress.cancelLocation("disconnected");
    companion.disconnected();
    daily.apply();
    waiting.clear();
    bubble.dropAutomatic();
    bubble.dropExternal();
    sync();
  }
  function event(message: RuntimeEvent) {
    if (!online || !message?.payload || closed) return;
    const {kind,payload,eventId}=message;
    switch (kind) {
      case "expression.state":
        stateRevision++;
        setState(payload.state);
        break;
      case "dnd.changed":
        if (typeof payload.enabled === "boolean") { dndRevision++; setDnd(payload.enabled); }
        break;
      case "observations.waiting":
      case "observations.waiting_cleared":
        if (kind==="observations.waiting") send({kind:"preview",clip:""});
        if (visible() && model.dnd===false) waiting.receive(message);
        break;
      case "expression.say":
        if (available() && typeof payload.text==="string" && typeof payload.ttlMs==="number" && payload.ttlMs>=2000 && payload.ttlMs<=15000) {
          bubble.showExternal(eventId,payload.text,payload.ttlMs,payload.reason);
        }
        break;
      case "expression.play":
        if (idle() && typeof payload.action==="string" && !presence.reduced && !presence.moving) play(payload.action,true);
        break;
      case "assistant.reminder":
        if (paired && available() && typeof payload.body==="string") bubble.showImportant(eventId,plain(payload.body,220));
        break;
      case "notification.sent":
        if (available()) bubble.showImportant(eventId,[plain(payload.title),plain(payload.body)].filter(Boolean).join(" · "));
        break;
      case "assistant.observations_changed":
        observations++;
        clearTimeout(pending);
        pending=setTimeout(()=>{
          if (progress.showingList(menu.screen)) menu.refresh();
        },250);
        break;
      case "assistant.changed":
        if (paired && payload.routine===true) void refreshDaily();
        if (paired && menu.screen===progress.history) menu.refresh();
        break;
      default: if (paired && kind.startsWith("assistant.companion")) companion.onEvent(message);
    }
  }
  function open(target: unknown) {
    switch(target) {
      case "home": return menu.open(home);
      case "progress": return menu.open(progress.progress,home);
      case "overview": return menu.open(progress.overview,home);
      case "locate":
        revealOnFallback = true;
        return menu.open(progress.locate(),progress.progress);
      case "usage": return menu.open(quota.usage,home);
      case "settings": return menu.open(settings,home);
    }
  }
  async function input(data: Record<string, unknown>) {
    if (closed) return;
    switch (data.action) {
      case "open": open(data.target); break;
      case "presented":
        if (typeof data.rev==="number" && typeof data.offset==="number" && typeof data.count==="number") {
          menu.presented(data.rev,data.offset,data.count);
        }
        break;
      case "choose":
        if (typeof data.rev==="number" && typeof data.index==="number") {
          await menu.choose(data.rev,data.index,typeof data.input==="string" ? data.input : "");
        }
        break;
      case "back": menu.back(); break;
      case "close":menu.close();break;
      case "dnd":
        try {await model.toggleDnd();}
        catch { bubble.showFeedback(crypto.randomUUID(),copy.dndError); previous=""; sync(); }
        break;
      case "top":model.update({top:!model.top});break;
      case "through":model.update({through:!model.through});break;
      case "show":model.update({through:false});break;
      case "presence":{
        const held = presence.drag;
        presence={visible:data.visible===true,reduced:data.reduced===true,fullscreen:data.fullscreen===true,drag:data.drag===true,moving:data.moving===true};
        if (held!==presence.drag) activitySeq++;
        bubble.setUserBusy(menu.visible || presence.drag);
        if (!visible()) {
          waiting.clear();
          progress.cancelLocation("hidden");
        }
        sync();
        break;
      }
      case "moved":storage.setItem("maneki.position",JSON.stringify([data.x,data.y]));break;
      case "tap":
        activitySeq++;
        lastIdle=performance.now();
        if (expression && ["working","waiting_input","thinking"].includes(expression)) open("progress");
        else {play(choose(petBehavior(model.character).tap));sync();}
        break;
      case "hover":{
        const action=idleBehavior(petBehavior(model.character),new Date().getHours()).approach;
        if (idle() && action.length && !presence.reduced && performance.now()-lastApproach>=30_000) {
          lastApproach=performance.now();
          play(choose(action),true);
        }
        break;
      }
      case "bubble":
        if (badge && data.id===bubbleId) return open("overview");
        if (current && data.id===bubbleId) {
          const value=current;
          value.openUsage?.();
          bubble.dismiss(value.utteranceId);
          if (data.more===true && value.waiting?.others) value.waiting.others.activate();
          else if (value.waiting) value.waiting.activate();
          else if (value.mode==="important") menu.open(progress.history,progress.progress);
        }
        break;
      case "reading":
        if (current?.waiting && data.id===bubbleId) {
          waiting.setReading(!!data.value);
          bubble.setWaitingReading(!!data.value);
        }
        break;
      case "resume":companion.invalidate();lastIdle=performance.now();break;
    }
  }

  const timer = setInterval(()=>{
    companion.checkClock();
    if (!online) return;
    syncBadge();
    if (paired) void daily.tick().catch(()=>{});
    if (!model.music) return;
    void music.check();
  },5_000);
  // 仅在当前循环自然结束后点播，不用高频定时器抢占用户动作。
  function cycle() {
    const {idleSeconds,idle:clips}=idleBehavior(petBehavior(model.character),new Date().getHours());
    if (!idle() || presence.reduced || presence.moving || performance.now()-lastIdle<idleSeconds*1000) return;
    lastIdle=performance.now();
    play(choose(clips),true);
  }
  function dispose() {
    if (closed) return;
    closed=true;
    clearInterval(timer);
    for (const alarm of alerts.values()) alarm.setAvailable(false);
    disconnected();
    companion.dispose();
    bubble.dispose();
    menu.close();
  }
  const location=storage.getItem("maneki.position");
  if (location) send({kind:"position",value:JSON.parse(location)});
  sync();
  return {input,event,connected,disconnected,dispose,cycle};
}
