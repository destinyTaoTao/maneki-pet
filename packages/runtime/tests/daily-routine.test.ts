import { afterEach, expect, it, vi } from "vitest";
import { mkdtempSync, rmSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { DailyRoutine } from "../src/daily-routine.js";
import { RuntimeStore } from "../src/store.js";
import { hashToken } from "../src/auth.js";
import { startFetchCompatibleRuntime } from "./fetch-compatible-runtime.js";

const start = Date.UTC(2026, 10, 14, 8);
const hour = 3600_000;
const place = { id: 101, name: "云城", region: "云省", country: "示例" };
const search = { results: [{ ...place, admin1: "云省", latitude: 20.334, longitude: 117.556, timezone: "UTC" }] };
const forecast = { timezone: "UTC", daily: {
  time: ["2026-11-14"], weather_code: [61], temperature_2m_min: [4.5],
  temperature_2m_max: [15.1], precipitation_probability_max: [66],
} };
const cleanups: (() => void)[] = [];
afterEach(() => {
  cleanups.splice(0).forEach(stop => stop());
  vi.useRealTimers();
});
function pendingResponse() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>(finish => { resolve = finish; });
  return { promise, resolve };
}

function setup() {
  const runtime = new RuntimeStore(":memory:");
  const db = runtime.assistantStore();
  let now = start;
  const changed = vi.fn();
  const send = vi.fn(async (url: URL, _options: RequestInit) =>
    Response.json(url.hostname.startsWith("geocoding-") ? search : forecast));
  const make = () => new DailyRoutine(db, () => now, changed, send);
  const r = make();
  cleanups.push(() => { r.stop(); runtime.close(); });
  async function select() {
    expect(await r.search("a", { name: place.name })).toEqual([place]);
    return r.update("a", { version: 0, placeId: 101, morning: true });
  }
  return { r, make, db, changed, send, select, advance: (ms: number) => { now += ms; } };
}

it("首次、普通选项变更和重开均离线，拒绝越界选项与写入竞争", async () => {
  const { r, send, changed, make } = setup();
  expect(r.view()).toEqual({ version: 0, frequency: "often", hourly: false, breakMinutes: 0, place: null, morning: false, forecast: null });
  for (const body of [{}, { version: 0 }, { version: "0", hourly: true }, { frequency: "always" },
    { hourly: 1 }, { breakMinutes: 15 }, { placeId: 101 }, { morning: true }, { place: {} },
    { latitude: 1 }, { url: "https://example.invalid/" }]) {
    expect(() => r.update("a", { version: 0, ...body })).toThrow();
  }
  await expect(r.refresh("a", { version: 0 })).rejects.toMatchObject({ code: "weather_disabled" });
  expect(r.update("a", { version: 0, frequency: "quiet", breakMinutes: 45, hourly: true })).toMatchObject({ version: 1 });
  expect(() => r.update("a", { version: 0, hourly: false })).toThrow("routine_conflict");
  expect(changed).toHaveBeenCalledExactlyOnceWith(true);
  expect(make().view()).toEqual(r.view());
  expect(send).not.toHaveBeenCalled();
});

