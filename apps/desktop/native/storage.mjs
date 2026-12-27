import { closeSync, fstatSync, lstatSync, openSync, readSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { randomUUID } from "node:crypto";
import { join } from "node:path";
import { normalizeUsageOrder } from "../src/usage-order.ts";
import { isMotionMode } from "../src/desktop-physics.ts";

const bound = 64 * 1024;
const alerts = /^maneki\.(?:claudeCode|codex|antigravity|kimiCode|glm|deepseek|openrouter)UsageAlerts$/;

function clean(key, value) {
  if (typeof value !== "string" || value.length > 8192) return;
  switch (key) {
    case "maneki.selectedPack": return ["starlight-neko", "momo-monkey", "taro-dragon"].includes(value) ? value : undefined;
    case "maneki.desktopMotion": return isMotionMode(value) ? value : undefined;
    case "maneki.lastHour": return /^\d{4}-\d\d-\d\d-\d\d$/.test(value) ? value : undefined;
    case "maneki.lastMorning": return /^\d{4}-\d\d-\d\d$/.test(value) ? value : undefined;
    case "maneki.musicDance":
    case "maneki.alwaysOnTop": return ["true", "false"].includes(value) ? value : undefined;
    case "maneki.usageProviderOrder": {
      const order = JSON.parse(value);
      return Array.isArray(order) ? JSON.stringify(normalizeUsageOrder(order)) : undefined;
    }
    case "maneki.position": {
      const pos = JSON.parse(value);
      if (Array.isArray(pos) && pos.length === 2 && pos.every(n => Number.isInteger(n) && Math.abs(n) <= 131072)) return JSON.stringify(pos);
      return;
    }
  }
  if (alerts.test(key) && ["true", "false"].includes(value)) return value;
  if (key.endsWith(".shown") && alerts.test(key.slice(0, -6))) {
    const entries = JSON.parse(value);
    if (Array.isArray(entries)) return JSON.stringify(entries.filter(e => Array.isArray(e) && e.length === 2 &&
      typeof e[0] === "string" && /^[^\p{Cc}\p{Cf}]{1,180}:(?:\d+|balance|period-\d+)$/u.test(e[0]) &&
      (e[1] === null || Number.isSafeInteger(e[1]))).slice(-64));
  }
}

export function cleanSettings(input) {
  const output = Object.create(null);
  for (const [key, raw] of Object.entries(input ?? {})) {
    try {
      const value = clean(key, raw);
      if (value !== undefined) output[key] = value;
    } catch { /* 一项旧偏好异常不影响其它项。 */ }
  }
  return output;
}

function load(path) {
  if (!lstatSync(path).isFile()) throw Error("invalid preferences");
  const fd = openSync(path, "r");
  try {
    const size = fstatSync(fd).size;
    if (size > bound) throw Error("preferences too large");
    const data = Buffer.alloc(size + 1);
    if (readSync(fd, data) !== size) throw Error("preferences changed");
    const file = JSON.parse(data.toString("utf8", 0, size));
    if (file.version !== 1 || typeof file.values !== "object" || !file.values || Array.isArray(file.values)) {
      throw Error("unsupported preferences");
    }
    return cleanSettings(file.values);
  } finally { closeSync(fd); }
}

export function preferences(dir, legacy, warn = () => {}) {
  const path = join(dir, "native-preferences.json");
  let writable = true;
  let values = cleanSettings({});
  const save = () => {
    if (!writable) return;
    const temp = path + "." + randomUUID() + ".tmp";
    try {
      const data = JSON.stringify({ version: 1, values });
      if (Buffer.byteLength(data) > bound) throw Error("preferences too large");
      writeFileSync(temp, data, { flag: "wx", mode: 0o600, flush: true });
      renameSync(temp, path);
    } catch {
      try { unlinkSync(temp); } catch { /* 未创建临时文件。 */ }
      warn();
    }
  };
  try { values = load(path); }
  catch (error) {
    if (error.code !== "ENOENT") { writable = false; warn(); }
    else { values = cleanSettings(legacy); save(); }
  }
  return {
    getItem: key => values[key] ?? null,
    setItem(key, raw) {
      const value = cleanSettings({ [key]: raw })[key];
      if (value === undefined || value === values[key]) return;
      values[key] = value;
      save();
    },
  };
}
