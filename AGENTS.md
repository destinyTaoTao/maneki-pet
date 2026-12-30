# AGENTS.md — Maneki 开发指南（面向 AI 协作者）

> 本文档面向在本仓库工作的 coding agent。人类读者请从 [README.md](./README.md) 开始。

## 项目定位（v2 → v3）

**Maneki（小招）**是你本机所有 AI（**Claude Code / Codex / Gemini CLI / GitHub Copilot CLI / Cursor / OpenCode / dsh / ZCode** 等 Coding Agent，以及 **Orca bot** 等本地 Bot）的统一 **桌面化身、跨 Agent 守夜人、多平台订阅额度看板与可靠本机闹钟**。

一句话架构：v3 采用纯 Rust Cargo Workspace（Pure Core + Protocol + Storage + 共享本机 Runtime + 原生 CLI/MCP + Direct2D/DirectWrite Windows 原生桌宠壳），仅在 `apps/dsh-plugin` 与 `packages/adapters/dsh` 保留极简 TypeScript/JS 边界以兼容 `dsh` Cordis 宿主。**Maneki 始终不自建 LLM 大脑、记忆库、语音引擎、工程派发器或平台发布工具**，详见 [ADR-0007](./docs/adr/0007-v2-desktop-watchdog-and-body.md)、[ADR-0009](./docs/adr/0009-v3-pure-rust-architecture.md) 与 [docs/architecture.md](./docs/architecture.md)。

## 文档体系与同步规则

| 文档 | 角色 | 维护规则 |
|---|---|---|
| `docs/architecture.md` | 实现蓝图，**唯一事实来源** | 契约/格式/权限变更先改这里并单独提交，再写代码 |
| `docs/roadmap.md` | 里程碑与验收标准 | 完成一项勾一项，不把源码合入冒充实机验收 |
| `GLOSSARY.md` | 纯领域术语 | 与架构术语同步 |
| `docs/adr/` | 重大架构取舍记录 | 保留历史并注明取代关系 |
| `README.md` | 对外门面与快速接入文档 | 入口命令或接入配置变化时同步 |

## 技术栈（v3 已定案）

- **主工程**：Rust Cargo Workspace（Edition 2021，最新稳定版 Rust 编译器），按 `crates/*` 分层
- **本机 Runtime**：`tokio`（`current_thread`）+ `axum 0.8` + `tokio-tungstenite` + `reqwest`（`rustls`、禁重定向）
- **存储与单实例锁**：`rusqlite`（`bundled` SQLite 3，严格保持 SQLite v6 兼容）+ 原生 Win32 排他内核句柄锁（直接调用 `windows` crate，不再经 `napi-rs`）
- **桌面壳与原生渲染（Windows）**：纯 Rust Win32 + `windows` crate（Direct2D + DirectWrite + WIC + DWM 圆角/Acrylic + WinRT Toast 通知 + SMTC 媒体查询 + 静态 `libvpx 1.17.0` VP9 透明解码），零 Node.js、零 Tauri、零 WebView2
- **MCP stdio 桥**：官方 Rust SDK `rmcp`（仅 `server` + `transport-io`，手动实现 `ServerHandler` 按 scope 动态注册）；`maneki hook` 快速路径采用零 Tokio 同步 `std::net::TcpStream`
- **最小保留 JS/TS 边界**：仅 `apps/dsh-plugin` 与 `packages/adapters/dsh`（TypeScript + pnpm workspace，供 `dsh` Cordis 宿主加载），以及离线构建/素材脚本与 OpenCode 2 托管模板

依赖原则：优先主流成熟库，能不加就不加；不自行发明密码学，不引入重型遥测栈，不重新引入 Python/LLM/语音/平台发布依赖。

## 仓库结构（v3 目标布局）

