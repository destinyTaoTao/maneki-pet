import type { MotionMode } from "./desktop-physics.js";
import type { PetState } from "@maneki-pet/core";
import type { AssistantTarget } from "./assistant-panel.js";
import type { PanelChange } from "./assistant-connection.js";
import type { SessionTarget } from "./session-return.js";
import type { UsageProvider } from "@maneki-pet/core";

export interface PanelRequest {
  target: AssistantTarget;
  waiting?: SessionTarget | undefined;
  message?: string | undefined;
}

export interface PanelSettings {
  selected: string | null;
  packs: { id: string; name: string; actions: string[] }[];
  failed: string[];
  enabled: Record<UsageProvider | "music", boolean>;
  usageOrder?: UsageProvider[];
  musicUnavailable: boolean;
  motion?: MotionMode;
  companion: string | null;
  runtime: { state: string; limits: string; dnd: string };
}

export type Preview =
  | { type: "state"; value: PetState }
  | { type: "action"; value: string };

/** 这两组消息只走原生层为当前窗口建立的 Channel。凭证、事件原文和会话列表不跨窗。 */
export type ToPanel =
  | { kind: "init"; request: PanelRequest; settings: PanelSettings }
  | { kind: "open"; request: PanelRequest; revision: number }
  | { kind: "sync"; settings: PanelSettings }
  | { kind: "change"; change: PanelChange }
  | { kind: "stop" | "back" | "close" }
  | { kind: "result"; call: number; error?: string };

export type FromPanel =
  | { kind: "ready" | "destroyed" | "error" | "restore" | "closed" }
  | { kind: "closing"; revision: number }
  | { kind: "shown"; compact: boolean }
  | { kind: "access" | "say"; call: number }
  | { kind: "choose"; pack: string }
  | { kind: "preview"; pack: string; preview: Preview }
  | { kind: "motion"; mode: MotionMode }
  | { kind: "usageOrder"; order: UsageProvider[] }
  | { kind: "usageRecovered"; key: string; observedAt: number }
  | { kind: "setting"; name: "music" | UsageProvider; enabled: boolean };
