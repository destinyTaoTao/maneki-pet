import {
  routineBreakMinutes, routineFrequencyHours, type RoutineView, type WeatherPlace,
} from "@maneki-pet/core";
import type { AssistantStore } from "./assistant-store.js";
import { AssistantError } from "./assistant-settings.js";
import {
  cityFrom, currentReading, findCities, placeText, publicPlace, readWeather,
  type City, type Reading, type WeatherRequest,
} from "./weather.js";

const storageKey = "routine.v1";
const hour = 3_600_000;
const candidateTtl = 10 * 60_000;
const options = ["frequency", "hourly", "breakMinutes", "morning", "placeId"];
type Preferences = Omit<RoutineView, "place" | "forecast">;
type Saved = Preferences & { place: City | null; forecast: Reading | null };
type Input = Record<string, unknown>;
type Pending = { client: string; controller: AbortController };
type Choices = { at: number; cities: City[]; expiry: ReturnType<typeof setTimeout> };

function settings(raw: Input, place: City | null): Preferences {
  const { frequency, breakMinutes, hourly, morning, version } = raw;
  if (typeof version !== "number" || !Number.isSafeInteger(version) || version < 0 ||
      typeof frequency !== "string" || !Object.hasOwn(routineFrequencyHours, frequency) ||
      !routineBreakMinutes.some(value => value === breakMinutes) ||
      typeof hourly !== "boolean" || typeof morning !== "boolean" || (morning && !place)) {
    throw new AssistantError(400, "routine_invalid");
  }
  return { version, frequency, hourly, breakMinutes, morning } as Preferences;
}

function restore(raw: string | null, now: number): Saved {
  const empty: Saved = {
    version: 0, frequency: "often", hourly: false, breakMinutes: 0, morning: false, place: null, forecast: null,
  };
  if (raw === null) return empty;
  try {
    const parsed: Input = JSON.parse(raw);
    const place = parsed.place === null ? null : cityFrom(parsed.place);
    if (place === undefined) return empty;
    const forecast = place ? currentReading(parsed.forecast, now) ?? null : null;
    return { ...settings(parsed, place), place, forecast };
  } catch {
    // 损坏的选项不能开启后台网络请求，也不能阻止守夜或提醒启动。
    return empty;
  }
}

export class DailyRoutine {
  private state: Saved;
  private stopped = false;
  private readonly choices = new Map<string, Choices>();
  private searching: Pending | undefined;
  private refreshing: (Pending & { promise: Promise<RoutineView> }) | undefined;
  private nextSearch = 0;
  private nextRead = 0;

  constructor(
    private readonly store: Pick<AssistantStore, "get" | "set">,
    private readonly now: () => number,
    private readonly changed: (frequencyChanged: boolean) => void,
    private readonly send: WeatherRequest = (url, init) => fetch(url, init),
  ) {
    this.state = restore(store.get(storageKey), now());
  }

  get frequency() { return this.state.frequency; }

  view(): RoutineView {
    const { place, forecast, ...prefs } = this.state;
    const reading = currentReading(forecast, this.now());
    return {
      ...prefs, place: place && publicPlace(place),
      forecast: reading ? {
        date: reading.date, updatedAt: reading.updatedAt, low: reading.low, high: reading.high,
        code: reading.code, precipitation: reading.precipitation,
      } : null,
    };
  }

  update(client: string, body: Input): RoutineView {
    this.check(body.version);
    const keys = Object.keys(body).filter(key => key !== "version");
    if (!keys.length || keys.some(key => !options.includes(key))) throw new AssistantError(400, "routine_invalid");
    let place = this.state.place;
    if (body.placeId === null) place = null;
    else if ("placeId" in body) {
      const choices = this.choices.get(client);
      const age = choices && (this.now() - choices.at);
      const city = age !== undefined && age >= 0 && age < candidateTtl ?
        choices?.cities.find(item => item.id === body.placeId) : undefined;
      if (!city) throw new AssistantError(400, "weather_place_expired");
      place = city;
    }
    const prefs = settings({
      ...this.state, ...body, version: this.state.version + 1,
      ...(body.placeId === null && !("morning" in body) && { morning: false }),
    }, place);
    const changed = place?.id !== this.state.place?.id;
    const reset = changed || body.placeId === null;
    const next = { ...prefs, place, forecast: reset ? null : this.state.forecast };
    const schedule = prefs.frequency !== this.state.frequency;
    this.save(next);
    if (reset) {
      this.refreshing?.controller.abort();
      this.refreshing = undefined;
    }
    if (body.placeId === null) this.clearSearch();
    this.changed(schedule);
    return this.view();
  }

