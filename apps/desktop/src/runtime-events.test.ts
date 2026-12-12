import { describe, expect, it, vi } from "vitest";
import { canShareEventStream, RuntimeEventHub } from "./runtime-events.js";
import type { RuntimeEvent, WsReady } from "./runtime-client.js";

interface MockConnection {
  token: string;
  stop: ReturnType<typeof vi.fn>;
  emit(event: RuntimeEvent): void;
  setState(connected: boolean): void;
  ready(info: WsReady): void;
}

function createHarness() {
  const connections: MockConnection[] = [];
  const connect = vi.fn(
    async (
      token: string,
      onEvent: (event: RuntimeEvent) => void,
      onStateChange?: (connected: boolean) => void,
      onReady?: (ready: WsReady) => void,
    ) => {
      const stop = vi.fn();
      connections.push({
        token,
        stop,
        emit: onEvent,
        setState: (connected) => onStateChange?.(connected),
        ready: (info) => onReady?.(info),
      });
      return stop;
    },
  );
  return { connections, connect, hub: new RuntimeEventHub(connect) };
}

describe("RuntimeEventHub", () => {
  it("从 desktop 凭证升级为 assistant 单连接时不抖动掉线状态，且隔离旧连接事件", async () => {
    const { connections, hub } = createHarness();
    const shellEvents: string[] = [];
    const shellStates: boolean[] = [];
    const assistantReady: WsReady[] = [];
    hub.subscribe({
      onEvent: (event) => shellEvents.push(event.kind),
      onStateChange: (connected) => shellStates.push(connected),
    });
    hub.subscribe({
      onEvent: () => undefined,
      onReady: (info) => assistantReady.push(info),
    });

    await hub.attach("desktop-token", "desktop");
    expect(connections).toHaveLength(1);
    connections[0]!.setState(true);
    connections[0]!.emit({ eventId: "1", occurredAt: "t", kind: "expression.state", payload: { state: "idle" } });

    await hub.attach("assistant-token", "assistant");
    expect(connections).toHaveLength(2);
    expect(connections[0]!.stop).toHaveBeenCalledOnce();
    expect(hub.tier).toBe("assistant");
    // 升级切换期间不向上游发送虚假的离线信号。
    expect(shellStates).toEqual([true]);

    // 旧连接迟到的事件和状态变更必须被丢弃。
    connections[0]!.emit({ eventId: "stale", occurredAt: "t", kind: "stale.event", payload: {} });
    connections[0]!.setState(false);
    expect(shellEvents).toEqual(["expression.state"]);
    expect(shellStates).toEqual([true]);

    connections[1]!.ready({ connectionId: "conn-2", runtimeEpoch: "epoch-1" });
    connections[1]!.setState(true);
    connections[1]!.emit({ eventId: "2", occurredAt: "t", kind: "assistant.observations_changed", payload: {} });
    expect(assistantReady).toEqual([{ connectionId: "conn-2", runtimeEpoch: "epoch-1" }]);
    expect(shellEvents).toEqual(["expression.state", "assistant.observations_changed"]);

    // 已经升级到 assistant 后，不再退回 desktop 凭证。
    await hub.attach("desktop-token", "desktop");
    expect(connections).toHaveLength(2);
    hub.dispose();
    expect(connections[1]!.stop).toHaveBeenCalledOnce();
  });

  it("显式重连会先通知断开再用当前凭证重建单连接", async () => {
    const { connections, hub } = createHarness();
    const states: boolean[] = [];
    hub.subscribe({ onEvent: () => undefined, onStateChange: (connected) => states.push(connected) });

    await hub.attach("assistant-token", "assistant");
    connections[0]!.setState(true);
    await hub.reconnect();
    expect(connections).toHaveLength(2);
    expect(connections[0]!.stop).toHaveBeenCalledOnce();
    expect(connections[1]!.token).toBe("assistant-token");
    expect(states).toEqual([true, false]);
    connections[1]!.setState(true);
    expect(states).toEqual([true, false, true]);
    hub.dispose();
  });

  it("只允许同时具备 desktop 与 express 权限的凭证接管共享事件流", () => {
    expect(canShareEventStream(["desktop", "assistant", "settings", "express", "briefing"])).toBe(true);
    expect(canShareEventStream(["desktop", "assistant"])).toBe(false);
    expect(canShareEventStream(["express", "notify", "settings"])).toBe(false);
    expect(canShareEventStream(null)).toBe(false);
  });
});
