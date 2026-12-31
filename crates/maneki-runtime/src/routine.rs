//! 日常陪伴偏好、整点/久坐设置与可选天气缓存服务（对标 `daily-routine.ts`）。

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use maneki_core::{is_valid_break_minutes, Clock, RoutineFrequency, RoutineView, WeatherPlace};
use maneki_storage::{kv_keys, SqliteStore};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use tokio::sync::broadcast;

use crate::error::ApiError;
use crate::weather::{
    current_reading, find_cities, place_text, read_weather, StoredCity, StoredForecast,
    WeatherFetcher,
};

const FORECAST_CACHE_TTL_MS: i64 = 3_600_000;
const CANDIDATE_TTL_MS: i64 = 10 * 60_000;
const SEARCH_COOLDOWN_MS: i64 = 1_500;
const REFRESH_COOLDOWN_MS: i64 = 4_000;
const REFRESH_FAILURE_BACKOFF_MS: i64 = 30_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct SavedRoutine {
    version: u64,
    frequency: RoutineFrequency,
    hourly: bool,
    break_minutes: u16,
    morning: bool,
    place: Option<StoredCity>,
    forecast: Option<StoredForecast>,
}

impl Default for SavedRoutine {
    fn default() -> Self {
        Self {
            version: 0,
            frequency: RoutineFrequency::Often,
            hourly: false,
            break_minutes: 0,
            morning: false,
            place: None,
            forecast: None,
        }
    }
}

struct SearchChoices {
    at_ms: i64,
    cities: Vec<StoredCity>,
}

struct InflightRefresh {
    generation: u64,
    client_id: String,
    result_tx: broadcast::Sender<Result<RoutineView, ApiError>>,
}

struct Inner {
    state: SavedRoutine,
    stopped: bool,
    choices: HashMap<String, SearchChoices>,
    searching_client: Option<String>,
    search_generation: u64,
    refresh_generation: u64,
    inflight_refresh: Option<InflightRefresh>,
    next_search_at: i64,
    next_read_at: i64,
}

/// 日常陪伴与天气服务（`assistant.routine.v1`）。
pub struct DailyRoutineService {
    inner: Mutex<Inner>,
    store: Arc<Mutex<SqliteStore>>,
    clock: Arc<dyn Clock>,
    fetcher: Arc<dyn WeatherFetcher>,
    on_changed: Arc<dyn Fn(bool) + Send + Sync>,
}

impl DailyRoutineService {
    pub fn new(
        store: Arc<Mutex<SqliteStore>>,
        clock: Arc<dyn Clock>,
        fetcher: Arc<dyn WeatherFetcher>,
        on_changed: Arc<dyn Fn(bool) + Send + Sync>,
    ) -> Self {
        let now = clock.wall_utc_ms();
        let raw = store
            .lock()
            .ok()
            .and_then(|s| s.kv_get(kv_keys::ASSISTANT_ROUTINE).ok().flatten());
        let state = restore_saved(raw.as_deref(), now);
        Self {
            inner: Mutex::new(Inner {
                state,
                stopped: false,
                choices: HashMap::new(),
                searching_client: None,
                search_generation: 0,
                refresh_generation: 0,
                inflight_refresh: None,
                next_search_at: 0,
                next_read_at: 0,
            }),
            store,
            clock,
            fetcher,
            on_changed,
        }
    }

    pub fn frequency(&self) -> RoutineFrequency {
        self.inner
            .lock()
            .expect("routine mutex poisoned")
            .state
            .frequency
    }

    pub fn view(&self) -> RoutineView {
        let now = self.clock.wall_utc_ms();
        let inner = self.inner.lock().expect("routine mutex poisoned");
        project_view(&inner.state, now)
    }

