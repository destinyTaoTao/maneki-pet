# Maneki 小招

**多个 AI Agent 一起跑，不用盯着每个窗口。哪个在等你，小招会招手。**

Maneki（小招）是你本机所有 AI（**Claude Code / Codex / Gemini CLI / GitHub Copilot CLI / Cursor / OpenCode 2 / dsh / ZCode** 等 Coding Agent，以及 **Orca bot** 等本地 Bot）的统一 **Windows 纯 Rust 原生桌面化身、跨 Agent 守夜人、多平台订阅额度看板与可靠本机闹钟**。小招只观察已连接的会话，执行任务、回答提问与批准操作始终留在原宿主。

<p align="center">
  <img width="156" alt="星夜小招，银发和月牙发夹" src="apps/desktop/public/variants/starlight.png" />
  <img width="156" alt="桃桃猴，系红发带的送信员" src="apps/desktop/public/variants/monkey.png" />
  <img width="156" alt="青团龙，金角和青玉云纹外套" src="apps/desktop/public/variants/dragon.png" />
</p>

## Maneki v3 (`0.3.0-alpha.1`) · 纯 Rust 原生架构

v3 将 Core、Protocol、Storage、共享本机 Runtime、统一 CLI / MCP 桥与 Windows 桌面主程序全面重构为 **纯 Rust Cargo Workspace**（零 Node.js、零 Tauri、零 WebView2、零 PowerShell 通知子进程），100% 兼容既有 SQLite v6 数据库、`/v1/*` 回环协议与 `dsh-plugin`：

