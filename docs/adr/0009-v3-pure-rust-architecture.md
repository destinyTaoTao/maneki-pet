# ADR-0009：v3 纯 Rust 架构演进、可扩展抽象与原生渲染升级

2026-12-30 · 状态：已接受（演进自 [ADR-0001](./0001-shared-local-runtime.md)、[ADR-0006](./0006-template-first-companionship.md)、[ADR-0007](./0007-v2-desktop-watchdog-and-body.md) 与 [ADR-0008](./0008-opt-in-weather.md)，完整继承其产品边界与安全红线）

## 背景

`0.2.0-alpha.10` 验证了 Windows 原生 Win32 分层桌宠与静态 `libvpx 1.17.0` 透明 VP9 渲染的可行性，将空闲全树私有内存从 WebView2 时代的约 290 MiB 降至约 51 MiB、WebView2 常驻进程归零。但实机演进中也暴露了五类结构性瓶颈：

1. **随包 Node.js 体积与多进程冗余**：安装包仍需携带 89.9 MB 的 `node.exe`（`maneki-runtime.exe`）、约 1.9 MB 打包脚本与 `napi-rs` 锁插件；关闭再打开桌宠时会拉起第二个 Node 进程托管显示端，短时内存跳升至 ~86 MiB。每次 Coding Agent 触发 Hook 都要承担 ~110–188 ms 的 Node/V8 冷启动开销，且为兼容 Windows 路径不得不维护 `cmd.exe /d /c call` 与 PowerShell 引号转义。
2. **双重 IPC 割裂**：Rust 桌面壳（`native_shell.rs`）与 Node 控制层（`maneki-native-host.mjs`）通过 256 KiB NDJSON 标准管道双向转发页面、气泡与系统操作；执行配置或配对时，Rust 再次拉起 Node 运行 `maneki-cli-bundle.mjs`；触发系统提醒时 Runtime 又额外拉起 `powershell.exe` 调用 WinRT Toast（~300 ms 与 ~40 MiB 瞬时开销）。
3. **Tauri / WebView2 残留与 GDI 界面粗糙**：Windows 端 Tauri 已不再创建常驻 WebView，仅用于托盘、单实例、NSIS 打包及一次性隐藏 WebView2 旧偏好导入（`--read-web-settings`）；原生菜单与气泡使用 GDI `CreateRoundRectRgn` / `DrawTextW` / `RoundRect`，存在锯齿圆角、无柔和投影、三角色配色未贯通、无深色模式及按钮列表分页冗长的问题。
4. **跨语言紧耦合，扩展新宿主成本过高**：当前接入一个新的 AI Coding Agent 宿主，需在 TypeScript 与 Rust 之间手工同步修改 **10–13 处**（核心枚举、Hook 解析、配置安装、Runtime 合并规则、Rust 宿主枚举、路径探测、窗口聚焦白名单与桌面文案）；新增额度来源还需同步改 6 处。
5. **可观测性、安全审计与闭环验证不足**：SQLite 已记录 `audit_events`，但缺少面向桌面的脱敏审计与健康诊断接口；接入 Agent 后缺少端到端“测试招手”验证链路；安装包升级遇运行中进程时以英文报错退出码 32 中止，缺少中文优雅暂停、自动备份与初次轻引导。

## 决策

### 1. 统一纯 Rust Cargo Workspace（`crates/*`）

将 Core、Protocol、Storage、Runtime、CLI/MCP/Hook、Windows 系统集成、原生渲染与桌面壳整体迁移为单一 Cargo Workspace，彻底移除随包 Node.js、`maneki-native-host.mjs` 管道、`napi-rs` 包装层、PowerShell Toast 子进程与 Windows 端 Tauri/WebView2 运行时依赖：

