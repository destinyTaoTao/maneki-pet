import { invoke } from "@tauri-apps/api/core";

const threadId = /^[0-9a-f]{8}-[0-9a-f]{4}-[1-8][0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i;

export function isCodexSession(host: string, id: string): boolean {
  return host === "codex" && id.length === 36 && threadId.test(id);
}

export async function canReturnToCodex(): Promise<boolean> {
  try {
    return await invoke<boolean>("can_return_to_codex");
  } catch {
    return false;
  }
}

export async function returnToCodex(sessionId: string): Promise<void> {
  if (!isCodexSession("codex", sessionId)) throw new Error("invalid_session_id");
  await invoke("return_to_codex", { sessionId });
}
