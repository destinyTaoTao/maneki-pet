import type { ObservationHost } from "./session-observation.js";

export const MAX_BRIEFING_ITEMS = 8;

/** 经授权读取的跨 Agent 开工简报。宿主提供的文本一律按数据处理。 */
export interface WorkBriefing {
  date: string;
  timeZone: string;
  todos: Array<{ title: string; dueDate: string }>;
  moreTodos: boolean;
  waiting: Array<{
    host: ObservationHost;
    clientId: string;
    profileId: string;
    sourceId: string;
    projectName: string;
    sessionId: string;
    summary?: string;
    observedAt: number;
  }>;
  activeCount: number;
  onlineSources: number;
  offlineSources: number;
  partialSessions: boolean;
}