    /// `PUT /v1/assistant/routine`：乐观锁版本校验 + 局部更新。
    pub fn update(&self, client_id: &str, body: &Map<String, Value>) -> Result<RoutineView, ApiError> {
        let now = self.clock.wall_utc_ms();
        let (view, frequency_changed) = {
            let mut inner = self.inner.lock().expect("routine mutex poisoned");
            check_version(&inner, body.get("version"))?;

            let allowed = ["frequency", "hourly", "breakMinutes", "morning", "placeId"];
            let update_keys: Vec<&String> = body
                .keys()
                .filter(|k| k.as_str() != "version")
                .collect();
            if update_keys.is_empty()
                || update_keys
                    .iter()
                    .any(|k| !allowed.contains(&k.as_str()))
            {
                return Err(ApiError::bad_request("routine_invalid"));
            }

            let mut next_place = inner.state.place.clone();
            let place_explicit_null = matches!(body.get("placeId"), Some(Value::Null));
            if place_explicit_null {
                next_place = None;
            } else if let Some(pid_val) = body.get("placeId") {
                let place_id = pid_val
                    .as_i64()
                    .ok_or_else(|| ApiError::bad_request("weather_place_expired"))?;
                let matched = inner.choices.get(client_id).and_then(|c| {
                    let age = now.saturating_sub(c.at_ms);
                    if (0..CANDIDATE_TTL_MS).contains(&age) {
                        c.cities.iter().find(|item| item.id == place_id).cloned()
                    } else {
                        None
                    }
                });
                let Some(city) = matched else {
                    return Err(ApiError::bad_request("weather_place_expired"));
                };
                next_place = Some(city);
            }

            let frequency = match body.get("frequency") {
                Some(v) => v
                    .as_str()
                    .and_then(RoutineFrequency::parse)
                    .ok_or_else(|| ApiError::bad_request("routine_invalid"))?,
                None => inner.state.frequency,
            };
            let hourly = match body.get("hourly") {
                Some(v) => v
                    .as_bool()
                    .ok_or_else(|| ApiError::bad_request("routine_invalid"))?,
                None => inner.state.hourly,
            };
            let break_minutes = match body.get("breakMinutes") {
                Some(v) => {
                    let m = v
                        .as_u64()
                        .and_then(|n| u16::try_from(n).ok())
                        .ok_or_else(|| ApiError::bad_request("routine_invalid"))?;
                    if !is_valid_break_minutes(m) {
                        return Err(ApiError::bad_request("routine_invalid"));
                    }
                    m
                }
                None => inner.state.break_minutes,
            };
            let morning = match body.get("morning") {
                Some(v) => v
                    .as_bool()
                    .ok_or_else(|| ApiError::bad_request("routine_invalid"))?,
                None => {
                    if place_explicit_null {
                        false
                    } else {
                        inner.state.morning
                    }
                }
            };
            if morning && next_place.is_none() {
                return Err(ApiError::bad_request("routine_invalid"));
            }

            let place_changed =
                next_place.as_ref().map(|p| p.id) != inner.state.place.as_ref().map(|p| p.id);
            let reset_forecast = place_changed || place_explicit_null;
            let frequency_changed = frequency != inner.state.frequency;

            let next = SavedRoutine {
                version: inner.state.version.saturating_add(1),
                frequency,
                hourly,
                break_minutes,
                morning,
                place: next_place,
                forecast: if reset_forecast {
                    None
                } else {
                    inner.state.forecast.clone()
                },
            };

            save_routine(&self.store, &next)?;
            inner.state = next;
            if reset_forecast {
                inner.refresh_generation = inner.refresh_generation.saturating_add(1);
                if let Some(inflight) = inner.inflight_refresh.take() {
                    let _ = inflight
                        .result_tx
                        .send(Err(ApiError::conflict("routine_conflict")));
                }
            }
            if place_explicit_null {
                inner.search_generation = inner.search_generation.saturating_add(1);
                inner.searching_client = None;
                inner.choices.clear();
            }
            (project_view(&inner.state, now), frequency_changed)
        };

        (self.on_changed)(frequency_changed);
        Ok(view)
    }

