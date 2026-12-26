import { describe, expect, it, vi } from "vitest";

import { AssetCache } from "../src/asset-cache.js";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

describe("AssetCache", () => {
  it("merges concurrent loads for the same key into one request", async () => {
    const load = vi.fn(async (key: string) => `url:${key}`);
    const release = vi.fn();
    const cache = new AssetCache(4, load, release);

    const [first, second] = await Promise.all([cache.get("a"), cache.get("a")]);

    expect(first).toBe("url:a");
    expect(second).toBe("url:a");
    expect(load).toHaveBeenCalledTimes(1);
  });

  it("evicts the least recently used entry beyond the cap and releases it", async () => {
    const release = vi.fn();
    const cache = new AssetCache(2, async (key: string) => `url:${key}`, release);

    await cache.get("a");
    await cache.get("b");
    // 触摸 a，使 b 成为最久未用项。
    await cache.get("a");
    await cache.get("c");

    expect(release).toHaveBeenCalledWith("url:b");
    expect(cache.size).toBe(2);
    expect(await cache.get("a")).toBe("url:a");
  });

  it("does not cache failed loads or release their results", async () => {
    const load = vi.fn(async () => {
      throw new Error("boom");
    });
    const release = vi.fn();
    const cache = new AssetCache(2, load, release);

    await expect(cache.get("a")).rejects.toThrow("boom");
    expect(cache.size).toBe(0);

    const retryLoad = vi.fn(async () => "url:a");
    const retry = new AssetCache(2, retryLoad, release);
    await expect(retry.get("a")).resolves.toBe("url:a");
  });

  it("clear releases every cached entry", async () => {
    const release = vi.fn();
    const cache = new AssetCache(4, async (key: string) => `url:${key}`, release);
    await cache.get("a");
    await cache.get("b");

    cache.clear();
    await vi.waitFor(() => expect(release).toHaveBeenCalledTimes(2));

    expect(cache.size).toBe(0);
  });

  it("releases entries whose promise settles after clear", async () => {
    const pending = deferred<string>();
    const release = vi.fn();
    const cache = new AssetCache(2, () => pending.promise, release);

    const entry = cache.get("slow");
    await Promise.resolve(); // 确保加载已开始，再模拟不响应取消的加载器。
    cache.clear();
    pending.resolve("url:slow");
    await entry;

    expect(release).toHaveBeenCalledWith("url:slow");
  });

  it("rejects non-positive cache limits", () => {
    expect(() => new AssetCache(0, async () => "", () => undefined)).toThrow();
    expect(() => new AssetCache(1, async () => "", () => undefined, 0)).toThrow();
    const cache = new AssetCache(1, async () => "", () => undefined, 10);
    for (const bytes of [0, -1, 1.5, Number.NaN, Infinity]) expect(() => cache.get("a", bytes)).toThrow();
    expect(cache.size).toBe(0);
  });

  it("同时遵守字节和条数上限，超大单项与独占播放不保留其他素材", async () => {
    const release = vi.fn(), load = vi.fn(async (key: string) => key);
    const cache = new AssetCache(3, load, release, 10);
    await cache.get("idle", 5);
    await cache.get("walk", 3);
    await cache.get("idle", 5);
    await cache.get("run", 4);
    expect(release.mock.calls).toEqual([["walk"]]);
    expect(cache.size).toBe(2);
    await cache.get("skip", 1);
    expect(cache.size).toBe(3);
    await cache.get("scout", 1);
    expect(cache.size).toBe(3);
    expect(release).toHaveBeenCalledWith("idle");
    await cache.get("run");
    await vi.waitFor(() => expect(release).toHaveBeenCalledTimes(4));
    expect(cache.size).toBe(1);
    expect(load.mock.calls.filter(([key]) => key === "run")).toHaveLength(1);
    await cache.get("large", 20);
    expect(cache.size).toBe(1);
    await cache.get("walk", 3);
    expect(release).toHaveBeenCalledWith("large");
    expect(cache.size).toBe(1);
  });

  it("回到已缓存的动作也取消未完成读取，迟到资源仅释放一次", async () => {
    const release = vi.fn(), pending = deferred<string>();
    let signal: AbortSignal | undefined;
    const cache = new AssetCache(5, async (key: string, active) => {
      if (key !== "walk") return key;
      signal = active;
      return pending.promise;
    }, release, 10);
    await cache.get("idle", 4);
    const walk = cache.get("walk", 4);
    await Promise.resolve();
    expect(signal?.aborted).toBe(false);
    expect(await cache.get("idle", 4)).toBe("idle");
    expect(signal?.aborted).toBe(true);
    expect(cache.size).toBe(1);
    pending.resolve("late");
    await walk;
    cache.clear();
    await vi.waitFor(() => expect(release.mock.calls).toEqual([["late"], ["idle"]]));
  });

  it("同源在途读取合并，切到另一素材先取消并释放迟到结果", async () => {
    const pending = deferred<string>();
    const calls: string[] = [];
    const cache = new AssetCache(5, async (key: string, signal) => {
      calls.push(key);
      signal.addEventListener("abort", () => calls.push("cancel"));
      return key === "idle" ? pending.promise : key;
    }, value => calls.push("release " + value), 10);
    const reading = cache.get("idle", 2);
    expect(cache.get("idle", 2)).toBe(reading);
    await Promise.resolve();
    const next = cache.get("walk", 3);
    expect(calls).toEqual(["idle", "cancel"]);
    pending.resolve("idle");
    await next;
    expect(calls).toEqual(["idle", "cancel", "release idle", "walk"]);
  });
});
