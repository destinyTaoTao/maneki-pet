import { describe, expect, it } from "vitest";
import { usageProviders } from "@maneki-pet/core";
import {
  USAGE_ORDER_STORAGE_KEY,
  loadUsageOrder,
  moveUsageProvider,
  normalizeUsageOrder,
  reorderUsageProvider,
  saveUsageOrder,
} from "./usage-order.js";

describe("usage-order", () => {
  it("normalizes unknown, duplicate, and partial provider orders", () => {
    expect(normalizeUsageOrder(["antigravity", "codex", "antigravity", "unknown", 123])).toEqual([
      "antigravity",
      "codex",
      "claude-code",
      "kimi-code",
      "glm",
      "deepseek",
      "openrouter",
    ]);
    expect(normalizeUsageOrder(null)).toEqual([...usageProviders]);
  });

  it("loads and saves normalized order cleanly", () => {
    const map = new Map<string, string>();
    const storage = {
      getItem: (key: string) => map.get(key) ?? null,
      setItem: (key: string, value: string) => { map.set(key, value); },
    };
    expect(loadUsageOrder(storage)).toEqual([...usageProviders]);
    const saved = saveUsageOrder(["antigravity", "codex"], storage);
    expect(saved.slice(0, 3)).toEqual(["antigravity", "codex", "claude-code"]);
    expect(loadUsageOrder(storage)).toEqual(saved);
    map.set(USAGE_ORDER_STORAGE_KEY, "{broken");
    expect(loadUsageOrder(storage)).toEqual([...usageProviders]);
  });

  it("moves across hidden providers by swapping with adjacent visible neighbor", () => {
    const order = normalizeUsageOrder(["codex", "claude-code", "kimi-code", "antigravity"]);
    const visible = ["codex", "antigravity"] as const;
    const movedUp = moveUsageProvider(order, "antigravity", "up", visible);
    expect(movedUp.filter(p => visible.includes(p as (typeof visible)[number]))).toEqual(["antigravity", "codex"]);
    const boundary = moveUsageProvider(movedUp, "antigravity", "up", visible);
    expect(boundary).toEqual(movedUp);
  });

  it("reorders directly for drag-and-drop placement", () => {
    const order = normalizeUsageOrder(usageProviders);
    const reordered = reorderUsageProvider(order, "antigravity", "codex");
    expect(reordered.slice(0, 3)).toEqual(["antigravity", "codex", "claude-code"]);
  });
});
