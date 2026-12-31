//! 可选天气查询客户端（仅限固定 Open-Meteo 官方 HTTPS 端点、禁重定向、64 KiB 上限，对标 `weather.ts`）。

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use maneki_core::{companion_day_key, valid_time_zone, DailyForecast, WeatherPlace};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::ApiError;

/// 天气 HTTP 响应体硬上限（64 KiB）。
pub const WEATHER_MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// 单次天气 HTTP 请求硬超时（4.5 秒）。
pub const WEATHER_HTTP_TIMEOUT_MS: u64 = 4_500;

/// 内部持久化城市信息（保留约两位小数中心坐标，绝不直接向前端返回经纬度）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredCity {
    pub id: i64,
    pub name: String,
    pub region: String,
    pub country: String,
    pub latitude: f64,
    pub longitude: f64,
}

impl StoredCity {
    /// 投影为对外公开的城市信息（剥离坐标）。
    pub fn to_public(&self) -> WeatherPlace {
        WeatherPlace {
            id: self.id,
            name: self.name.clone(),
            region: self.region.clone(),
            country: self.country.clone(),
        }
    }
}

/// 内部持久化单日预报读数（附带城市本地时区用于跨日失效校验）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoredForecast {
    pub date: String,
    pub zone: String,
    pub updated_at: i64,
    pub low: f64,
    pub high: f64,
    pub code: i32,
    pub precipitation: Option<f64>,
}

impl StoredForecast {
    pub fn to_public(&self) -> DailyForecast {
        DailyForecast {
            date: self.date.clone(),
            updated_at: self.updated_at,
            low: self.low,
            high: self.high,
            code: self.code,
            precipitation: self.precipitation,
        }
    }
}

/// 可注入的天气 JSON HTTP 抓取接口（测试可替换，生产使用 `ReqwestWeatherFetcher`）。
pub type BoxWeatherFuture<'a> = Pin<Box<dyn Future<Output = Result<Value, ApiError>> + Send + 'a>>;

pub trait WeatherFetcher: Send + Sync {
    fn get_json<'a>(&'a self, url: &'a str) -> BoxWeatherFuture<'a>;
}

/// 基于 `reqwest`（`rustls`、仅 HTTPS、禁止重定向、4.5s 超时、64 KiB 上限）的生产抓取器。
pub struct ReqwestWeatherFetcher {
    client: reqwest::Client,
}

impl ReqwestWeatherFetcher {
    pub fn new() -> Result<Self, ApiError> {
        let client = reqwest::Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_millis(WEATHER_HTTP_TIMEOUT_MS))
            .build()
            .map_err(|_| ApiError::service_unavailable("weather_unavailable"))?;
        Ok(Self { client })
    }
}

impl WeatherFetcher for ReqwestWeatherFetcher {
    fn get_json<'a>(&'a self, url: &'a str) -> BoxWeatherFuture<'a> {
        Box::pin(async move {
            let parsed = reqwest::Url::parse(url)
                .map_err(|_| ApiError::service_unavailable("weather_unavailable"))?;
            if parsed.scheme() != "https" {
                return Err(ApiError::service_unavailable("weather_unavailable"));
            }
            let host = parsed.host_str().unwrap_or("");
            if host != "geocoding-api.open-meteo.com" && host != "api.open-meteo.com" {
                return Err(ApiError::service_unavailable("weather_unavailable"));
            }

            let mut resp = self
                .client
                .get(parsed)
                .header(reqwest::header::ACCEPT, "application/json")
                .send()
                .await
                .map_err(|_| ApiError::service_unavailable("weather_unavailable"))?;

            if !resp.status().is_success() {
                return Err(ApiError::service_unavailable("weather_unavailable"));
            }
            if resp
                .content_length()
                .is_some_and(|len| len > WEATHER_MAX_RESPONSE_BYTES as u64)
            {
                return Err(ApiError::service_unavailable("weather_unavailable"));
            }
            let content_type = resp
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            if !content_type
                .to_ascii_lowercase()
                .starts_with("application/json")
            {
                return Err(ApiError::service_unavailable("weather_unavailable"));
            }

            let mut buf = Vec::new();
            while let Some(chunk) = resp
                .chunk()
                .await
                .map_err(|_| ApiError::service_unavailable("weather_unavailable"))?
            {
                if buf.len().saturating_add(chunk.len()) > WEATHER_MAX_RESPONSE_BYTES {
                    return Err(ApiError::service_unavailable("weather_unavailable"));
                }
                buf.extend_from_slice(&chunk);
            }
            serde_json::from_slice(&buf)
                .map_err(|_| ApiError::service_unavailable("weather_unavailable"))
        })
    }
}

/// 校验地名文本（仅允许字母/数字/常规标点与空格，禁止控制与 bidi 字符，必须含至少一个字母）。
pub fn place_text(raw: Option<&str>, optional: bool) -> Option<String> {
    match raw {
        None | Some("") if optional => Some(String::new()),
        None => None,
        Some(value) => {
            if value.encode_utf16().count() > 64 {
                return None;
            }
            let mut has_letter = false;
            for c in value.chars() {
                if c.is_alphabetic() {
                    has_letter = true;
                    continue;
                }
                if c.is_numeric()
                    || matches!(
                        c,
                        ' ' | '.' | ',' | '\'' | '’' | '·' | '(' | ')' | '（' | '）' | '-'
                    )
                {
                    continue;
                }
                return None;
            }
            if !has_letter {
                return None;
            }
            Some(value.trim().to_string())
        }
    }
}

