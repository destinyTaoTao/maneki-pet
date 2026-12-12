import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { isTauriRuntime } from "./window-drag.js";

const label = isTauriRuntime() ? getCurrentWebviewWindow().label : "main";
if (label === "main") {
  await import("./main.js");
} else if (/^assistant-[0-9]+$/.test(label)) {
  const { startPanel } = await import("./panel-page.js");
  await startPanel(Number(label.slice("assistant-".length)));
}
