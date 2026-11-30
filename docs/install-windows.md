# Maneki Windows 安装

Maneki 在 Windows 10/11 x64 上使用 WebView2。安装器提供桌宠与本机 Runtime，首次从开始菜单打开 Maneki 后，可用托盘打开守夜面板。

1. 升级前，通过旧版托盘退出助理，确认后台停止，再备份 `%APPDATA%\com.manekipet.desktop\runtime`。备份包含本机凭证。安装器会拒绝覆盖仍在运行的版本。
2. 运行本包内的安装器。桌宠与 Runtime 随安装器一起升级。安装器按当前用户安装，系统安全提示由用户处理。
3. 打开小招，从托盘打开助手。在「设置与形象 → 宿主接入」点击对应按钮，让宿主跑一次任务，然后在「守夜」查看会话状态。

## Claude Code、Codex 与本机 Bot

在「设置与形象」接入 Codex 或 Claude Code。接入 Codex 后还需在宿主的 `/hooks` 中审阅并信任变更。给本机 Bot 接入时，填写独立的客户端名称，点击「复制 Bot MCP 配置」，把结果粘贴到 Bot 宿主的 MCP 设置。

使用命令行时，先从开始菜单打开小招，再执行相应的 PowerShell 命令。下面使用默认安装目录。使用自定义目录时，在安装目录打开 PowerShell，将命令中的安装路径换成 `.\maneki.cmd`。

```powershell
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup codex
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup claude-code
```

Codex 需要在 `/hooks` 中审阅并信任新增或变更的 Hook。在命令末尾追加 `--check` 可核对配置。已接入旧版的用户可重新执行相应宿主的 `setup`，将 Maneki 托管的前置工具 Hook 收窄到提问。运行前会备份原配置。安装版的 `args` 命令 Hook 已在 Claude Code `2.1.332` 验证。

以下命令为本机 Bot 单独配对，并将 stdio MCP 配置复制到剪贴板。请为不同 Bot 使用不同名称。省略 `| Set-Clipboard` 可直接查看配置。

```powershell
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" pair orca-bot --preset bot --mcp-config | Set-Clipboard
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
