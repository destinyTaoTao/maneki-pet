import { readFileSync } from "node:fs";
import { expect, it } from "vitest";

const native = path => readFileSync(new URL("../src-tauri/" + path, import.meta.url), "utf8");
it("Windows 安装完成页只启动桌宠，首次启动不传入进度入口参数", () => {
  const config = JSON.parse(native("tauri.conf.json"));
  expect(config.app.windows).toEqual([expect.objectContaining({
    label: "main", transparent: true, decorations: false, width: 300, height: 360,
  })]);
  const script = native(config.bundle.windows.nsis.template);
  const run = script.match(/!define MUI_FINISHPAGE_RUN_FUNCTION (\w+)/)?.[1];
  expect(run).toBeTruthy();
  const launch = script.split("Function " + run)[1].split("FunctionEnd")[0].trim();
  expect(launch).toBe('nsis_tauri_utils::RunAsUser "$INSTDIR\\${MAINBINARYNAME}.exe" ""');
  expect(script).not.toContain("to choose your agents");
});
