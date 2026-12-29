# Maneki 小招 · 迭代交接

2026-12-30 · Windows x64 · 原生候选版 `0.2.0-alpha.10`（`c330d99`） · 日用安装版 `0.2.0-alpha.8`（`b4d0a65`） · dsh 插件 `0.4.4`

先核对实际运行路径、程序版本与 `release.json` 的提交号。候选包目录后缀为 `-dogfood-c330d99`，安装包摘要与短测见[路线图](roadmap.md#alpha10-安装包与实机交互)。升级与备份见[安装指南](install-windows.md)，接口和权限见[架构](architecture.md)，提交规则见 [AGENTS.md](../AGENTS.md)。

## alpha.10 连续驻留

每次更换安装包都要重新冷启动，使用未占用的新文件名连续运行满 24 小时。不要拼接历史采样。独立暖机测试使用临时数据库和真实 WebSocket，检查首次自动投递的时机和预算。另在试用版核对原生气泡的出现和消失，区分客户端回调与实际窗口。

```powershell
pwsh -NoProfile -Command '$env:MANEKI_REAL_WARMUP="1"; pnpm --filter @maneki-pet/runtime exec vitest run tests/companion-real-warmup.test.ts'
```

1. 核对发行摘要，将候选包解到独立路径。按 [Windows 原生桌面](../README.md#windows-原生桌面--alpha10) 启动 `--native-trial`，用试用入口完成配对和[短时用量实测](#用量菜单的短时开销)。确认未启用自动额度查询。退出试用助理，再以同一路径、同一试用数据冷启动，固定角色与位置，关闭菜单和漫游。试用版独占回环端口 18110，日用版保持不变。
2. 在 PowerShell 7 x64 中用 `Get-Process -Name maneki-*` 核对路径，将试用桌面与该端口监听进程的 ID 分别赋给 `$desktopId`、`$runtimeId`。下列命令从仓库根目录执行，启动后保留采样窗口。期间允许屏幕关闭，采样进程在测试期间请求系统保持清醒，不修改电源计划。退出或手动睡眠会影响本轮验收。

```powershell
$out = Join-Path $env:TEMP ("maneki-native-" + [guid]::NewGuid() + ".jsonl")
./scripts/measure-native-soak.ps1 -DesktopId $desktopId -RuntimeId $runtimeId -OutputFile $out
node scripts/summarize-native-soak.mjs $out
```

3. 每 30 秒记录进程树、窗口响应、服务健康、CPU 和句柄。默认 86,520 秒，预留首次回调和计时误差。中途可读取同一文件查看趋势。缺少结束记录、墙钟或单调计时或系统清醒时长任一不足 24 小时，汇总都会以失败状态退出。核对 `passed`、`reasons`、最大间隔、内存中位数和资源趋势。稳定段增长取最后 30 分钟与第 15 至 45 分钟私有内存中位数之差。异常中断后另起完整采样。
4. 通过后再退出日用助理，备份两处数据与旧安装包。原位升级后核对桌面入口、角色、位置、启动项、既有配对和真实额度。启动时的旧偏好导入与待机采样分开记录。

## 原生预览与安装版同机对照

按 [README](../README.md#windows-原生渲染预览--alpha9) 启动预览。分开运行两个窗口，保留同一份本机 Runtime。安装版可用其 `--close-view` 关闭桌面而保留后台，测完从开始菜单重开日用版。请先确认没有需要响应的会话或提醒，避免测量期间错过通知。

1. 用 `Get-Process -Name maneki-*` 核对进程路径、ID 和角色。使用同一显示器、缩放、角色和电源设置，等待初始画面稳定，关闭漫游和菜单，移开指针。不要把临时读取程序当作后台服务。
2. 用下面的命令各采一次。用各自的窗口进程号替换 `$desktopId`，用后台服务的进程号替换 `$runtimeId`。两版都显式包含 Runtime。安装版汇总时去掉 `--native`。检查 `complete`、`cpuComplete`、CPU 有效时长和按有效间隔加权的 `weightedMean`，另测开启漫游的情况。

```powershell
$out = Join-Path $env:TEMP ("maneki-" + [guid]::NewGuid() + ".csv")
./scripts/measure-windows-resources.ps1 -DesktopId $desktopId -RuntimeId $runtimeId -DurationSeconds 150 -IntervalSeconds 2 -Win32Counters |
  Export-Csv -LiteralPath $out -NoTypeInformation -NoClobber
node scripts/summarize-windows-resources.mjs $out 150 2 --native
./scripts/measure-visible-pet.ps1 -DesktopId $desktopId -Seconds 36
```

3. 最后一条命令需要 PowerShell 7，单独运行，测量期间会在角色下临时显示白底。它只在内存比较相邻采样中角色矩形的 RGB，至少 16 个像素发生变化算一次。不要移动窗口，避免遮挡或进入全屏。结果受显示器刷新率、采样间隙、气泡及其他动作影响。结合采样间隙和可见变化间隔判断卡顿，不能将读数当成显示驱动的完整呈现记录。

4. 短测使用 PowerShell 7 x64 的 `-Win32Counters`。按创建时间核对进程，保留已观察到的进程句柄，退出后也计入 CPU。时长限 1–300 秒，结束时一次输出。需要更长时间或隔离安装版时去掉该选项，改用原有的 WMI 流式采样。只有 WMI 支持加 `-WebViewBreakdown` 区分浏览器进程角色。WMI 在进程更替时跳过无法计算的 CPU 区间。两种模式的 2 秒间隔均可能漏掉短时子进程，不能据此判断打开用量的瞬时峰值。

### 用量菜单的短时开销

先关闭菜单，等上次读取结束。在 PowerShell 7 x64 单独运行以下命令，看到采样提示后再打开用量。分别做一次只读新鲜缓存、一次手动刷新，记录本轮是否实际拉起宿主 CLI。脚本只采样，操作由测试者完成。

```powershell
./scripts/measure-usage-burst.ps1 -DesktopId $desktopId -RuntimeId $runtimeId -Seconds 20 -Verbose |
  ConvertTo-Json -Depth 4
```

- 只统计两个指定进程及其子树。通过创建时间校验父子关系，保留已观察到的进程句柄，到结束时读取累计 CPU。新进程从创建起计时，原有进程扣除初值。`CpuMs` 为内核态和用户态合计，`CpuPercent` 按采样实际时长和逻辑处理器数折算。
- `Groups` 按直接子进程归类，组内包含控制台等辅助进程。`DirectChildren` 是直接子进程数，`Seen` 包含后代，`AliveAtEnd` 是结束时仍在运行的数量。原生预览的 `Reader` 应在完成后归零。`AtTotalPeakMiB` 给出整树最高一次读数的分项，不要相加各组独立峰值。
- 核对 `MaxGapMs`、`MissedReads` 和实际操作次数。短于两次快照间隙的进程仍可能漏采，进程内存也非原子读取，结果只表示观察到的峰值。长测的 `complete` 表示采样时段与进程树完整，`cpuComplete` 另外要求所有相邻区间都有有效差分。

## 从哪里继续

**原生桌面已通过隔离短测。** 24 小时连续驻留和日用替换分别记录。不同 DPI 的物理屏幕、真实睡眠唤醒和多宿主的精确回跳仍需独立验收。不要在连续驻留期间主动使系统休眠。

**优先核对真实宿主落点和长期使用。** 日用机已使用原始安装包完成 [alpha.7 → alpha.8 原位升级](roadmap.md#alpha8-日用机原位升级)，核对了开始菜单重启与真实额度切换。旧版的 [7 小时 30 分钟采样](roadmap.md#日用版阶段采样)单独保留。[alpha.8](roadmap.md#020-alpha8--常驻资源与用量可读性) 的对照使用独立用户数据、回环端口与应用标识。两版随包程序已通过[隔离升级](roadmap.md#alpha8-打包与隔离升级)。右键和托盘共用同一个桌宠窗口，原有的守夜入口改为「进度」。菜单与升级结果见[安装与交互复验](roadmap.md#alpha7-安装与交互复验)。

1. 使用两条同仓库 Codex 线程和另一同名项目的 dsh 提问。先答 dsh，再中断一条 Codex，再答另一条。分别通过待答气泡、键盘和快捷键返回，核对实际被激活的窗口与宿主内部会话。用进度菜单显示的实际组合键，主键被占时会尝试备用键。记录被系统拒绝、目标不确定和误入窗口三种结果。
2. 用干净 Windows 用户配置验证人工接入 3 分钟目标。从启动安装程序开始计时，包含结束页、宿主信任和首条待答。升级时先退出旧版并备份数据，在同一用户目录验证恢复，分别检查登录启动和卸载后的数据。
3. 额度刷新分别测冷读、缓存和强制刷新。保留启动和查询峰值，按实际子进程拆分。此前的[固定位置对照](roadmap.md#固定位置下的-90-分钟对照)、[漫游与菜单对照](roadmap.md#漫游与菜单的等时对照)使用 WebView2，仅作旧版参考。真实配额告急仍需日常环境验证。

## 现有实现与入口

Windows alpha.10 从 [Tauri 集成](../apps/desktop/src-tauri/src/native_shell.rs) 启动 [Win32 窗口](../apps/desktop/native/src/viewer/daily.rs)。[显示客户端](../apps/desktop/native/host.mjs) 对接 Runtime，[桌面状态](../apps/desktop/src/native/desktop.ts) 驱动[进度](../apps/desktop/src/native/progress.ts)、[用量](../apps/desktop/src/native/quota.ts)、[设置](../apps/desktop/src/native/settings.ts)和[接入](../apps/desktop/src/native/connections.ts)。菜单和气泡的文字、布局、按键与命中需在原生窗口复核。

下表为共享规则、旧版 WebView 桌面和其他平台的实现入口。

| 范围 | 从这里开始 | 需要保持的行为 |
| --- | --- | --- |
| 桌宠与快捷菜单 | [主入口](../apps/desktop/src/main.ts)、[菜单](../apps/desktop/src/pet-menu.ts)、[二级操作](../apps/desktop/src/assistant-panel.ts)、[菜单样式](../apps/desktop/src/assistant.css)、[设置样式](../apps/desktop/src/pet-settings.css) | 右键或 Shift+F10 展开五项。设置首页换角色和开关，按需进入动作、日常、连接。主窗独占播放器和事件订阅，收起中止读取，已提交的写入可完成。 |
| 头顶概览 | [概览](../apps/desktop/src/session-overview.ts)、[排序与同名区分](../apps/desktop/src/session-board.ts)、[样式](../apps/desktop/src/style.css) | 复用现有助手快照，不另起轮询。计数覆盖整份快照，前两项只列在线待答或进行中。连续忙碌时长从本地观察算起。 |
| 窗口与鼠标 | [拖动](../apps/desktop/src/window-drag.ts)、[游走恢复](../apps/desktop/src/desktop-motion.ts)、[轮廓采样](../apps/desktop/src/pet-interaction.ts)、[命中判断](../apps/desktop/src-tauri/src/interaction.rs) | 主窗 300×360，二级菜单最大 278×206，不增开 WebView。只登记可见控件，透明间隙穿透。检查手动落点、靠边探头恢复、托盘和全局快捷键恢复交互。 |
| 动作与音乐 | [角色节奏](../apps/desktop/src/pet-behavior.ts)、[播放器](../apps/desktop/src/player.ts)、[预览](../apps/desktop/src/pet-motion.ts)、[音乐联动](../apps/desktop/src/music-dance.ts) | 星夜小招、桃桃猴、青团龙在空闲约 95、70、85 秒后的片尾回应。当地 23 时至次日 7 时间隔加倍。预览 3 秒，音乐默认关闭。 |
| 自由漫游 | [路线](../apps/desktop/src/roam.ts)、[移动调度](../apps/desktop/src/desktop-motion.ts)、[原画与构建](../apps/desktop/scripts/build-roaming.mjs) | Windows 手动开启，动作和日常两处设置同步。步态首帧就绪再移动，朝向和点击轮廓一致。点播只在原地播放。 |
| 观察和返回 | [Runtime 聚合](../packages/runtime/src/session-observations.ts)、[看板排序](../apps/desktop/src/session-board.ts)、[等待通知](../apps/desktop/src/waiting-notices.ts)、[定位](../apps/desktop/src/session-return.ts) | 区分来源、宿主和会话。Codex 优先使用可验证的线程入口。其他情况按[本机线索](../apps/desktop/src-tauri/src/session_return.rs)定位，断连后清掉进程提示，存在歧义时回看板或复制定位。 |
| 宿主接入 | [CLI 接入](../packages/cli/src/setup.ts)、[Hook](../packages/cli/src/hooks.ts)、[dsh 插件](../apps/dsh-plugin/src/index.ts)、[适配器](../packages/adapters/dsh/src/dsh-adapter.ts) | Codex 首次默认 7 个命令 Hook，需在宿主审阅信任。dsh 只看主会话，按标识合并并行等待。发现本机命令不代表已接入。 |
| 日常与游走 | [计时](../apps/desktop/src/daily-companion.ts)、[游走](../apps/desktop/src/desktop-motion.ts)、[天气](../packages/runtime/src/weather.ts) | 游走、天气、晨报、久坐和报时独立控制。测试长间隔、校时与城市跨日，勿扰与高优先级事件让主动展示暂停。 |
| 多平台用量 | [Codex 读取](../packages/runtime/src/codex-usage.ts)、[速览](../apps/desktop/src/usage-summary.ts)、[管理](../apps/desktop/src/usage-panel.ts)、[详情](../apps/desktop/src/usage-card.ts)、[低余量提示](../apps/desktop/src/usage-alerts.ts) | 三个本机来源和四个可选 API 平台。速览按来源先选余量最少的有效窗口，带 ⇄ 的行切换周期，套餐仅展示来源返回值。配置失败、缺失和读取过期分开处理。 |

**dsh 更新要点。** 先确认实际使用的 profile 和已装插件版本。安装桌宠不会自动更新旧插件。Desktop 的保留配置要用桌面版自带入口管理，见[安装说明](../apps/dsh-plugin/README.md)。`/maneki status` 只说明后台状态，是否收到会话要看「进度」里的实际记录。

## alpha.6 日用可靠性

本轮处理 dsh 等待换轮和重开、活动提醒上限与合并记录、用量写入隔离、周期告警和独立看板排序。Windows 另覆盖中文路径暂存文件清理和星弧菜单间隙。验收范围及入口见[路线图](roadmap.md#020-alpha6--日用可靠性修复)。

alpha.6 末版试用包对应 `fefd561`。历史 alpha.5 原位升级后又用同版本的新安装器重装，旧配置、待办、提醒、安装入口与完整重启均已核对，详见[试用包复验](roadmap.md#alpha6-试用包复验)。回归时区分历史安装版生成的数据与隔离安装脚本生成的旧版本。真实宿主返回落点、尚未配置的额度来源和长时间驻留仍需单独验收。

安装版的 `maneki-cli-bundle.mjs` 与 `maneki-cli-commands.mjs` 成套更新。原有 Codex 命令可继续使用，主动更新后要在宿主重新审阅。旧版回退顺序见[安装说明](install-windows.md)。隔离安装验收另看 `directCodexHook`，临时目录路径含 `~1` 时会跳过直接调用。需要同时覆盖简单路径时，单独为验收进程指定完整的 ASCII 临时目录。alpha.6 的同机对照中，Codex 的 40 次命令执行仍有 2 次达到或超过 200 ms。

安装版[资源复测](roadmap.md#alpha6-安装版资源复测)分成只开菜单、经菜单进入用量明细和直接开看板。只开菜单的短测通过，`d71b668` 到 `11d5bca` 的完整路径收起后中位数从 353.9 降至 312.7 MiB，175 个样本仍全部超标。复测时固定入口、配置、调试方式和操作次数，单列 GPU 进程占用。命令延迟另按实际宿主启动链测量，记录进程开销并逐条核对上报结果。

升级时分别核对桌面版、Runtime 与 dsh 插件。插件通过本地 tgz 安装时保留源文件，Desktop 与全局 CLI 各自管理配置。旧插件仍可上报会话，等待起点需要插件 `0.4.3` 或更高版本与支持新能力的 Runtime 同时在线。

## alpha.5 及此前已验证到哪里

- 全仓构建、类型检查、三套内置角色校验和 Tauri `--no-bundle` 通过。常规测试 697 项通过、2 项按条件跳过。Rust release 库 53 项通过、3 项默认忽略。本轮较早的构建另行启用两小时轻陪伴暖机、Windows 通知、官方 Codex 线程协议查询和 Windows 媒体接口检查，均通过，未执行物理休眠。
- [自由漫游](roadmap.md#角色与桌面)在 Windows 单屏 150% 下经过实测。三套角色均可原地点播四个出游动作，视频和备用精灵图都能播放。自动走跑、拖动打断、重启恢复和两处开关同步已核对。跨屏、真实全屏和任务栏换边仍待验证。
- SQLite v6 仍然兼容。首次建库与升级只在全部语句和版本记录成功后一并提交。[失败回滚、进程中断与前后耗时](roadmap.md#sqlite-首次初始化与恢复)已核对。
- [一小时测试](roadmap.md#发行构建的短时内存)的后段曾连续 19 个样本超出 300 MiB，主要增量在 WebView2 的 GPU 进程。[只做四次换装](roadmap.md#单独复测换装)的稳定期未复现。两轮各有一次辅助功能重试，复测要同时记录打开命令、窗口创建与首次绘制。
- 对照[实测](roadmap.md#本轮验证)时区分宿主记录的 Hook 时间、直接进程开销、WebView 首帧和通知调用。Codex 默认 7 个命令 Hook。使用 MCP 上报工具结束可降低延迟，每条桥连接需额外私有内存。
- 版本较旧的 Runtime 可能拒绝新字段，SDK 先在已验证的连接上检查能力。复测时检查最终状态和父目录是否都保留。OpenCode v2 托管模板支持同名目录，升级只覆盖原样托管文件。
- 试用包面向 Windows x64，含安装程序、插件、安装说明、版本清单和校验文件。演示和离线图鉴为本地附加材料。安装程序未签名。没有覆盖日常安装或对外发布。

## 复测入口

按 [README](../README.md) 准备 Node、Corepack、FFmpeg、Rust MSVC 和 WebView2。首次检出先执行 `corepack pnpm install --frozen-lockfile`。在仓库根目录依次执行，避免将媒体测试与原生打包同时跑在同一台机器上。

```powershell
corepack pnpm -r build
corepack pnpm -r typecheck
corepack pnpm -r test
corepack pnpm --filter @maneki-pet/desktop tauri build --no-bundle
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml --locked --lib --release
```

原生版另按 [README](../README.md#windows-原生桌面--alpha10) 准备固定版本的 libvpx、无损对照和 VP9 资源，运行原生测试。

### 旧版 WebView 验收

以下脚本依赖 WebView 控件或浏览器进程。原生版使用上文的[连续驻留](#alpha10-连续驻留)与[短时用量测量](#用量菜单的短时开销)。

Windows 隔离安装复测用 `pnpm acceptance:windows prepare --headless`，确认测试后台独占本机 18100 端口。用 `node scripts/acceptance-watchdog-frames.mjs` 测首帧，加 `--dsh` 测待答，加 `--panel` 测单窗菜单与合成额度，加 `--menu` 测短时资源。最后才运行 `--first-menu`，它会结束已核对身份的测试后台，在独立空配置核对首次配对。用 `pnpm acceptance:windows finish` 完成卸载。不要在日常环境替换 Agent 配置。

桌宠已启动并稳定后，用 [Windows 资源采样脚本](../scripts/measure-windows-resources.ps1) 做长测。默认只输出一次。下例间隔约 30 秒，连续一天，输出到临时目录的新文件。脚本不启动、修改或关闭桌宠。

```powershell
$out = Join-Path $env:TEMP ("maneki-24h-{0}.csv" -f (Get-Date -Format yyyyMMdd-HHmmss))
./scripts/measure-windows-resources.ps1 -DurationSeconds 86400 -IntervalSeconds 30 -WebViewBreakdown |
    Select-Object @{Name='Utc';Expression={[DateTime]::UtcNow.ToString('o')}}, * |
    Export-Csv -LiteralPath $out -Encoding UTF8 -NoTypeInformation -NoClobber
node scripts/summarize-windows-resources.mjs $out 86400 30
```

[汇总脚本](../scripts/summarize-windows-resources.mjs) 的两个数字须与采样时长、间隔一致。它按小时汇总中位数、p95、峰值、超预算样本和有效 CPU 读数，保留启动及交互峰值。`peakSample` 单列全树峰值发生时的分项，`otherMiB` 包括控制台和其他子进程，不能据此指定某个 CLI 的用量。样本未满、跳过采样时段、UTC 不递增或相邻间隔大于两倍周期、缺少桌宠、WebView2、可识别的渲染进程或 Runtime 时，`complete` 为假，仍输出统计并以状态码 1 退出。`complete` 只说明采样覆盖情况。判断预算还需结合 `over300`、`runtimeOver75`、`extraRuntimeSamples` 和实际操作时段。历史文件缺少 UTC 或 WebView2 分项时无法核对相应条件。

多份桌宠并存时指定 `-DesktopId`。默认只合计桌宠及其子进程，若 Runtime 独立启动，需用 `-RuntimeId` 加入同一套配置的服务。检查 `RuntimeProcesses`，为 0 的样本不能用于整套预算验收，短时管理命令也可能计入。显式指定的进程退出时停止。首个样本、进程更替或相隔超过两个采样周期时，CPU 留空。另记工作、空闲与休眠时段，避免把操作峰值计为空闲值。

动到布局时优先复测 `pet-menu.test.ts`、`assistant-panel.test.ts`、`pet-interaction.test.ts`，再看真实窗口。修改宿主接入时用独立配置和合成事件，勿把机器路径、会话内容、令牌、数据库或验收日志写进仓库。变更协议时先更新[架构](architecture.md)，按当次授权处理提交。后续推送、安装覆盖和真实宿主配置变更需要对应授权。
