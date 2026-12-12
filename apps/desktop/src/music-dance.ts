const preference = "maneki.musicDance";
const pollInterval = 5_000;
const retryInterval = 60_000;

interface DanceOptions {
  storage: Pick<Storage, "getItem" | "setItem">;
  playing(): Promise<boolean>;
  canDance(): boolean;
  dance(): void;
  stop(): void;
}

/** 复用桌宠可见性检查，不创建后台计时器。离开空闲状态即作废在途结果。 */
export class MusicDance {
  private enabled = false;
  private available = false;
  private generation = 0;
  private nextCheck = 0;
  private inFlight = false;
  unavailable = false;

  constructor(private readonly options: DanceOptions) {
    try { this.enabled = options.storage.getItem(preference) === "true"; }
    catch { /* 存储不可用时保持关闭。 */ }
  }

  isEnabled(): boolean { return this.enabled; }

  setEnabled(enabled: boolean): void {
    this.enabled = enabled;
    this.unavailable = false;
    try { this.options.storage.setItem(preference, String(enabled)); }
    catch { /* 仅当前实例生效。 */ }
    if (!enabled) this.invalidate();
  }

  setAvailable(available: boolean): void {
    if (available === this.available) return;
    this.available = available;
    if (!available) this.invalidate();
  }

  private invalidate(): void {
    this.generation++;
    this.options.stop();
  }

  async check(): Promise<void> {
    if (!this.enabled || !this.available || this.inFlight || performance.now() < this.nextCheck ||
        !this.options.canDance()) return;
    const generation = this.generation;
    this.inFlight = true;
    this.nextCheck = performance.now() + pollInterval;
    let playing: boolean;
    try {
      playing = await this.options.playing();
    } catch {
      if (generation === this.generation) {
        this.unavailable = true;
        this.nextCheck = performance.now() + retryInterval;
      }
      return;
    } finally {
      this.inFlight = false;
    }
    if (generation !== this.generation) return;
    this.unavailable = false;
    if (playing && this.options.canDance()) this.options.dance();
  }
}