```text
crates/
  maneki-core          # 纯领域规则、状态仲裁、动作包校验与核心可扩展 Trait（零 IO / 零平台依赖）
  maneki-protocol      # 线协议 DTO、HMAC 身份证明、单 socket HTTP/1.1 传输、WS 客户端、installation.json
  maneki-storage       # SQLite v6 单一拥有者（rusqlite bundled）、原生 OS 内核句柄锁、原子 JSON 配置与审计仓库
  maneki-runtime       # 共享本机回环后台（tokio current_thread + axum + tokio-tungstenite + rustls reqwest）
  maneki-cli           # 单一原生 CLI 与统一 MCP 桥（maneki.exe：同步快路径 hook / setup / pair / revoke / mcp / doctor / test-ping）
  maneki-platform-win  # 纯 Windows 原生集成（托盘、命名管道单实例、全局快捷键、窗口聚焦、宿主检测、SMTC 音乐、WinRT 通知、电源与自启）
  maneki-render        # 静态 libvpx 1.17.0 VP9+alpha 解码、WIC 缩放与 Direct2D + DirectWrite + DWM「笺纸星阁」渲染引擎
  maneki-desktop       # Windows 原生桌面主程序（maneki-desktop.exe），进程内直连渲染、系统能力与 Protocol 客户端
```

依赖严格向 `maneki-core` 收敛：`core` <- `protocol` / `storage` <- `runtime` / `cli` / `desktop`；`platform-win` 与 `render` 仅供原生端与 Runtime 复用（如原生锁与 WinRT 通知）。

### 2. 高层次可扩展抽象（新增 AI Agent 仅改 1 个声明式模块）

在 `maneki-core` 与 `maneki-protocol` 中确立七组核心抽象，消除跨语言重复定义：

- **`AgentHostSpec` + `HostRegistry`**：所有受支持 AI Agent 宿主的唯一声明式事实来源，统一描述宿主 ID、展示名、能力标志（待答/会话结束/UUID 跨源合并/额度推送）、只读安装探测规则（CLI 可执行名、环境变量、配置文件名）、L1 切窗聚焦白名单（进程名与待剥离标题后缀）及 Hook 安装策略。Runtime 校验、Windows 探测与切窗、CLI 安装检测、桌面连接卡片全部由同一注册表驱动。
- **`HookParser` + `HookInstaller`**：分离载荷解析与文件托管。安装器基于通用原子备份与原位替换引擎提供三种复用策略（`GroupedJsonInstaller` 覆盖 Claude Code / Codex / Gemini CLI，`DirectJsonInstaller` 覆盖 Copilot CLI / Cursor，`OpenCodePluginInstaller` 覆盖 OpenCode 2），并内置旧版 alpha.10 `maneki-runtime.exe` / `cmd.exe /d /c call` / `node` 托管命令的识别与原位升级。
- **`UsageProvider` + `UsageManager`**：统一本机 CLI（Codex / Antigravity）、推送缓存（Claude Code）与官方 API 密钥平台（Kimi Code / GLM / DeepSeek / OpenRouter），集中管理单飞合并、30 秒最短冷却、超时与字节上限、HTTPS 禁止重定向、Last-Known-Good 保留与配置版本隔离。
- **`Transport`（同 socket 验证传输）**：基于底层单连接 HTTP/1.1 实现（`maneki hook` 快速路径采用零 Tokio 同步 `std::net::TcpStream`，其余异步客户端使用单连接 `hyper`），确保 `GET /v1/health` 的 HMAC 挑战校验与后续携带 `Authorization: Bearer` 的请求必然发生在**同一条 TCP 连接**上，从机制上杜绝连接池重连泄密。
- **`AuditSink` + `DiagnosticsProvider`**：基于脱敏字段过滤器向有界内存环形缓冲与 SQLite `audit_events` 写入结构化审计轨迹，并通过受权只读接口支持桌面「诊断与审计」面板与隐私安全诊断包导出，绝不引入 OpenTelemetry 等重型遥测栈。
- **`SystemNotifier`**：Windows 下直接调用 WinRT `Windows::UI::Notifications::ToastNotificationManager`，彻底移除 `powershell.exe` 子进程；测试环境注入内存替身。
- **`Clock`**：统一墙钟与单调时钟 Trait，使两小时陪伴暖机、夏令时边界与时钟回拨保护可在毫秒级完成确定性测试。

### 3. 保留极简 JS/TS 边界

不为“纯 Rust”口号而破坏外部宿主生态，明确保留三类最小非 Rust 边界：

