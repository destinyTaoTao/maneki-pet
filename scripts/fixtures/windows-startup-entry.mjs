import assert from "node:assert/strict";
import { join } from "node:path";

// 旧版 NSIS 按产品名删除 Run 值。独立产品名和空 REG_SZ 可验证归属，也不会在登录时执行命令。
export async function checkUninstallPreservesForeignStartup(meta, run, uninstall) {
  const match = /^maneki-acceptance-([a-f0-9]{8})\.exe$/.exec(meta.binary);
  assert.ok(match);
  const product = `Maneki Acceptance ${match[1]}`;
  assert.equal(meta.evidence.product, product);
  const key = String.raw`Software\Microsoft\Windows\CurrentVersion\Run`;
  const script = (operation, createKey = false) => run(
    join(process.env.SystemRoot, "System32/WindowsPowerShell/v1.0/powershell.exe"),
    ["-NoProfile", "-NonInteractive", "-Command", `
      $ErrorActionPreference = 'Stop'
      $registry = [Microsoft.Win32.Registry]::CurrentUser
      $key = ${createKey ? `$registry.CreateSubKey('${key}')` : `$registry.OpenSubKey('${key}', $true)`}
      if ($null -eq $key) { throw 'Run key unavailable' }
      try {
        $name = '${product}'
        $value = $key.GetValue($name, $null, [Microsoft.Win32.RegistryValueOptions]::DoNotExpandEnvironmentNames)
        ${operation}
      } finally { $key.Dispose() }
    `],
  );
  await script(`if ($null -ne $value) { throw 'Fixture Run value already exists' }
    $key.SetValue($name, '', [Microsoft.Win32.RegistryValueKind]::String)`, true);
  try {
    await uninstall();
    await script(`if ($null -eq $value -or $value -cne '' -or $key.GetValueKind($name) -ne 'String') {
      throw 'Uninstaller changed a foreign startup entry'
    }`);
  } finally {
    await script(`if ($value -is [string] -and $value -ceq '' -and $key.GetValueKind($name) -eq 'String') {
      $key.DeleteValue($name)
    }`);
  }
}
