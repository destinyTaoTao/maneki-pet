import { describe, expect, it, vi } from "vitest";
import { companionDayKey, localParts, validTimeZone, companionTemplates, companionTemplatesFor, evaluateCompanion, selectCompanionTemplate, type CompanionPolicyInput, type CompanionBudget } from "../src/index.js";

// 保留原生实例的内部字段，避免 mock 构造器影响 formatToParts。
function watchFormatters() {
  const Native = Intl.DateTimeFormat;
  return vi.spyOn(Intl, "DateTimeFormat").mockImplementation(function (...args: Parameters<typeof Native>) {
    return new Native(...args);
  });
}

it("同一显式时区复用格式化器，按当前时刻重新计算日期和夏令时", () => {
  const zone = "Europe/Berlin";
  const spring = Date.UTC(2026, 2, 29, 1);
  expect(localParts(spring - 60_000, zone)).toEqual({ date: "2026-03-29", hour: 1, minute: 59 });
  const build = watchFormatters();
  try {
    for (let i = 0; i < 5; i++) {
      expect(validTimeZone(zone)).toBe(true);
      expect(localParts(spring, zone)).toEqual({ date: "2026-03-29", hour: 3, minute: 0 });
      expect(companionDayKey(spring - 3 * 3_600_000, zone)).toBe("2026-03-28");
    }
    expect(build).not.toHaveBeenCalled();
  } finally { build.mockRestore(); }
});

it("显式时区缓存有上限，非法时区不挤出有效项", () => {
  const first = "Etc/GMT+9";
  expect(validTimeZone(first)).toBe(true);
  for (let n = 0; n < 20; n++) expect(validTimeZone("Invalid/" + n)).toBe(false);
  const build = watchFormatters();
  try {
    expect(companionDayKey(0, first)).toBe("1969-12-31");
    expect(build).not.toHaveBeenCalled();
    for (const zone of Intl.supportedValuesOf("timeZone").slice(0, 16)) {
      expect(validTimeZone(zone)).toBe(true);
    }
    build.mockClear();
    expect(companionDayKey(0, first)).toBe("1969-12-31");
    expect(build).toHaveBeenCalledOnce();
    expect(() => companionDayKey(0, "Invalid/0")).toThrow(RangeError);
  } finally { build.mockRestore(); }
});

