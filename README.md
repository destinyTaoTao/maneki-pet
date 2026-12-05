# Maneki 小招

**多个 AI Agent 一起跑，不用盯着每个窗口。哪个在等你，小招会招手。**

Maneki（小招）是 Windows 本机的多 Agent 守夜人。接入 Claude Code、Codex、dsh 或 ZCode 后，等待中的会话会优先显示在守夜看板。你可以查看项目和会话定位，再回到对应宿主继续处理。

已配对的本机 Bot 也能共用小招的桌面形象，通过 MCP 显示气泡、播放动作、查简报或安排提醒。桌宠内还可管理个人待办与提醒。

在「设置 → 高级设置 → 装扮」选「云团小白猫」即可切换到四足白猫。点击桌宠会抬爪招手，「试试动作」里还能点播踩奶、拨毛线球、纸箱探头等 30 个动作。

已有 Windows 安装包时，从空守夜看板点击「前往接入宿主」，或打开「设置 → 高级设置 → 连接」。这里可查看 Codex、Claude Code 的 Hook 配置和最近丢弃原因，更新或移除托管 Hook，也可复制 Bot MCP 配置。命令行备选入口见 [安装版接入指南](docs/install-windows.md)。

## 从源码启动

需要 Node.js 22+、Corepack，以及 Windows 上构建 Tauri 所需的 Rust MSVC 工具链、Visual Studio C++ Build Tools 和 WebView2。在仓库根目录运行：

```powershell
corepack pnpm install --frozen-lockfile
corepack pnpm -r build
corepack pnpm --filter @maneki-pet/desktop tauri build --no-bundle
.\apps\desktop\src-tauri\target\release\maneki-desktop.exe
```

当前源码预览版本为 `0.2.0-alpha.3`。从旧预览切换前，先通过旧桌宠托盘退出后台，再成套运行当前桌宠和 Runtime。

