import { expect, it, vi } from "vitest";
import type { RoutineView } from "@maneki-pet/core";
import { DailyCompanion } from "./daily-companion.js";
import { CompanionBubble } from "./companion-bubble.js";

const minute = 60_000;
const basic: RoutineView = { version: 0, frequency: "often", hourly: false, breakMinutes: 0,
  place: null, morning: false, forecast: null };
const city = { id: 10, name: "锦城", region: "", country: "示例" };
function create(changes: Partial<RoutineView> = {}, shared = new Map<string, string>()) {
  let clock = new Date(2026, 1, 12, 7, 58, 0).getTime();
  const current = { ...basic, ...changes };
  const state = { visible: true, available: true, fullscreen: false, idleSeconds: 0 as number | null };
  const scene = vi.fn(async (_readIdle: boolean) => ({ fullscreen: state.fullscreen, idleSeconds: state.idleSeconds }));
  const show = vi.fn((_text: string) => true);
  const weather = vi.fn(async (_version: number): Promise<RoutineView> => ({ ...current,
    forecast: { date: "2026-02-12", updatedAt: clock, low: 7, high: 17, code: 61, precipitation: 80 },
  }));
  const make = () => new DailyCompanion({
    now: () => clock, visible: () => state.visible, available: () => state.available,
    storage: { getItem: key => shared.get(key) ?? null, setItem: (key, value) => { shared.set(key, value); } },
    scene, show, weather,
  });
  const client = make();
  client.apply(current);
  async function advance(ms: number, count = 1) {
    for (let i = 0; i < count; i++) { clock += ms; await client.tick(); }
  }
  return { client, make, shared, current, show, state, scene, weather, advance };
}

it("默认全关不取场景、不联网；整点只显示一次，重启、回拨和忙碌结束不补播", async () => {
  const f = create();
  await f.advance(minute);
  expect(f.scene).not.toHaveBeenCalled();
  f.client.apply({ ...basic, hourly: true, version: 1 });
  await f.advance(minute);
  expect(f.show).toHaveBeenCalledWith(expect.stringContaining("8 点"));
  expect(f.scene).toHaveBeenCalledWith(false);
  await f.advance(2000, 12);
  const second = f.make();
  second.apply({ ...basic, hourly: true, version: 1 });
  await second.tick();
  f.state.available = false;
  await f.advance(60 * minute);
  f.state.available = true;
  await f.advance(2000);
  await f.advance(-500);
  f.state.fullscreen = true;
  await f.advance(60 * minute);
  f.state.fullscreen = false;
  await f.advance(2000);
  expect(f.show).toHaveBeenCalledTimes(1);
  expect(f.weather).not.toHaveBeenCalled();
});

it("久坐不按挂起时间累计，五分钟无输入重置，整点重叠只留一条", async () => {
  const f = create({ breakMinutes: 30 });
  await f.client.tick();
  await f.advance(15_000, 90);
  f.state.idleSeconds = 300;
  await f.advance(15_000);
  f.state.idleSeconds = 0;
  await f.advance(15_000, 60);
  await f.advance(8 * 3600_000);
  f.state.visible = false;
  await f.advance(15_000, 3);
  f.state.visible = true;
  await f.advance(15_000, 120);
  expect(f.show).not.toHaveBeenCalled();
  await f.advance(15_000);
  expect(f.show).toHaveBeenCalledOnce();
  expect(f.show).toHaveBeenCalledWith(expect.stringContaining("30 分钟"));
  f.state.idleSeconds = null;
  await f.advance(15_000, 123);
  expect(f.show).toHaveBeenCalledOnce();
  const other = create({ breakMinutes: 30, hourly: true });
  await other.advance(2 * minute);
  other.show.mockClear();
  await other.advance(15_000, 240);
  expect(other.show).toHaveBeenCalledTimes(2);
  expect(other.show.mock.calls[1]![0]).toContain("30 分钟");
});

