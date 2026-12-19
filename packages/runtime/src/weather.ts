import { companionDayKey, validTimeZone, type WeatherPlace, type DailyForecast } from "@maneki-pet/core";
import { AssistantError } from "./assistant-settings.js";

export type City = WeatherPlace & { latitude: number; longitude: number };
export type Reading = DailyForecast & { zone: string };
export type WeatherRequest = (url: URL, options: RequestInit) => Promise<Response>;
const limit = 64 * 1024;
const isObject = (item: unknown): item is Record<string, unknown> =>
  !!item && typeof item === "object" && !Array.isArray(item);
const inRange = (value: unknown, min: number, max: number): value is number =>
  typeof value === "number" && Number.isFinite(value) && value >= min && value <= max;

// 只接受地名需要的字符。先检查控制字符再 trim，禁止双向覆盖与换行。
export function placeText(value: unknown, optional = false): string | undefined {
  if (optional && (value == null || value === "")) return "";
  if (typeof value !== "string" || value.length > 64 ||
      !/^[\p{L}\p{M}\p{N} .,'’·()（）-]+$/u.test(value) || !/\p{L}/u.test(value)) return;
  return value.trim();
}

export function cityFrom(value: unknown): City | undefined {
  if (!isObject(value)) return;
  const { id, latitude, longitude } = value;
  const name = placeText(value.name);
  const region = placeText(value.region, true);
  const country = placeText(value.country, true);
  if (!name || region === undefined || country === undefined || !inRange(id, 1, Number.MAX_SAFE_INTEGER) ||
      !Number.isInteger(id) || !inRange(latitude, -90, 90) || !inRange(longitude, -180, 180)) return;
  return { id, name, region, country, latitude: +latitude.toFixed(2), longitude: +longitude.toFixed(2) };
}

export function publicPlace({ id, name, region, country }: City): WeatherPlace {
  return { id, name, region, country };
}

/** 以所选城市当地日期判定有效性，跨午夜和系统时间回拨均不复用。 */
export function currentReading(value: unknown, now: number): Reading | undefined {
  if (!isObject(value)) return;
  const { date, zone, updatedAt, low, high, code, precipitation } = value;
  if (typeof zone !== "string" || zone.length > 64 || !validTimeZone(zone) || date !== companionDayKey(now, zone) ||
      !inRange(updatedAt, 0, now) || !Number.isSafeInteger(updatedAt) || companionDayKey(updatedAt, zone) !== date ||
      !inRange(low, -110, 70) || !inRange(high, low, 70) || !inRange(code, 0, 99) || !Number.isInteger(code) ||
      !(precipitation === null || inRange(precipitation, 0, 100))) return;
  return { date, zone, updatedAt, low, high, code, precipitation };
}

async function json(send: WeatherRequest, url: URL, signal: AbortSignal): Promise<unknown> {
  const deadline = new AbortController();
  const timer = setTimeout(() => deadline.abort(), 4500);
  try {
    const stop = AbortSignal.any([signal, deadline.signal]);
    const response = await send(url, { method: "GET", redirect: "error", credentials: "omit", signal: stop });
    if (!response.ok || response.redirected || !response.body || Number(response.headers.get("content-length")) > limit ||
        !/^application\/json(?:\s*;|$)/i.test(response.headers.get("content-type") ?? "")) {
      await response.body?.cancel();
      throw Error();
    }
    const chunks: Buffer[] = [];
    let bytes = 0;
    for await (const chunk of response.body) {
      bytes += chunk.length;
      if (bytes > limit) throw Error();
      chunks.push(Buffer.from(chunk));
    }
    stop.throwIfAborted();
    return JSON.parse(Buffer.concat(chunks).toString("utf8"));
  } catch {
    // 只把本机的固定失败原因交给调用者，不透出 URL 或服务端文本。
    if (signal.aborted) throw new AssistantError(409, "routine_conflict");
    throw new AssistantError(503, "weather_unavailable");
  } finally {
    clearTimeout(timer);
  }
}

export async function findCities(send: WeatherRequest, name: string, signal: AbortSignal): Promise<City[]> {
  const url = new URL("https://geocoding-api.open-meteo.com/v1/search");
  url.search = new URLSearchParams({ name, count: "5", language: "zh", format: "json" }).toString();
  const data = await json(send, url, signal);
  if (!isObject(data) || data.error || (data.results !== undefined && !Array.isArray(data.results))) {
    throw new AssistantError(503, "weather_unavailable");
  }
  const cities: City[] = [];
  for (const row of data.results ?? []) {
    if (!isObject(row)) continue;
    const city = cityFrom({ ...row, region: row.admin1 });
    if (city && !cities.some(other => other.id === city.id)) cities.push(city);
    if (cities.length === 5) break;
  }
  return cities;
}

export async function readWeather(send: WeatherRequest, city: City, signal: AbortSignal, now: () => number): Promise<Reading> {
  const url = new URL("https://api.open-meteo.com/v1/forecast");
  url.search = new URLSearchParams({
    latitude: String(city.latitude), longitude: String(city.longitude), timezone: "auto", forecast_days: "1",
    daily: "temperature_2m_min,temperature_2m_max,weather_code,precipitation_probability_max",
  }).toString();
  const data = await json(send, url, signal);
  if (!isObject(data) || !isObject(data.daily)) throw new AssistantError(503, "weather_unavailable");
  const first = (item: unknown) => Array.isArray(item) && item.length === 1 ? item[0] : undefined;
  const daily = data.daily;
  const updatedAt = now();
  const reading = currentReading({
    zone: data.timezone, date: first(daily.time), updatedAt, low: first(daily.temperature_2m_min),
    high: first(daily.temperature_2m_max), code: first(daily.weather_code),
    precipitation: first(daily.precipitation_probability_max),
  }, updatedAt);
  if (!reading) throw new AssistantError(503, "weather_unavailable");
  return reading;
}