体验守夜可以先接入 [Codex](#一键接入-claude-code--codex) 和 [dsh](#dsh)，在两个项目里并行工作。勿扰关闭时，气泡优先显示待答摘要。可直达的 Codex 会话点「去 Codex 回应」；其他宿主点「查看这条待答」进入看板复制定位信息。旧宿主缺少定位信息时打开完整看板。将鼠标停在待答气泡上，或用 Tab 聚焦它，可以停下来阅读；会话已处理时气泡自动撤下。

桌宠启动本机 Runtime，默认监听 `127.0.0.1:18100`。单击小招会招手，右键打开快捷操作，键盘聚焦小招后可按 Shift+F10 打开同一菜单，托盘可找回窗口或切换勿扰。关闭桌宠视图后，Runtime 继续调度已保存的提醒。通过托盘的退出入口可关闭 Runtime。

- **守夜**展示宿主、项目、会话阶段及摘要，优先显示在线且等待输入的会话。
- **提醒与待办**可管理桌面的待办和单次提醒。外部客户端可通过 MCP 管理自己安排的单次和重复提醒。
- 右键小招可切换勿扰，点**全部设置**即可调整勿扰、自动碎碎念或暂停两小时。「高级设置」保留装扮与点播动作、Windows 登录启动，以及宿主接入、客户端授权和运行状态。切换橘猫娘、白猫娘或黑猫娘时，气泡、快捷菜单和面板会一起换色。
- 在快捷操作中点**输入快捷指令**即可输入，按 Esc 收起并保留草稿。可试「哪个会话在等我」「待办：明天交周报」「半小时后提醒我休息」或「来一句」。

## 一条配对命令，一个 MCP 服务

桌宠启动后，运行以下命令，为每个宿主使用独立名称。以下命令中的 `$cli` 是编译后的 CLI 绝对路径。

```powershell
$cli = (Resolve-Path .\packages\cli\dist\main.js).Path
node $cli pair orca-bot --preset bot
```

把配对输出的 `tokenFile` 路径填入宿主的本机 stdio MCP 配置。下面是配置对象示例，JSON 中的路径可用正斜杠。

```json
{
  "command": "node",
  "args": ["C:/src/maneki-pet/packages/cli/dist/main.js", "mcp"],
  "env": {
    "MANEKI_TOKEN_FILE": "C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/orca-bot.json"
  }
}
```

`watchdog` 只允许上报，`bot` 允许表达、简报和提醒，`full` 包含两者。也可以用 `--scopes` 选取所需能力。工具列表随授权变化。凭证文件只交给对应的本机宿主。可在桌宠设置中撤销，或运行 `node $cli revoke orca-bot`。该客户端此前安排的提醒仍会照常触发。

### 一键接入 Claude Code / Codex

小招运行后，使用 CLI 生成独立的守夜凭证并合入用户级 Hooks：

```powershell
node $cli setup claude-code
node $cli setup codex
node $cli setup codex --check
```

更改前会备份已有配置。使用 `setup <宿主> --uninstall` 移除 Maneki 管理的 Hook。Codex 需要通过 `/hooks` 审阅并信任新 Hook。守夜页显示最近收到的更新，可复制会话定位信息，或忽略已无需处理的状态。

### Claude Code 手动配置

运行 `node $cli pair claude-code --preset watchdog`。将以下配置合入本机的 `~/.claude/settings.json`，将 CLI 与配对输出的 `tokenFile` 替换为实际路径。已使用 `setup` 的用户可跳过手动配置，旧配置重新执行 `setup claude-code` 即可补上 `StopFailure`。

当 Claude 请求权限、调用 `AskUserQuestion` 或打开 MCP 输入对话框时，小招显示等待。`Stop` 表示本轮完成，后续空闲通知保持原状态。`StopFailure` 表示本轮失败，关闭会话会清除尚未结束的活动状态。Hook 从标准输入接收最多 1 MiB 的 JSON，只上报会话、项目、阶段等元数据。超限整条丢弃，可用 `setup claude-code --check` 查看最近一次丢弃的时间和原因。 [Claude Code Hooks 参考](https://code.claude.com/docs/en/hooks)

```json
{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "PreToolUse": [{"matcher": "^AskUserQuestion$", "hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "PermissionRequest": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "PostToolUse": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "Notification": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "StopFailure": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}]
  }
}
```

需要从 Claude Code 调用小招提醒、简报等工具时，另外配对 `claude-bot --preset bot`，把前面的 MCP 对象放在本机 MCP 配置的 `mcpServers.maneki` 下。Hook 与 MCP 使用各自的凭证。 [Claude Code 配置文档](https://code.claude.com/docs/en/settings)

#### 查看 Claude Code 订阅额度

保持小招运行，在安装目录执行 `maneki.cmd setup-claude-usage`。从源码运行时可改用 `node $cli setup-claude-usage`。它只配置终端状态栏的额度上报，和会话 Hook 独立。已有自定义状态栏时，默认保留原配置。在 Windows 上使用 Git Bash 的 Claude Code 可加 `--wrap` 合并并保留原状态栏输出。其他环境可用 `--print-command` 获取上报命令，把同一份 stdin 分给原状态栏和上报命令。用 `--uninstall` 移除 Maneki 的接入层并恢复原命令。

在 Claude Code 终端完成一次回复后，右键小招 →「查看用量」→「Claude Code」。有数据时可查看 5 小时或 7 天窗口，缺失的窗口会省略。「用量告急时提醒」单独开启，使用和 Codex 一样的 10% 阈值、按窗口去重与勿扰规则。此处只展示宿主状态栏给出的订阅额度，桌面版、IDE 或 API 登录可能不提供这些数据。[Claude Code 状态栏文档](https://code.claude.com/docs/en/statusline)

### Codex 手动配置

运行 `node $cli pair codex --preset watchdog`。将配对输出的 `tokenFile` 填入下方命令。若宿主支持 Codex 生命周期 Hooks，将下列配置合入本机 `~/.codex/hooks.json`，然后在 Codex 的 `/hooks` 中检查并信任对应脚本。权限事件只上报等候状态。

```json
{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "PreToolUse": [{"matcher": "^(request_user_input|AskUserQuestion)$", "hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "PermissionRequest": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "PostToolUse": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "Interrupt": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}]
  }
}
```

仅需回合完成通知时，也可使用 `~/.codex/config.toml` 顶层的 `notify`。已有 `notify` 的用户可使用上面的 Hook 配置保留原通知。

```toml
notify = ["node", "C:/src/maneki-pet/packages/cli/dist/main.js", "hook", "codex", "--token-file", "C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"]
```

需要 MCP 工具时，另配对一个带 `bot` 预设的客户端，在 `[mcp_servers.maneki]` 下填写 `command`、`args`，在 `[mcp_servers.maneki.env]` 下填写该客户端的 `MANEKI_TOKEN_FILE`。 [Codex Hooks 文档](https://learn.chatgpt.com/docs/hooks)

右键小招或打开守夜看板，点「查看用量」可读取本机 Codex CLI 当前登录账号的订阅额度。卡片显示宿主提供的额度窗口、剩余比例、重置时间与最近更新时间。需要本机能运行 Codex CLI 并已登录。上次读数会标明时间，刷新失败时保留为旧数据。这个入口独立于会话 Hook。

在卡片内可开启「用量告急时提醒」。桌宠可见且空闲时会低频检查，额度剩余 10% 或更少时，同一窗口提醒一次。勿扰或有待答会话时，仍可手动查看用量。

### ZCode

运行 `node $cli pair zcode --preset watchdog`，将输出路径设为上报进程的 `MANEKI_TOKEN_FILE`。在本机脚本中按宿主实际提供的事件调用 CLI，同一会话使用稳定的 ID：

```powershell
node $cli report --host zcode --session zcode-42 --project sample --phase waiting_input --summary "等待确认"
```

也可把带 `observe` 权限的凭证配置给本机 MCP 客户端，调用 `maneki_report_session`。这是显式上报入口，自动生命周期覆盖取决于本机 ZCode 提供的集成接口。

### dsh

安装 [dsh 插件](apps/dsh-plugin/README.md)，在 dsh 中运行 `/maneki pair` 并确认，再运行 `/maneki connect` 启用只读观察。需要 MCP 工具时，使用 [统一 MCP 配置示例](apps/dsh-plugin/mcp.patch.example.yml)。

### Orca bot

为运行在同一台 Windows 机器上的 Bot 配置上面的 stdio 服务及 `orca-bot` 凭证。可以先调用 `maneki_get_briefing`，再用 `maneki_say` 显示一句气泡或用 `maneki_remind` 安排本机提醒。若 Bot 的 MCP 执行环境在远端，则无法访问这个本机回环服务。ChatGPT Dots 同样在本机直连范围之外。

## 开发与验收

```powershell
corepack pnpm -r build
corepack pnpm -r typecheck
corepack pnpm -r test
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml
corepack pnpm --filter @maneki-pet/desktop tauri build --no-bundle
```

参阅 [架构与协议](docs/architecture.md)、[路线图和验收状态](docs/roadmap.md) 与 [ADR-0007](docs/adr/0007-v2-desktop-watchdog-and-body.md)。
