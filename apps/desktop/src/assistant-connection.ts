import { assistantToken, localCall } from "./assistant-client.js";
import { canShareEventStream, type RuntimeEventHub, type RuntimeEventSubscriber } from "./runtime-events.js";
import { connectEvents, ensureRuntime } from "./runtime-client.js";
import { isTauriRuntime } from "./window-drag.js";

export type PanelChange = "routine.changed" | "connected" | "disconnected" | "assistant.changed" | "assistant.observations_changed" | "dnd.changed";
export type AssistantFeed = RuntimeEventHub | { requestAccess(): Promise<void> };

/** 主窗负责配对与事件流。独立看板只读取已有凭证，用主窗转来的变化通知刷新自己的快照。 */
export function createAssistantConnection(feed: AssistantFeed | undefined, listener: RuntimeEventSubscriber) {
  let token: string | undefined;
  let startup: Promise<boolean> | undefined;
  let connecting: Promise<void> | undefined;
  let stopEvents: (() => void) | undefined;
  let shared: RuntimeEventHub | undefined;
  let generation = 0;
  let disposed = false;

  function prepare() {
    if (isTauriRuntime() && !(feed && "requestAccess" in feed)) startup = ensureRuntime().catch(() => false);
  }

  async function attach(create: boolean) {
    if (feed && "requestAccess" in feed) {
      if (token) return;
      await feed.requestAccess();
      if (!disposed) token = await assistantToken(false);
      return;
    }
    token = await assistantToken(create);
    if (disposed) return;
    const current = ++generation;
    const onEvent: RuntimeEventSubscriber["onEvent"] = event => {
      if (current === generation) listener.onEvent(event);
    };
    const onStateChange = (connected: boolean) => {
      if (current === generation) listener.onStateChange?.(connected);
    };
    const onReady: NonNullable<RuntimeEventSubscriber["onReady"]> = ready => {
      if (current === generation) listener.onReady?.(ready);
    };
    const share = feed && await localCall<{ scopes?: unknown }>(token, "/identity")
      .then(identity => canShareEventStream(identity?.scopes))
      .catch(() => false);
    if (disposed || current !== generation) return;
    if (feed && share) {
      const unsubscribe = feed.subscribe({ onEvent, onStateChange, onReady });
      shared = feed;
      try {
        await feed.attach(token, "assistant");
      } catch (error) {
        unsubscribe();
        shared = undefined;
        throw error;
      }
      if (disposed || current !== generation) {
        unsubscribe();
        shared = undefined;
      } else stopEvents = unsubscribe;
      return;
    }
    const stop = await connectEvents(token, onEvent, onStateChange, onReady);
    if (disposed || current !== generation) stop();
    else stopEvents = stop;
  }

  async function connect(create: boolean): Promise<void> {
    if (create && startup) await startup;
    if (connecting) {
      try { await connecting; }
      catch (error) { if (!create || token) throw error; }
      if (create && !token) await connect(true);
      return;
    }
    if (stopEvents || disposed) return;
    connecting = attach(create).finally(() => { connecting = undefined; });
    await connecting;
  }

  async function reconnect() {
    if (shared) {
      await connecting?.catch(() => undefined);
      if (!disposed) await shared?.reconnect();
      return;
    }
    generation++;
    stopEvents?.();
    stopEvents = undefined;
    await connecting?.catch(() => undefined);
    await connect(false);
  }

  return {
    get token() { return token; },
    prepare,
    connect,
    reconnect,
    dispose() {
      disposed = true;
      generation++;
      stopEvents?.();
    },
  };
}