it("四套台词独立去重，主题、动作和时段与原目录一致", () => {
  expect(companionTemplatesFor()).toBe(companionTemplates);
  const schedule = (rows: typeof companionTemplates) => rows.map(({ theme, hours, actionId }) => ({ theme, hours, actionId }));
  const all = (["cat", "monkey", "dragon", "starlight"] as const).flatMap(character => {
    const lines = companionTemplatesFor(character);
    expect(lines).toHaveLength(24);
    expect(schedule(lines)).toEqual(schedule(companionTemplates));
    for (const line of lines) {
      expect(line.id).toMatch(/^[a-z0-9_]{1,64}$/);
      expect(line.text.trim().length).toBeGreaterThan(0);
      expect(line.text.length).toBeLessThanOrEqual(80);
      if (character !== "cat") expect(line.text).not.toMatch(/猫|喵|鱼干|呼噜噜/);
    }
    return lines;
  });
  expect(new Set(all.map(line => line.id)).size).toBe(96);
  expect(new Set(all.map(line => line.text)).size).toBe(96);
});
const H = 3600000;
const now = Date.UTC(2026, 10, 14, 12);
const budget = (): CompanionBudget => ({ formatVersion: 1, initializedAt: now - 3 * H, firstEligibleAt: now - 2 * H, lastTrustedWallAt: now, lastAutomaticAttemptAt: null, attempts: [], usedTemplates: [], lastAutomaticTheme: null });
const eligible = (): CompanionPolicyInput => ({ nowMs: now, timeZone: "Asia/Shanghai", preferences: { murmurEnabled: true, murmurSnoozedUntil: null }, budget: budget(), dnd: false, storageHealthy: true, clockTrusted: true, displayAvailable: true, contentAvailable: true });
describe("companion automatic policy", () => {
  it("admits only after the exact two hour warmup", () => {
    const input = eligible();
    input.budget!.firstEligibleAt = now - 2 * H + 1;
    expect(evaluateCompanion(input)).toMatchObject({ allowed: false, reason: "warming_up", nextEligibleAt: now + 1 });
    input.nowMs++;
    expect(evaluateCompanion(input).allowed).toBe(true);
  });
  it("orders independent failure reasons conservatively", () => {
    expect(evaluateCompanion({ ...eligible(), storageHealthy: false, clockTrusted: false, dnd: true }).reason).toBe("storage_unavailable");
    expect(evaluateCompanion({ ...eligible(), clockTrusted: false, dnd: true }).reason).toBe("clock_untrusted");
    expect(evaluateCompanion({ ...eligible(), preferences: { murmurEnabled: false, murmurSnoozedUntil: now + H }, dnd: true }).reason).toBe("disabled");
    expect(evaluateCompanion({ ...eligible(), preferences: { murmurEnabled: true, murmurSnoozedUntil: now + 1 } }).reason).toBe("snoozed");
    expect(evaluateCompanion({ ...eligible(), dnd: true }).reason).toBe("dnd");
    expect(evaluateCompanion({ ...eligible(), displayAvailable: false }).reason).toBe("no_display");
    expect(evaluateCompanion({ ...eligible(), contentAvailable: false }).reason).toBe("no_content");
  });
  it("keeps interval at the exact boundary across zone changes", () => {
    const input = eligible();
    input.budget!.lastAutomaticAttemptAt = now - 2 * H + 1;
    expect(evaluateCompanion(input)).toMatchObject({ reason: "budget", nextEligibleAt: now + 1 });
    input.nowMs++;
    input.timeZone = "America/New_York";
    expect(evaluateCompanion(input).allowed).toBe(true);
  });
  it("does not replenish a rolling day at midnight or after changing time zone", () => {
    const input = eligible();
    input.budget!.attempts = [23, 20, 17, 14].map(h => ({ utteranceId: String(h), at: now - h * H, dayKey: "2026-11-13", timeZone: "UTC", templateId: "a", contentHash: "a".repeat(64) }));
    expect(evaluateCompanion(input)).toMatchObject({ reason: "budget", nextEligibleAt: now + H });
    input.nowMs += H;
    expect(evaluateCompanion(input).allowed).toBe(true);
  });
  it("enforces a 25-hour local day across equivalent time-zone names", () => {
    const input=eligible();input.nowMs=Date.UTC(2026,10,2,4,50);input.timeZone="US/Eastern";
    input.budget!.initializedAt=input.nowMs-48*H;input.budget!.firstEligibleAt=input.nowMs-48*H;
    input.budget!.lastTrustedWallAt=input.nowMs;
    input.budget!.attempts=[0,2,4,6].map(h=>({utteranceId:String(h),at:Date.UTC(2026,10,1,4,10)+h*H,dayKey:"2026-11-01",timeZone:"America/New_York",templateId:"a",contentHash:"a".repeat(64)}));
    expect(evaluateCompanion(input)).toMatchObject({reason:"budget",nextEligibleAt:Date.UTC(2026,10,2,5)});
  });
  it("blocks missing warmup and corrupted budget without inventing capacity", () => {
    const input = eligible();
    input.budget!.firstEligibleAt = null;
    expect(evaluateCompanion(input).reason).toBe("warming_up");
    expect(evaluateCompanion({ ...eligible(), budget: null }).reason).toBe("storage_unavailable");
    input.budget!.lastAutomaticAttemptAt = NaN;
    expect(evaluateCompanion(input).reason).toBe("storage_unavailable");
  });
});
describe("original companion catalog", () => {
  it("is bounded, plain, original and structurally valid", () => {
    expect(companionTemplates).toHaveLength(24);
    expect(new Set(companionTemplates.map(t => t.theme)).size).toBeGreaterThanOrEqual(6);
    expect(new Set(companionTemplates.map(t => t.id)).size).toBe(24);
    expect(new Set(companionTemplates.map(t => t.text.normalize("NFC").trim())).size).toBe(24);
    for (const t of companionTemplates) {
      expect(t.id).toMatch(/^[a-z0-9_-]{1,64}$/);
      expect(t.theme).toMatch(/^[a-z0-9_-]{1,64}$/);
      expect(t.text.length).toBeLessThanOrEqual(80);
      expect(t.text.trim().length).toBeGreaterThan(0);
      expect(t.hours.every(h => Number.isInteger(h) && h >= 0 && h < 24)).toBe(true);
    }
  });
  it("automatically excludes used IDs, adjacent themes and unsuitable hours", () => {
    const pool = [{ id: "a", theme: "stretch", text: "甲", hours: [], actionId: null }, { id: "b", theme: "greet", text: "乙", hours: [8], actionId: null }, { id: "c", theme: "quiet", text: "丙", hours: [], actionId: null }];
    expect(selectCompanionTemplate({ mode: "automatic", hour: 12, excludedIds: new Set(), lastTheme: "stretch", lastTemplateId: null }, pool)?.id).toBe("c");
    expect(selectCompanionTemplate({ mode: "automatic", hour: 12, excludedIds: new Set(["c"]), lastTheme: "stretch", lastTemplateId: null }, pool)).toBeNull();
    expect(selectCompanionTemplate({ mode: "manual", hour: 12, excludedIds: new Set(["a", "c"]), lastTheme: null, lastTemplateId: "a" }, pool)?.id).toBe("c");
  });
  it("连续自动展示能轮到所有主题，问候与当天时段匹配", () => {
    const input = { mode: "automatic" as const, dayKey: "2026-12-12", hour: 8, excludedIds: new Set<string>(), lastTemplateId: null };
    const seen: string[] = [];
    for (let i = 0; i < 6; i++) {
      const lastTheme = seen.at(-1) ?? null;
      const line = selectCompanionTemplate({ ...input, lastTheme }, companionTemplates)!;
      expect(line.theme).not.toBe(lastTheme);
      if (line.theme === "greeting") expect(line.id).toBe("greeting_1");
      input.excludedIds.add(line.id);
      seen.push(line.theme);
    }
    expect(new Set(seen).size).toBe(6);
  });
  it("同主题候选按本地日期轮换，手动请求优先切换主题", () => {
    const options = { mode: "manual" as const, hour: 16, excludedIds: new Set<string>(), lastTheme: null, lastTemplateId: "company_2" };
    const pick = (dayKey: string) => selectCompanionTemplate({ ...options, dayKey }, companionTemplates)!;
    expect(pick("2026-12-12").theme).toBe("stretch");
    expect(pick("2026-12-12").id).not.toBe(pick("2026-12-13").id);
    expect(pick("2026-12-12")).toEqual(pick("2026-12-12"));
  });
  it("只为少量匹配台词指定现有短动作", () => {
    const gestures = companionTemplates.filter(t => t.actionId !== null);
    expect(gestures.map(t => t.actionId)).toContain("stretch");
    expect(gestures.map(t => t.actionId)).toContain("wave");
    for (const template of gestures) {
      expect(["stretch", "wave"]).toContain(template.actionId);
      expect(template.text).toMatch(template.actionId === "stretch" ? /懒腰|伸展/ : /招招手/);
    }
  });
});