```text
crates/
  maneki-core/         # 纯 Rust 领域规则、状态仲裁、动作包校验与核心 Trait（零 IO）
  maneki-protocol/     # 线协议 DTO、HMAC 证明、单 socket HTTP/1.1 传输、WS 客户端、installation.json
  maneki-storage/      # SQLite v6 单一拥有者、原生 OS 单实例锁、原子配置与审计仓库
  maneki-runtime/      # 共享本机回环 Runtime（HTTP/WS、鉴权、观察聚合、调度、轻陪伴、额度、天气、审计）
  maneki-cli/          # 统一原生 CLI：pair / revoke / mcp / hook / report / setup / doctor / test-ping / ...
  maneki-platform-win/ # Windows 原生系统集成（托盘、单实例、快捷键、窗口聚焦、宿主探测、SMTC、WinRT Toast、自启）
  maneki-render/       # 静态 libvpx 1.17.0 VP9+alpha 解码 + WIC + Direct2D/DirectWrite「笺纸星阁」渲染
  maneki-desktop/      # Windows 原生桌宠主程序（直连渲染、系统能力与 Protocol 客户端）
apps/
  dsh-plugin/          # 保留的 dsh 只读会话观察与管理入口（TS/JS Cordis 插件）
packages/
  adapters/
    dsh/               # 保留的 dsh 事件归一适配器（供 dsh-plugin 使用）
```

> 迁移过渡期内，既有 `packages/{core,runtime,sdk,cli}` 与 `apps/desktop` 作为契约对照与回退参考，待 v3 实机与 24 小时验收通过后再按计划下线。npm scope 统一为 `@maneki-pet/*`。

## 不可妥协的红线

1. **只绑回环与鉴权**：本地 API 只绑 `127.0.0.1` + 安装期随机 token 与逐客户端 scope（`admin` / `desktop` / `observe` / `express` / `briefing` / `remind`），禁止绑 `0.0.0.0` 或提交“免鉴权调试”代码。
2. **外部输入即数据**：Agent/Bot 上报的 `projectName`、`summary`、表达气泡 `text` 与提醒正文一律校验长度/控制字符并按纯文本渲染，禁止当作指令执行或修改策略。
3. **只读守夜，不代批不派发**：MCP 与 CLI 不暴露执行任意命令、修改系统设置、删除他人提醒或代批工程操作的接口。
4. **动作包纯数据**：动作包严格校验清单、路径逃逸、资源上限与内容哈希；保护已有正式角色素材与 `ASSET-LICENSE.txt`。
5. **确定性主动打扰**：勿扰只抑制主动打扰，不禁用户主动交互；模板轻陪伴与提醒预算独立，系统提醒优先于闲聊。
6. **Hook 绝不阻塞宿主**：`maneki hook` 等上报命令必须有短超时，Runtime 不可用时静默降级退出 0。
7. **不提交密钥与个人数据**：`.env`、凭证文件、个人数据库不入库。

## 性能预算

- Windows 空闲全相关进程树私有内存：v3 目标 **≤ 30 MiB**（Runtime **≤ 12 MiB**），安全硬红线 ≤ 300 MiB（Runtime ≤ 75 MiB），常驻 WebView2 = 0
- 事件到动画首帧：v3 目标 p95 **< 100 ms**（硬预算 < 300 ms）；提醒到 WinRT 通知调用：v3 目标 p95 **< 200 ms**（硬预算 < 1 s）
- Hook CLI 单次执行：v3 目标 p95 **< 25 ms**（硬预算 < 200 ms，硬超时 1.5 s）
- 安装包核心程序体积 **< 25 MiB**（不含约 32 MiB 压缩 VP9 素材；整包目标 ≤ 50 MiB）

## 代码与工程约定

- 标识符与 API 命名用英文；文档、代码注释、UI 文案以中文为主，UI 文案集中管理。
- 提交信息用 Conventional Commits（`feat` / `fix` / `docs` / `refactor` / `test` / `chore`），英文描述，一个提交一个意图。
- git 身份：保留仓库现有局部 `.git/config`，勿改动。
- 开发机为 Windows，涉及 macOS/Linux 的改动在说明中注明未验证边界。

## 工作流

1. **设计先行**：契约变更先改 `docs/architecture.md`，单独提交再实现。
2. **保持极简**：坚决做减法，不重新引入已移除的大脑/记忆/语音/平台模块，不为单个子动作拆独立进程。
3. **验证门禁**：
   - Rust 代码改动后运行 `cargo build --workspace && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings`；
   - 保留的 `apps/dsh-plugin` / `packages/adapters/dsh` 改动后运行 `pnpm --filter @maneki-pet/dsh-plugin... build && pnpm --filter @maneki-pet/dsh-plugin... typecheck && pnpm --filter @maneki-pet/dsh-plugin... test`（过渡期若修改旧 TS 包仍运行 `pnpm -r build && pnpm -r typecheck && pnpm -r test`）。
