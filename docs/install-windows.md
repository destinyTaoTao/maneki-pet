# Maneki 小招 · Windows 安装与接入指南（v3）

Maneki `0.3.0-alpha.1`（v3 纯 Rust 版）面向 **Windows 10/11 x64**。桌宠主程序（`maneki-desktop.exe`）、共享本机 Runtime（`maneki-runtime.exe`）与统一命令行/MCP 桥（`maneki.exe`）全部由纯 Rust 编译，**无需安装 Node.js、Tauri 或 WebView2**。

右键小招、聚焦后按 **Shift+F10** 或右键点击任务栏托盘图标，即可打开进度、用量、来一句、勿扰与设置。

---

## 1. 下载校验

正式分发目录包含安装版、官方便携版、dsh 插件压缩包与校验清单。安装或解压前，请在分发目录打开 PowerShell 核对 `SHA256SUMS.txt`；若校验值不一致，请立即停止安装。预览/试用构建未进行代码签名，请确认下载来源可信。

```powershell
Get-FileHash -Algorithm SHA256 -Path .\Maneki-0.3.0-windows-x64-setup.exe, .\Maneki-0.3.0-windows-x64-portable.zip, .\maneki-pet-dsh-plugin-*.tgz | Format-List Path, Hash
Get-Content -LiteralPath .\SHA256SUMS.txt
```

---

## 2. 安装方式：标准安装版与官方便携版

### 方式 A：标准安装版（`Maneki-0.3.0-windows-x64-setup.exe`）

- **无需管理员权限（无 UAC）**：默认安装到当前用户目录 `%LOCALAPPDATA%\Maneki`。
- **简洁两项可选组件**：
  - `[✓] 将 maneki CLI 加入用户 PATH`（默认勾选）：通过 .NET 注册表 API 安全追加当前用户的 `HKCU\Environment\Path`，保留环境变量展开格式且**绝不截断超过 1024 字符的超长 PATH**。
  - `[ ] 登录 Windows 时自动启动小招`（默认关闭）：勾选后写入当前用户 `HKCU\...\Run\Maneki`，后续可随时在「设置 → 偏好」开关。
- **安装完成页**：默认勾选 `[✓] 立即唤醒小招`，也可稍后从开始菜单或桌面快捷方式启动。安装器会自动执行 `maneki-desktop.exe --assistant register` 登记 `installation.json` 供 `dsh` 插件发现。

### 方式 B：官方便携版（`Maneki-0.3.0-windows-x64-portable.zip`）