    /// `POST /v1/assistant/weather/search`：搜索候选城市（不返回经纬度）。
    pub async fn search(
        &self,
        client_id: &str,
        body: &Map<String, Value>,
    ) -> Result<Vec<WeatherPlace>, ApiError> {
        let now = self.clock.wall_utc_ms();
        if body.len() != 1 {
            return Err(ApiError::bad_request("weather_query_invalid"));
        }
        let name = place_text(body.get("name").and_then(Value::as_str), false)
            .filter(|s| s.chars().count() >= 2)
            .ok_or_else(|| ApiError::bad_request("weather_query_invalid"))?;

        let my_gen = {
            let mut inner = self.inner.lock().expect("routine mutex poisoned");
            if inner.stopped {
                return Err(ApiError::conflict("routine_conflict"));
            }
            if inner.searching_client.is_some() || now < inner.next_search_at {
                return Err(ApiError::too_many_requests("weather_busy"));
            }
            inner.next_search_at = now.saturating_add(SEARCH_COOLDOWN_MS);
            inner.search_generation = inner.search_generation.saturating_add(1);
            inner.searching_client = Some(client_id.to_string());
            inner.choices.remove(client_id);
            inner.search_generation
        };

        let result = find_cities(self.fetcher.as_ref(), &name).await;
        let finish_now = self.clock.wall_utc_ms();

        let mut inner = self.inner.lock().expect("routine mutex poisoned");
        let cancelled = inner.stopped || inner.search_generation != my_gen;
        if inner.search_generation == my_gen {
            inner.searching_client = None;
        }
        if cancelled {
            return Err(ApiError::conflict("routine_conflict"));
        }
        let cities = result?;
        if !cities.is_empty() {
            inner.choices.insert(
                client_id.to_string(),
                SearchChoices {
                    at_ms: finish_now,
                    cities: cities.clone(),
                },
            );
        }
        Ok(cities.iter().map(StoredCity::to_public).collect())
    }

    /// `POST /v1/assistant/weather/refresh`：按已选城市刷新当日预报（1 小时缓存 + 并发合并）。
    pub async fn refresh(
        &self,
        client_id: &str,
        body: &Map<String, Value>,
    ) -> Result<RoutineView, ApiError> {
        let now = self.clock.wall_utc_ms();
        if body.len() != 1 {
            return Err(ApiError::bad_request("routine_invalid"));
        }

        let (city, my_gen, tx, mut rx_wait) = {
            let mut inner = self.inner.lock().expect("routine mutex poisoned");
            check_version(&inner, body.get("version"))?;
            let Some(place) = inner.state.place.clone() else {
                return Err(ApiError::conflict("weather_disabled"));
            };
            let current = project_view(&inner.state, now);
            if let Some(ref fc) = current.forecast {
                if now.saturating_sub(fc.updated_at) < FORECAST_CACHE_TTL_MS {
                    return Ok(current);
                }
            }
            if let Some(ref inflight) = inner.inflight_refresh {
                let rx = inflight.result_tx.subscribe();
                (None, 0, None, Some(rx))
            } else {
                if now < inner.next_read_at {
                    return Err(ApiError::too_many_requests("weather_busy"));
                }
                inner.next_read_at = now.saturating_add(REFRESH_COOLDOWN_MS);
                inner.refresh_generation = inner.refresh_generation.saturating_add(1);
                let gen = inner.refresh_generation;
                let (tx, _) = broadcast::channel(1);
                inner.inflight_refresh = Some(InflightRefresh {
                    generation: gen,
                    client_id: client_id.to_string(),
                    result_tx: tx.clone(),
                });
                (Some(place), gen, Some(tx), None)
            }
        };

        if let Some(ref mut rx) = rx_wait {
            return rx
                .recv()
                .await
                .unwrap_or_else(|_| Err(ApiError::conflict("routine_conflict")));
        }

        let place = city.expect("city present for leader refresh");
        let tx = tx.expect("broadcast tx present for leader refresh");

        let fetch_res = read_weather(self.fetcher.as_ref(), &place, self.clock.wall_utc_ms()).await;
        let finish_now = self.clock.wall_utc_ms();

        let (outcome, notify_changed) = {
            let mut inner = self.inner.lock().expect("routine mutex poisoned");
            let cancelled = inner.stopped
                || inner.refresh_generation != my_gen
                || inner.state.place.as_ref().map(|p| p.id) != Some(place.id);
            if inner
                .inflight_refresh
                .as_ref()
                .is_some_and(|i| i.generation == my_gen)
            {
                inner.inflight_refresh = None;
            }
            if cancelled {
                (Err(ApiError::conflict("routine_conflict")), false)
            } else {
                match fetch_res {
                    Ok(forecast) => {
                        let mut next = inner.state.clone();
                        next.forecast = Some(forecast);
                        match save_routine(&self.store, &next) {
                            Ok(()) => {
                                inner.state = next;
                                (Ok(project_view(&inner.state, finish_now)), true)
                            }
                            Err(err) => {
                                inner.next_read_at =
                                    finish_now.saturating_add(REFRESH_FAILURE_BACKOFF_MS);
                                (Err(err), false)
                            }
                        }
                    }
                    Err(err) => {
                        inner.next_read_at =
                            finish_now.saturating_add(REFRESH_FAILURE_BACKOFF_MS);
                        (Err(err), false)
                    }
                }
            }
        };

        if notify_changed {
            (self.on_changed)(false);
        }
        let _ = tx.send(outcome.clone());
        outcome
    }

