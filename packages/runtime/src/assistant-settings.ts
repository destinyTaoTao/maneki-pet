import { validTimeZone, type CompanionPreferences } from "@maneki-pet/core";
import type { CompanionStore } from "./companion-store.js";
import type { AssistantStore } from "./assistant-store.js";

export class AssistantError extends Error {
  constructor(
    readonly status: number,
    readonly code: string,
  ) {
    super(code);
  }
}

export interface AssistantSettings {
  schemaVersion: 1;
  version: number;
  timeZone: string;
  persona: string;
}

export function defaultAssistantSettings(): AssistantSettings {
  return {
    schemaVersion: 1,
    version: 0,
    timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone,
    persona: "你是小招，一位简洁、可靠的桌面守夜人与本机提醒助手。",
  };
}

export function readAssistantSettings(store: AssistantStore): AssistantSettings {
  const raw = store.get("settings");
  if (raw === null) return defaultAssistantSettings();
  try {
    const value = JSON.parse(raw) as Partial<AssistantSettings>;
    if (
      value.schemaVersion !== 1 ||
      typeof value.version !== "number" ||
      !Number.isSafeInteger(value.version) ||
      value.version < 0 ||
      typeof value.timeZone !== "string" ||
      !validTimeZone(value.timeZone) ||
      typeof value.persona !== "string" ||
      value.persona.length > 500
    ) {
      throw new Error();
    }
    return {
      schemaVersion: 1,
      version: value.version,
      timeZone: value.timeZone,
      persona: value.persona,
    };
  } catch {
    throw new AssistantError(503, "settings_invalid");
  }
}

export function settingsView(settings: AssistantSettings, companion?: CompanionStore) {
  let companionView: CompanionPreferences | undefined;
  if (companion) {
    try {
      companionView = companion.readState().preferences;
    } catch {
      // ignore corrupted companion view projection
    }
  }
  return {
    ...settings,
    ...(companionView ? { companion: companionView } : {}),
  };
}

export function parseSettingsUpdate(
  raw: unknown,
  current: AssistantSettings,
): { next: AssistantSettings; companion?: unknown } {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new AssistantError(400, "settings_invalid");
  }
  const input = raw as Record<string, unknown>;
  if (input.version !== current.version) {
    throw new AssistantError(409, "settings_version_conflict");
  }
  const timeZone = input.timeZone === undefined ? current.timeZone : input.timeZone;
  const persona = input.persona === undefined ? current.persona : input.persona;
  if (typeof timeZone !== "string" || !validTimeZone(timeZone)) {
    throw new AssistantError(400, "timezone_invalid");
  }
  if (typeof persona !== "string" || persona.length > 500) {
    throw new AssistantError(400, "persona_invalid");
  }
  return {
    next: {
      schemaVersion: 1,
      version: current.version + 1,
      timeZone,
      persona,
    },
    ...(Object.hasOwn(input, "companion") ? { companion: input.companion } : {}),
  };
}
