//! 预览窗口的固定文案。动态额度与重置时间沿用共享的用量模型。
use windows::core::{w, PCWSTR};

pub const TITLE: PCWSTR = w!("小招 · 原生预览");
pub const START_FAILED: PCWSTR = w!("原生预览暂时无法显示，请检查预览包和启动参数。");
pub const PET: PCWSTR = w!("小招");
pub const STORAGE_UNAVAILABLE: &str = "暂时无法保存，请检查本地数据目录";
pub const CONTROLLER_UNAVAILABLE: &str = "助手连接已断开，正在重试…";
pub const NEXT_PAGE: &str = "下一页";
pub const PREVIOUS_PAGE: &str = "上一页";

pub const LOOK_LABEL: &str = "换个伙伴";
pub const SHOW_LABEL: &str = "互动动作";
pub const NAMES: [&str; 3] = ["星夜小招", "桃桃猴", "青团龙"];
pub const SHOWS: [(&str, &str); 6] = [
    ("招招手", "wave"),
    ("比心", "finger-heart"),
    ("转个圈", "spin"),
    ("伸懒腰", "stretch"),
    ("跳支舞", "dance"),
    ("打哈欠", "yawn"),
];
pub const VIEW_USAGE: &str = "查看用量";
pub const USAGE_TITLE: &str = "订阅用量";
pub const ROAM_ON: &str = "自由漫游   ·   开";
pub const ROAM_OFF: &str = "自由漫游   ·   关";
pub const EXIT: &str = "退出预览";
pub const BACK: &str = "返回";
pub const ON: &str = "开";
pub const CLOSE: &str = "×";
pub const REFRESH: &str = "刷新";
pub const REFRESHING: &str = "刷新中…";
pub const MORE: &str = "更多来源  ›";
pub const RETRY: &str = "重试";

pub const SOURCES: [&str; 3] = ["Codex", "Claude Code", "Antigravity"];
pub const LOADING: &str = "读取中…";
pub const FAILED: &str = "暂时无法读取";
pub const PAIR: &str = "请先在日用版完成配对";
pub const PREVIOUS: &str = "上次 · ";
pub const ONLY_ITEM: &str = "仅返回此项";
pub const SPENT: &str = "累计消费";
pub const BALANCE: &str = "可用余额";
pub const REMAINING: &str = "剩余额度";
pub const RESET: &str = "已到重置时间，请刷新";
