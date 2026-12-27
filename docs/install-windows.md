# Maneki Windows 安装

Maneki `0.2.0-alpha.10` 面向 Windows 10/11 x64。三套角色、气泡和快捷菜单使用原生窗口。Tauri 负责托盘、快捷键和安装管理。桌宠与本机 Runtime 一起安装，无需另装 Node。右键小招或通知区域里的托盘图标，就能打开进度、用量和设置。

拿到完整试用包后先解压，在 `INSTALL.zh-CN.md` 所在目录打开 PowerShell，执行下面两行。逐一核对输出与 `SHA256SUMS.txt` 里的对应条目。如果文件不一致，请停止安装。校验值用于检查文件是否完整，试用包未签名，请确认来源可信。

```powershell
Get-FileHash -Algorithm SHA256 -Path .\Maneki_*_x64-setup.exe, .\maneki-pet-dsh-plugin-*.tgz | Format-List Path, Hash
Get-Content -LiteralPath .\SHA256SUMS.txt
```

1. 升级前，通过旧版托盘退出助理，确认后台停止，再备份整个 `%APPDATA%\com.manekipet.desktop`。从 alpha.8 升级时也备份 `%LOCALAPPDATA%\com.manekipet.desktop` 里的旧显示偏好。保留原安装包。备份包含本机凭证。安装器会拒绝覆盖仍在运行的版本。
2. 运行本包内的安装器。桌宠与 Runtime 随安装器一起升级。安装器按当前用户安装，系统安全提示由用户处理。
3. 安装结束页选「Open Maneki」，也可以稍后从开始菜单启动。首次启动只显示小招。无需连接任何 Agent 就能换角色、点播动作或开启游走。

从 alpha.8 升级时，首次启动可能短暂使用 WebView2 导入可识别的本地显示偏好。旧数据保留，之后日常动画和交互不需要常驻浏览器进程。请核对角色、游走方式和用量来源。需要回退时，先退出助理并备份新数据，卸载时保留数据。装回旧版并在首次启动前恢复升级前的完整备份。还原备份会回到备份时的提醒和授权状态。

## 选一只小招

右键桌宠或聚焦后按 **Shift+F10**，选择「设置 → 形象与动作」。默认使用星夜小招，也可以选桃桃猴或青团龙。小招会记住选择。按 Esc 返回，点 × 收起。列表较长时用底部按钮翻页。

