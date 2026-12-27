import { it, expect } from "vitest";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { tmpdir } from "node:os";
import { preferences, cleanSettings } from "../native/storage.mjs";

it("只导入显示偏好，丢弃令牌、未知角色和异常位置，按已知来源补足顺序", () => {
  const clean = cleanSettings({
    "maneki.clientToken": "sensitive",
    "maneki.usageProviderOrder": '["glm","bad","glm"]',
    "maneki.selectedPack": "../../bad",
    "maneki.desktopMotion": "roam", "maneki.musicDance": "true",
    "maneki.position": "[18,90,50]", "maneki.codexUsageAlerts": "yes",
  });
  expect(clean["maneki.desktopMotion"]).toBe("roam");
  expect(clean["maneki.musicDance"]).toBe("true");
  expect(JSON.parse(clean["maneki.usageProviderOrder"])).toHaveLength(7);
  expect(JSON.parse(clean["maneki.usageProviderOrder"])[0]).toBe("glm");
  expect(Object.keys(clean)).toHaveLength(3);
});

it("首次兼容读取后不覆盖已保存偏好，损坏的用户文件保留，写入时不丢失旧值", () => {
  const dir = mkdtempSync(join(tmpdir(), "maneki-view-"));
  try {
    const path = join(dir, "native-preferences.json");
    const store = preferences(dir, { "maneki.desktopMotion": "roam", "maneki.clientToken": "sensitive" });
    expect(store.getItem("maneki.desktopMotion")).toBe("roam");
    store.setItem("maneki.desktopMotion", "patrol");
    store.setItem("maneki.position", "[-412,160]");
    store.setItem("maneki.clientToken", "sensitive");
    const again = preferences(dir, { "maneki.desktopMotion": "roam" });
    expect(again.getItem("maneki.desktopMotion")).toBe("patrol");
    expect(again.getItem("maneki.position")).toBe("[-412,160]");
    expect(readFileSync(path, "utf8")).not.toContain("sensitive");
    writeFileSync(path, "broken");
    const failed = preferences(dir);
    expect(failed.getItem("maneki.desktopMotion")).toBeNull();
    failed.setItem("maneki.desktopMotion","roam");
    expect(failed.getItem("maneki.desktopMotion")).toBe("roam");
    expect(readFileSync(path,"utf8")).toBe("broken");
  } finally { rmSync(dir, { recursive:true, force:true }); }
});
