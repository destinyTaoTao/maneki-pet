import { invoke } from "@tauri-apps/api/core";
import type { Rect } from "./fling.js";
import { isTauriRuntime } from "./window-drag.js";

export interface DesktopScene {
  window: Rect;
  workArea: Rect;
  scale: number;
  fullscreen: boolean;
  foreground: Rect | null;
  idleSeconds: number | null;
  leftEdge: boolean;
  rightEdge: boolean;
}

export function hasDesktopScene() {
  return isTauriRuntime() && !!globalThis.navigator?.userAgent?.includes("Windows");
}
export function desktopScene(readIdle = false) {
  return invoke<DesktopScene>("desktop_scene", { readIdle });
}