it("搜索只发送城市名，归属和有效期独立，缓存与预报不含坐标", async () => {
  const { r, send, advance, make, changed } = setup();
  for (const name of ["a", "xx\ncity", "x".repeat(65), "https://example.invalid", "\u202eTest", 3]) {
    await expect(r.search("a", { name })).rejects.toMatchObject({ status: 400 });
  }
  await expect(r.search("a", { name: "云城", url: "anything" })).rejects.toMatchObject({ status: 400 });
  expect(send).not.toHaveBeenCalled();
  expect(await r.search("a", { name: " 云城 " })).toEqual([place]);
  expect(() => r.update("b", { version: 0, placeId: 101 })).toThrow("weather_place_expired");
  await expect(r.search("a", { name: "云城" })).rejects.toMatchObject({ status: 429 });
  advance(600_000);
  expect(() => r.update("a", { version: 0, placeId: 101 })).toThrow("weather_place_expired");
  await r.search("a", { name: "云城" });
  r.update("a", { version: 0, placeId: 101, morning: true });
  await expect(r.refresh("a", { version: 0 })).rejects.toMatchObject({ status: 409 });
  await expect(r.refresh("a", { version: 1, latitude: 20 })).rejects.toMatchObject({ status: 400 });
  const [one, two] = await Promise.all([r.refresh("a", { version: 1 }), r.refresh("b", { version: 1 })]);
  expect(one).toEqual(two);
  expect(one.place).toEqual(place);
  expect(one.forecast).toEqual({ date: "2026-11-14", updatedAt: start + 600_000, low: 4.5, high: 15.1, code: 61, precipitation: 66 });
  expect(changed.mock.calls).toEqual([[false], [false]]);
  const [query, options] = send.mock.calls[0]!;
  expect(query.origin + query.pathname).toBe("https://geocoding-api.open-meteo.com/v1/search");
  expect(query.searchParams.get("name")).toBe("云城");
  expect(options).toMatchObject({ method: "GET", redirect: "error", credentials: "omit" });
  expect(options.headers).toBeUndefined();
  const weather = send.mock.calls[2]![0];
  expect(weather.origin + weather.pathname).toBe("https://api.open-meteo.com/v1/forecast");
  expect(weather.searchParams.get("latitude")).toBe("20.33");
  expect(weather.searchParams.get("longitude")).toBe("117.56");
  expect(weather.searchParams.get("name")).toBeNull();
  const restored = make();
  expect(restored.view()).toEqual(one);
  advance(hour - 1);
  expect(await restored.refresh("a", { version: 1 })).toEqual(one);
  expect(send).toHaveBeenCalledTimes(3);
  restored.stop();
  advance(1);
  send.mockRejectedValueOnce(new Error("internal request detail"));
  await expect(r.refresh("a", { version: 1 })).rejects.toMatchObject({ code: "weather_unavailable" });
  expect(r.view()).toEqual(one);
  await expect(r.refresh("a", { version: 1 })).rejects.toMatchObject({ status: 429 });
  advance(29_999);
  await expect(r.refresh("a", { version: 1 })).rejects.toMatchObject({ status: 429 });
  expect(send).toHaveBeenCalledTimes(4);
  advance(1);
  expect((await r.refresh("a", { version: 1 })).forecast?.updatedAt).toBe(start + 600_000 + hour + 30_000);
  advance(24 * hour);
  expect(r.view().forecast).toBeNull();
  expect(send).toHaveBeenCalledTimes(5);
});

it.each(["disable", "revoke", "stop", "switch"])("在途结果在 %s 后无法回填", async action => {
  const { r, send, advance, select, make } = setup();
  await select();
  const pending = pendingResponse();
  send.mockReturnValueOnce(pending.promise);
  const request = r.refresh("a", { version: 1 });
  const signal = send.mock.calls[1]![1].signal;
  if (action === "disable") r.update("a", { version: 1, placeId: null });
  if (action === "stop") r.stop();
  if (action === "revoke") r.revoke("a");
  if (action === "switch") {
    advance(4_000);
    send.mockResolvedValueOnce(Response.json({ results: [{ ...search.results[0], id: 103, name: "星城" }] }));
    await r.search("b", { name: "星城" });
    r.update("b", { version: 1, placeId: 103 });
  }
  expect(signal?.aborted).toBe(true);
  pending.resolve(Response.json(forecast));
  await expect(request).rejects.toMatchObject({ status: 409 });
  const restored = make().view();
  expect(restored.forecast).toBeNull();
  if (action === "disable") expect(restored).toMatchObject({ place: null, morning: false });
  if (action === "switch") expect(restored.place?.name).toBe("星城");
});

it("天气关闭也取消在途搜索、清除旧候选和已保存预报", async () => {
  const { r, send, select, advance, make } = setup();
  await select();
  await r.refresh("a", { version: 1 });
  advance(4_000);
  const pending = pendingResponse();
  send.mockReturnValueOnce(pending.promise);
  const searching = r.search("b", { name: "云城" });
  r.update("a", { version: 1, placeId: null });
  pending.resolve(Response.json(search));
  await expect(searching).rejects.toMatchObject({ status: 409 });
  for (const client of ["a", "b"]) expect(() => r.update(client, { version: 2, placeId: 101 })).toThrow("weather_place_expired");
  expect(make().view()).toMatchObject({ version: 2, place: null, forecast: null, morning: false });
});

