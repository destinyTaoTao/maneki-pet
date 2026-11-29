# Maneki v2 Roadmap

> v2.0（2026-11-29）。依据 [ADR-0007](./adr/0007-v2-desktop-watchdog-and-body.md) 彻底收敛为「统一桌面化身 + 多 Coding Agent 守夜人 + 可靠本机闹钟」。所有设计契约以 [architecture.md](./architecture.md) 为准。

## 当前目标：v2 精简可用版（两周日常自用验证）

| 阶段 | 核心交付 | 出口标准 | 状态 |
|---|---|---|---|
| **V2-0 · 定位收口** | 切出重构分支，落定 ADR-0007 与精简版架构/路线图/指南 | 文档与新契约一致，无残留旧大脑承诺 | 进行中 |
| **V2-1 · 大刀阔斧减法** | 移除 `evernook`、`platform-core`、`platform-bilibili` 及 LLM/记忆/语音/Task Broker/旧分散脚本 | 仓内代码大幅瘦身，核心底座编译与单测全绿 | 待执行 |
| **V2-2 · 统一接入与多 Agent 守夜** | 4-scope 统一配对、`maneki mcp` 单桥、`POST /v1/observations/event`、`maneki_say`/`maneki_play`、`maneki hook claude-code/codex`、`maneki report` | 1 分钟配好 1 个 MCP 与 Hook，集成测试覆盖 4 种宿主与权限/撤销隔离 | 待执行 |
| **V2-3 · 桌面看板重塑与实机验证** | 桌面 UI 精简为「守夜 / 提醒 / 设置」三页；精简 `dsh-plugin`；重写 README 与接入示例 | `pnpm -r build/typecheck/test` + Windows Tauri release 编译通过；本机实测 Claude Code + Codex + dsh + Orca bot 联调 | 待执行 |
| **V2-4 · 两周真实日常自用** | 不加新功能，每天开机挂着小招盯 4 个 Coding Agent + 收本机提醒 + 轻陪伴 | 验证日常留存与实用价值，再决定是否做窗口一键聚焦或远程单用户通知 | 待验证 |

## 已有并沿用的基线资产

- [x] Tauri v2 透明置顶窗、轮廓穿透、拖拽边界夹取与三色猫娘动作包（`xiaozhao-default/white/black`）
- [x] Windows Rust `napi-rs` 内核级单实例锁与共享本机 Runtime 生命周期
- [x] SQLite 持久化个人待办、单次提醒、每日/工作日/指定星期重复提醒及幂等改期/取消调度
- [x] 无模型模板轻陪伴（原创模板、持久预算、暂停/关闭、“来一句”、勿扰让位）
- [x] `dsh` 只读会话观察适配器与插件基础入口

## 明确移出范围（不再规划或维护）

- 自建通用 LLM 多轮对话、上下文摘要与多模型网关
- EverNook 长期记忆适配器与本地模型 tokenizer 校验
- 麦克风采音、Whisper/百炼语音识别、TTS 语音合成与 dsh 语音宿主
- B 站 / 抖音平台备料与发布流、第三方可执行技能市场
- 工程任务派发（Task Broker）与代审批、直连纯云端 Agent（如 ChatGPT Dots）
