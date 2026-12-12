import * as runtimeClient from "./runtime-client.js";
import type { RuntimeEvent, WsReady } from "./runtime-client.js";

export type EventConnectionTier = "desktop" | "assistant";

export interface RuntimeEventSubscriber {
  onEvent(event: RuntimeEvent): void;
  onStateChange?(connected: boolean): void;
  onReady?(ready: WsReady): void;
}

type ConnectEvents = typeof runtimeClient.connectEvents;

/**
 * 桌面单通道本机事件中心：
 * 启动时使用 desktop 凭证建连；当助手凭证就绪且具备 desktop + express 权限时，
 * 原位升级为单条 assistant 长连接，避免同一 WebView 维护两条重复 WebSocket。
 */
export class RuntimeEventHub {
  private readonly subscribers = new Set<RuntimeEventSubscriber>();
  private activeToken: string | undefined;
  private activeTier: EventConnectionTier | undefined;
  private stopActive: (() => void) | undefined;
  private generation = 0;
  private connected = false;
  private disposed = false;

  constructor(private readonly connect: ConnectEvents = runtimeClient.connectEvents) {}

  get tier(): EventConnectionTier | undefined {
    return this.activeTier;
  }

  get isConnected(): boolean {
    return this.connected;
  }

  subscribe(subscriber: RuntimeEventSubscriber): () => void {
    if (this.disposed) return () => undefined;
    this.subscribers.add(subscriber);
    return () => {
      this.subscribers.delete(subscriber);
    };
  }

  async attach(token: string, tier: EventConnectionTier): Promise<void> {
    if (this.disposed) return;
    if (tier === "desktop" && this.activeTier === "assistant") return;
    if (this.activeToken === token && this.activeTier === tier && this.stopActive) return;
    this.activeToken = token;
    this.activeTier = tier;
    await this.open(token, false);
  }

  async reconnect(): Promise<void> {
    if (this.disposed || !this.activeToken) return;
    await this.open(this.activeToken, true);
  }

  private async open(token: string, notifyDrop: boolean): Promise<void> {
    const gen = ++this.generation;
    const previous = this.stopActive;
    this.stopActive = undefined;
    previous?.();
    if (notifyDrop && this.connected) {
      this.connected = false;
      for (const subscriber of [...this.subscribers]) subscriber.onStateChange?.(false);
    }
    const stop = await this.connect(
      token,
      (event) => {
        if (gen !== this.generation || this.disposed) return;
        for (const subscriber of [...this.subscribers]) subscriber.onEvent(event);
      },
      (connected) => {
        if (gen !== this.generation || this.disposed) return;
        this.connected = connected;
        for (const subscriber of [...this.subscribers]) subscriber.onStateChange?.(connected);
      },
      (ready) => {
        if (gen !== this.generation || this.disposed) return;
        for (const subscriber of [...this.subscribers]) subscriber.onReady?.(ready);
      },
    );
    if (gen !== this.generation || this.disposed) {
      stop();
      return;
    }
    this.stopActive = stop;
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.generation += 1;
    const stop = this.stopActive;
    this.stopActive = undefined;
    stop?.();
    this.connected = false;
    this.subscribers.clear();
  }
}

export function canShareEventStream(scopes: unknown): boolean {
  return Array.isArray(scopes) && scopes.includes("desktop") && scopes.includes("express");
}
