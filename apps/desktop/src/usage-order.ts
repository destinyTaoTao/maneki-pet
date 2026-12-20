import { isUsageProvider, usageProviders, type UsageProvider } from "@maneki-pet/core";

export const USAGE_ORDER_STORAGE_KEY = "maneki.usageProviderOrder";

export interface UsageOrderPreference {
  current(): UsageProvider[];
  setOrder(order: readonly UsageProvider[]): void;
}

/** 归一为包含全部受支持平台的去重完整序列，忽略未知或重复条目。 */
export function normalizeUsageOrder(input?: readonly unknown[] | null): UsageProvider[] {
  const seen = new Set<UsageProvider>();
  const result: UsageProvider[] = [];
  if (Array.isArray(input)) {
    for (const item of input) {
      if (typeof item === "string" && isUsageProvider(item) && !seen.has(item)) {
        seen.add(item);
        result.push(item);
      }
    }
  }
  for (const provider of usageProviders) {
    if (!seen.has(provider)) {
      seen.add(provider);
      result.push(provider);
    }
  }
  return result;
}

export function loadUsageOrder(storage?: Pick<Storage, "getItem">): UsageProvider[] {
  if (!storage) return [...usageProviders];
  try {
    const raw = storage.getItem(USAGE_ORDER_STORAGE_KEY);
    if (!raw) return [...usageProviders];
    const parsed: unknown = JSON.parse(raw);
    return normalizeUsageOrder(Array.isArray(parsed) ? parsed : null);
  } catch {
    return [...usageProviders];
  }
}

export function saveUsageOrder(
  order: readonly UsageProvider[],
  storage?: Pick<Storage, "setItem">,
): UsageProvider[] {
  const normalized = normalizeUsageOrder(order);
  try {
    storage?.setItem(USAGE_ORDER_STORAGE_KEY, JSON.stringify(normalized));
  } catch {
    // 忽略本地存储受限错误，仍保留本次内存顺序。
  }
  return normalized;
}

/**
 * 向上或向下移动一个平台。
 * 若传入当前可见列表 `visible`，则直接与相邻可见项交换，避免点击后被隐藏项吞掉。
 */
export function moveUsageProvider(
  order: readonly UsageProvider[],
  provider: UsageProvider,
  direction: "up" | "down",
  visible?: readonly UsageProvider[],
): UsageProvider[] {
  const normalized = normalizeUsageOrder(order);
  const pool = visible?.length
    ? normalized.filter(item => visible.includes(item))
    : normalized;
  const visibleIndex = pool.indexOf(provider);
  if (visibleIndex < 0) return normalized;
  const targetVisibleIndex = direction === "up" ? visibleIndex - 1 : visibleIndex + 1;
  if (targetVisibleIndex < 0 || targetVisibleIndex >= pool.length) return normalized;
  const neighbor = pool[targetVisibleIndex]!;
  const fromIndex = normalized.indexOf(provider);
  const toIndex = normalized.indexOf(neighbor);
  if (fromIndex < 0 || toIndex < 0) return normalized;
  const next = [...normalized];
  next[fromIndex] = neighbor;
  next[toIndex] = provider;
  return next;
}

/** 将来源平台拖拽或置入到目标平台所在位置。 */
export function reorderUsageProvider(
  order: readonly UsageProvider[],
  from: UsageProvider,
  to: UsageProvider,
): UsageProvider[] {
  const normalized = normalizeUsageOrder(order);
  if (from === to) return normalized;
  const fromIndex = normalized.indexOf(from);
  const toIndex = normalized.indexOf(to);
  if (fromIndex < 0 || toIndex < 0) return normalized;
  const next = [...normalized];
  next.splice(fromIndex, 1);
  next.splice(toIndex, 0, from);
  return next;
}