    pub fn revoke_client(&self, client_id: &str) {
        let mut inner = self.inner.lock().expect("routine mutex poisoned");
        inner.choices.remove(client_id);
        if inner.searching_client.as_deref() == Some(client_id) {
            inner.search_generation = inner.search_generation.saturating_add(1);
            inner.searching_client = None;
        }
        if inner
            .inflight_refresh
            .as_ref()
            .is_some_and(|i| i.client_id == client_id)
        {
            inner.refresh_generation = inner.refresh_generation.saturating_add(1);
            if let Some(inflight) = inner.inflight_refresh.take() {
                let _ = inflight
                    .result_tx
                    .send(Err(ApiError::conflict("routine_conflict")));
            }
        }
    }

    pub fn stop(&self) {
        let mut inner = self.inner.lock().expect("routine mutex poisoned");
        inner.stopped = true;
        inner.search_generation = inner.search_generation.saturating_add(1);
        inner.refresh_generation = inner.refresh_generation.saturating_add(1);
        inner.searching_client = None;
        inner.choices.clear();
        if let Some(inflight) = inner.inflight_refresh.take() {
            let _ = inflight
                .result_tx
                .send(Err(ApiError::conflict("routine_conflict")));
        }
    }
}

fn check_version(inner: &Inner, raw_version: Option<&Value>) -> Result<(), ApiError> {
    let version = raw_version
        .and_then(Value::as_u64)
        .ok_or_else(|| ApiError::bad_request("routine_invalid"))?;
    if inner.stopped || version != inner.state.version {
        return Err(ApiError::conflict("routine_conflict"));
    }
    Ok(())
}

fn project_view(state: &SavedRoutine, now_ms: i64) -> RoutineView {
    let forecast = state
        .forecast
        .as_ref()
        .and_then(|f| current_reading(f, now_ms))
        .map(|f| f.to_public());
    RoutineView {
        version: state.version,
        frequency: state.frequency,
        hourly: state.hourly,
        break_minutes: state.break_minutes,
        place: state.place.as_ref().map(StoredCity::to_public),
        morning: state.morning,
        forecast,
    }
}

fn restore_saved(raw: Option<&str>, now_ms: i64) -> SavedRoutine {
    let Some(raw) = raw else {
        return SavedRoutine::default();
    };
    let Ok(parsed) = serde_json::from_str::<SavedRoutine>(raw) else {
        return SavedRoutine::default();
    };
    if !is_valid_break_minutes(parsed.break_minutes) || (parsed.morning && parsed.place.is_none()) {
        return SavedRoutine::default();
    }
    let forecast = if parsed.place.is_some() {
        parsed
            .forecast
            .as_ref()
            .and_then(|f| current_reading(f, now_ms))
    } else {
        None
    };
    SavedRoutine { forecast, ..parsed }
}

fn save_routine(store: &Arc<Mutex<SqliteStore>>, next: &SavedRoutine) -> Result<(), ApiError> {
    let guard = store
        .lock()
        .map_err(|_| ApiError::service_unavailable("routine_write_failed"))?;
    guard
        .kv_set_json(kv_keys::ASSISTANT_ROUTINE, next)
        .map_err(|_| ApiError::service_unavailable("routine_write_failed"))
}
