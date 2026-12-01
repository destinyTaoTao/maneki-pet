import { execFileSync } from "node:child_process";
import { join } from "node:path";
import { expect, it, vi } from "vitest";
const identity = vi.hoisted(
  () => `com.manekipet.acceptance.${globalThis.crypto.randomUUID()}`,
);
// 只替换本次验收的身份，仍运行真实 Adapter 与系统程序，覆盖首次投递初始化。
vi.mock("node:child_process", async (importOriginal) => {
  const actual = await importOriginal<typeof import("node:child_process")>();
  return {
    ...actual,
    spawn: (...args: Parameters<typeof actual.spawn>) => {
      const [command, argv, options] = args;
      if (!argv.some((arg) => arg.includes("com.manekipet.desktop"))) {
        throw new Error("验收通知缺少待替换的应用身份");
      }
      return actual.spawn(
        command,
        argv.map((arg) => arg.replaceAll("com.manekipet.desktop", identity)),
        options,
      );
    },
  };
});
import { WindowsSystemNotifier } from "../src/system-notifier.js";

const title = "小招通知验收";
const body = `中文、<XML>、"引号"和 $() 均为文字数据。 ${identity}`;

function runFixtureScript(script: string, expectedBody = body) {
  return execFileSync(
    join(process.env.SystemRoot ?? "C:\\Windows", "System32/WindowsPowerShell/v1.0/powershell.exe"),
    [
      "-NoProfile",
      "-NonInteractive",
      "-Command",
      `$ErrorActionPreference='Stop'
       [Windows.UI.Notifications.ToastNotificationManager,Windows.UI.Notifications,ContentType=WindowsRuntime]>$null
       $identity='${identity}'
       ${script}`,
    ],
    {
      windowsHide: true,
      encoding: "utf8",
      timeout: 8000,
      env: {
        ...process.env,
        MANEKI_TEST_TOAST_TITLE: title,
        MANEKI_TEST_TOAST_BODY: expectedBody,
      },
    },
  ).trim();
}

// 显式设备验收才产生真实系统通知；普通测试不会打扰用户或登记身份。
it.skipIf(
  process.platform !== "win32" || process.env.MANEKI_TOAST_ACCEPTANCE !== "1",
)(
  "Windows 受理后保留原文，同批次重投更新同一条历史记录，拒绝时返回 blocked",
  async () => {
    try {
      const input = { id: "maneki-device-acceptance", title, body };
      const notifier = new WindowsSystemNotifier();
      const result = await notifier.notify(input);
      if (result.status === "failed") {
        expect(result.code).toBe("notifications_blocked");
        console.info("Windows 已阻止本次设备验收通知。");
        return;
      }
      const matchedTag = (expectedBody: string) => runFixtureScript(`
        $clock=[Diagnostics.Stopwatch]::StartNew()
        do {
          $entries=[Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory($identity)
          foreach ($entry in $entries) {
            $xml=[xml]$entry.Content.GetXml()
            $lines=$xml.toast.visual.binding.text
            if ($entries.Count -eq 1 -and $entry.Group -ceq 'maneki-reminders' -and
                $lines[0] -ceq $env:MANEKI_TEST_TOAST_TITLE -and $lines[1] -ceq $env:MANEKI_TEST_TOAST_BODY) {
              [Console]::Write($entry.Tag)
              return
            }
          }
          Start-Sleep -Milliseconds 100
        } while ($clock.ElapsedMilliseconds -lt 3000)
      `, expectedBody);
      const tag = matchedTag(body);
      expect(tag).toMatch(/^[0-9a-f]{16}$/);
      const updated = { ...input, body: body + " 重投验收" };
      expect((await notifier.notify(updated)).status).toBe("accepted");
      expect(matchedTag(updated.body)).toBe(tag);
      console.info("同批次两次投递均受理，原生历史只保留更新后的一条。");
    } finally {
      runFixtureScript(`
        try {
          [Windows.UI.Notifications.ToastNotificationManager]::History.Clear($identity)
        } finally {
          foreach ($parent in @('Software\\Classes\\AppUserModelId','Software\\Microsoft\\Windows\\CurrentVersion\\Notifications\\Settings')) {
            [Microsoft.Win32.Registry]::CurrentUser.DeleteSubKeyTree("$parent\\$identity",$false)
          }
        }
      `);
    }
  },
  25000,
);
