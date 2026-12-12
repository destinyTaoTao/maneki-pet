# Maneki 小招 · 迭代交接

2026-12-12 · Windows x64 · 桌面源码 `0.2.0-alpha.3` · dsh 插件 `0.4.1` · 本轮代码基线 `9f1ce5b`

先读 [AGENTS.md](../AGENTS.md)、[路线图](roadmap.md) 和[架构](architecture.md)。开始时核对 `git status -sb` 和 `git log -5 --oneline`。版本号相同的旧预览可能包含不同代码，排查问题时记录提交号、实际运行的桌宠和插件版本。

## 从哪里继续

**推荐先做一个可关闭的轻量会话概览。** 用两个项目同时运行 Codex 和 dsh 作为首个场景。用户扫一眼能知道哪个项目在等自己，点一下能定位，处理后提示自然撤下。小招只展示状态和提供返回入口，宿主负责对话、执行和确认。

1. **先复现。** 用隔离数据准备两个同名项目、同仓库两条会话和一条离线记录。记录现有待答气泡与看板的行为。比较开启前后的空闲内存、交互步数和进入正确会话所需时间。
2. **试做概览。** 复用会话排序与已有快照，先尝试只展示最需要处理的一两项和其余数量。比较停留后展开与显式打开两种入口，验证误触。保留轻点、拖动、右键、Shift+F10、Esc 和完整看板，不恢复悬停输入框。无会话时保持安静。
3. **验证抢占与恢复。** 两项并行待答只处理一项，另一项仍可定位。最后一项结束后恢复实际阶段。遇到取消、断线、重连、勿扰、隐藏、休眠和迟到的快照时，排查重复招手、残留提示和焦点跳转。新等待即使没有导致聚合状态改变，也应打断本地预览。
4. **再加性格差异。** 先试橘子猫偏慵懒、桃桃猴爱互动、青团龙好奇。复用空闲片段的自然结束点调整动作选择和频率，覆盖靠近、连点、长任务和深夜。尊重勿扰和减少动态效果，工作与待答优先。
5. **持续量测。** 先比较冷启动峰值与稳定期，再跑 24 / 72 小时观察。按[路线图](roadmap.md)记录样本和边界。后续依次打磨按需用量预览、真实音乐联动和干净环境首次接入。

## 现有实现与入口

| 范围 | 从这里开始 | 需要保持的行为 |
| --- | --- | --- |
| 桌宠和常用设置 | [main.ts](../apps/desktop/src/main.ts)、[面板](../apps/desktop/src/assistant-panel.ts)、[样式](../apps/desktop/src/pet-settings.css) | 头像、四个开关和动作环绕同一播放器。连接、会话、用量与待办保留详细面板。 |
| 窗口与鼠标 | [布局请求](../apps/desktop/src/assistant-layout.ts)、[原生锚点](../apps/desktop/src-tauri/src/window_layout.rs)、[轮廓采样](../apps/desktop/src/pet-interaction.ts)、[命中判断](../apps/desktop/src-tauri/src/interaction.rs) | 收起 300×360、紧凑 480×400、完整 760×640。靠边避让，拖动优先。只登记可见控件，保留透明间隙穿透，原生上限 20 个区域。 |
| 动作与音乐 | [播放器](../apps/desktop/src/player.ts)、[预览](../apps/desktop/src/pet-motion.ts)、[音乐联动](../apps/desktop/src/music-dance.ts) | 三只动物各有 7 个状态和 16 个动作。现有空闲轮换从约 90 秒开始，状态预览 3 秒。音乐默认关闭，仅查询 Windows 播放状态和媒体类型。 |
| 观察和返回 | [Runtime 聚合](../packages/runtime/src/session-observations.ts)、[看板排序](../apps/desktop/src/session-board.ts)、[等待通知](../apps/desktop/src/waiting-notices.ts)、[定位](../apps/desktop/src/session-return.ts) | 区分来源、宿主和会话。Codex 能验证目标时才直达，其他情况回看板或复制定位。 |
| 宿主接入 | [CLI 接入](../packages/cli/src/setup.ts)、[Hook](../packages/cli/src/hooks.ts)、[dsh 插件](../apps/dsh-plugin/src/index.ts)、[适配器](../packages/adapters/dsh/src/dsh-adapter.ts) | Codex 首次默认 7 个命令 Hook，需在宿主审阅信任。dsh 只看主会话，按标识合并并行等待。发现本机命令不代表已接入。 |
| 用量 | [用量面板](../apps/desktop/src/usage-panel.ts)、[低余量提示](../apps/desktop/src/usage-alerts.ts) | 当前支持 Codex 与 Claude Code，后者依赖可选状态栏上报。dsh 暂无可靠额度来源，不推算百分比。 |

**dsh 更新要点。** 先确认实际使用的 profile 和已装插件版本。安装桌宠不会自动更新旧的 `0.4.0` 插件。Desktop 的保留配置要用桌面版自带入口管理，见[安装说明](../apps/dsh-plugin/README.md)。`/maneki status` 只说明后台状态，是否收到会话要看守夜页实际记录。

## 已验证到哪里

- 本轮 Windows 本地全仓构建、类型检查和复测通过，504 项通过、2 项跳过。首次并行构建和测试期间出现 Vitest `onTaskUpdate` 通信超时，单独重跑全套通过，未改超时或断言。Rust release 库测试 28 项通过、3 项忽略。Tauri 无安装包构建通过。
- Chromium 使用模拟 Runtime 和 Tauri 接口覆盖 7 组场景，含 300×360、小窗、键盘、拖动和精灵图降级。76 个画面样本中控件最多 11 个，未见控件挡住透明间隙。Windows 隔离 WebView2 在 150% 缩放下验证三角色切换、动作、状态及三个窗口尺寸间的锚点。
- 先前已用隔离 dsh 原生提问和 Codex 本地模型替身验证部分流程。真实 Codex 桌面 A/B 跳转使用了夹具待答。两宿主长时间并行、真实低余量、音乐播放器、跨物理屏幕、真实休眠唤醒与干净环境升级仍需实测。历史时延和内存详见[既有验证记录](roadmap.md#已有验证记录)。
- 本地曾生成未签名预览包并核对完整性。安装包、插件压缩包和测试数据不随 Git 分发。本轮没有更新日常安装或发布 GitHub Release。

## 复测入口

按 [README](../README.md) 准备 Node、Corepack、FFmpeg、Rust MSVC 和 WebView2。首次检出先执行 `corepack pnpm install --frozen-lockfile`。在仓库根目录依次执行，避免将媒体测试与原生打包同时跑在同一台机器上。

```powershell
corepack pnpm -r build
corepack pnpm -r typecheck
corepack pnpm -r test
corepack pnpm --filter @maneki-pet/desktop tauri build --no-bundle
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked --lib --release
```

动到布局时优先复测 `assistant-layout.test.ts`、`assistant-panel.test.ts`、`pet-interaction.test.ts`，再看真实窗口。修改宿主接入时用独立配置和合成事件，勿把机器路径、会话内容、令牌、数据库或验收日志写进仓库。变更协议时先更新[架构](architecture.md)，按当次授权处理提交。后续推送、安装覆盖和真实宿主配置变更需要对应授权。