- **常用开关**可从快捷菜单切换勿扰。在「设置 → 桌面偏好」切换置顶、鼠标穿透和开机启动。按住小招可以拖动，透明间隙会把点击交给桌面。开启鼠标穿透后可通过托盘恢复。
- **形象与动作**里的「试试动作」有 20 个动作，包括散步、小跑、蹦跳和远眺。「预览状态」可预览 7 种状态。预览最多 3 秒，收到新任务会提前结束。
- **自由漫游**默认关闭。在「设置 → 日常陪伴 → 桌面游走」选「自由漫游」，再收起菜单。空闲时角色会在当前屏幕的工作区内散步、小跑，偶尔停下远眺或蹦跳。鼠标移到身上会停，拖到新位置后会先歇一会儿。选择「手动拖动」就能关闭自动移动。
- **日常陪伴**里可以开关随音乐起舞、暂停自动碎碎念 2 小时。可以调整自动碎碎念的最短间隔（2/4/8 小时）与久坐提醒（关闭/30/45/60/90 分钟），也可开启整点报时和桌面游走。其他游走方式包括落地弹跳、任务栏巡逻、靠边探头和趴在窗口上。工作、待答、全屏、勿扰、系统减少动态效果或打开菜单时，主动游走会暂停。鼠标靠近探头的角色或从托盘找回桌宠可使它回到屏幕内。
- **天气预报**默认关闭。预报日期按所选城市显示，更新时刻按设备时间显示。搜索会把城市名发给 Open-Meteo，选定城市后按城市中心坐标查询，不读取设备位置。可单独开启早上 7–10 点的天气晨报。「关闭天气」清除所选城市和预报缓存。天气数据来自 [Open-Meteo](https://open-meteo.com/)，地名来自 [GeoNames](https://www.geonames.org/)，按 [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/) 展示并对气温取整。预览版使用[非商业服务](https://open-meteo.com/en/terms)。

## 接入 Agent 与本机 Bot

需要小招提醒你回到宿主时，右键点「设置 → 连接 Agent」。展开 Agent 可以看状态，展开本身不会写入配置。打开或刷新时，小招会在本机 PATH 前 64 项和用户配置位置查找固定文件名，不执行宿主。检测提示和实际接入配置分开显示。选择接入、更新或移除之前，请核对目标和操作。接入后在宿主里运行一次任务，到「进度」查看结果。

发现命令或配置文件只说明本机有安装线索。请分别核对 Hook 配置数量、授权状态和「进度」里的实际任务。dsh 以插件实际发送的心跳为准。

更新已有配置时会在同目录保留 `.maneki-*.bak` 备份。「移除」保留其他 Hook 和凭证。需要停止授权时，在「已授权客户端」核对名称后撤销。若要恢复原配置，先对比备份和当前文件，合并保留后来的改动。凭证和备份都不要分享。

接入 Codex 后还需在宿主的 `/hooks` 中审阅并信任变更。给本机 Bot 接入时，填写独立的客户端名称，点击「生成并复制 MCP 配置」，把结果粘贴到 Bot 宿主的 MCP 设置。

使用命令行时，先从开始菜单打开小招，再执行相应的 PowerShell 命令。下面使用默认安装目录。使用自定义目录时，在安装目录打开 PowerShell，将命令中的安装路径换成 `.\maneki.cmd`。

```powershell
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup codex
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup claude-code
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup gemini-cli
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup copilot-cli
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup cursor
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup opencode
```

「连接」显示已配置的 Hook 数量、上报模式和最近一次丢弃原因，OpenCode 单独显示插件状态。部分配置或旧版配置可点击更新。「移除」只清除对应宿主的 Maneki 托管 Hook 或插件，保留配对凭证及其他 Hook。手工修改配置后可点「重新读取」。

Codex 需要在 `/hooks` 中审阅并信任新增或变更的 Hook。在命令末尾追加 `--check` 可核对配置，脚本可用 `--check --json` 读取同一状态。已接入旧版的用户可重新执行相应宿主的 `setup`，将 Maneki 托管的前置工具 Hook 收窄到提问。运行前会备份原配置。安装版的 `args` 命令 Hook 已在 Claude Code `2.1.332` 验证。

原位升级后可沿用已有 Codex 配置。主动更新接入时，如果安装目录和凭证路径只含常规英文字母、数字、点、下划线和连字符，Codex 会直接调用 `maneki-runtime.exe`，减少一次命令解释器启动。中文或带空格的路径仍通过系统 `cmd.exe`。更新命令后请重新审阅。若要退回不识别直接调用的旧版，先在新版「连接」里移除 Codex 接入，回退后再添加。

Gemini CLI 接入用户目录下的 `.gemini/settings.json`。设置了 `GEMINI_CLI_HOME` 时，需让小招和终端使用相同的绝对主目录。已有文件需为标准 JSON，含注释等不兼容内容时保留原文件。重启 Gemini CLI 会话，确认 Hook 已启用。在 [Gemini CLI 的 Hook 事件](https://geminicli.com/docs/hooks/reference/)中，小招只接收任务开始、工具授权请求、工具执行后、回合回复和会话结束。权限请求以外的通知不会触发等待。会话关闭事件可能未送达。小招不会批准工具调用，也不读取提示词或回复用于展示。

GitHub Copilot CLI 使用用户目录下的 `.copilot/hooks/maneki.json`。如设置了 `COPILOT_HOME`，两端需指向相同的绝对路径，配置位于该目录下的 `hooks/maneki.json`。需要支持[用户级 Hook 与直接执行命令](https://docs.github.com/en/copilot/reference/hooks-reference)的 CLI 版本。接入、更新或移除后重启 CLI。在项目里运行一次任务，观察「进度」的思考、工作和结束状态。当前只展示主会话进度，异步通知和子代理事件不会触发待答。移动安装目录后，如果标出托管命令失效，点击更新配置即可。

Cursor 使用用户目录下的 `.cursor/hooks.json`，已有文件需为版本 1 的标准 JSON。重新加载 Cursor 窗口，完成一次工具调用或一轮对话。小招只接收 [postToolUse 和 stop](https://cursor.com/docs/agent/hooks)，所以任务刚开始时可能暂时没有进度。多根工作区显示为「Cursor 工作区」。

OpenCode 2 会在用户配置的 `plugins` 目录安装 `maneki-watchdog.js`。默认位置是 `~/.config/opencode/plugins`，设置了 `OPENCODE_CONFIG_DIR` 或 `XDG_CONFIG_HOME` 时，需让两端使用相同的绝对路径。前者优先，后者使用其下的 `opencode` 目录。重启 OpenCode 服务，在项目里运行一次任务后检查「进度」。插件仅处理[主会话执行事件](https://opencode.ai/docs/build/plugins/server/)，不读取消息正文。若同名文件并非小招管理或已被手动修改，小招会保留原文件并停止写入。

旧版 OpenCode 插件可继续使用。若需要区分同名项目，在「设置 → 连接」更新插件并重启 OpenCode。新版只附带项目的直接父目录名。接入命令会先备份原来的托管插件。

Cursor 和 OpenCode 只提供进度与结果。两者均可在命令后加 `--check` 查看配置，加 `--uninstall` 移除托管项。移除后重新加载对应宿主。

以下命令为本机 Bot 单独配对，并将 stdio MCP 配置复制到剪贴板。请为不同 Bot 使用不同名称。省略 `| Set-Clipboard` 可直接查看配置。

```powershell
& "$env:LOCALAPPDATA\Maneki\maneki.cmd" pair orca-bot --preset bot --mcp-config | Set-Clipboard
```

如果迁移安装目录，重新执行 `setup` 并更新 Bot 的 MCP 配置。Codex 接入会校验安装和凭证路径能否安全写入 Windows 命令行。卸载桌宠前，可用 `setup <宿主> --uninstall` 移除 Maneki 管理的 Hook 或插件。若 Codex 的其他 Hook 因位置变动需要重新信任，可在 `/hooks` 审阅。

### 处理等待与排查漏报

从宠物快捷菜单或托盘打开「进度」，可按状态或宿主分组。点待答气泡正文尝试切回对应会话，点底部查看概览。桌宠有焦点时按 Tab 进入待答气泡，Tab 或 Shift+Tab 依次选择正文和概览，Enter 或空格打开，Esc 返回小招。气泡得到焦点或被鼠标悬停时暂停计时。翻页不会代你确认。提醒记录也在「进度」里，可查看投递状态并重试失败的提醒。「标记已看见」撤下本次招手，宿主仍在等待时会话继续出现在进度列表和简报。「从列表移除」隐藏该项，直到状态变化。

按 **Ctrl+Alt+M** 先找还没点过「标记已看见」的在线待答，再找已看见的待答，最后尝试进行中的会话。同一优先级先看最近更新。点选气泡或卡片会保留你选的会话。若主键已被占用，小招会尝试 **Ctrl+Alt+Shift+M**。在「设置 → 桌面偏好」可核对本次生效的组合键。显示「快捷键未注册」时，仍可点击气泡、概览或进度菜单。已安装官方 Windows Codex 且有有效线程标识时，小招优先请求打开相应会话。其他情况下尝试按本机进程和项目标题切回已有宿主窗口，无法保证选中终端内部的具体标签页。目标不明确或切换失败时回到「进度」，用「复制定位信息」核对。所有回答和审批仍在宿主内完成。

Claude Code 完成回合后的空闲消息不会触发招手。若怀疑漏报，运行 `maneki.cmd setup claude-code --check` 查看本机最近一次丢弃时间与原因。输入超过 1 MiB 会整条丢弃。诊断仅记录原因和时间。

### 可选 · Claude Code 拒绝提问后及时恢复

如果 Claude Code 支持 [PostToolBatch](https://code.claude.com/docs/en/hooks#posttoolbatch)（已验证 2.1.341），建议执行 `& "$env:LOCALAPPDATA\Maneki\maneki.cmd" setup claude-code --post-tool-use batch`，然后重开会话。指定过其他安装位置时换成实际路径。普通工具、用户回答和手动拒绝都在整批工具结束后更新，批内仍有工具执行时会稍晚。设置页再次更新接入会保留选择。旧版宿主请用 `--post-tool-use command` 切回默认的逐工具上报，拒绝时可能等到下一次工作或结束事件才解除待答。

### 可选 · 降低 Codex 密集工具调用延迟

已在 Codex `0.172.0` 和 `0.177.1` 验证。默认接入使用命令 Hook。支持 `mcp_tool` Hook 的版本可以把每次工具结束的上报交给已连接的 stdio MCP 进程。此选项为已连接的 Codex 会话增加一个常驻桥进程。旧版 Windows 隔离安装的单次采样中，0、1、3 条桥连接时，小招相关进程合计约 257、286、345 MiB。并行使用多个会话且需要满足 300 MiB 预算时，请保留默认命令模式。

在 `0.177.1` 上用本机模型替身和真实提问对照了两轮。1 或 3 个并行会话下，宿主记录的单次 `PostToolUse` p95 从命令模式的 457–507 ms 降至 MCP 模式的 5–6 ms，每条桥连接增加约 31–33 MiB。这里计入了宿主处理时间。工具密集、重视连续响应时可选 MCP。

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

## 用量与轻陪伴

右键小招或托盘点「用量」。首次缺少本机助手凭证时，可点「配对本机助手」。这一步将桌宠与本机后台配对，不会改动 Agent 配置。每行默认显示剩余比例最低的有效额度、重置时间和来源提供的会员等级。「上次」表示旧读数。点有多个周期的行依次看 5h、周、月或模型额度，重开恢复默认。只展示来源提供的项目，金额单独显示。点「来源与提醒」调整顺序、设置告急提醒或增加来源。再次打开优先读取缓存，「刷新额度」会按需串行启动宿主查询，等待期间仍可操作桌宠。Esc 逐层返回，× 直接收起。

- **本机来源** 中的 Codex CLI 显示当前登录环境的额度。Claude Code 依赖独立的终端状态栏上报（在安装目录执行 `.\maneki.cmd setup-claude-usage`）。Google Antigravity 在本机安装并登录官方 `agy` CLI（`agy login`）后，小招优先用 `agy --no-server usage --json` 读取各配额池。仅查询时默认跳过 CLI 的后台更新检查，不改终端中的更新设置。
- **官方 API 平台按需开启**，在「用量 → 来源与提醒」选择 Kimi Code、智谱 GLM / Z.ai、DeepSeek 或 OpenRouter，保存官方 API 密钥后才向对应官方 HTTPS 接口查询，密钥仅存本机 Runtime 私有文件，不回显给前端。

Claude Code 授权已撤销时，先确认确实需要重新接入，将旧的 `%APPDATA%\com.manekipet.desktop\runtime\clients\claude-code-usage.json` 移至本机安全位置，再重新运行接入命令。不要分享该凭证。每个来源都可单独开启余量提醒，同一有效窗口剩余 10% 或更少时提醒一次。同一批多个窗口合并为一条提醒。多个来源在 3 秒内先后告急时，共用一条气泡，点击后只查看告急来源，多个来源一起告急时打开用量总览。重置或读数过期后气泡撤下，旧读数不触发提醒。

轻点空闲的小招可以互动。有会话正在思考、工作或等待时，轻点打开「进度」。连续空闲约 90 秒后，小招会在动作结束时偶尔伸懒腰或揉脸。勿扰、隐藏窗口或系统减少动态效果都会暂停这些小动作。Codex 正常完成才触发完成反馈，中断后关闭会话不会误报成功。

「设置」可单独开启自动碎碎念和随音乐起舞。音乐联动默认关闭，使用 [Windows 系统媒体会话](https://learn.microsoft.com/en-us/uwp/api/windows.media.control.globalsystemmediatransportcontrolssessionmanager)，仅在播放器明确报告音乐正在播放时周期性播放角色动作。不采集声音或曲目信息，不跟踪节拍。若未起舞，请检查勿扰和系统减少动态效果设置，收起菜单并等待桌宠空闲。未接入系统媒体控制、类型未知或报告为视频的播放器不会触发。

## dsh 观察插件

先在日常使用的 dsh 中运行 `/maneki status`。这条命令只检查小招后台。没有这条命令时，使用随预览版提供的插件 tgz。以下示例用于普通 CLI 的 `web` 配置，请按实际情况替换插件路径。安装或更新后重启对应的 dsh。

```powershell
dsh plugin --profile web add 'C:\Downloads\Maneki\maneki-pet-dsh-plugin-0.4.4.tgz'
```

**Desktop 用户**先打开一次 DeepSeek Harness Desktop 初始化配置，完全退出后，使用 Desktop 自带的 dsh 入口执行 `plugin --profile desktop add <插件包路径>`。全局 npm 入口无法管理保留的 `desktop` 配置。安装后重新启动 Desktop。

首次配对时在 dsh 执行 `/maneki pair` 并核对原生确认框。确认后会自动连接，已配对但断线时可执行 `/maneki connect`。用 `/maneki assistant` 展开「进度」。插件 `0.4.4` 只展示主会话，多个提问或授权全部回应后方可退出待答。

## 校验与卸载

按安装包内的 `release.json` 和 `SHA256SUMS.txt` 核对版本及文件完整性。卸载前通过托盘退出助理。若需保留已配对授权与本地偏好，卸载时保留应用数据。
