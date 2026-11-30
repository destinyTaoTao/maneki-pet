# Maneki Windows 安装

Maneki 在 Windows 10/11 x64 上使用 WebView2。安装器提供桌宠与本机 Runtime，首次从开始菜单打开 Maneki 后，可用托盘打开守夜面板。

1. 升级前，通过旧版托盘退出助理，确认后台停止，再备份 `%APPDATA%\com.manekipet.desktop\runtime`。备份包含本机凭证。安装器会拒绝覆盖仍在运行的版本。
2. 运行本包内的安装器。桌宠与 Runtime 随安装器一起升级。安装器按当前用户安装，系统安全提示由用户处理。
3. 打开小招，从托盘进入守夜看板。按下文接入一个宿主，再让它跑一次任务，查看会话状态是否出现。

## Claude Code、Codex 与本机 Bot

先从开始菜单打开小招。在 PowerShell 定位已安装的 CLI（自定义安装目录也适用）。安装器已附带 Node。

```powershell
$registration = Get-Content -Raw -LiteralPath (Join-Path $env:APPDATA 'com.manekipet.desktop\installation.json') | ConvertFrom-Json
$install = Split-Path -Parent $registration.executable
$sidecar = Join-Path $install 'maneki-runtime.exe'
$cli = Join-Path $install 'resources\maneki-cli-bundle.mjs'
```

按需接入其中一个宿主，或都接入。安装版使用 Claude Code 的 `args` 命令 Hook，已在 Claude Code `2.1.332` 验证。Codex 需要在 `/hooks` 中审阅并信任新增 Hook。

```powershell
& $sidecar $cli setup claude-code
& $sidecar $cli setup codex
& $sidecar $cli setup codex --check
```

已接入旧版的 Codex 用户可重新执行 `setup codex`，移除旧版 Maneki 托管的前置工具 Hook。运行前会备份原配置。

为本机 Bot 单独配对，输出可放入宿主的 stdio MCP 配置。请为不同 Bot 使用不同名称。

```powershell
& $sidecar $cli pair orca-bot --preset bot --mcp-config
```

如果迁移安装目录，重新执行 `setup` 并更新 Bot 的 MCP 配置。Codex 接入会校验安装和凭证路径能否安全写入 Windows 命令行。卸载桌宠前，可用 `setup <宿主> --uninstall` 移除 Maneki 管理的 Hook。若 Codex 的其他 Hook 因位置变动需要重新信任，可在 `/hooks` 审阅。

## dsh 观察插件

在受支持的 dsh 环境中，使用安装包附带的插件 tgz。将下列路径替换成实际文件，重启对应的 dsh profile。

```powershell
dsh plugin --profile web add 'C:\Downloads\Maneki\maneki-pet-dsh-plugin-0.4.0.tgz'
```

在 dsh 执行 `/maneki pair` 并核对原生确认框，再执行 `/maneki connect`。用 `/maneki assistant` 可打开守夜看板。

## 校验与卸载

按安装包内的 `release.json` 和 `SHA256SUMS.txt` 核对版本及文件完整性。卸载前通过托盘退出助理。若需保留提醒、待办和授权，卸载时保留应用数据。
