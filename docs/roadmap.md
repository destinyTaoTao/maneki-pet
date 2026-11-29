# Maneki v2 路线图

当前目标是让小招在 Windows 上持续提供**跨 Agent 会话观察、桌面表达与可靠本机提醒**。接口和权限见 [架构](architecture.md)，接入见 [README](../README.md)。

## 预览交付

- [x] 守夜、提醒与待办、设置与形象三页，以及模板轻陪伴。
- [x] 会话级等待提醒、8 小时等待有效期、看板忽略与复制定位。
- [x] Claude Code / Codex 一键接入、配置备份和卸载，Windows 登录启动默认关闭。
- [x] 统一 CLI、MCP 和配对。Claude Code / Codex Hook 上报，dsh 快照，ZCode 显式上报，Orca bot 本机 MCP 接入说明。
- [x] 全仓构建、类型检查、单测与动作包校验。Windows release 无安装包构建与 Rust 单测。
- [x] Windows release 隔离冒烟。合成 Claude Code、Codex、dsh 和 ZCode 输入汇总到守夜面板，快捷指令落库，外部气泡展示，撤销后凭证失效。

## 实机验收

- [ ] 在实际 Claude Code、Codex、dsh、ZCode 中触发一次等待或完成，核对宿主事件、看板、气泡和勿扰行为。用实际 Orca bot 查询简报并验证表达和提醒。
- [ ] 验证安装与升级、SQLite 写入恢复、关闭桌宠后提醒、真实 Windows 通知、登录启动、休眠唤醒和卸载数据保留。
- [ ] 校验空闲进程树私有内存 ≤ 300 MiB（Runtime ≤ 75 MiB）、事件到动画首帧 p95 < 300 ms、提醒到通知调用 p95 < 1 s，并记录 Hook 运行开销。

## 两周日常使用

- [ ] 记录漏报、错误提示、重复提醒及实际使用频率。重点核对并行工作时小招是否让用户少切窗口、及时回到等待中的 Agent。
- [ ] 根据真实使用决定后续投入。优先解决守夜误报、提醒可靠性和接入摩擦。
