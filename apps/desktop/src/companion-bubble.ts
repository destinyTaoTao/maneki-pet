import type { CompanionUtterance } from "@maneki-pet/core";
import type { UsageNotice, UsageProvider } from "./usage-alerts.js";
import { usageAlertText } from "./usage-card.js";
export interface WaitingBubble {
  source: string;
  label: string;
  activate(): void;
  others: { label: string; activate(): void } | undefined;
}
export interface BubbleValue {
  utteranceId: string;
  text: string;
  mode: "automatic" | "manual" | "important" | "external" | "usage";
  utterance?: CompanionUtterance;
  waiting?: WaitingBubble;
  usage?: { notices: UsageNotice[]; startedAt: number; expiresAt: number };
  openUsage?: () => void;
  resultAction?: boolean;
}
const WAITING_DURATION_MS = 6000;
const USAGE_DURATION_MS = 6000;
const USAGE_MERGE_MS = 3000;

/** 单槽气泡的定时器属于其展示实例，不影响后继内容。 */
export class CompanionBubble {
  private current:BubbleValue|null=null; private timer:ReturnType<typeof setTimeout>|undefined; private busy=false;
  private reading = false;
  constructor(private readonly deps:{render:(value:BubbleValue|null)=>void;playAction:(id:string,...fallbacks:string[])=>void;restoreLatest:()=>void}){}
  show(utterance:CompanionUtterance):boolean {
    if(utterance.mode==="automatic"&&(this.busy||(this.current && this.current.mode!=="automatic")))return false;
    this.replace({utteranceId:utterance.utteranceId,text:utterance.text,mode:utterance.mode,utterance},6000);
    if(utterance.actionId)this.deps.playAction(utterance.actionId);return true;
  }
  showDaily(id: string, text: string): boolean {
    if (this.busy || this.current) return false;
    this.replace({ utteranceId: id, text, mode: "automatic" }, 5000);
    return true;
  }
  showImportant(id:string,text:string):void {if(!this.busy&&this.current?.mode!=="manual")this.replace({utteranceId:id,text,mode:"important"},4000);}
  showWaiting(id: string, text: string, waiting: WaitingBubble): boolean {
    if (this.busy || this.current?.mode === "manual" ||
      (this.current?.mode === "important" && !this.current.waiting)) return false;
    this.replace({ utteranceId: id, text, mode: "important", waiting }, WAITING_DURATION_MS);
    return true;
  }
  setWaitingReading(reading: boolean): void {
    if (!this.current?.waiting || this.reading === reading) return;
    this.reading = reading;
    clearTimeout(this.timer);
    if (!reading) {
      const id = this.current.utteranceId;
      this.timer = setTimeout(() => this.dismiss(id), WAITING_DURATION_MS);
    }
  }
  dropWaiting(): void {
    if (this.current?.waiting) this.dismiss(this.current.utteranceId);
  }
  get showingUsage(): boolean { return this.current?.mode === "usage"; }
  showUsage(id: string, notice: UsageNotice, open: (target: UsageProvider | "overview") => void): boolean {
    const previous = this.current?.usage;
    if (this.busy || (this.current && this.current.mode !== "automatic" && !previous)) return false;
    const now = Date.now();
    // 第一条立即展示。只在前半段原位补充另一来源，不重启计时。
    if (previous && (now < previous.startedAt || now - previous.startedAt >= USAGE_MERGE_MS ||
        previous.notices.some(item => item.provider === notice.provider))) return false;
    const expiresAt = Math.min(previous?.expiresAt ?? now + USAGE_DURATION_MS, notice.expiresAt);
    if (expiresAt <= now) return false;
    const notices = [...(previous?.notices ?? []), notice];
    const openUsage = () => {
      if (this.current?.utteranceId === id && Date.now() < expiresAt) open(previous ? "overview" : notice.provider);
    };
    this.replace({
      utteranceId: id, text: usageAlertText(notices), mode: "usage", openUsage,
      usage: { notices, startedAt: previous?.startedAt ?? now, expiresAt },
    }, expiresAt - now);
    return true;
  }
  dropUsage(provider?: UsageProvider): void {
    const current = this.current;
    if (current?.usage && (!provider || current.usage.notices.some(item => item.provider === provider))) {
      this.dismiss(current.utteranceId);
    }
  }
  showExternal(id:string,text:string,duration:number,reason?: unknown):void {
    if (!this.busy && (!this.current || this.current.mode === "automatic" || this.current.mode === "external")) {
      const resultAction = reason === "session_completed" || reason === "session_failed";
      this.replace({ utteranceId: id, text, mode: "external", resultAction }, duration);
      if (reason === "session_completed") this.deps.playAction("clap", "jump");
      if (reason === "session_failed") this.deps.playAction("head-tilt", "look-around");
    }
  }
  dropExternal():void {if(this.current?.mode==="external")this.dismiss(this.current.utteranceId);}
  showFeedback(id:string,text:string):void {this.replace({utteranceId:id,text,mode:"manual"},4000);}
  setUserBusy(value:boolean):void {this.busy=value;if(value&&this.current&&this.current.mode!=="manual")this.dismiss(this.current.utteranceId);}
  dropAutomatic():void {if(this.current?.mode==="automatic")this.dismiss(this.current.utteranceId);}
  dropCharacterLine(): void {
    if (this.current?.utterance) this.dismiss(this.current.utteranceId);
  }
  private replace(value: BubbleValue, duration: number): void {
    clearTimeout(this.timer);
    this.reading = false;
    if (this.current?.utterance?.actionId || this.current?.resultAction) this.deps.restoreLatest();
    this.current = value;
    this.timer = setTimeout(() => this.dismiss(value.utteranceId), duration);
    this.deps.render(value);
  }
  dismiss(id:string):void {
    if (this.current?.utteranceId !== id) return;
    clearTimeout(this.timer);
    if (this.current.utterance?.actionId || this.current.resultAction || this.busy) this.deps.restoreLatest();
    this.current = null;
    this.deps.render(null);
  }
  dispose():void {clearTimeout(this.timer);this.current=null;this.deps.render(null);}
}
