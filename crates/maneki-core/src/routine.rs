//! 日常陪伴、久坐提醒、天气与桌面外观/移动偏好模型（对标 `daily-routine.ts` 与 architecture §7、§10.7）。

use serde::{Deserialize, Serialize};

/// 模板碎碎念频率档位。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RoutineFrequency {
    /// 默认：最短 2 小时。
    #[default]
    Often,
    /// 最短 4 小时。
    Normal,
    /// 最短 8 小时。
    Quiet,
}

impl RoutineFrequency {
    /// 返回对应的最短自动间隔（小时）。
    pub const fn hours(self) -> u64 {
        match self {
            Self::Often => 2,
            Self::Normal => 4,
            Self::Quiet => 8,
        }
    }

    /// 返回对应的最短自动间隔（毫秒）。
    pub const fn interval_ms(self) -> i64 {
        (self.hours() as i64) * 3_600_000
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Often => "often",
            Self::Normal => "normal",
            Self::Quiet => "quiet",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "often" => Some(Self::Often),
            "normal" => Some(Self::Normal),
            "quiet" => Some(Self::Quiet),
            _ => None,
        }
    }
}

/// 久坐休息提醒允许的分钟档位（0 表示关闭）。
pub const ROUTINE_BREAK_MINUTES: &[u16] = &[0, 30, 45, 60, 90];

/// 校验久坐提醒分钟数是否合法。
pub fn is_valid_break_minutes(minutes: u16) -> bool {
    ROUTINE_BREAK_MINUTES.contains(&minutes)
}

/// 天气晨报允许触发的设备本地小时范围（7:00–10:59 或 7–10 时窗口）。
pub const MORNING_BRIEF_START_HOUR: u8 = 7;
pub const MORNING_BRIEF_END_HOUR_EXCLUSIVE: u8 = 10;

/// 判断当前本地小时是否处于天气晨报窗口（当地 7–10 时）。
pub const fn is_morning_brief_hour(local_hour: u8) -> bool {
    local_hour >= MORNING_BRIEF_START_HOUR && local_hour < MORNING_BRIEF_END_HOUR_EXCLUSIVE
}

/// 久坐计时重置所需的连续无输入阈值（5 分钟 = 300 秒）。
pub const SEDENTARY_IDLE_RESET_SECONDS: u64 = 300;

/// 已选城市展示信息（响应中严禁包含经纬度坐标）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WeatherPlace {
    pub id: i64,
    pub name: String,
    pub region: String,
    pub country: String,
}

/// 单日天气预报缓存视图。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DailyForecast {
    /// 城市当地 `YYYY-MM-DD`。
    pub date: String,
    /// UTC 毫秒时间戳。
    pub updated_at: i64,
    /// 最低气温（摄氏度）。
    pub low: f64,
    /// 最高气温（摄氏度）。
    pub high: f64,
    /// WMO 天气代码。
    pub code: i32,
    /// 最高降水概率百分数或 `None`。
    pub precipitation: Option<f64>,
}

/// `GET /v1/assistant/routine` 响应视图。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutineView {
    pub version: u64,
    pub frequency: RoutineFrequency,
    pub hourly: bool,
    pub break_minutes: u16,
    pub place: Option<WeatherPlace>,
    pub morning: bool,
    pub forecast: Option<DailyForecast>,
}

impl Default for RoutineView {
    fn default() -> Self {
        Self {
            version: 0,
            frequency: RoutineFrequency::Often,
            hourly: false,
            break_minutes: 0,
            place: None,
            morning: false,
            forecast: None,
        }
    }
}

/// `PUT /v1/assistant/routine` 允许的局部更新字段。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RoutineChanges {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frequency: Option<RoutineFrequency>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hourly: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub break_minutes: Option<u16>,
    /// `Some(Some(id))` 切换城市；`Some(None)` 关闭天气并清空预报；`None` 不变。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place_id: Option<Option<i64>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub morning: Option<bool>,
}

