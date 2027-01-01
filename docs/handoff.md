# Maneki 小招 · 迭代交接

2026-12-31 · Windows x64 · **v3 纯 Rust 候选版 `0.3.0-alpha.1`** · dsh 插件 `0.4.4` · 日用安装版保留 `0.2.0-alpha.8`（待 24 小时驻留长测通过后替换）

架构与协议契约以[架构蓝图](architecture.md)为唯一事实来源，演进决策见 [ADR-0009](adr/0009-v3-pure-rust-architecture.md)，安装与接入见[Windows 安装指南](install-windows.md)，完整里程碑与实测基线见[路线图](roadmap.md)，开发红线见 [AGENTS.md](../AGENTS.md)。

---

## v3 当前交付状态与实测基线

2027-01-01 的桌面迭代增加了图文碎碎念、小剧场和内存优化。开窗测试的 9 组角色及尺寸在影分身结束后全树私有内存为 14.85–22.66 MiB，交互峰值另计。详见[开窗对照与流畅度](roadmap.md#开窗对照与流畅度)。以下安装器与无窗口自检数字保留为 2026-12-31 的历史基线。

Maneki v3 已完成纯 Rust Cargo Workspace 全 8 个 crate、纯 Rust Per-User NSIS 安装器（[`installer/maneki-v3.nsi`](../installer/maneki-v3.nsi)）、官方便携 ZIP、可复现打包脚本、自动化隔离 E2E 验收套件及 CI 迁移：

- **自动化门禁**：
  - Rust workspace：`cargo test --workspace --locked` **178 passed**；开启静态 `libvpx 1.17.0` 后 `maneki-render --features vp9` **19 passed**、`maneki-desktop --features vp9` **24 passed**（去重共 179 项测试零失败）；`cargo clippy --workspace --all-targets -- -D warnings` 与 `--features vp9` **0 警告**。
  - 保留 TS/JS 边界：`pnpm --filter @maneki-pet/dsh-plugin... build && typecheck && test` **77 passed**（`core` 46 + `adapter-dsh` 5 + `dsh-plugin` 26）。
  - NSIS 打包：`makensis installer/maneki-v3.nsi` **0 警告**。
- **发行产物（未签名，含 81 段原始 VP9+Alpha 素材 31.97 MiB）**：
  - 核心三二进制合计 **15.86 MiB**（`maneki-desktop.exe` 5.41 MiB、`maneki-runtime.exe` 7.40 MiB、`maneki.exe` 3.05 MiB）。
  - 纯 Rust NSIS 安装包 `Maneki-0.3.0-windows-x64-setup.exe`：**35.01 MiB**（较 alpha.10 55.26 MiB 缩小 36.6%）。
  - 官方便携版 `Maneki-0.3.0-windows-x64-portable.zip`：**39.48 MiB**。
  - 配套 dsh 插件 `maneki-pet-dsh-plugin-0.4.4.tgz`：**0.02 MiB**。
- **隔离 E2E 验收（`scripts/acceptance-v3-windows.ps1` 全部 6 组套件通过，日用环境零污染）**：
  - 便携隔离（`maneki.portable` -> `.\data\runtime.db`，零注册表写入，优雅停机清理锁）；
  - 核心健康与内存：`maneki-desktop.exe --smoke-test` 实测总私有内存 **4.21 MiB**（Runtime **2.39 MiB**、Desktop **1.83 MiB**、WebView2 = **0**、SQLite v6 健康）；
  - CLI 闭环：10 次未签名临时目录 `maneki hook codex` 壁钟 median **46.40 ms** / p95 **49.47 ms**（< 200 ms 硬预算），`maneki test-ping --host codex` 回环延迟 **3 ms**，`maneki doctor --json` 健康，`maneki diagnostics`（`maneki-diagnostics-v1`）零密钥泄露，旧版 `maneki-runtime.exe C:\legacy\resources\maneki-cli-bundle.mjs hook codex` 无 `.mjs` 文件退出码 0，真实 `maneki mcp` stdio 握手返回 12 个 `bot` 作用域工具并排除 `maneki_report_session`；
  - `dsh-plugin` 线协议：`--assistant status` 返回 `{"state":"ready"}` / `{"state":"stopped"}`，`POST /v1/observations/sessions` 返回 `202` 且携带 `X-Maneki-Project-Parent: 1`、`X-Maneki-Focus-Hint: 1`、`X-Maneki-Wait-Start: 1`；
  - NSIS 隔离安装 → 运行中优雅暂停升级并自动创建 `backups\pre-v3-*` → 静默卸载完整保留用户 DB、偏好、凭证与备份。

---

## v3 复测、打包与验证入口

在仓库根目录执行（Windows x64，PowerShell 5.1+ 或 PowerShell 7 均可）：

```powershell
# 1. Rust Workspace 与 VP9 验证门禁
cargo build --workspace --locked
cargo test --workspace --locked
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p maneki-render --features vp9 --locked
cargo test -p maneki-desktop --features vp9 --locked

# 2. 保留的 dsh-plugin 边界验证
pnpm --filter @maneki-pet/dsh-plugin... build
pnpm --filter @maneki-pet/dsh-plugin... typecheck
pnpm --filter @maneki-pet/dsh-plugin... test

# 3. 可复现构建 v3 便携 ZIP、NSIS 安装器、dsh-plugin 包与校验清单（输出至 dist/releases/）
./scripts/release-v3-windows.ps1

# 4. 运行 6 组全隔离端到端验收（不触碰日用 %APPDATA%、PATH 或注册表）
./scripts/acceptance-v3-windows.ps1

# 5. 可选：无头生成 4 张 150% DPI「笺纸星阁」实机联调视觉 PNG 快照
.\target\release\maneki-desktop.exe --capture-live .\dist\live-captures --config-dir "$env:TEMP\maneki-cap\runtime" --port 18199
```

> 首次在全新机器编译静态 `libvpx 1.17.0` 需先运行 PowerShell 7 脚本 `./scripts/prepare-libvpx.ps1`，如需重新从 WebM 提取原始 VP9 包则运行 `node apps/desktop/scripts/prepare-native.mjs --vp9`。

---

## 尚待人工完成的实机长测与日用替换清单

自动化隔离验收**不能替代**以下实机人工耐力与交互核验；全部通过前，日用环境保持不替换：

1. **连续 24 小时稳定驻留采样**：
   - 选用包含三个原生程序和 `vp9/vp9-index.json`、不含 `maneki.portable` 的独立候选目录。用 `maneki-desktop.exe --trial --port 18110` 启动试用实例。需要指定数据目录时，给 `--config-dir` 传独立的绝对路径。便携标记会令桌面进入便携模式，无法提供试用计数。
   - 固定角色和尺寸，保持真实动画可见。先操作菜单、设置、气泡与小剧场，收回分身后开始测量。把两个试用进程的 PID 分别填入 `$desktopId`、`$runtimeId`。使用非默认端口时还要传入同一个 `-Port`。PowerShell 7 x64 每 30 秒采样一次，默认在测试期间阻止系统自动休眠，添加 `-AllowSleep` 可保留原来的电源行为。
     ```powershell
     $out = Join-Path $env:TEMP ("maneki-v3-soak-" + [guid]::NewGuid() + ".jsonl")
     ./scripts/measure-native-soak.ps1 -DesktopId $desktopId -RuntimeId $runtimeId -OutputFile $out
     node scripts/summarize-native-soak.mjs $out
     ```
   - 用同一进程连续测满 24 小时。全树空闲私有内存 ≤ 30 MiB，Runtime ≤ 12 MiB，WebView2 = 0。第 15–45 分钟和末 30 分钟均需过半样本处于同角色、同尺寸的空闲场景，两段全树私有内存中位数增长 ≤ 5 MiB。窗口、服务、帧推进和采样间隔均须正常。报告单列交互峰值与相邻空闲采样间的平均提交帧率，睡眠、中断或拼接历史样本不能通过。
2. **多 DPI 物理屏幕跨屏拖动与休眠唤醒**：
   - 在不同缩放比例（如 100% 与 150%）的双显示器间物理拖动角色窗口，核对 `WM_DPICHANGED` 重建清晰度、透明轮廓命中穿透与工作区夹取。
   - 实测真实系统休眠与唤醒后，确认 Runtime 提醒补扫、WS 重连、用量 Last-Known-Good 保鲜标注与桌宠动画正常恢复。
3. **真实多宿主窗口回跳与额度实读**：
   - 同机运行两条同仓库 Codex 线程 + 一个同名项目的 dsh 会话，分别经待答气泡、键盘与 `Ctrl+Alt+M` 切窗，核对精确落点与歧义回退卡复制定位。
   - 在已登录的 Codex CLI、Claude Code 状态栏、Google Antigravity（`agy`）及可选 API 平台核对真实额度刷新峰值与子进程退出（瞬时峰值与空闲基线分开记录）。
4. **日用机原位升级演练**：
   - 24 小时长测达标后，先备份日用 `%APPDATA%\com.manekipet.desktop` 与旧安装包，直接运行 `Maneki-0.3.0-windows-x64-setup.exe` 验证中文优雅暂停升级、`backups\pre-v3-*` 自动备份、alpha.8 零 WebView2 偏好继承、既有 Codex `/hooks` 信任与开始菜单重启；如遇异常按[安装指南](install-windows.md#3-从-alpha8--alpha10-优雅原位升级与回退)卸载并还原备份。

---

## v3 模块入口速查

| 层次 | 关键路径 | 职责与核心不变量 |
| --- | --- | --- |
| 纯领域核心 | [`crates/maneki-core/src/`](../crates/maneki-core/src/) | `AgentHostSpec`/`HostRegistry`、状态仲裁、提醒与轻陪伴规则、文本/双向字符清洗与脱敏过滤（零 IO） |
| 线协议与传输 | [`crates/maneki-protocol/src/`](../crates/maneki-protocol/src/) | `/v1/*` DTO、同 socket HMAC 证明、`Sync/AsyncLoopbackTransport`、WS 票据客户端、`installation.json` |
| 存储与迁移 | [`crates/maneki-storage/src/`](../crates/maneki-storage/src/) | SQLite v6 全 12 表与 `runtime_kv`、Win32 原生内核锁、`native-preferences.json`、alpha.8 纯 Rust LevelDB 只读迁移 |
| 共享本机后台 | [`crates/maneki-runtime/src/`](../crates/maneki-runtime/src/) | `tokio current_thread` + `axum 0.8`、观察聚合、提醒调度与 WinRT Toast、Last-Known-Good 用量、脱敏审计/诊断、旧版 `maneki-cli-bundle.mjs` 入口兼容分发 |
| 统一 CLI 与 MCP | [`crates/maneki-cli/src/`](../crates/maneki-cli/src/) | 零 Tokio 同步 `hook`/`report`/`test-ping`/`doctor`/`diagnostics`/`graceful-stop`、声明式 `setup`、官方 `rmcp` stdio 桥 |
| Windows 系统集成 | [`crates/maneki-platform-win/src/`](../crates/maneki-platform-win/src/) | 托盘、全局快捷键、窗口聚焦、宿主探测、SMTC 音乐状态、WinRT Toast、HKCU 自启与主题/DPI/电源 |
| 渲染与视觉引擎 | [`crates/maneki-render/src/`](../crates/maneki-render/src/) | 静态 `libvpx 1.17.0` VP9+Alpha 解码、WIC 头像、Direct2D/DirectWrite「笺纸星阁」三角色双极性主题与组件 |
| 原生桌面主程序 | [`crates/maneki-desktop/src/`](../crates/maneki-desktop/src/) | 纯 Win32 分层角色窗 + DWM 浮出面板、星弧浮坞、5 条交互闭环、两步初次引导卡、`--assistant` / `--smoke-test` / `--capture-live` |
| 安装与发行 | [`installer/maneki-v3.nsi`](../installer/maneki-v3.nsi)、[`installer/maneki.cmd`](../installer/maneki.cmd)、[`scripts/release-v3-windows.ps1`](../scripts/release-v3-windows.ps1)、[`scripts/acceptance-v3-windows.ps1`](../scripts/acceptance-v3-windows.ps1) | 无 UAC Per-User NSIS 安装器、官方便携 ZIP、自动化 6 组隔离 E2E 验收 |
| 保留 dsh 边界 | [`apps/dsh-plugin/`](../apps/dsh-plugin/)、[`packages/adapters/dsh/`](../packages/adapters/dsh/) | Cordis 只读观察插件（`0.4.4`）与事件归一适配器，经 `installation.json` 和 `--assistant` 与 v3 协作 |

---

## 历史参考（alpha.10 / alpha.8 旧版迁移期对照）

迁移过渡期内，既有 `packages/{core,runtime,sdk,cli}` 与 `apps/desktop` 仍保留于仓库作为契约对照与回退参考，待 v3 完成 24 小时实机长测并替换日用版后再按计划下线：

- 历史 alpha.10 安装包短测、两小时真实暖机、用量峰值与 alpha.9 / alpha.8 同机资源对照数据均完整留档于[路线图历史记录](roadmap.md#020-alpha10--windows-原生桌面)。
- v3 的驻留长测用 `scripts/measure-native-soak.ps1`，传入同一试用实例的桌面与 Runtime PID。它通过试用窗口属性读取实际提交的源帧计数，不读取屏幕。短时用量峰值用 `scripts/measure-usage-burst.ps1`，资源明细用 `scripts/measure-windows-resources.ps1`。
- `scripts/measure-visible-pet.ps1` 仅用于前台独占测试画面下的可见变化对照。它读取屏幕上桌宠所在的矩形，其他窗口遮挡时可能读入无关内容。请勿在后台隔离桌面或包含私人内容的桌面运行。可见画面变化和窗口提交帧率是两种不同的指标。
- 修改协议或权限前务必先更新[架构蓝图](architecture.md)并单独提交；切勿把 `dist/` 构建产物、机器路径、令牌、数据库或验收日志提交入库，亦勿改动仓库局部 `.git/config`。
