# ADR-0007：Maneki v2 定位收敛为统一桌面化身与多 Agent 守夜人

状态：已接受（2026-11-29）。延续 [ADR-0001](./0001-shared-local-runtime.md) 的共享本地 Runtime 与 [ADR-0006](./0006-template-first-companionship.md) 的模板轻陪伴；取代 [ADR-0002](./0002-skill-packages-and-platform-adapters.md)、[ADR-0003](./0003-independent-assistant-session.md)、[ADR-0004](./0004-confirmed-platform-publishing.md) 与 [ADR-0005](./0005-dsh-first-personal-assistant.md) 中关于自建主会话大脑、外挂长期记忆、语音全链路、平台运营发布、技能包与工程任务派发的产品范围。

## 背景

v1 阶段逐步演化为“自建 LLM 主会话 + EverNook 记忆与本地词表校验 + 语音全链路 + 平台备料 + 12 个独立 MCP 桥 + 8 套配对脚本”的个人助理，既与现有 Personal Bot（如 Orca bot、ChatGPT Dots 等）正面重叠，又把真正高频的跨本地 Coding Agent（Claude Code / Codex / dsh / ZCode）状态感知卡在单宿主上，接入复杂度过高。

## 决策

1. **核心定位（A+B 组合）**：Maneki（小招）不再自建 AI 大脑、记忆库、语音引擎或内容发布工具，而是作为本机所有 AI（多个 Coding Agent + 本地 Personal Bot）的统一 **桌面化身（Desktop Body）、跨 Agent 守夜人（Session Watchdog）与可靠本机闹钟（Reliable Local Reminder）**。
2. **只保留四项主线能力**：
   - **多 Agent 守夜**：通过增量事件接口 `POST /v1/observations/event`（服务 Claude Code / Codex / ZCode 等 Hook 型或短进程宿主）与兼容快照接口 `POST /v1/observations/sessions`（服务 dsh 常驻插件），按 `host` 汇总活跃、等待输入、完成与失败会话。
   - **统一桌面化身**：保留透明视频桌宠、动作包校验与三色角色换装、物理拖拽穿透，开放 `maneki_set_state`、`maneki_say`、`maneki_play` 供外部 Bot/Agent 驱动表达。
   - **本机可靠提醒与待办**：保留 SQLite 持久化的个人待办、单次与重复提醒（每日/工作日/指定星期、改期与取消）、勿扰预算与跨 Agent 开工简报。
   - **无模型模板轻陪伴**：保留确定性防打扰预算下的原创模板碎碎念与“来一句”，不调用 LLM 或语音服务。
3. **接入层收敛为 4-scope + 单配对 + 单 MCP**：
   - 保留 `127.0.0.1` 回环、每客户端独立可撤销 token、同 socket 身份校验与数据渲染防注入等安全底线；
   - 将外部客户端权限收拢为 4 个清晰 scope：`observe`、`express`、`briefing`、`remind`；
   - 将 8 个分散配对脚本收拢为 1 个统一管理入口（`maneki pair` / `maneki revoke`），将 12 个分散 MCP stdio 进程收拢为 1 个统一 `maneki mcp`（按凭证实际 scope 动态暴露工具）。
4. **彻底移除多余模块**：从仓库删除 `evernook`、`platform-core`、`platform-bilibili` 三个适配包，以及自建 LLM 对话、外挂记忆、语音全链路（ASR/TTS/宿主语音）、Task Broker 工程派发与旧分散脚本。历史代码完整留存于 `main` 分支与提交历史。
5. **云端 Bot 边界**：类似 ChatGPT Dots 的纯云端常驻 Agent 不在 v2 直连范围内；Maneki 严格坚守本机回环，不暴露公网控制面。

## 代价与约束

- 小招自身不再提供通用大模型闲聊、语音通话或长期记忆检索；需要深度对话和推理时由用户现有的 Bot 或 Coding Agent 承担，小招仅保留确定性快捷指令（看进度、记待办/提醒、来一句）。
- 本次重构属于破坏性契约收敛（合并旧分散 MCP 与配对命令、移除未验收的对话/记忆/语音/平台路由），旧版 v1 拆分配对脚本与 12 个单独 MCP 入口一并退役，新接入统一使用 `maneki pair` 与 `maneki mcp`。