- 将压缩包完整解压至任意本地目录，**保留目录内的 `maneki.portable` 标记文件**，双击 `maneki-desktop.exe` 即可运行。
- 便携模式把数据库（`runtime.db`）、配对凭证、偏好设置与运行锁全部保存在当前目录的 `.\data\` 下；**不写入注册表、不修改用户 PATH、不设置开机自启、不覆盖标准版的 `installation.json`**。
- 在「设置 → 诊断」中会标示“便携模式”。不需要时先通过托盘「退出助理」，再直接删除该文件夹即可干净清理。

---

## 3. 从 alpha.8 / alpha.10 优雅原位升级与回退

1. **中文优雅暂停升级**：运行 `Maneki-0.3.0-windows-x64-setup.exe` 时，若检测到旧版或同版小招正在运行，安装器会弹出中文提示（*「检测到小招正在运行，升级将短暂暂停小招并自动重启（正在运行的 AI Agent 不受影响，升级前会自动备份数据）」*）。
2. **绝不强杀进程**：确认后，安装器通过本机同连接鉴权执行 `maneki graceful-stop` 并等待最多 5 秒释放 `runtime.lock`。若超时或用户点取消，安装器会以退出码 `32` 安全中止，不强行终止任何进程。
3. **自动数据备份**：替换程序文件前，安装器自动将既有 `runtime.db`（含 `-wal`/`-shm`）、`native-preferences.json`、`config.json`、`usage-providers.json`、`clients\*` 与 `installation.json` 备份到：
   `%APPDATA%\com.manekipet.desktop\backups\pre-v3-<YYYYMMDD-HHMMSS>\`
4. **无缝继承与零 WebView2 偏好导入**：
   - 从 `alpha.10` 升级：直接读写原有 SQLite v6 与 `native-preferences.json`。
   - 从 `alpha.8` 直接升级：缺失 `native-preferences.json` 时，v3 使用纯 Rust 只读扫描 `EBWebView` LevelDB 提取白名单显示偏好，不再拉起隐藏的 WebView2 浏览器进程。
   - **既有 Hook 零中断**：安装包保留 `maneki.cmd` 转发到 `maneki.exe`，且 `maneki-runtime.exe` 内置旧版 `maneki-cli-bundle.mjs` 兼容分发（无需 `.mjs` 文件存在），既有 Codex `/hooks` 信任、各宿主配置与 Bot MCP 配置均可继续工作。
5. **需要回退时**：通过托盘「退出助理」，备份当前数据，卸载 v3（卸载默认保留 `%APPDATA%\com.manekipet.desktop` 下的所有用户数据与备份），再安装旧版并在首次启动前还原 `backups\pre-v3-*` 中的备份。

---

## 4. 选一只小招与「笺纸星阁」日常操作

全新安装首次启动时，小招身旁会出现可随时跳过的**两步初次引导卡**（选角色/主题 → 一键连接 Agent 并测试招手）。升级用户不会重复弹出引导卡。

右键小招或聚焦后按 **Shift+F10** 打开**星弧浮坞**（可用数字键 `1–5`、`←/→/Tab` 与 `Esc` 操控）：

- **形象与外观（设置 → 形象）**：在**星夜小招**、**桃桃猴**、**青团龙**之间切换，可选**晴日笺纸（浅色）/ 星夜墨纸（深色）/ 跟随系统**与小/标准/大三档体型；支持原地点播 20 种动作与 3 秒状态预览。
- **日常陪伴与桌面游走（设置 → 陪伴）**：
  - 桌面游走默认关闭（手动拖动），可开启**自由漫游、落地弹跳、任务栏巡逻、靠边探头、趴在窗口上**。工作、待答、全屏、勿扰、系统减少动态效果或展开面板时自动暂停游走。
  - 可独立开关随音乐起舞（仅查询 Windows 系统媒体播放状态，不采集音频或曲名）、调整自动碎碎念频次（2/4/8 小时）或静默 2 小时、设置久坐提醒（30/45/60/90 分钟）与整点报时。
  - **城市天气（默认关闭）**：仅在用户主动搜索并选定城市后通过 Runtime 固定 HTTPS 端点查询，不读取设备位置。可单独开启早 7–10 点天气晨报；「关闭天气」清除城市与缓存。天气数据来自 [Open-Meteo](https://open-meteo.com/)，地名来自 [GeoNames](https://www.geonames.org/)（[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/)）。
- **常用开关（设置 → 偏好）**：切换置顶、鼠标穿透、开机自启（默认关闭），并核对当前生效的全局快捷键（主键 **Ctrl+Alt+M**，被占用时自动尝试 **Ctrl+Alt+Shift+M**）。开启穿透后可随时从托盘找回。

---

## 5. 接入 AI Agent、本机 Bot 与闭环验证

### 图形界面一键接入

右键小招打开「设置 → 连接」，即可查看本机已探测到的 AI Agent、当前托管配置状态与验证徽章。探测只查找本机 PATH 与标准配置路径，不执行宿主。点入对应宿主点击「一键接入」后，可直接点击**「发送测试招手」**核验通道延迟（正常仅需数毫秒）并等待真实任务事件。

### 命令行接入与闭环自检

保持小招运行（标准安装版若已勾选 PATH 可直接用 `maneki`，否则使用 `"$env:LOCALAPPDATA\Maneki\maneki.exe"` 或 `.\maneki.cmd`）：

```powershell
# 一键接入（改写前在同目录保留 .maneki-*.bak 备份）
maneki setup codex
maneki setup claude-code
maneki setup gemini-cli
maneki setup copilot-cli
maneki setup cursor
maneki setup opencode

