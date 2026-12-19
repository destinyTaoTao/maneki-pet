import type { DailyForecast, WeatherPlace } from "@maneki-pet/core";

const when = (value: number) => new Date(value).toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit" });
const conditions = (code: number) => {
  if (code === 0) return "晴";
  if (code === 1 || code === 2) return "多云";
  if (code === 3) return "阴";
  if (code === 45 || code === 48) return "有雾";
  if (code >= 95) return "有雷雨";
  if ((code >= 71 && code <= 77) || code === 85 || code === 86) return "有雪";
  if ((code >= 51 && code <= 67) || (code >= 80 && code <= 82)) return "有雨";
  return "";
};
const range = (f: DailyForecast) => Math.round(f.low) + "–" + Math.round(f.high) + "°C";

export const routineText = {
  title: "日常",
  heading: "日常陪伴",
  movement: "桌面游走",
  movementOptions: { off: "手动拖动", roam: "自由漫游", bounce: "落地弹跳", patrol: "任务栏巡逻", peek: "靠边探头", perch: "趴在窗口上" },
  movementHint: "收起看板后生效。自由漫游会在屏幕内散步和小跑，工作、全屏或勿扰时暂停。",
  previewMovementHint: "点动作只在原地演示。选「自由漫游」并收起看板，空闲时就会自己散步和小跑。",
  frequency: "自动碎碎念",
  frequencyOptions: { often: "至少隔 2 小时", normal: "至少隔 4 小时", quiet: "至少隔 8 小时" },
  frequencyHint: "跟随碎碎念开关，每天最多 4 次。",
  hourly: "整点报时",
  hourlyHint: "空闲时用气泡报时，不发系统通知。",
  break: "久坐提醒",
  breakHint: "按连续使用时间估算，离开 5 分钟后重新计时。",
  interval: (minutes: number) => minutes ? "每 " + minutes + " 分钟" : "关闭",
  weather: "天气预报",
  disabled: "未开启",
  city: "城市名称",
  placeholder: "输入城市，如杭州",
  consent: "搜索会把城市名发给 Open-Meteo。选择城市即用市中心坐标查询天气，不读取设备位置。",
  sources: "天气 Open-Meteo · 地名 GeoNames · CC BY 4.0 · 气温已取整",
  search: "搜索",
  searching: "正在查找城市…",
  select: "选择一个城市，开启并查询天气",
  noResults: "未找到城市，试试完整的城市名或拼音。",
  refresh: "刷新天气",
  refreshing: "正在获取预报…",
  retryWeather: "这次未能更新，30 秒后可重试。",
  clear: "关闭天气",
  morning: "天气晨报",
  morningHint: "早上 7–10 点首次空闲时查询并显示一次。",
  place: (item: WeatherPlace) => [...new Set([item.name, item.region, item.country].filter(Boolean))].join(" · "),
  forecast: (f: DailyForecast, stale: boolean) => [f.date, conditions(f.code), range(f),
    f.precipitation === null ? "" : "降水 " + Math.round(f.precipitation) + "%",
    (stale ? "上次 " : "") + when(f.updatedAt) + " 更新"].filter(Boolean).join(" · "),
  noForecast: "还没有今天的预报。点击刷新天气获取。",
  loading: "正在读取日常设置…",
  saved: "已保存",
  offline: "暂时读不到日常设置，请重新读取。",
  unsupported: "请更新小招后台后再使用日常设置。",
  failure: "操作未完成，请稍后重试。",
  errors: {
    routine_conflict: "设置已在别处更新，已重新读取，请再试一次。",
    routine_write_failed: "未能保存，原设置已保留。",
    weather_disabled: "天气已关闭。",
    weather_place_expired: "候选城市已过期，请重新搜索。",
    weather_query_invalid: "请输入 2 至 64 个字符的城市名。",
    weather_busy: "查询过于频繁，稍后再试。",
    weather_unavailable: "暂时连不上天气服务，请稍后再试。",
  } as Record<string, string>,
  hour: (hour: number) => hour + " 点整了，记得给眼睛放个小假。",
  stand: (minutes: number) => "已经忙了 " + minutes + " 分钟，起来伸个懒腰吧。",
  greeting: (name: string, f: DailyForecast) =>
    "早安，" + name + [conditions(f.code), range(f)].filter(Boolean).join("，") +
    ((f.precipitation ?? 0) >= 50 ? "。出门带把伞吧。" : "。"),
};
