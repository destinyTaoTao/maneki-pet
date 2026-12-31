//! 生产系统时钟与时间格式化辅助（对接 `maneki_core::Clock`）。

use std::time::{Instant, SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Datelike, SecondsFormat, Timelike, Utc};
use chrono_tz::Tz;
use maneki_core::{valid_time_zone, Clock};

/// 基于系统墙钟与 `Instant` 单调时钟的生产实现。
#[derive(Debug)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn wall_utc_ms(&self) -> i64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0)
    }

    fn monotonic_ms(&self) -> u64 {
        self.origin.elapsed().as_millis() as u64
    }
}

/// 将 UTC 毫秒时间戳格式化为与 JS `Date.prototype.toISOString()` 一致的 RFC3339 毫秒串。
pub fn format_utc_millis(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// 将 UTC 毫秒时间戳按指定 IANA 时区格式化为中文易读时间串（例如 `2026/12/30 09:30:00`）。
pub fn format_local_datetime_zh(utc_ms: i64, time_zone: &str) -> String {
    let Some(utc) = DateTime::<Utc>::from_timestamp_millis(utc_ms) else {
        return format_utc_millis(utc_ms);
    };
    if let Ok(tz) = time_zone.parse::<Tz>() {
        let local = utc.with_timezone(&tz);
        return format!(
            "{:04}/{:02}/{:02} {:02}:{:02}:{:02}",
            local.year(),
            local.month(),
            local.day(),
            local.hour(),
            local.minute(),
            local.second()
        );
    }
    format!(
        "{:04}/{:02}/{:02} {:02}:{:02}:{:02} UTC",
        utc.year(),
        utc.month(),
        utc.day(),
        utc.hour(),
        utc.minute(),
        utc.second()
    )
}

/// 探测默认有效 IANA 时区（优先读 `TZ` 环境变量，缺省回退 `UTC`）。
pub fn detect_default_time_zone() -> String {
    if let Ok(tz) = std::env::var("TZ") {
        let trimmed = tz.trim();
        if valid_time_zone(trimmed) {
            return trimmed.to_string();
        }
    }
    "UTC".to_string()
}
