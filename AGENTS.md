# AGENTS.md — Maneki v2 开发指南（面向 AI 协作者）

> 本文档面向在本仓库工作的 coding agent。人类读者请从 [README.md](./README.md) 开始。

## 项目定位（v2）

**Maneki（小招）**是你本机所有 AI（**Claude Code / Codex / dsh / ZCode** 等 Coding Agent，以及 **Orca bot** 等本地 Bot）的统一 **桌面化身、跨 Agent 守夜人与可靠本机闹钟**。

一句话架构：Pure Core 定义领域规则与状态，共享本机 Node Runtime 负责鉴权/持久化/调度/观察聚合，Tauri v2 桌宠壳与极轻 CLI/MCP/Hook 客户端围绕 Runtime 协作。**Maneki 不再自建 LLM 大脑、记忆库、语音引擎、工程派发器或平台发布工具**，详见 [ADR-0007](./docs/adr/0007-v2-desktop-watchdog-and-body.md) 与 [docs/architecture.md](./docs/architecture.md)。

## 文档体系与同步规则

| 文档 | 角色 | 维护规则 |
|---|---|---|
| `docs/architecture.md` | 实现蓝图，**唯一事实来源** | 契约/格式/权限变更先改这里并单独提交，再写代码 |
| `docs/roadmap.md` | 里程碑与验收标准 | 完成一项勾一项，不把源码合入冒充实机验收 |
| `GLOSSARY.md` | 纯领域术语 | 与架构术语同步 |
| `docs/adr/` | 重大架构取舍记录 | 保留历史并注明取代关系 |
| `README.md` | 对外门面与快速接入文档 | 入口命令或接入配置变化时同步 |

## 技术栈（已定案）

- TypeScript monorepo + pnpm workspace，Node ≥ 22 LTS，`strict` 模式
- 桌面壳：Tauri v2（Rust + 系统 WebView），透明视频（video-alpha）为主，spritesheet 兜底
- 单实例锁：Rust `napi-rs` 原生内核句柄锁（Windows）
- 存储：SQLite 单文件，放用户数据目录
- MCP：`@modelcontextprotocol/sdk`（唯一统一 stdio 桥 `maneki mcp`）

依赖原则：优先主流成熟库，能不加就不加；不自行发明密码学，不重新引入 Python/LLM/语音/平台发布依赖。

## 仓库结构

```text
apps/
  desktop/          # Tauri v2 透明桌宠、守夜看板、提醒/待办与轻陪伴 UI
  dsh-plugin/       # dsh 只读会话观察与管理入口
packages/
  core/             # 纯 TS 规则（不依赖 UI 或具体 IO）
  runtime/          # 共享本机 Runtime（HTTP/WS、鉴权、单实例锁、SQLite、调度、观察、轻陪伴）
  sdk/              # Node 客户端 SDK（统一配对传输）
  cli/              # 统一 CLI：pair / revoke / mcp / hook / report / state / briefing / remind
  adapters/
    dsh/            # dsh 事件归一适配器
```

npm scope 统一为 `@maneki-pet/*`。

## 不可妥协的红线

1. **只绑回环与鉴权**：本地 API 只绑 `127.0.0.1` + 安装期随机 token 与逐客户端 scope（`admin` / `desktop` / `observe` / `express` / `briefing` / `remind`），禁止绑 `0.0.0.0` 或提交“免鉴权调试”代码。
2. **外部输入即数据**：Agent/Bot 上报的 `projectName`、`summary`、表达气泡 `text` 与提醒正文一律校验长度/控制字符并按纯文本渲染，禁止当作指令执行或修改策略。
3. **只读守夜，不代批不派发**：MCP 与 CLI 不暴露执行任意命令、修改系统设置、删除他人提醒或代批工程操作的接口。
4. **动作包纯数据**：动作包严格校验清单、路径逃逸、资源上限与内容哈希；保护已有正式角色素材与 `ASSET-LICENSE.txt`。
5. **确定性主动打扰**：勿扰只抑制主动打扰，不禁用户主动交互；模板轻陪伴与提醒预算独立，系统提醒优先于闲聊。
6. **Hook 绝不阻塞宿主**：`maneki hook` 等上报命令必须有短超时，Runtime 不可用时静默降级退出 0。
7. **不提交密钥与个人数据**：`.env`、凭证文件、个人数据库不入库。

## 性能预算

- Windows 空闲全相关进程树私有内存 ≤ 300 MiB（Runtime ≤ 75 MiB）
- 事件到动画首帧 p95 < 300 ms；提醒到通知调用 p95 < 1 s；Hook CLI 单次执行目标 < 200 ms（硬超时 1.5 s）

## 代码与工程约定

- 标识符与 API 命名用英文；文档、代码注释、UI 文案以中文为主，UI 文案集中管理。
- 提交信息用 Conventional Commits（`feat` / `fix` / `docs` / `refactor` / `test` / `chore`），英文描述，一个提交一个意图。
- git 身份：保留仓库现有局部 `.git/config`，勿改动。
- 开发机为 Windows，涉及 macOS/Linux 的改动在说明中注明未验证边界。

## 工作流

1. **设计先行**：契约变更先改 `docs/architecture.md`，单独提交再实现。
2. **保持极简**：坚决做减法，不重新引入已移除的大脑/记忆/语音/平台模块，不为单个子动作拆独立进程。
3. **验证门禁**：每次代码改动后运行 `pnpm -r build && pnpm -r typecheck && pnpm -r test`；改动桌面原生代码时额外跑 `tauri build --no-bundle`。
