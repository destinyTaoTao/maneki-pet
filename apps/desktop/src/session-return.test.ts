import { beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import {
  canFocusHostWindow,
  canReturnToCodex,
  focusHostWindow,
  focusOrReturnSession,
  isCodexSession,
  returnToCodex,
  waitingTarget,
} from "./session-return.js";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
beforeEach(() => { vi.mocked(invoke).mockReset(); });
const id = "019deabc-0000-7000-abcd-000000000000";

it("气泡只接受有效选择标识，旧版缺少该字段时保留首次快照定位", () => {
  const target = { host: "dsh", clientId: "owner", sourceId: "source", sessionId: "dev" };
  expect(waitingTarget(target)).toEqual(target);
  expect(waitingTarget({ ...target, selectionId: id })).toEqual({ ...target, selectionId: id });
  for (const selectionId of ["", "bad", id + "\n", null, 2]) {
    expect(waitingTarget({ ...target, selectionId })).toBeUndefined();
  }
});

it("opens only a Codex thread through the dedicated native command", async () => {
  expect(isCodexSession("codex", id)).toBe(true);
  expect(isCodexSession("dsh", id)).toBe(false);
  for (const invalid of ["new", `codex://threads/${id}`, `${id}?prompt=test`, `${id}\n`]) {
    await expect(returnToCodex(invalid)).rejects.toThrow();
  }
  expect(invoke).not.toHaveBeenCalled();
  await returnToCodex(id);
  expect(invoke).toHaveBeenCalledWith("return_to_codex", { sessionId: id });
});

it("hides unavailable capability and preserves native launch failure", async () => {
  vi.mocked(invoke).mockRejectedValue(new Error("host_unavailable"));
  expect(await canReturnToCodex()).toBe(false);
  expect(await canFocusHostWindow()).toBe(false);
  await expect(returnToCodex(id)).rejects.toThrow("host_unavailable");
});

it("routes non-Codex hosts to L1 focus_host_window and falls back when Codex protocol fails", async () => {
  vi.mocked(invoke).mockResolvedValueOnce(true);
  expect(await canFocusHostWindow()).toBe(true);

  vi.mocked(invoke).mockResolvedValueOnce(true);
  expect(await focusHostWindow({ host: "claude-code", projectName: "maneki-pet", pid: 4321, app: "windows-terminal" })).toBe(true);
  expect(invoke).toHaveBeenLastCalledWith("focus_host_window", {
    request: { host: "claude-code", projectName: "maneki-pet", pid: 4321, app: "windows-terminal" },
  });

  // Codex 协议失败时自动降级到 L1 切窗
  vi.mocked(invoke).mockRejectedValueOnce(new Error("host_unavailable"));
  vi.mocked(invoke).mockResolvedValueOnce(true);
  expect(await focusOrReturnSession(
    { host: "codex", sessionId: id, projectName: "maneki-pet", focusHint: { pid: 555, app: "vscode" } },
    true,
    true,
  )).toBe(true);
  expect(invoke).toHaveBeenLastCalledWith("focus_host_window", {
    request: { host: "codex", projectName: "maneki-pet", pid: 555, app: "vscode" },
  });
});
