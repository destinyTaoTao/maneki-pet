import { it, expect } from "vitest";
import { mkdtempSync, mkdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHash } from "node:crypto";
import { verifyNativeFiles, verifyNativePayload } from "../scripts/lib/native-files.mjs";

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

it("发行目录即使总文件数正确，也不能混入被替换的动画、宿主或许可证", () => {
  const root = mkdtempSync(join(tmpdir(), "maneki-payload-"));
  const clips = join(root,"vp9");
  const bytes = Buffer.from("test");
  const sha256 = createHash("sha256").update(bytes).digest("hex");
  const index = {};
  try {
    mkdirSync(clips);
    for (const name of ["starlight-neko","momo-monkey","taro-dragon"]) {
      index[name] = {};
      for (let i=0; i<27; i++) {
        const clip = i === 26 ? "idle" : String.fromCharCode(97+i);
        index[name][clip] = { bytes:bytes.length, sha256 };
        writeFileSync(join(clips, name+"."+clip+".vp9"), bytes);
      }
    }
    mkdirSync(join(root,"resources/licenses"),{recursive:true});
    const copies = { "resources/maneki-native-host.mjs":sha256, "resources/licenses/x86inc-LICENSE.txt":sha256 };
    for (const name of Object.keys(copies)) writeFileSync(join(root,name),bytes);
    expect(()=>verifyNativePayload(root,index,copies)).not.toThrow();
    for (const name of [...Object.keys(copies),"vp9/momo-monkey.idle.vp9"]) {
      writeFileSync(join(root,name),"tEst");
      expect(()=>verifyNativePayload(root,index,copies)).toThrow(/mismatch/);
      writeFileSync(join(root,name),bytes);
    }
  } finally { rmSync(root,{recursive:true,force:true}); }
});
