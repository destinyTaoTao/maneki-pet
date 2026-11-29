import type { PetState } from "@maneki-pet/core";

export { expressionStates } from "@maneki-pet/core";
type ExpressionState = PetState;
const PRIORITY: ExpressionState[] = ["waiting_input", "working", "thinking", "error", "celebrating", "sleeping"];

/** 短租约只仲裁表现，不代表任务状态或交付记录。 */
export class ExpressionStateFeed {
  private readonly sources = new Map<string, { clientId: string; state: ExpressionState; expiresAt: number }>();
  private timer: ReturnType<typeof setInterval> | undefined;
  private state: PetState = "idle";
  private observedState: PetState | null = null;

  constructor(private readonly deps: { active(clientId: string): boolean; publish(state: PetState): void }) {}

  update(clientId: string, sourceId: string, state: ExpressionState): boolean {
    this.refresh();
    const key = `${clientId}:${sourceId}`;
    if (state === "idle") this.sources.delete(key);
    else {
      if (!this.sources.has(key) && this.sources.size >= 64) return false;
      this.sources.set(key, { clientId, state, expiresAt: Date.now() + 15_000 });
    }
    this.refresh();
    if (this.sources.size && !this.timer) {
      this.timer = setInterval(() => this.refresh(), 1_000);
      this.timer.unref();
    }
    return true;
  }

  /** 观察状态由观察器自己的有效期驱动，与外部表达的 15 秒租约独立。 */
  setObservedState(state: PetState | null): void {
    this.observedState = state;
    this.refresh();
  }

  current(): PetState {
    this.refresh();
    return this.state;
  }

  revokeClient(clientId: string): void {
    let removed = false;
    for (const [key, source] of this.sources) {
      if (source.clientId === clientId) {
        this.sources.delete(key);
        removed = true;
      }
    }
    if (removed) this.refresh();
  }

  close(): void {
    clearInterval(this.timer);
    this.timer = undefined;
    this.sources.clear();
  }

  private refresh(): void {
    const now = Date.now();
    const activeClients = new Map<string, boolean>();
    const states = new Set<ExpressionState>();
    if (this.observedState) states.add(this.observedState);
    for (const [key, source] of this.sources) {
      if (source.expiresAt <= now) {
        this.sources.delete(key);
        continue;
      }
      let active = activeClients.get(source.clientId);
      if (active === undefined) {
        active = this.deps.active(source.clientId);
        activeClients.set(source.clientId, active);
      }
      if (active) states.add(source.state);
      else this.sources.delete(key);
    }
    const next = PRIORITY.find((state) => states.has(state)) ?? "idle";
    if (next !== this.state) {
      this.state = next;
      this.deps.publish(next);
    }
    if (!this.sources.size) {
      clearInterval(this.timer);
      this.timer = undefined;
    }
  }
}