# 核对配置、测试招手与全量只读自检
maneki setup codex --check
maneki test-ping --host codex
maneki doctor
maneki doctor --json
```

各宿主补充说明：

- **Codex**：首次接入安装 7 个命令 Hook，接入或更新命令后须在 Codex `/hooks` 中审阅并信任。使用 `maneki setup codex` 会自动将旧版 Node/`cmd.exe` 命令升级为低延迟原生 `maneki.exe hook codex`。
- **Claude Code**：监听 `UserPromptSubmit`、`PreToolUse`（仅收窄匹配 `AskUserQuestion`）、`PermissionRequest`、`PostToolUse`、`Notification`、`Stop`、`StopFailure`、`SessionEnd`。支持 PostToolBatch 的宿主可运行 `maneki setup claude-code --post-tool-use batch`，旧版可用 `--post-tool-use command` 切回。单条输入超过 1 MiB 整条丢弃，可在 `maneki doctor` 查看最近丢弃原因。
- **Gemini CLI**：写入 `~/.gemini/settings.json`（若设置 `GEMINI_CLI_HOME`，两端须一致），仅接收 5 类生命周期事件，不批准工具调用。
- **GitHub Copilot CLI**：写入 `~/.copilot/hooks/maneki.json`（或 `$COPILOT_HOME\hooks\maneki.json`），接入后重启 CLI。
- **Cursor**：写入 `~/.cursor/hooks.json`（仅 `postToolUse` 与 `stop`），重新加载窗口后生效。
- **OpenCode 2**：在 `~/.config/opencode/plugins/` 安装托管只读插件 `maneki-watchdog.js`（v3 模板通过无 shell `execFile` 直调原生 `maneki.exe opencode-event`），重启 OpenCode 服务后生效。

移除单个宿主接入：`maneki setup <宿主> --uninstall`（只移除 Maneki 托管项，保留其他 Hook 与凭证）。

### 可选 · 降低 Codex 密集工具调用延迟

默认命令 Hook 已由纯 Rust 零 Tokio 同步快路径执行；若在支持 `mcp_tool` Hook 的 Codex 版本中希望进一步降低高频工具调用延迟，可启用本地观察 MCP 桥：

```powershell
$manekiInstall = Join-Path $env:LOCALAPPDATA 'Maneki'
$watchdogCredential = Join-Path $env:APPDATA 'com.manekipet.desktop\runtime\clients\codex-watchdog.json'
maneki setup codex
codex mcp add maneki-watchdog --env "MANEKI_TOKEN_FILE=$watchdogCredential" -- "$manekiInstall\maneki.exe" mcp --codex-hook
```

在 `~/.codex/config.toml` 的 `[mcp_servers.maneki-watchdog]` 下添加：

```toml
omit_tools_from = ["direct", "deferred", "code_mode"]
```

随后执行 `maneki setup codex --post-tool-use mcp` 并在 Codex `/hooks` 重新信任。切回默认命令模式请先运行 `maneki setup codex --post-tool-use command`，再运行 `codex mcp remove maneki-watchdog`。

### 接入本机 Bot（MCP）

为每个本机 Bot 使用独立名称配对，并将 stdio 配置复制到剪贴板（输出绝不包含明文 token）：

```powershell
maneki pair orca-bot --preset bot --mcp-config | Set-Clipboard
```

若迁移安装目录，请重新运行 `maneki setup <宿主>` 并更新 Bot 的 MCP 可执行路径。可在「设置 → 诊断」或运行 `maneki revoke <名称>` 随时撤销授权。

---

## 6. 处理待答、用量看板与脱敏诊断

### 待答切窗与回退

- 点击待答气泡或按 **Ctrl+Alt+M** 优先切回尚未标记已看见的在线待答会话；切窗成功时小招轻点头确认。
- 当宿主存在多个候选窗口或无法唯一定位时，进度面板展示**回退卡片**，支持一键复制会话定位信息（`已复制 ✓`）、重试或标记已看见。所有审批与回复始终在原宿主完成。

### 多平台订阅额度

右键点「用量」（快捷键 `2`）：

- **Codex CLI / Google Antigravity（`agy` CLI）**：免填密钥，优先读取缓存，手动刷新时串行查询，避免瞬时内存尖峰。Antigravity 查询进程默认设置 `AGY_CLI_DISABLE_AUTO_UPDATE=true`，尊重用户显式配置。
- **Claude Code**：运行 `maneki setup-claude-usage` 接入终端状态栏额度上报（已有自定义状态栏可在 Git Bash 环境加 `--wrap` 合并，或 `--print-command` 手动集成，`--uninstall` 还原）。
- **Kimi Code / 智谱 GLM（Z.ai） / DeepSeek / OpenRouter**：在「用量 → 来源与提醒」展开对应平台填写官方 API 密钥。保存时立即执行格式校验、私有文件原子落盘并自动拉取首份读数验证连通性；区域不匹配时可一键切换区域重试。
- **保鲜与速率提示**：网络瞬断或休眠唤醒时保留上次有效快照并标注“上次 · X 分钟前”；仅当上游真实提供窗口时长与重置时刻时才绘制时间标尺并在消耗偏快时提示，绝不凭空推算。

### 脱敏诊断与安全审计

打开「设置 → 诊断」（或终端运行 `maneki doctor` / `maneki diagnostics`）：

- 查看 Runtime 健康、内存占用对比预算条、快捷键注册状态与 SQLite 完整性；
- 审查全部已配对客户端及权限范围并支持一键撤销；
- 查看脱敏审计时间线（会话切换、Hook 丢弃、配对/撤销与提醒投递）；
- 导出 `maneki-diagnostics-v1` 脱敏诊断 JSON 包——**绝不包含明文 token、API 密钥、绝对文件路径或对话/提醒正文**。

---

## 7. dsh 观察插件（`0.4.4`）

先在日常使用的 dsh 中运行 `/maneki status`。若尚未安装，使用随包提供的 `maneki-pet-dsh-plugin-0.4.4.tgz`：

```powershell
# 普通 CLI（web profile）
dsh plugin --profile web add '.\maneki-pet-dsh-plugin-0.4.4.tgz'
```

**DeepSeek Harness Desktop 用户**请先打开一次 Desktop 初始化配置、完全退出后，使用 Desktop 自带的 dsh 入口执行 `plugin --profile desktop add <插件包路径>`，再重启 Desktop。

安装后重启 dsh，首次运行 `/maneki pair` 并在原生确认框同意授权后即自动连接；断线时可用 `/maneki connect` 重连，用 `/maneki assistant` 展开进度看板。

---

## 8. 卸载与数据保留

- **标准安装版**：通过 Windows「设置 → 应用 → 已安装的应用」或开始菜单「卸载 Maneki 小招」卸载。卸载程序会优雅暂停运行中的小招、自动注销 `installation.json` 与本安装拥有的开机自启项、安全移除用户 PATH 中的安装目录条目并清理快捷方式。
- **数据默认完整保留**：卸载**不会删除** `%APPDATA%\com.manekipet.desktop` 下的数据库、配对凭证、偏好设置与升级备份，方便重装或版本回退。如需彻底清除个人数据，请卸载后手动删除该目录。
- **官方便携版**：托盘选择「退出助理」后直接删除解压目录即可。
