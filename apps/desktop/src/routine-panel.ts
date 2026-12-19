import {
  routineBreakMinutes, routineFrequencyHours, type RoutineView, type RoutineChanges, type RoutineFrequency,
  type WeatherPlace,
} from "@maneki-pet/core";
import { assistantCall, AssistantClientError } from "./assistant-client.js";
import { desktopMotionModes, isMotionMode } from "./desktop-physics.js";
import type { MotionPreference } from "./desktop-motion.js";
import { button, el } from "./panel-elements.js";
import { routineText as t } from "./routine-text.js";
import "./routine-panel.css";

function choice(name: string, entries: [string, string][]) {
  const control = el("select");
  control.setAttribute("aria-label", name);
  for (const [value, label] of entries) {
    const option = el("option", label);
    option.value = value;
    control.append(option);
  }
  return control;
}

function row(label: string, hint: string, control: HTMLElement) {
  const field = el("label");
  field.className = "routine-field";
  field.append(el("strong", label), control, el("small", hint));
  return field;
}

function toggle(name: string) {
  const control = el("input");
  control.type = "checkbox";
  control.setAttribute("role", "switch");
  control.setAttribute("aria-label", name);
  return control;
}

export function createRoutinePanel(deps: {
  token(): Promise<string>;
  perform(work: () => Promise<void>): Promise<void>;
  windows: boolean;
  travel: MotionPreference | undefined;
  preview?: HTMLElement;
}) {
  const root = el("section");
  root.className = "routine";
  const controls: HTMLSelectElement[] = [];
  const syncMotion = () => {
    for (const control of controls) control.value = deps.travel?.current() ?? "off";
  };
  function movementField(hint: string) {
    const movement = choice(t.movement, desktopMotionModes.map(mode => [mode, t.movementOptions[mode]]));
    controls.push(movement);
    movement.addEventListener("change", () => {
      if (isMotionMode(movement.value)) deps.travel?.setMode(movement.value);
      syncMotion();
    });
    return row(t.movement, hint, movement);
  }
  if (deps.windows && deps.travel) {
    root.append(movementField(t.movementHint));
    deps.preview?.append(movementField(t.previewMovementHint));
    syncMotion();
  }
  const frequency = choice(t.frequency, Object.keys(routineFrequencyHours)
    .map(key => [key, t.frequencyOptions[key as RoutineFrequency]]));
  frequency.className = "routine-frequency";
  const hourly = toggle(t.hourly);
  const rest = choice(t.break, routineBreakMinutes.map(n => [String(n), t.interval(n)]));
  const breaks = row(t.break, t.breakHint, rest);
  breaks.hidden = !deps.windows;
  const city = el("strong", t.disabled);
  const weather = el("section");
  weather.className = "routine-weather";
  const heading = el("div");
  heading.append(el("h3", t.weather), city);
  const forecast = el("p");
  forecast.className = "routine-forecast";
  const buttons = el("div");
  const refresh = button(t.refresh, () => void request("refresh"));
  const clear = button(t.clear, () => void save({ placeId: null }));
  buttons.append(refresh, clear);
  const morning = toggle(t.morning);
  const morningRow = row(t.morning, t.morningHint, morning);
  const query = el("input");
  query.type = "search";
  query.className = "routine-query";
  query.setAttribute("aria-label", t.city);
  query.setAttribute("aria-describedby", "weather-consent");
  query.placeholder = t.placeholder;
  query.autocomplete = "off";
  query.minLength = 2;
  query.maxLength = 64;
  query.required = true;
  const search = el("form");
  search.className = "routine-search";
  const submit = el("button", t.search);
  submit.type = "submit";
  search.append(query, submit);
  const consent = el("small", t.consent);
  consent.id = "weather-consent";
  const results = el("div");
  results.className = "routine-results";
  const notice = el("p");
  notice.className = "routine-status";
  notice.setAttribute("role", "status");
  weather.append(heading, forecast, notice, buttons, morningRow, consent, search, results, el("small", t.sources));
  root.append(row(t.frequency, t.frequencyHint, frequency), row(t.hourly, t.hourlyHint, hourly), breaks, weather);

  let value: RoutineView | undefined;
  let open = false;
  let generation = 0;
  let writing = false;
  let stale = false;
  let deferredRead = false;
  let pending: AbortController | undefined;
  function render() {
    const disabled = writing || !value;
    clear.disabled = disabled;
    frequency.disabled = hourly.disabled = rest.disabled = morning.disabled =
      submit.disabled = refresh.disabled = query.disabled = disabled || !!pending;
    frequency.value = value?.frequency ?? "often";
    rest.value = String(value?.breakMinutes ?? 0);
    hourly.checked = value?.hourly ?? false;
    morning.checked = value?.morning ?? false;
    city.textContent = value?.place ? t.place(value.place) : t.disabled;
    buttons.hidden = morningRow.hidden = forecast.hidden = !value?.place;
    const reading = value?.forecast;
    forecast.textContent = !value?.place ? "" : reading
      ? t.forecast(reading, stale || Date.now() - reading.updatedAt >= 3600_000) : t.noForecast;
  }

  const code = (error: unknown) => error instanceof AssistantClientError ? error.code : "";
  function failure(error: unknown, reading = false) {
    notice.textContent = reading && ["weather_unavailable", "weather_busy"].includes(code(error)) ?
      t.retryWeather : t.errors[code(error)] ?? t.failure;
  }
  function cancel() {
    generation++;
    pending?.abort();
    pending = undefined;
  }
  async function load(message = "") {
    if (!open) return;
    if (writing || pending) { deferredRead = true; return; }
    const current = ++generation;
    if (!value) notice.textContent = t.loading;
    try {
      const token = await deps.token();
      if (generation !== current) return;
      const result = await assistantCall<RoutineView>(token, "/routine");
      if (generation !== current) return;
      value = result;
      notice.textContent = message;
    } catch (error) {
      if (generation !== current) return;
      value = undefined;
      notice.textContent = error instanceof AssistantClientError && [403, 404].includes(error.status ?? 0) ?
        t.unsupported : t.offline;
    }
    render();
  }

  function settle() {
    render();
    if (deferredRead && !pending && !writing) {
      deferredRead = false;
      void load(notice.textContent ?? "");
    }
  }
  async function save(changes: RoutineChanges) {
    if (!open || !value || writing) return;
    const version = value.version;
    if ("placeId" in changes) {
      cancel();
      results.replaceChildren();
    }
    const current = ++generation;
    writing = true;
    notice.textContent = "";
    render();
    let chosen = false;
    await deps.perform(async () => {
      try {
        const token = await deps.token();
        const next = await assistantCall<RoutineView>(token, "/routine", { version, ...changes }, "PUT");
        if (generation !== current) return;
        value = next;
        if ("placeId" in changes) {
          query.value = "";
          stale = false;
          chosen = !!next.place;
        }
        notice.textContent = t.saved;
      } catch (error) {
        if (generation !== current) return;
        failure(error);
        if (code(error) === "routine_conflict") deferredRead = true;
      } finally {
        writing = false;
        if (chosen && current === generation) render();
        else settle();
      }
    });
    if (chosen && generation === current) await request("refresh");
  }

  async function request(kind: "search" | "refresh") {
    if (!open || !value || pending || writing) return;
    const name = query.value.trim();
    if (kind === "search" && name.length < 2) {
      notice.textContent = t.errors.weather_query_invalid!;
      return;
    }
    const current = ++generation;
    const controller = pending = new AbortController();
    const version = value.version;
    notice.textContent = kind === "search" ? t.searching : t.refreshing;
    results.replaceChildren();
    render();
    try {
      const token = await deps.token();
      if (generation !== current) return;
      const options = { signal: controller.signal, timeoutMs: 6500 };
      if (kind === "search") {
        const found = await assistantCall<WeatherPlace[]>(token, "/weather/search", { name }, "POST", options);
        if (generation !== current) return;
        notice.textContent = found.length ? t.select : t.noResults;
        for (const item of found) results.append(button(t.place(item), () => void save({ placeId: item.id })));
        (results.firstElementChild as HTMLElement | null)?.focus();
      } else {
        const updated = await assistantCall<RoutineView>(token, "/weather/refresh", { version }, "POST", options);
        if (generation !== current) return;
        value = updated;
        stale = false;
        notice.textContent = "";
      }
    } catch (error) {
      if (generation !== current) return;
      failure(error, kind === "refresh");
      if (kind === "refresh") {
        stale = true;
        // 跨城市午夜后旧读数可能已失效。只重读 Runtime 当日缓存，不再请求天气服务。
        if (value?.forecast) {
          value = { ...value, forecast: null };
          deferredRead = true;
        }
      }
      if (code(error) === "routine_conflict") deferredRead = true;
    } finally {
      if (generation === current) {
        pending = undefined;
        settle();
      }
    }
  }

  search.addEventListener("submit", event => { event.preventDefault(); void request("search"); });
  query.addEventListener("input", () => { results.replaceChildren(); notice.textContent = ""; });
  frequency.addEventListener("change", () => void save({ frequency: frequency.value as RoutineFrequency }));
  hourly.addEventListener("change", () => void save({ hourly: hourly.checked }));
  rest.addEventListener("change", () => void save({ breakMinutes: Number(rest.value) as RoutineView["breakMinutes"] }));
  morning.addEventListener("change", () => void save({ morning: morning.checked }));
  render();
  return {
    root, syncMotion,
    show() { open = true; void load(); },
    refresh: load,
    hide() {
      open = false;
      cancel();
      deferredRead = false;
      query.value = "";
      results.replaceChildren();
      value = undefined;
      stale = false;
      notice.textContent = "";
      render();
    },
  };
}