impl RoutineChanges {
    /// 至少包含一个修改项且所有提供的值合法。
    pub fn validate(&self) -> Result<(), &'static str> {
        let has_any = self.frequency.is_some()
            || self.hourly.is_some()
            || self.break_minutes.is_some()
            || self.place_id.is_some()
            || self.morning.is_some();
        if !has_any {
            return Err("routine_changes_empty");
        }
        if let Some(mins) = self.break_minutes {
            if !is_valid_break_minutes(mins) {
                return Err("invalid_break_minutes");
            }
        }
        Ok(())
    }
}

/// Windows 桌宠移动偏好（`maneki.desktopMotion`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DesktopMotionMode {
    #[default]
    Off,
    Roam,
    Bounce,
    Patrol,
    Peek,
    Perch,
}

pub const DESKTOP_MOTION_MODES: &[DesktopMotionMode] = &[
    DesktopMotionMode::Off,
    DesktopMotionMode::Roam,
    DesktopMotionMode::Bounce,
    DesktopMotionMode::Patrol,
    DesktopMotionMode::Peek,
    DesktopMotionMode::Perch,
];

impl DesktopMotionMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Roam => "roam",
            Self::Bounce => "bounce",
            Self::Patrol => "patrol",
            Self::Peek => "peek",
            Self::Perch => "perch",
        }
    }

    /// 未设置或未知值均安全回退为 `Off`（手动拖动）。
    pub fn parse_or_default(value: Option<&str>) -> Self {
        match value {
            Some("roam") => Self::Roam,
            Some("bounce") => Self::Bounce,
            Some("patrol") => Self::Patrol,
            Some("peek") => Self::Peek,
            Some("perch") => Self::Perch,
            _ => Self::Off,
        }
    }
}

/// v3 外观色彩模式偏好（`maneki.appearanceMode`，默认跟随系统）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AppearanceMode {
    #[default]
    Auto,
    Light,
    Dark,
}

impl AppearanceMode {
    pub fn parse_or_default(value: Option<&str>) -> Self {
        match value {
            Some("light") => Self::Light,
            Some("dark") => Self::Dark,
            _ => Self::Auto,
        }
    }
}

/// v3 角色画布逻辑尺寸档位（`maneki.petSize`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PetSize {
    /// 小：176×176 dip。
    Compact,
    /// 标准：224×224 dip。
    #[default]
    Standard,
    /// 大：264×264 dip。
    Cozy,
}

impl PetSize {
    pub const fn logical_dip(self) -> u32 {
        match self {
            Self::Compact => 176,
            Self::Standard => 224,
            Self::Cozy => 264,
        }
    }

    pub fn parse_or_default(value: Option<&str>) -> Self {
        match value {
            Some("compact") => Self::Compact,
            Some("cozy") => Self::Cozy,
            _ => Self::Standard,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_routine_settings_and_motion_modes() {
        assert_eq!(RoutineFrequency::Often.hours(), 2);
        assert_eq!(RoutineFrequency::Normal.hours(), 4);
        assert_eq!(RoutineFrequency::Quiet.hours(), 8);

        for &m in &[0, 30, 45, 60, 90] {
            assert!(is_valid_break_minutes(m));
        }
        assert!(!is_valid_break_minutes(15));
        assert!(!is_valid_break_minutes(120));

        assert!(RoutineChanges::default().validate().is_err());
        assert!(RoutineChanges {
            break_minutes: Some(25),
            ..Default::default()
        }
        .validate()
        .is_err());
        assert!(RoutineChanges {
            break_minutes: Some(45),
            hourly: Some(true),
            ..Default::default()
        }
        .validate()
        .is_ok());

        assert_eq!(
            DesktopMotionMode::parse_or_default(Some("roam")),
            DesktopMotionMode::Roam
        );
        assert_eq!(
            DesktopMotionMode::parse_or_default(Some("unknown")),
            DesktopMotionMode::Off
        );
        assert_eq!(PetSize::Compact.logical_dip(), 176);
        assert_eq!(PetSize::Standard.logical_dip(), 224);
        assert_eq!(PetSize::Cozy.logical_dip(), 264);
        assert!(is_morning_brief_hour(7));
        assert!(is_morning_brief_hour(9));
        assert!(!is_morning_brief_hour(6));
        assert!(!is_morning_brief_hour(10));
    }
}
