/** 日常功能沿用助手授权，天气坐标和外部响应不进入桌面契约。 */
export const routineFrequencyHours = { often: 2, normal: 4, quiet: 8 } as const;
export type RoutineFrequency = keyof typeof routineFrequencyHours;
export const routineBreakMinutes = [0, 30, 45, 60, 90] as const;
export interface WeatherPlace {
  id: number;
  name: string;
  region: string;
  country: string;
}
export interface DailyForecast {
  date: string;
  updatedAt: number;
  low: number;
  high: number;
  code: number;
  precipitation: number | null;
}
export interface RoutineView {
  version: number;
  frequency: RoutineFrequency;
  hourly: boolean;
  breakMinutes: typeof routineBreakMinutes[number];
  place: WeatherPlace | null;
  morning: boolean;
  forecast: DailyForecast | null;
}
export type RoutineChanges = Partial<Omit<RoutineView, "version" | "place" | "forecast"> & { placeId: number | null }>;
