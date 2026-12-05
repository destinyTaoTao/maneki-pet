import type { CompanionUtterance } from "@maneki-pet/core";
export interface WaitingBubble {
  source: string;
  label: string;
  activate(): void;
  others: { label: string; activate(): void } | undefined;
}
type BubbleValue = { utteranceId:string; text:string; mode:"automatic"|"manual"|"important"|"external"|"usage"; utterance?:CompanionUtterance; waiting?: WaitingBubble; openUsage?: () => void };
const WAITING_DURATION_MS = 6000;

/** 单槽气泡的定时器属于其展示实例，不影响后继内容。 */
export class CompanionBubble {
  private current:BubbleValue|null=null; private timer:ReturnType<typeof setTimeout>|undefined; private busy=false;
  private reading = false;
  constructor(private readonly deps:{render:(value:BubbleValue|null)=>void;playAction:(id:string)=>void;restoreLatest:()=>void}){}
  show(utterance:CompanionUtterance):boolean {
    if(utterance.mode==="automatic"&&(this.busy||(this.current && this.current.mode!=="automatic")))return false;
    this.replace({utteranceId:utterance.utteranceId,text:utterance.text,mode:utterance.mode,utterance},6000);
    if(utterance.actionId)this.deps.playAction(utterance.actionId);return true;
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
  showUsage(id: string, text: string, openUsage: () => void): boolean {
    if (this.busy || (this.current && this.current.mode !== "automatic")) return false;
    this.replace({ utteranceId: id, text, mode: "usage", openUsage }, 6000);
    return true;
  }
  dropUsage(id = this.current?.utteranceId): void {
    if (id && this.current?.mode === "usage") this.dismiss(id);
  }
  showExternal(id:string,text:string,duration:number):void {
    if (!this.busy && (!this.current || this.current.mode === "automatic" || this.current.mode === "external")) {
      this.replace({utteranceId:id,text,mode:"external"},duration);
    }
  }
  dropExternal():void {if(this.current?.mode==="external")this.dismiss(this.current.utteranceId);}
  showFeedback(id:string,text:string):void {this.replace({utteranceId:id,text,mode:"manual"},4000);}
  setUserBusy(value:boolean):void {this.busy=value;if(value&&this.current&&this.current.mode!=="manual")this.dismiss(this.current.utteranceId);}
  dropAutomatic():void {if(this.current?.mode==="automatic")this.dismiss(this.current.utteranceId);}
  private replace(value: BubbleValue, duration: number): void {
    clearTimeout(this.timer);
    this.reading = false;
    if (this.current?.utterance?.actionId) this.deps.restoreLatest();
    this.current = value;
    this.timer = setTimeout(() => this.dismiss(value.utteranceId), duration);
    this.deps.render(value);
  }
  dismiss(id:string):void {if(this.current?.utteranceId!==id)return;clearTimeout(this.timer);const hadAction=!!this.current.utterance?.actionId;this.current=null;this.deps.render(null);if(hadAction||this.busy)this.deps.restoreLatest();}
  dispose():void {clearTimeout(this.timer);this.current=null;this.deps.render(null);}
}
