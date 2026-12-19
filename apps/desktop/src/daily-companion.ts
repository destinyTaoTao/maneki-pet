import type { RoutineView } from "@maneki-pet/core";
import { routineText as t } from "./routine-text.js";

const MAX_SAMPLE_GAP_MS = 45_000;

type DailyDisplay = {
  now(): number;
  visible(): boolean;
  available(): boolean;
  storage: Pick<Storage, "getItem" | "setItem">;
  scene(readIdle: boolean): Promise<{ fullscreen: boolean; idleSeconds: number | null }>;
  show(text: string): boolean;
  weather(version: number): Promise<RoutineView>;
};

function local(date: Date) {
  const day = [date.getFullYear(), date.getMonth() + 1, date.getDate()].map(v => String(v).padStart(2, "0")).join("-");
  const h = date.getHours();
  return { day, hour: day + "-" + String(h).padStart(2, "0"), morning: h >= 7 && h < 10 };
}

/** 复用可见性检查的时钟。只在有提示候选或需要取久坐样本时读取窗口几何。 */
export class DailyCompanion {
  private prefs: RoutineView | undefined;
  private epoch = 0;
  private sampling = false;
  private lastSample = 0;
  private elapsed = 0;
  private lastHour = "";
  private lastMorning = "";
  private nextWeather = 0;

  constructor(private readonly deps: DailyDisplay) {
    try {
      this.lastHour = deps.storage.getItem("maneki.lastHour") ?? "";
      this.lastMorning = deps.storage.getItem("maneki.lastMorning") ?? "";
    } catch { /* 本地存储不可写时仍在本次运行内去重。 */ }
  }

  apply(prefs?: RoutineView) {
    if (!prefs || this.prefs?.version !== prefs.version) {
      this.epoch++;
      this.nextWeather = 0;
      if (!prefs || this.prefs?.breakMinutes !== prefs.breakMinutes) this.resetBreak();
    }
    this.prefs = prefs;
  }

  private remember(key: string, value: string) {
    try { this.deps.storage.setItem(key, value); } catch { /* 内存中的标记仍有效。 */ }
  }
  private resetBreak() {
    this.lastSample = 0;
    this.elapsed = 0;
  }
  private rest(now: number, minutes: number, idle: number | null): boolean {
    const delta = now - this.lastSample;
    if (!minutes || idle === null || idle >= 300) {
      this.resetBreak();
      return false;
    }
    this.elapsed = this.lastSample && delta >= 0 && delta <= MAX_SAMPLE_GAP_MS ? this.elapsed + delta : 0;
    this.lastSample = now;
    if (this.elapsed < minutes * 60_000) return false;
    this.elapsed = 0;
    return true;
  }

  async tick(): Promise<void> {
    const prefs = this.prefs;
    if (!prefs || this.sampling || !(prefs.hourly || prefs.breakMinutes || prefs.morning)) return;
    const epoch = this.epoch;
    const now = this.deps.now();
    const date = new Date(now);
    const { day, hour, morning } = local(date);
    const hourly = prefs.hourly && date.getMinutes() === 0 && this.lastHour < hour;
    // 处于勿扰或忙碌时也消费本次整点，避免状态一恢复就补播。
    if (hourly) {
      this.lastHour = hour;
      this.remember("maneki.lastHour", hour);
    }
    if (!this.deps.visible()) { this.resetBreak(); return; }
    const sample = !!prefs.breakMinutes && (now < this.lastSample || now - this.lastSample >= 15_000);
    const weather = prefs.place && prefs.morning && morning && this.lastMorning < day && now >= this.nextWeather;
    if (!sample && (!(hourly || weather) || !this.deps.available())) return;
    const current = () => epoch === this.epoch && this.deps.visible();
    this.sampling = true;
    try {
      const scene = await this.deps.scene(sample);
      if (!current()) return;
      // 原生调用可能跨过睡眠、校时或晨报时段，不能沿用请求开始时的判断。
      const checkedAt = this.deps.now();
      if (checkedAt < now || checkedAt - now > MAX_SAMPLE_GAP_MS) {
        this.resetBreak();
        return;
      }
      const due = sample && this.rest(checkedAt, prefs.breakMinutes, scene.idleSeconds);
      if (scene.fullscreen || !this.deps.available()) return;
      if (due) {
        this.deps.show(t.stand(prefs.breakMinutes));
        this.nextWeather = checkedAt + 60_000;
      } else if (weather) {
        const checked = local(new Date(checkedAt));
        if (checked.day !== day || !checked.morning) return;
        this.nextWeather = checkedAt + 5 * 60_000;
        const { forecast, place, version, morning: enabled } = await this.deps.weather(prefs.version);
        if (!forecast || !place || !enabled || version !== prefs.version || place.id !== prefs.place?.id ||
            !current() || !this.deps.available()) return;
        // 查询过程中可能切换到全屏、开始工作、跨越晨报时段或关闭天气。
        const updated = await this.deps.scene(false);
        const finish = this.deps.now();
        const end = local(new Date(finish));
        if (current() && this.deps.available() && !updated.fullscreen && end.day === day && end.morning &&
            finish >= forecast.updatedAt && finish - forecast.updatedAt < 3600_000 &&
            this.deps.show(t.greeting(place.name, forecast))) {
          this.lastMorning = day;
          this.remember("maneki.lastMorning", day);
        }
      } else if (hourly && Math.floor(this.deps.now() / 60_000) === Math.floor(now / 60_000)) {
        this.deps.show(t.hour(date.getHours()));
      }
    } catch {
      // 无法确认全屏或当天预报时静默让位。用户可在设置页查看失败原因并手动重试。
    } finally {
      this.sampling = false;
    }
  }
}
