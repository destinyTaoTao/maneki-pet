# Maneki 小招 · 迭代交接

2026-12-12 · Windows x64 · 桌面源码 `0.2.0-alpha.3` · dsh 插件 `0.4.1` · 本轮代码基线 `b1d0374`

先读 [AGENTS.md](../AGENTS.md)、[路线图](roadmap.md) 和[架构](architecture.md)。开始时核对 `git status -sb` 和 `git log -5 --oneline`。版本号相同的旧预览可能包含不同代码，排查问题时记录提交号、实际运行的桌宠和插件版本。

## 从哪里继续

**下一轮先看多次操作后回到空闲的内存，以及实际切回宿主的成功率。** 第一阶段已实现两行概览、三只角色的不同回应和观察恢复修复。点头顶状态或待答气泡右侧的「会话概览」「另有 N 项待答」展开，Esc 收起。停留在桌宠上只触发角色回应。主动对话、执行与确认继续留在宿主。详见[本轮验证及限制](roadmap.md#第一阶段验证)。

1. **优先看 WebView2。** [连接页优化后逐页复测](roadmap.md#连接页优化后逐页复测)中，概览进完整看板再收起已达 316.9 MiB。同一进程重复四批看板、设置和连接页操作，收起后全树中位数从 351.1 升至 366.3 MiB，WebView2 从 307.7 升至 321.1 MiB。下一轮固定角色、工作状态和缩放，比较等时长的纯空闲和分批开合，跟踪 GPU、渲染和浏览器进程在更长空闲期内是否趋稳。区分短时管理进程和常驻 Runtime，避免用一次峰值判断泄漏。
2. **并行日用。** 两个不同目录下的同名项目，同仓库两条 Codex 线程，一条 dsh 原生提问。先答 dsh，再中断一条 Codex，确认余下的待答可以一次回到正确会话。对照宿主窗口记录清除用时、误触和操作步数，覆盖开关勿扰、断线重连、休眠唤醒。dsh 保留看板与复制定位。
3. **保护交互。** 待答到达即打断本地预览。展开概览不确认、不忽略，收起不再拉取快照。保留轻点、拖动、右键、Shift+F10 和原有单条直达。Windows 辅助功能触发点击后偶发失焦，曾在 13 次中提前收起 6 次。现对展开时的默认焦点保留 2.5 秒阅读时间，切到会话行后恢复普通失焦行为。回归时校验目标会话和实际按钮响应，避免把失焦自动收起当成点击成功。
4. **持续量测。** 按[路线图](roadmap.md)跑 24 / 72 小时，保留两周日用对照。后续再做按需用量预览、音乐播放器实测和干净环境首次接入。

## 现有实现与入口

| 范围 | 从这里开始 | 需要保持的行为 |
| --- | --- | --- |
| 桌宠和常用设置 | [main.ts](../apps/desktop/src/main.ts)、[面板](../apps/desktop/src/assistant-panel.ts)、[样式](../apps/desktop/src/pet-settings.css) | 头像、四个开关和动作环绕同一播放器。连接、会话、用量与待办保留详细面板。 |
| 头顶概览 | [概览](../apps/desktop/src/session-overview.ts)、[排序与同名区分](../apps/desktop/src/session-board.ts)、[样式](../apps/desktop/src/style.css) | 复用现有助手快照，不另起轮询。计数覆盖整份快照，前两项只列在线待答或进行中。连续忙碌时长从本地观察算起。 |
| 窗口与鼠标 | [布局请求](../apps/desktop/src/assistant-layout.ts)、[原生锚点](../apps/desktop/src-tauri/src/window_layout.rs)、[轮廓采样](../apps/desktop/src/pet-interaction.ts)、[命中判断](../apps/desktop/src-tauri/src/interaction.rs) | 收起 300×360、紧凑 480×400、完整 760×640。靠边避让，拖动优先。只登记可见控件，保留透明间隙穿透，原生上限 20 个区域。 |
| 动作与音乐 | [角色节奏](../apps/desktop/src/pet-behavior.ts)、[播放器](../apps/desktop/src/player.ts)、[预览](../apps/desktop/src/pet-motion.ts)、[音乐联动](../apps/desktop/src/music-dance.ts) | 橘子猫、桃桃猴、青团龙在空闲约 110、70、85 秒后的片尾回应。当地 23 时至次日 7 时间隔加倍。预览 3 秒，音乐默认关闭。 |
| 观察和返回 | [Runtime 聚合](../packages/runtime/src/session-observations.ts)、[看板排序](../apps/desktop/src/session-board.ts)、[等待通知](../apps/desktop/src/waiting-notices.ts)、[定位](../apps/desktop/src/session-return.ts) | 区分来源、宿主和会话。Codex 能验证目标时才直达，其他情况回看板或复制定位。 |
| 宿主接入 | [CLI 接入](../packages/cli/src/setup.ts)、[Hook](../packages/cli/src/hooks.ts)、[dsh 插件](../apps/dsh-plugin/src/index.ts)、[适配器](../packages/adapters/dsh/src/dsh-adapter.ts) | Codex 首次默认 7 个命令 Hook，需在宿主审阅信任。dsh 只看主会话，按标识合并并行等待。发现本机命令不代表已接入。 |
| 用量 | [用量面板](../apps/desktop/src/usage-panel.ts)、[低余量提示](../apps/desktop/src/usage-alerts.ts) | 当前支持 Codex 与 Claude Code，后者依赖可选状态栏上报。dsh 暂无可靠额度来源，不推算百分比。 |

**dsh 更新要点。** 先确认实际使用的 profile 和已装插件版本。安装桌宠不会自动更新旧的 `0.4.0` 插件。Desktop 的保留配置要用桌面版自带入口管理，见[安装说明](../apps/dsh-plugin/README.md)。`/maneki status` 只说明后台状态，是否收到会话要看守夜页实际记录。

## 已验证到哪里

- 本轮 Windows 全仓构建、类型检查和三套动物动作包校验通过。Vitest 543 项通过、2 项默认跳过，Rust release 库测试 29 项通过、3 项默认忽略。另行启用的两小时轻陪伴暖机和 Codex 协议检查均通过。暖机验证到客户端展示回调，未发系统通知。Tauri 无安装包构建通过。本轮改过的 `interaction.rs` 格式检查通过，全量 `cargo fmt --check` 在与基线一致的 `assistant_control.rs`、`lib.rs` 仍有格式差异。
- 10 对启动实验均提前完成鉴权，视频首次出现没有变快。无操作空闲 20 分钟平均 263.2 MiB。32 轮任务结束后的前 10 分钟，去掉最初 15 秒，基线和本轮中位数均超 300 MiB。多轮面板操作后收起 35 分钟，最后两分钟中位数仍为 365.6 MiB，其中 WebView2 合计 320.6 MiB。只改尺寸和读控件没有独立复现。用页面脚本打开多页，即使不换角色、不点播，采样期间也不通过辅助功能读控件，仍能复现超标。
- [连接页](../apps/desktop/src/host-connections.ts)离开后跳过排队的只读检查。快速进出 10 次，实测短时管理子进程由 60 次降到 23 次，未见峰值下降。正常停留时仍能查完 6 个宿主。
- Chromium 使用模拟 Runtime 和 Tauri 接口覆盖 7 组场景，含 300×360、小窗、键盘、拖动和精灵图降级。76 个画面样本中控件最多 11 个，未见控件挡住透明间隙。Windows 隔离 WebView2 在 150% 缩放下验证三角色切换、动作、状态及三个窗口尺寸间的锚点。
- 本轮用本地模型替身、隔离的真实 Codex app-server 与 dsh 宿主走通同名项目并行提问、dsh 定位、回答、取消和正常结束。此前 Codex 桌面 A/B 跳转使用了夹具待答。两宿主长期并行、真实低余量、音乐播放器、跨物理屏幕、物理休眠和干净环境升级仍需实测。历史时延和内存见[既有验证记录](roadmap.md#已有验证记录)。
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

桌宠已启动并稳定后，用 [Windows 资源采样脚本](../scripts/measure-windows-resources.ps1) 做长测。默认只输出一次。下例间隔约 30 秒，连续一天，输出到临时目录的新文件。脚本不启动、修改或关闭桌宠。

```powershell
$out = Join-Path $env:TEMP ("maneki-24h-{0}.csv" -f (Get-Date -Format yyyyMMdd-HHmmss))
./scripts/measure-windows-resources.ps1 -DurationSeconds 86400 -IntervalSeconds 30 |
    Export-Csv -LiteralPath $out -Encoding UTF8 -NoTypeInformation -NoClobber
```

多份桌宠并存时指定 `-DesktopId`。默认只合计桌宠及其子进程，若 Runtime 独立启动，需用 `-RuntimeId` 加入同一套配置的服务。检查 `RuntimeProcesses`，为 0 的样本不能用于整套预算验收，短时管理命令也可能计入。显式指定的进程退出时停止。首个样本、进程更替或相隔超过两个采样周期时，CPU 留空。另记工作、空闲与休眠时段，避免把操作峰值计为空闲值。

动到布局时优先复测 `assistant-layout.test.ts`、`assistant-panel.test.ts`、`pet-interaction.test.ts`，再看真实窗口。修改宿主接入时用独立配置和合成事件，勿把机器路径、会话内容、令牌、数据库或验收日志写进仓库。变更协议时先更新[架构](architecture.md)，按当次授权处理提交。后续推送、安装覆盖和真实宿主配置变更需要对应授权。