/// 校验并归一城市对象（经纬度四舍五入至 2 位小数）。
pub fn city_from_json(value: &Value) -> Option<StoredCity> {
    let obj = value.as_object()?;
    let name = place_text(obj.get("name").and_then(Value::as_str), false)?;
    let region_raw = obj
        .get("region")
        .or_else(|| obj.get("admin1"))
        .and_then(Value::as_str);
    let region = place_text(region_raw, true)?;
    let country = place_text(obj.get("country").and_then(Value::as_str), true)?;
    let id = obj.get("id").and_then(Value::as_i64)?;
    if id < 1 {
        return None;
    }
    let latitude = obj.get("latitude").and_then(Value::as_f64)?;
    let longitude = obj.get("longitude").and_then(Value::as_f64)?;
    if !latitude.is_finite()
        || !(-90.0..=90.0).contains(&latitude)
        || !longitude.is_finite()
        || !(-180.0..=180.0).contains(&longitude)
    {
        return None;
    }
    Some(StoredCity {
        id,
        name,
        region,
        country,
        latitude: (latitude * 100.0).round() / 100.0,
        longitude: (longitude * 100.0).round() / 100.0,
    })
}

/// 校验当日预报读数是否有效（跨午夜或系统时间回拨均不复用）。
pub fn current_reading(value: &StoredForecast, now_ms: i64) -> Option<StoredForecast> {
    if value.zone.len() > 64 || !valid_time_zone(&value.zone) {
        return None;
    }
    let today = companion_day_key(now_ms, &value.zone)?;
    if value.date != today {
        return None;
    }
    if value.updated_at < 0 || value.updated_at > now_ms {
        return None;
    }
    if companion_day_key(value.updated_at, &value.zone).as_deref() != Some(value.date.as_str()) {
        return None;
    }
    if !value.low.is_finite()
        || !value.high.is_finite()
        || !(-110.0..=70.0).contains(&value.low)
        || value.high < value.low
        || value.high > 70.0
        || !(0..=99).contains(&value.code)
    {
        return None;
    }
    if let Some(p) = value.precipitation {
        if !p.is_finite() || !(0.0..=100.0).contains(&p) {
            return None;
        }
    }
    Some(value.clone())
}

/// 通过 Open-Meteo Geocoding API 搜索最多 5 个候选城市。
pub async fn find_cities(
    fetcher: &dyn WeatherFetcher,
    name: &str,
) -> Result<Vec<StoredCity>, ApiError> {
    let mut url = reqwest::Url::parse("https://geocoding-api.open-meteo.com/v1/search")
        .map_err(|_| ApiError::service_unavailable("weather_unavailable"))?;
    url.query_pairs_mut()
        .append_pair("name", name)
        .append_pair("count", "5")
        .append_pair("language", "zh")
        .append_pair("format", "json");
    let data = fetcher.get_json(url.as_str()).await?;
    let obj = data
        .as_object()
        .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?;
    if obj.get("error").is_some_and(|v| !v.is_null() && v != &Value::Bool(false)) {
        return Err(ApiError::service_unavailable("weather_unavailable"));
    }
    let mut cities = Vec::new();
    if let Some(results) = obj.get("results") {
        let arr = results
            .as_array()
            .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?;
        for row in arr {
            if let Some(city) = city_from_json(row) {
                if !cities.iter().any(|c: &StoredCity| c.id == city.id) {
                    cities.push(city);
                }
                if cities.len() >= 5 {
                    break;
                }
            }
        }
    }
    Ok(cities)
}

/// 通过 Open-Meteo Forecast API 读取单日气温与降水预报。
pub async fn read_weather(
    fetcher: &dyn WeatherFetcher,
    city: &StoredCity,
    now_ms: i64,
) -> Result<StoredForecast, ApiError> {
    let mut url = reqwest::Url::parse("https://api.open-meteo.com/v1/forecast")
        .map_err(|_| ApiError::service_unavailable("weather_unavailable"))?;
    url.query_pairs_mut()
        .append_pair("latitude", &city.latitude.to_string())
        .append_pair("longitude", &city.longitude.to_string())
        .append_pair("timezone", "auto")
        .append_pair("forecast_days", "1")
        .append_pair(
            "daily",
            "temperature_2m_min,temperature_2m_max,weather_code,precipitation_probability_max",
        );

    let data = fetcher.get_json(url.as_str()).await?;
    let obj = data
        .as_object()
        .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?;
    let daily = obj
        .get("daily")
        .and_then(Value::as_object)
        .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?;
    let zone = obj
        .get("timezone")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?;

    let first = |k: &str| -> Option<&Value> {
        let arr = daily.get(k)?.as_array()?;
        (arr.len() == 1).then(|| &arr[0])
    };
    let date = first("time")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?;
    let low = first("temperature_2m_min")
        .and_then(Value::as_f64)
        .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?;
    let high = first("temperature_2m_max")
        .and_then(Value::as_f64)
        .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?;
    let code = first("weather_code")
        .and_then(Value::as_i64)
        .and_then(|v| i32::try_from(v).ok())
        .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?;
    let precipitation = match first("precipitation_probability_max") {
        Some(Value::Null) | None => None,
        Some(v) => Some(
            v.as_f64()
                .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))?,
        ),
    };

    let candidate = StoredForecast {
        date: date.to_string(),
        zone: zone.to_string(),
        updated_at: now_ms,
        low,
        high,
        code,
        precipitation,
    };
    current_reading(&candidate, now_ms)
        .ok_or_else(|| ApiError::service_unavailable("weather_unavailable"))
}
