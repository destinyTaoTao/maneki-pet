// 对象 URL 缓存：淘汰先取消读取并释放资源，再允许后续加载。
interface Entry {
  promise: Promise<string>;
  controller: AbortController;
  bytes: number;
  ready: boolean;
}

export class AssetCache<Key = string> {
  private entries = new Map<Key, Entry>();
  private releaseBarrier: Promise<void> = Promise.resolve();

  constructor(
    private readonly maxEntries: number,
    private readonly load: (key: Key, signal: AbortSignal) => Promise<string>,
    private readonly release: (value: string) => void,
    private readonly maxBytes?: number,
  ) {
    if (!Number.isInteger(maxEntries) || maxEntries < 1) {
      throw new Error("AssetCache maxEntries must be a positive integer");
    }
    if (maxBytes !== undefined && (!Number.isSafeInteger(maxBytes) || maxBytes < 1)) {
      throw new Error("AssetCache maxBytes must be a positive integer");
    }
  }

  get size(): number { return this.entries.size; }

  /** 有字节预算时只复用已完成的读取。不传大小表示独占，超预算单项也不与其他素材共存。 */
  get(key: Key, bytes = this.maxBytes ?? 1): Promise<string> {
    if (!Number.isSafeInteger(bytes) || bytes < 1) throw new Error("Invalid media size");
    const cached = this.entries.get(key);
    if (cached) this.entries.delete(key);
    let total = bytes;
    for (const [other, entry] of this.entries) {
      if (this.maxBytes !== undefined && !entry.ready) this.evict(other, entry);
      else total += entry.bytes;
    }
    while (this.entries.size && (this.entries.size >= this.maxEntries ||
      (this.maxBytes !== undefined && total > this.maxBytes))) {
      total -= this.evictOldest();
    }
    if (cached) {
      cached.bytes = bytes;
      this.entries.set(key, cached);
      return cached.promise;
    }
    const controller = new AbortController();
    let entry: Entry;
    const promise = this.releaseBarrier.then(() => {
      if (controller.signal.aborted) throw new DOMException("Asset loading cancelled", "AbortError");
      return this.load(key, controller.signal);
    }).then((value) => {
      entry.ready = true;
      return value;
    }).catch((error: unknown) => {
      if (this.entries.get(key) === entry) this.entries.delete(key);
      throw error;
    });
    entry = { promise, controller, bytes, ready: false };
    this.entries.set(key, entry);
    return promise;
  }

  clear(): void {
    while (this.entries.size) this.evictOldest();
  }

  private evictOldest(): number {
    const oldest = this.entries.entries().next();
    if (oldest.done) return 0;
    const [key, entry] = oldest.value;
    this.evict(key, entry);
    return entry.bytes;
  }

  private evict(key: Key, entry: Entry): void {
    this.entries.delete(key);
    entry.controller.abort();
    const released = entry.promise.then((value) => this.release(value), () => undefined);
    this.releaseBarrier = Promise.all([this.releaseBarrier, released]).then(() => undefined);
  }
}
