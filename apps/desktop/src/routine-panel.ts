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

interface PillGroup {
  root: HTMLElement;
  setValue(value: string): void;
  setDisabled(disabled: boolean): void;
}

/** 分段胶囊组：直接点选，避免在桌宠面板里弹出生硬的原生下拉框。 */
function pillGroup(
  name: string,
  entries: [string, string][],
  onSelect: (value: string) => void,
  extraClass = "",
): PillGroup {
  const root = el("div");
  root.className = extraClass ? `routine-pills ${extraClass}` : "routine-pills";
  root.setAttribute("role", "group");
  root.setAttribute("aria-label", name);
  const items = new Map<string, HTMLButtonElement>();
  let current = entries[0]?.[0] ?? "";
  let isDisabled = false;

  for (const [value, label] of entries) {
    const control = button(label, () => {
      if (isDisabled || value === current) return;
      onSelect(value);
    });
    control.dataset.value = value;
    control.setAttribute("aria-pressed", String(value === current));
    items.set(value, control);
    root.append(control);
  }

  return {
    root,
    setValue(value: string) {
      current = value;
      for (const [key, control] of items) {
        control.setAttribute("aria-pressed", String(key === value));
      }
    },
    setDisabled(disabled: boolean) {
      isDisabled = disabled;
      for (const control of items.values()) control.disabled = disabled;
    },
  };
}

function pillField(label: string, hint: string, group: PillGroup) {
  const field = el("div");
  field.className = "routine-field routine-field-pills";
  field.append(el("strong", label), el("small", hint), group.root);
  return field;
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
  resetScroll?(): void;
}) {
  const root = el("section");
  root.className = "routine";
  const motionControls: PillGroup[] = [];
  const previewOptions = el("details");
  previewOptions.className = "routine-preview";
  const previewTitle = el("summary");
  const syncMotion = () => {
    const mode = deps.travel?.current() ?? "off";
    previewTitle.textContent = t.currentMovement(t.movementOptions[mode]);
    for (const control of motionControls) control.setValue(mode);
  };
  function movementField(hint: string) {
    const movement = pillGroup(
      t.movement,
      desktopMotionModes.map(mode => [mode, t.movementOptions[mode]]),
      value => {
        if (isMotionMode(value)) deps.travel?.setMode(value);
        syncMotion();
      },
      "routine-motion-pills",
    );
    motionControls.push(movement);
    return pillField(t.movement, hint, movement);
  }
  const movement = deps.windows && deps.travel ? movementField(t.movementHint) : undefined;
  if (movement && deps.preview) {
    previewOptions.append(previewTitle, movementField(t.previewMovementHint));
    previewOptions.addEventListener("toggle", () => {
      if (previewOptions.open) previewOptions.scrollIntoView({ block: "start" });
    });
    deps.preview.append(previewOptions);
  }
  syncMotion();
  const frequency = pillGroup(
    t.frequency,
    Object.keys(routineFrequencyHours).map(key => [key, t.frequencyOptions[key as RoutineFrequency]]),
    value => void save({ frequency: value as RoutineFrequency }),
    "routine-frequency",
  );
  const hourly = toggle(t.hourly);
  const rest = pillGroup(
    t.break,
    routineBreakMinutes.map(n => [String(n), t.interval(n)]),
    value => void save({ breakMinutes: Number(value) as RoutineView["breakMinutes"] }),
  );
  const breaks = pillField(t.break, t.breakHint, rest);
  const city = el("strong", t.disabled);
  const weather = el("section");
  weather.className = "routine-weather";
  const heading = el("div");
  heading.append(el("h3", t.weather), city);
  const forecast = el("p");
  forecast.className = "routine-forecast";
  const buttons = el("div");
  buttons.className = "routine-weather-actions";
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
  weather.append(heading, forecast, buttons, morningRow, consent, search, results, el("small", t.sources));
  const companion = el("section");
  companion.append(pillField(t.frequency, t.frequencyHint, frequency), row(t.hourly, t.hourlyHint, hourly));
  const pages: [keyof typeof t.sections, HTMLElement][] = [];
  if (movement) pages.push(["motion", movement]);
  pages.push(["companion", companion]);
  if (deps.windows) pages.push(["breaks", breaks]);
  pages.push(["weather", weather]);
  const first = pages[0]![0];
  const sections = pillGroup(t.heading, pages.map(([id]) => [id, t.sections[id]]), selectSection);
  sections.root.className = "routine-sections";
  root.append(sections.root, notice);
  pages.forEach(([id, page], index) => {
    page.id = "routine-" + id;
    page.dataset.routinePage = id;
    page.hidden = id !== first;
    sections.root.children[index]!.setAttribute("aria-controls", page.id);
    root.append(page);
  });

  function selectSection(id: string) {
    if (!weather.hidden && id !== "weather") {
      if (pending) {
        cancel();
        settle();
      }
      query.value = "";
      results.replaceChildren();
      if (value && !writing) notice.textContent = "";
    }
    if (notice.textContent === t.saved) notice.textContent = "";
    for (const [key, page] of pages) page.hidden = key !== id;
    sections.setValue(id);
    deps.resetScroll?.();
  }

  let value: RoutineView | undefined;
  let open = false;
  let generation = 0;
  let writing = false;
  let stale = false;
  let deferredRead = false;
  let reading: AbortController | undefined;
  let pending: AbortController | undefined;
  function render() {
    const disabled = writing || !value;
    clear.disabled = disabled;
    const busy = disabled || !!pending;
    frequency.setDisabled(busy);
    rest.setDisabled(busy);
    hourly.disabled = morning.disabled = submit.disabled = refresh.disabled = query.disabled = busy;
    frequency.setValue(value?.frequency ?? "often");
    rest.setValue(String(value?.breakMinutes ?? 0));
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
    reading?.abort();
    pending?.abort();
    pending = undefined;
  }
  async function load(message = "") {
    if (!open) return;
    if (writing || pending) { deferredRead = true; return; }
    reading?.abort();
    const { signal } = reading = new AbortController();
    const current = ++generation;
    if (!value) notice.textContent = t.loading;
    try {
      const token = await deps.token();
      if (generation !== current) return;
      const result = await assistantCall<RoutineView>(token, "/routine", undefined, "GET", { signal });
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
    reading?.abort();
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
    reading?.abort();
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
  hourly.addEventListener("change", () => void save({ hourly: hourly.checked }));
  morning.addEventListener("change", () => void save({ morning: morning.checked }));
  render();
  return {
    root, syncMotion,
    show() { open = true; selectSection(first); void load(); },
    refresh: load,
    hide() {
      open = false;
      previewOptions.open = false;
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
