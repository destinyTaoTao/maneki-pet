# Maneki Windows 安装

Maneki 在 Windows 10/11 x64 上使用 WebView2。安装器提供桌宠与本机 Runtime，首次从开始菜单打开 Maneki 后，可用托盘打开守夜面板。

1. 升级前，通过旧版托盘退出助理，确认后台停止，再备份 `%APPDATA%\com.manekipet.desktop\runtime`。备份包含本机凭证。安装器会拒绝覆盖仍在运行的版本。
2. 运行本包内的安装器。桌宠与 Runtime 随安装器一起升级。安装器按当前用户安装，系统安全提示由用户处理。
3. 打开小招，从托盘打开助手。在「守夜」点击「前往接入宿主」，或打开「设置 → 高级设置 → 连接」。选择宿主接入后，让宿主跑一次任务，再到「守夜」查看会话状态。

## Claude Code、Codex 与本机 Bot

在「设置 → 高级设置 → 连接」接入 Codex 或 Claude Code。接入 Codex 后还需在宿主的 `/hooks` 中审阅并信任变更。给本机 Bot 接入时，填写独立的客户端名称，点击「复制 Bot MCP 配置」，把结果粘贴到 Bot 宿主的 MCP 设置。

使用命令行时，先从开始菜单打开小招，再执行相应的 PowerShell 命令。下面使用默认安装目录。使用自定义目录时，在安装目录打开 PowerShell，将命令中的安装路径换成 `.\maneki.cmd`。

```powershell
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup codex
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup claude-code
```

「连接」显示每个宿主在本机已配置的 Hook 数量、工具完成上报模式和最近一次丢弃原因。部分配置或旧版配置可点击更新。「移除」只清除对应宿主的 Maneki 托管 Hook，保留配对凭证及其他 Hook。手工修改配置后可点「重新读取」。

Codex 需要在 `/hooks` 中审阅并信任新增或变更的 Hook。在命令末尾追加 `--check` 可核对配置；脚本可用 `--check --json` 读取同一状态。已接入旧版的用户可重新执行相应宿主的 `setup`，将 Maneki 托管的前置工具 Hook 收窄到提问。运行前会备份原配置。安装版的 `args` 命令 Hook 已在 Claude Code `2.1.332` 验证。

以下命令为本机 Bot 单独配对，并将 stdio MCP 配置复制到剪贴板。请为不同 Bot 使用不同名称。省略 `| Set-Clipboard` 可直接查看配置。

```powershell
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" pair orca-bot --preset bot --mcp-config | Set-Clipboard
```

如果迁移安装目录，重新执行 `setup` 并更新 Bot 的 MCP 配置。Codex 接入会校验安装和凭证路径能否安全写入 Windows 命令行。卸载桌宠前，可用 `setup <宿主> --uninstall` 移除 Maneki 管理的 Hook。若 Codex 的其他 Hook 因位置变动需要重新信任，可在 `/hooks` 审阅。

### 处理等待与排查漏报

守夜看板的“我看到了”会撤下本次招手，宿主仍在等待时会话继续出现在看板和简报。“忽略此状态”会隐藏该项，直到状态变化。Windows 检测到官方 Codex 应用且观察携带规范线程 UUID 时，卡片可点击“回到 Codex 会话”。系统未安装相应应用时使用“复制定位信息”。

Claude Code 完成回合后的空闲消息不会触发招手。若怀疑漏报，运行 `maneki.cmd setup claude-code --check` 查看本机最近一次丢弃时间与原因。输入超过 1 MiB 会整条丢弃。诊断仅记录原因和时间。

### 可选 · 降低 Codex 密集工具调用延迟

已在 Codex `0.172.0` 验证。默认接入使用命令 Hook。支持 `mcp_tool` Hook 的版本可以把每次工具结束的上报交给已连接的 stdio MCP 进程。此选项为已连接的 Codex 会话增加一个常驻桥进程。Windows 隔离安装版的单次采样中，0、1、3 条桥连接时，小招相关进程合计约 257、286、345 MiB。并行使用多个会话且需要满足 300 MiB 预算时，请保留默认命令模式。

Codex `0.172.0` 在启用 `memories.disable_on_external_context` 时，会把执行过 MCP Hook 的线程视为含外部上下文。依赖这项记忆策略时可保留命令 Hook。 [Codex 0.172.0 实现](https://github.com/openai/codex/blob/rust-v0.172.0/codex-rs/core/src/hook_runtime.rs#L900-L920)

打开小招，用下面的命令注册本机观察服务器。自定义安装时修改 `$manekiInstall`。配置中的 `MANEKI_TOKEN_FILE` 指向配对文件。

先用 `codex mcp get maneki-watchdog` 核对名称。如果条目已经存在，先核对其命令、参数和凭证路径，保留已有条目并跳过下方的 `codex mcp add`。只有名称可用时才新建。

```powershell
$manekiInstall = Join-Path $env:LOCALAPPDATA 'Maneki'
$watchdogCredential = Join-Path $env:APPDATA 'com.manekipet.desktop\runtime\clients\codex-watchdog.json'
& "$manekiInstall\maneki.cmd" setup codex
if ($LASTEXITCODE -ne 0) { throw 'Codex 接入失败' }
codex mcp add maneki-watchdog --env "MANEKI_TOKEN_FILE=$watchdogCredential" -- "$manekiInstall\maneki-runtime.exe" "$manekiInstall\resources\maneki-cli-bundle.mjs" mcp --codex-hook
if ($LASTEXITCODE -ne 0) { throw '观察 MCP 注册失败' }
```

在 Codex 的用户 `config.toml` 中，向刚生成的 `[mcp_servers.maneki-watchdog]` 表加入这行，确保模型的直接调用、工具发现和 Code Mode 均看不到该观察工具。

```toml
omit_tools_from = ["direct", "deferred", "code_mode"]
```

保存后执行 `& "$manekiInstall\maneki.cmd" setup codex --post-tool-use mcp`。

重开 Codex，在 `/mcp` 核对 `maneki-watchdog` 已连接，在 `/hooks` 审阅并信任变更。若宿主不支持或服务器无法连接，可执行 `maneki.cmd setup codex --post-tool-use command`，重新信任后运行 `codex mcp remove maneki-watchdog`。手工删除该 MCP 配置前也应先切回命令 Hook。

## dsh 观察插件

在受支持的 dsh 环境中，使用安装包附带的插件 tgz。将下列路径替换成实际文件，重启对应的 dsh profile。

```powershell
dsh plugin --profile web add 'C:\Downloads\Maneki\maneki-pet-dsh-plugin-0.4.0.tgz'
```

在 dsh 执行 `/maneki pair` 并核对原生确认框，再执行 `/maneki connect`。用 `/maneki assistant` 可打开守夜看板。

## 校验与卸载

按安装包内的 `release.json` 和 `SHA256SUMS.txt` 核对版本及文件完整性。卸载前通过托盘退出助理。若需保留提醒、待办和授权，卸载时保留应用数据。
