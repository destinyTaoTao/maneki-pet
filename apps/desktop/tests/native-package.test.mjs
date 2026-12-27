import { it, expect } from "vitest";
import { readFileSync } from "node:fs";
import { verifyNativeFiles } from "../scripts/lib/native-files.mjs";

const desktop = file => new URL("../" + file, import.meta.url);
it("Windows 日用版只嵌入导入偏好所需的离线页，包含三份 VP9 声明和角色素材许可", () => {
  const win=JSON.parse(readFileSync(desktop("src-tauri/tauri.windows.conf.json"),"utf8"));
  expect(win.build.frontendDist).toBe("../native/shell");
  expect(win.bundle.windows.webviewInstallMode).toEqual({type:"skip"});
  const resources = Object.values(win.bundle.resources);
  expect(resources).toContain("resources/maneki-native-host.mjs");
  for (const name of ["libvpx-LICENSE.txt","x86inc-LICENSE.txt","libvpx-PATENTS.txt","ASSET-LICENSE.txt"]) {
    expect(resources).toContain("resources/licenses/"+name);
  }
  expect(resources.filter(p=>/atlas|webm|webp|png/.test(p))).toEqual([]);
  expect(win.app.windows).toEqual([]);
  const migration=readFileSync(desktop("native/shell/import.js"),"utf8");
  expect(migration).not.toMatch(/clientToken|localStorage\.(setItem|clear|removeItem)|fetch\(|https?:/);
});

it("仅允许清单中的 81 段原始数据进入安装包",()=>{
 expect(()=>verifyNativeFiles("/invalid",{"starlight-neko":{idle:{}}})).toThrow(/roster/);
});
