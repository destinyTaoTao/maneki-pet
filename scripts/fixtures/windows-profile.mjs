import assert from "node:assert/strict";
import { mkdirSync } from "node:fs";
import { basename, dirname, join } from "node:path";

// 只给已校验的隔离安装实例传递系统环境。避免读取开发机的宿主配置、令牌或 WebView2 目录。
export function acceptanceProfile(appdata, root = appdata) {
  const match = /^appdata(-repeat-[0-9a-f]{8})?$/.exec(basename(appdata));
  assert.ok(match);
  const env = Object.fromEntries([
    "SystemRoot", "SystemDrive", "WINDIR", "COMSPEC", "PATH", "PATHEXT",
    "ProgramFiles", "ProgramFiles(x86)", "ProgramData", "PROCESSOR_ARCHITECTURE", "NUMBER_OF_PROCESSORS",
  ].map(key => [key, process.env[key]]).filter(([, value]) => value));
  const user = join(root, "user");
  const temp = join(root, "tmp");
  // 只有 LOCALAPPDATA 变量仍不够。临时用户缺少 AppData/Local 时 WebView2 不会写出调试端口。
  const local = join(user, "AppData", "Local");
  for (const dir of [user, temp, local]) mkdirSync(dir, { recursive: true });
  return {
    ...env, APPDATA: appdata, USERPROFILE: user, HOME: user, LOCALAPPDATA: local, TEMP: temp, TMP: temp,
    CODEX_HOME: join(appdata, "test Codex"), CLAUDE_CONFIG_DIR: join(appdata, "test Claude"),
    DSH_HOME: join(dirname(appdata), "dsh-home" + (match[1] ?? "")), DSH_TELEMETRY_DISABLED: "1",
    WEBVIEW2_USER_DATA_FOLDER: join(root, "webview"),
  };
}