- **原生桌面**使用静态链接的 `libvpx 1.17.0` 解码 81 段 VP9+Alpha 透明动画，按需创建 Direct2D/DirectWrite 浮窗，无常驻 WebView2。初版 v3 的 **4.2 MiB** 来自无窗口的 `--smoke-test`。开窗、换装和播放动画后的内存实测见[路线图](docs/roadmap.md#图文碎碎念与小剧场)。
- **「笺纸星阁 · Atelier Folio」原生 UI 与全闭环交互**：
  - **星弧浮坞**：右键小招或聚焦后按 **Shift+F10** 展开 `1 进度 · 2 用量 · 3 来一句 · 4 勿扰 · 5 设置` 五枚圆章（支持 `1–5` 快捷键、`←/→/Tab` 与 `Esc`），三角色内置晴日笺纸（浅色）/ 星夜墨纸（深色）/ 跟随系统主题。
  - **图文碎碎念**可从「来一句」或「设置 → 陪伴」点播。三位伙伴各有一枚主题头像邮票。自动碎碎念可设最短间隔、静默两小时或关闭，手动点播不受静默影响。待答和提醒优先，外部消息始终以纯文本展示。
  - **小剧场**位于「设置 → 形象」底部。点「影分身」「跳支舞」或「捣个乱」后，面板会收起，表演结束回到原位。点击主角可提前停止。分身不拦截点击，捣乱只移动小招，Windows 开启减少动态时暂停小剧场。
  - **待答切窗与回退卡**：点击待答气泡或按 **Ctrl+Alt+M** 返回原宿主会话；窗口歧义或不可直达时呈现单屏回退卡，一键复制定位信息或标记已看见。
  - **用量燃料进度条与保鲜语义**：Last-Known-Good 保鲜不丢上次读数；上游提供真实周期与重置时刻时显示时间标尺与消耗速率提示；API 平台密钥保存即自动测试连接。
  - **一键连接与测试招手闭环**：在「设置 → 连接」或命令行一键接入各宿主，点击「发送测试招手」或运行 `maneki test-ping` 实时核验本机通路与延迟；「设置 → 诊断」可查看运行健康、内存预算、已配对客户端与脱敏审计时间线，并导出不含密钥/路径/正文的 `maneki-diagnostics-v1` 诊断包。
  - **可跳过两步初次引导卡**：全新安装首次启动时引导选角与一键接入，原位升级自动继承偏好与既有连接，不重复打扰。
- **零摩擦安装、便携版与中文优雅升级**：
  - 提供无 UAC 的 Per-User NSIS 安装程序（`Maneki-0.3.0-windows-x64-setup.exe`）与零注册表的官方便携版（`Maneki-0.3.0-windows-x64-portable.zip`，内含 `maneki.portable` 标记，数据存 `./data/`）。
  - 升级检测运行中的小招时弹出中文提示、经鉴权优雅停服（绝不强杀）、自动备份数据至 `backups/pre-v3-*`，并原生兼容既有 `maneki.cmd` 与 alpha.10 托管 Hook，不破坏 Codex `/hooks` 信任。

## Windows 快速开始

面向 Windows 10/11 x64，当前版本 `0.3.0-alpha.1`，配套 dsh 插件 `0.4.4`。下载后请先按[Windows 安装与接入指南](docs/install-windows.md)核对 `SHA256SUMS.txt`。

1. **安装或解压**：运行 `Maneki-0.3.0-windows-x64-setup.exe`（默认安装至 `%LOCALAPPDATA%\Maneki`，可勾选将 `maneki` 加入用户 PATH，开机自启默认关闭）；或解压 `Maneki-0.3.0-windows-x64-portable.zip` 后直接双击 `maneki-desktop.exe`。
2. **先用桌宠，按需连接**：打开就能互动、换装（星夜小招 / 桃桃猴 / 青团龙）、点播 20 种动作或开启自由漫游、整点报时、久坐提醒与可选城市天气。
3. **接入 Agent 并测试闭环**：在「设置 → 连接」点击对应宿主，或在终端运行 `maneki setup <宿主>`，随后运行 `maneki test-ping --host <宿主>` 确认小招即时招手。

当前已验证范围与尚待完成的 24 小时实机长测见[路线图](docs/roadmap.md)。

## 统一原生 CLI 与 MCP 服务

安装时勾选加入用户 PATH 后可在任意终端直接使用 `maneki`（便携版或未加 PATH 时使用安装目录下的 `.\maneki.exe` 或 `.\maneki.cmd`）。`maneki hook` 快速路径全程零 Tokio 同步执行，Runtime 离线时静默退出 0，绝不阻塞宿主。

### 一键接入 Coding Agent 与自检

```powershell
# 一键安装或原位升级各宿主托管配置（写入前自动备份 .maneki-*.bak）
maneki setup codex
maneki setup claude-code
maneki setup gemini-cli
maneki setup copilot-cli
maneki setup cursor
maneki setup opencode

# 只读检查配置、端到端测试招手、本机健康自检与脱敏诊断导出
maneki setup codex --check
maneki test-ping --host codex
maneki doctor
maneki diagnostics --output .\maneki-diag.json
```

使用 `maneki setup <宿主> --uninstall` 仅移除 Maneki 托管项并保留其他 Hook 与凭证。

- **Codex**：默认安装 7 个生命周期命令 Hook，首次接入或更新命令后需在 Codex `/hooks` 中审阅并信任。支持可选 `PostToolUse` MCP 低延迟模式（见[安装指南](docs/install-windows.md#可选--降低-codex-密集工具调用延迟)）。
- **Claude Code**：监听提问、授权请求、工具执行、回合完成/失败与会话结束；支持 `--post-tool-use batch`（需宿主支持 PostToolBatch）。订阅额度通过独立的 `maneki setup-claude-usage` 接入终端状态栏。
- **Gemini CLI / GitHub Copilot CLI / Cursor / OpenCode 2**：均通过原生 `maneki` 写入或只读服务端插件接入，绝不透传提示词、工具输出或完整路径。详情与排障见[Windows 安装与接入指南](docs/install-windows.md)。

### 本机 Bot 与统一 MCP 服务

为同一台 Windows 机器上的本机 Bot（如 **Orca bot**）配对独立凭证并生成标准 stdio MCP 配置（输出仅含可执行路径与 `MANEKI_TOKEN_FILE`，绝不打印明文令牌）：

```powershell
maneki pair orca-bot --preset bot --mcp-config
```

输出示例（直接粘贴到宿主 MCP 配置即可）：

```json
{
  "command": "C:\\Users\\you\\AppData\\Local\\Maneki\\maneki.exe",
  "args": ["mcp"],
  "env": {
    "MANEKI_TOKEN_FILE": "C:\\Users\\you\\AppData\\Roaming\\com.manekipet.desktop\\runtime\\clients\\orca-bot.json"
  }
}
```

- 权限预设：`watchdog`（仅 `observe`）、`bot`（`express,briefing,remind`，按 scope 动态暴露对应工具，不暴露会话上报或管理接口）、`full`（全部外部能力），也可通过 `--scopes` 精确挑选。
- 随时可在「设置 → 诊断」一键撤销，或运行 `maneki revoke orca-bot`。
- **ZCode** 可用 `maneki pair zcode --preset watchdog` 配合 `maneki report --host zcode --session <id> --project <name> --phase waiting_input --summary "等待确认"` 上报。
- **dsh** 使用保留的 Cordis 插件 [apps/dsh-plugin](apps/dsh-plugin/README.md)（`0.4.4`），经 `installation.json` 与 `maneki-desktop.exe --assistant` 零改动兼容。

### 多平台订阅额度

右键小招点「用量」（或按 `Shift+F10` 后按 `2`）：

- **本机官方来源（免填密钥）**：**Codex CLI**（App Server）、**Claude Code**（终端状态栏 `maneki setup-claude-usage`）、**Google Antigravity**（本机已登录的官方 `agy` CLI）。
- **官方 API 平台（默认关闭、无密钥不联网）**：**Kimi Code**、**智谱 GLM / Z.ai**、**DeepSeek**、**OpenRouter**。在「用量 → 来源与提醒」填写密钥后仅存本机私有配置（`0o600` 原子替换），保存即自动测试连接。

## 仓库结构（v3 Cargo Workspace）

```text
crates/
  maneki-core/         # 纯领域模型、状态仲裁、宿主注册表与安全红线（零 IO）
  maneki-protocol/     # 线协议 DTO、同 socket HMAC 证明、HTTP/1.1 与 WS 客户端
  maneki-storage/      # SQLite v6（bundled）、原生 Win32 内核锁、原子配置与 alpha.8 只读迁移
  maneki-runtime/      # 共享本机回环后台（tokio current_thread + axum 0.8 + WinRT Toast）
  maneki-cli/          # 统一原生 CLI（零 Tokio Hook 快路径 + rmcp MCP + doctor + test-ping）
  maneki-platform-win/ # Windows 原生系统集成（托盘、快捷键、切窗、宿主探测、SMTC、Toast、自启）
  maneki-render/       # 静态 libvpx 1.17.0 VP9+alpha 解码 + Direct2D/DirectWrite「笺纸星阁」引擎
  maneki-desktop/      # Windows 原生桌宠主程序（零 Tauri / 零 WebView2 / 零 Node.js）
installer/             # 纯 Rust Per-User NSIS 安装脚本（maneki-v3.nsi）与 maneki.cmd 兼容入口
apps/dsh-plugin/       # 保留的 dsh Cordis 只读观察插件（TS/JS）
packages/adapters/dsh/ # 保留的 dsh 事件归一适配器（供 dsh-plugin 使用）
```

## 从源码构建、打包与验收

需要最新稳定版 Rust MSVC 工具链（`x86_64-pc-windows-msvc`）、Windows SDK 与 MSVC C++ 生成工具；如需打包静态 `libvpx 1.17.0` VP9 动画与 `dsh-plugin`，另需 PowerShell 7、Git、Node.js 24+、pnpm 与 NSIS（`makensis.exe`）。

```powershell
# 1. Rust Workspace 构建、测试与严格 Clippy 门禁
cargo build --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets -- -D warnings

# 2. 准备静态 libvpx 1.17.0 并验证 VP9 解码特性
./scripts/prepare-libvpx.ps1
cargo test -p maneki-render --features vp9 --locked
cargo test -p maneki-desktop --features vp9 --locked

# 3. 验证保留的 dsh-plugin TypeScript 边界
pnpm --filter @maneki-pet/dsh-plugin... build
pnpm --filter @maneki-pet/dsh-plugin... typecheck
pnpm --filter @maneki-pet/dsh-plugin... test

# 4. 可复现构建 v3 便携 ZIP、NSIS 安装器、dsh-plugin 包与校验文件（输出至 dist/releases/）
./scripts/release-v3-windows.ps1

# 5. 运行全隔离端到端验收（不触碰日用 %APPDATA%、PATH 或注册表）
./scripts/acceptance-v3-windows.ps1
```

角色动作原画版权与 [libvpx 1.17.0 / x86inc 许可声明](crates/maneki-render/notices/) 随包保留。更多架构细节请参阅[架构蓝图](docs/architecture.md)、[ADR-0009](docs/adr/0009-v3-pure-rust-architecture.md)、[路线图与验收记录](docs/roadmap.md)与[迭代交接](docs/handoff.md)。