1. **`apps/dsh-plugin/`（及 `packages/adapters/dsh/`）**：`dsh` 宿主以进程内 Cordis ESM 插件加载观察器，因此 `dsh-plugin` 必须保持 TypeScript/JavaScript 并继续以 `.tgz` 发布，通过既有的 `installation.json` v1、`--assistant` 命令行契约与 `POST /v1/observations/sessions` 与纯 Rust 桌面/Runtime 无缝协作。
2. **OpenCode 2 托管插件（`maneki-watchdog.js`）**：由 `maneki setup opencode` 输出的自包含只读 ESM 模块，供 OpenCode 2 服务加载；升级后直接以无 shell `execFile` 调用原生 `maneki.exe opencode-event`，不再依赖随包 Node。
3. **离线素材准备脚本（`apps/desktop/scripts/`）**：仅供开发构建期校验动作包与提取 VP9 码流，不进入用户安装包。

### 4. 严格继承非目标与七条安全红线

- **非目标不变**（继承 ADR-0007）：绝不自建 LLM 对话大脑、长期记忆库、语音采音/播报（ASR/TTS）、工程任务派发/代审批或云端多用户 SaaS。
- **七条红线不变**：仅绑 `127.0.0.1` 与逐客户端最小 scope；外部输入一律作纯数据校验渲染；只读守夜不代批不派发；动作包纯数据哈希校验并保护正式素材与 `ASSET-LICENSE.txt` / `libvpx 1.17.0` 许可声明；确定性主动打扰；Hook 短超时静默退出 0；不提交密钥与个人数据。
- **既有契约 100% 向后兼容**：保留 SQLite v6 全部 12 张表与 `runtime_kv` 键、所有文件格式（`installation.json`、`clients/*.json`、`usage-providers.json`、`native-preferences.json`、`config.json`）、全部 `/v1/*` HTTP/WS 协议、MCP 13+1 工具与 `--assistant` 接口。

### 5. 原生 Direct2D / DirectWrite 渲染与性能预算

- **渲染分工**：角色画布保留经实机验证的超轻 `UpdateLayeredWindow` + 静态 `libvpx 1.17.0` VP9 解码与透明命中；气泡、状态胶囊与「星弧浮坞（Arc Dock）」使用 `WS_EX_LAYERED` + 懒加载 Direct2D + `GRAYSCALE` DirectWrite + 柔和阴影；浮出面板使用 Win11 DWM 原生圆角 + Acrylic/Mica（Win10 透明降级）+ Direct2D + ClearType，关闭即释放渲染表面，确保空闲 GPU 与内存归零。
- **v3 目标预算**（远优于既定安全红线）：
  - Windows 空闲全进程树私有内存 **≤ 30 MiB**（其中 Runtime **≤ 12 MiB**；硬红线仍为 ≤ 300 MiB / ≤ 75 MiB），常驻 WebView2 = **0**
  - `maneki hook` 单次执行 p95 **< 25 ms**（硬超时 1.5 s）
  - 事件到动画首帧 p95 **< 100 ms**（硬预算 < 300 ms）；提醒到 WinRT 通知调用 p95 **< 200 ms**（硬预算 < 1 s）
  - 核心二进制与安装包开销 **< 25 MiB**（不含约 32 MiB 压缩 VP9 角色素材；含全部角色素材整包目标 **≤ 50 MiB**）

## 取舍与后果

- **MCP 桥选型**：`maneki mcp` 选用官方 Rust SDK `rmcp`（关闭默认特性，仅启用 `server` 与 `transport-io`，手动实现 `ServerHandler::list_tools` / `call_tool`），兼顾 Windows stdio 管道健壮性、协议演进与按客户端 `scopes` 动态暴露工具，同时避免 `schemars`/宏膨胀。
- **协议协商解耦**：`GET /v1/health` 保持 `protocolVersion: 2` 并允许附带能力声明；本机管理会话与客户端改为按 `protocolVersion` 与 HMAC 证明校验身份，不再硬要求 `version` 字符串逐字相等，从而支持 CLI、桌面与后台平滑原位升级。
- **旧版 alpha.8 迁移零 WebView2**：首次升级若缺少 `native-preferences.json` 但存在 `EBWebView` 本地存储，采用纯 Rust 只读 LevelDB 扫描提取白名单 `maneki.*` 偏好，彻底移除隐藏 WebView2 进程。
- **双工具链过渡期**：实现阶段仓库同时维护 Rust Cargo Workspace 与保留的 `apps/dsh-plugin`（pnpm），详细契约与验收见 [架构](../architecture.md) 与 [路线图](../roadmap.md)。