it.each([3600_000, -15_000])("读取桌面时跳变 %d 毫秒不补发久坐提醒，并重新计时", async jump => {
  const f = create({ breakMinutes: 30 });
  await f.client.tick();
  await f.advance(15_000, 119);
  f.scene.mockImplementationOnce(async () => {
    await f.advance(jump);
    return { fullscreen: false, idleSeconds: 0 };
  });
  await f.advance(15_000);
  expect(f.show).not.toHaveBeenCalled();
  await f.advance(15_000, 120);
  expect(f.show).not.toHaveBeenCalled();
  await f.advance(15_000);
  expect(f.show).toHaveBeenCalledOnce();
});

it("场景返回时已经过了早上十点，不再请求天气", async () => {
  const f = create({ morning: true, place: city });
  f.scene.mockImplementationOnce(async () => {
    await f.advance(2000);
    return { fullscreen: false, idleSeconds: 0 };
  });
  await f.advance(122 * minute - 1000);
  expect(f.weather).not.toHaveBeenCalled();
  expect(f.show).not.toHaveBeenCalled();
});

it("晨报到首次空闲才查询，和整点互斥；相同版本的缓存变更不吞掉展示", async () => {
  const f = create({ morning: true, hourly: true, place: city });
  f.state.available = false;
  await f.client.tick();
  f.state.fullscreen = true;
  f.state.available = true;
  await f.advance(minute);
  expect(f.weather).not.toHaveBeenCalled();
  f.state.fullscreen = false;
  const reply = await f.weather(0);
  f.weather.mockClear().mockImplementation(async () => { f.client.apply(reply); return reply; });
  await f.advance(minute);
  await f.advance(2000, 10);
  expect(f.show).toHaveBeenCalledOnce();
  expect(f.show.mock.calls[0]![0]).toContain("锦城");
  expect(f.show.mock.calls[0]![0]).toContain("伞");
  expect(f.weather).toHaveBeenCalledOnce();
  expect(JSON.stringify([...f.shared])).not.toContain("锦城");
  const again = f.make();
  again.apply(f.current);
  await again.tick();
  expect(f.show).toHaveBeenCalledOnce();
});

it.each(["disable", "hidden", "busy", "fullscreen", "offline", "stale", "late"])("晨报在 %s 后不能展示迟到的预报", async action => {
  const f = create({ morning: true, place: city });
  const response = await f.weather(0);
  f.weather.mockClear().mockImplementationOnce(async () => {
    if (action === "disable") f.client.apply({ ...basic, version: 1 });
    if (action === "hidden") f.state.visible = false;
    if (action === "busy") f.state.available = false;
    if (action === "fullscreen") f.state.fullscreen = true;
    if (action === "offline") throw Error("offline");
    if (action === "stale") response.forecast!.updatedAt -= 3600_000;
    if (action === "late") await f.advance(3 * 3600_000);
    return response;
  });
  await f.client.tick();
  await f.advance(2000, 6);
  expect(f.show).not.toHaveBeenCalled();
  expect(f.weather).toHaveBeenCalledTimes(1);
});

it("日常提示使用最低气泡优先级，不能覆盖等待、手动回应或系统提醒", () => {
  const render = vi.fn();
  const bubble = new CompanionBubble({ render, playAction: vi.fn(), restoreLatest: vi.fn() });
  try {
    expect(bubble.showDaily("a", "整点")).toBe(true);
    bubble.showImportant("b", "闹钟");
    expect(bubble.showDaily("c", "天气")).toBe(false);
    expect(render).toHaveBeenLastCalledWith(expect.objectContaining({ text: "闹钟" }));
    bubble.showFeedback("d", "手动");
    expect(bubble.showDaily("e", "休息")).toBe(false);
    bubble.dismiss("d");
    bubble.showWaiting("f", "待答", { source: "dsh", label: "定位", activate() {}, others: undefined });
    expect(bubble.showDaily("g", "报时")).toBe(false);
  } finally { bubble.dispose(); }
});
