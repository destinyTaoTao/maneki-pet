import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
import { recordFirstUsage } from "../../../scripts/fixtures/installed-panel.mjs";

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

it.each([
  ["OPTIONS", "Preflight", 200, "one", false],
  ["GET", "Fetch", 401, "one", false],
  ["GET", "Fetch", 403, "one", false],
  ["GET", "Fetch", 200, "other", false],
  ["GET", "Fetch", 200, "one", true],
])("首次配对验收必须收到同一来源列表 GET 成功响应 %s %s %d %s", (method, type, status, id, accepted) => {
  const events = [];
  const url = "http://127.0.0.1:18100/v1/usage/providers";
  recordFirstUsage(events, { method: "Network.requestWillBeSent",
    params: { type, requestId: "one", request: { method, url, headers: { authorization: "private-test-fixture" } } },
  });
  expect(events.map(e => e.kind)).toEqual(["usage-request"]);
  expect(JSON.stringify(events)).not.toContain("private-test-fixture");
  recordFirstUsage(events, { method: "Network.responseReceived",
    params: { type, requestId: id, response: { url, status } },
  });
  expect(events.some(e => e.kind === "usage-authorized")).toBe(accepted);
});
