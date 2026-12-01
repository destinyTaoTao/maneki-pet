import { beforeEach, expect, it, vi } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { canReturnToCodex, isCodexSession, returnToCodex } from "./session-return.js";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
beforeEach(() => { vi.mocked(invoke).mockReset(); });
const id = "019deabc-0000-7000-abcd-000000000000";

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
  await expect(returnToCodex(id)).rejects.toThrow("host_unavailable");
});