it("超时、跳转及坏数据只暴露固定错误，不落库；搜索过滤有害文本与非法坐标", async () => {
  const { r, send, advance } = setup();
  send.mockResolvedValueOnce(Response.json({ results: [
    { ...search.results[0], name: "bad\nline" }, { ...search.results[0], admin1: "host\u202emock" },
    { ...search.results[0], latitude: 105 }, ...Array.from({ length: 7 }, (_, i) => ({ ...search.results[0], id: i + 100 })),
  ] }));
  const choices = await r.search("a", { name: "云城" });
  expect(choices.map(c => c.id)).toEqual([100, 101, 102, 103, 104]);
  r.update("a", { version: 0, placeId: 101 });
  for (const response of [Response.redirect("https://example.invalid/"), Response.json({ extra: "a".repeat(70_000) }),
    Response.json({ ...forecast, daily: { ...forecast.daily, time: ["2026-11-13"] } }),
    Response.json({ ...forecast, daily: { ...forecast.daily, weather_code: ["<svg>"] } }),
    Response.json({ ...forecast, daily: { ...forecast.daily, precipitation_probability_max: [300] } })]) {
    advance(hour);
    send.mockResolvedValueOnce(response);
    await expect(r.refresh("a", { version: 1 })).rejects.toMatchObject({ code: "weather_unavailable" });
    expect(r.view().forecast).toBeNull();
  }
  vi.useFakeTimers();
  send.mockImplementationOnce((_url, options) => new Promise((_resolve, reject) => {
    options.signal!.addEventListener("abort", () => reject(new Error("sensitive location")));
  }));
  const check = expect(r.search("a", { name: "云城" })).rejects.toMatchObject({ code: "weather_unavailable" });
  await vi.advanceTimersByTimeAsync(5500);
  await check;
});

it("已保存的异常配置不会引发后台请求，失败写入不改变当前偏好", () => {
  const { r, db, make, send, changed } = setup();
  db.set("routine.v1", '{"version":2,"morning":true,"place":{"name":"ALERT","latitude":899}}');
  expect(make().view()).toMatchObject({ version: 0, morning: false, place: null, frequency: "often" });
  vi.spyOn(db, "set").mockImplementation(() => { throw new Error("no space left"); });
  expect(() => r.update("a", { version: 0, hourly: true })).toThrow("routine_write_failed");
  expect(r.view().hourly).toBe(false);
  expect(changed).not.toHaveBeenCalled();
  expect(send).not.toHaveBeenCalled();
});

it("隔离 HTTP 拒绝普通助手、设置与观察授权，桌面和管理权限共享乐观版本", async () => {
  const dir = mkdtempSync(join(tmpdir(), "maneki-routine-"));
  const runtime = await startFetchCompatibleRuntime({ configDir: dir });
  const base = "http://127.0.0.1:" + runtime.port + "/v1/assistant";
  try {
    const request = (token: string, path: string, method = "GET", body?: unknown) => fetch(base + path, {
      method, headers: { authorization: "Bearer " + token, "content-type": "application/json" },
      ...(body !== undefined && { body: JSON.stringify(body) }),
    });
    for (const [id, scopes] of Object.entries({ old: ["assistant", "settings"], observe: ["observe"], desktop: ["desktop"] })) {
      runtime.store.createClient({ clientId: id, name: id, tokenHash: hashToken(id), scopes, createdAt: new Date().toISOString() });
      if (id !== "desktop") {
        for (const [path, method] of [["/routine", "GET"], ["/routine", "PUT"], ["/weather/search", "POST"], ["/weather/refresh", "POST"]] as const) {
          expect((await request(id, path, method, method === "GET" ? undefined : {})).status).toBe(403);
        }
      }
    }
    for (const path of ["/routine", "/snapshot"]) {
      const response = await request("desktop", path);
      expect(response.status).toBe(200);
      expect(response.headers.get("cache-control")).toBe("no-store");
      await response.text();
    }
    const changed = await request("desktop", "/routine", "PUT", { version: 0, frequency: "quiet" });
    expect(await changed.json()).toMatchObject({ frequency: "quiet", version: 1 });
    expect((await request(runtime.rootToken, "/routine", "PUT", { version: 0, hourly: true })).status).toBe(409);
    expect((await request(runtime.rootToken, "/weather/refresh", "POST", { version: 1 })).status).toBe(409);
    expect((await request("desktop", "/weather/search", "POST", { name: "x", url: "bad" })).status).toBe(400);
    expect(await (await request(runtime.rootToken, "/snapshot")).text()).not.toContain("frequency");
  } finally {
    await runtime.stop();
    rmSync(dir, { force: true, recursive: true });
  }
}, 20_000);