  async search(client: string, body: Input): Promise<WeatherPlace[]> {
    const name = placeText(body.name);
    if (!name || [...name].length < 2 || Object.keys(body).length !== 1) throw new AssistantError(400, "weather_query_invalid");
    if (this.stopped) throw new AssistantError(409, "routine_conflict");
    if (this.searching || this.now() < this.nextSearch) throw new AssistantError(429, "weather_busy");
    this.nextSearch = this.now() + 1500;
    const controller = new AbortController();
    this.searching = { client, controller };
    this.forget(client);
    try {
      const cities = await findCities(this.send, name, controller.signal);
      if (controller.signal.aborted) throw new AssistantError(409, "routine_conflict");
      if (cities.length) {
        const expiry = setTimeout(() => this.forget(client), candidateTtl);
        expiry.unref();
        this.choices.set(client, { at: this.now(), cities, expiry });
      }
      return cities.map(publicPlace);
    } finally {
      if (this.searching?.controller === controller) this.searching = undefined;
    }
  }

  async refresh(client: string, body: Input): Promise<RoutineView> {
    this.check(body.version);
    if (Object.keys(body).length !== 1) throw new AssistantError(400, "routine_invalid");
    const { place } = this.state;
    if (!place) throw new AssistantError(409, "weather_disabled");
    const view = this.view();
    if (view.forecast && this.now() - view.forecast.updatedAt < hour) return view;
    if (this.refreshing) return this.refreshing.promise;
    if (this.now() < this.nextRead) throw new AssistantError(429, "weather_busy");
    const controller = new AbortController();
    this.nextRead = this.now() + 4000;
    const promise = readWeather(this.send, place, controller.signal, this.now).then(forecast => {
      if (controller.signal.aborted || place.id !== this.state.place?.id) throw new AssistantError(409, "routine_conflict");
      // 刷新期间报时等选项可以独立更新，必须合入最新版本。
      this.save({ ...this.state, forecast });
      this.changed(false);
      return this.view();
    }).catch(error => {
      if (controller.signal.aborted) throw new AssistantError(409, "routine_conflict");
      // 这里只限制主动重试，主窗的自动晨报仍至少间隔五分钟。
      this.nextRead = this.now() + 30_000;
      throw error;
    }).finally(() => {
      if (this.refreshing?.controller === controller) this.refreshing = undefined;
    });
    this.refreshing = { controller, client, promise };
    return promise;
  }

  revoke(client: string) {
    this.forget(client);
    if (this.searching?.client === client) this.searching.controller.abort();
    if (this.refreshing?.client === client) this.refreshing.controller.abort();
  }

  stop() {
    this.stopped = true;
    this.clearSearch();
    this.refreshing?.controller.abort();
  }

  private check(version: unknown) {
    if (!Number.isSafeInteger(version)) throw new AssistantError(400, "routine_invalid");
    if (this.stopped || version !== this.state.version) throw new AssistantError(409, "routine_conflict");
  }

  private save(next: Saved) {
    try { this.store.set(storageKey, JSON.stringify(next)); }
    catch { throw new AssistantError(503, "routine_write_failed"); }
    this.state = next;
  }

  private forget(client: string) {
    clearTimeout(this.choices.get(client)?.expiry);
    this.choices.delete(client);
  }

  private clearSearch() {
    this.searching?.controller.abort();
    this.searching = undefined;
    for (const client of this.choices.keys()) this.forget(client);
  }
}
