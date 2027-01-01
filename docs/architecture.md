# Maneki 架构设计（v2 基线 · v3 纯 Rust 演进）

> v2.0 基线（2026-11-29），依据 [ADR-0007](./adr/0007-v2-desktop-watchdog-and-body.md) 确立核心产品与安全边界；v3.0（2026-12-30）依据 [ADR-0009](./adr/0009-v3-pure-rust-architecture.md) 演进为纯 Rust Workspace、可扩展宿主/额度抽象、可观测安全审计与 Direct2D/DirectWrite 原生桌面，**完整保持全部 v2 既有数据、文件与协议向后兼容**。
> 本文是架构、契约与安全规则的唯一事实来源。领域术语见 [GLOSSARY.md](../GLOSSARY.md)，里程碑与验收见 [roadmap.md](./roadmap.md)。

## 1. 定位、范围与不变量

**Maneki（小招）**是 Windows 上的本机 Agent 展示层与轻陪伴化身。它汇总 Claude Code、Codex、Gemini CLI、GitHub Copilot CLI、Cursor、OpenCode 2、dsh、ZCode 等本地 Coding Agent 的会话状态与多平台订阅额度，帮助用户及时发现等待并回到对应宿主处理。已配对的本机 Bot/Agent 也可通过同一桌宠表达、查简报与触发提醒通知；个人待办与提醒表单不再暴露在桌面壳，定时调度归各 Agent/Bot 宿主或 MCP 客户端自身处理。

| 能力域 | 职责 | 边界 |
|---|---|---|
| 多 Agent 守夜 | 观察多个本地 Coding Agent 的会话进度（工作 / 等待确认 / 完成 / 失败 / 取消），汇总到桌宠与简报 | 只读观察，只传项目名、会话 ID、阶段与简短纯文本摘要；不接管、不代批、不执行工程命令 |
| 统一桌面化身 | 透明视频桌宠、动作包换装、拖拽与轮廓穿透；接收外部 Bot/Agent 的 `state` / `say` / `play` 表达 | 动作包纯数据、哈希校验；外部表达文本一律按纯数据渲染，受长度与频率约束 |
| 外部提醒兼容 | Runtime 保留 SQLite 持久化的 `remind` / `briefing` 契约，供已配对 Agent/Bot 通过 MCP/CLI 安排提醒并在桌宠展示气泡与系统通知 | 桌面壳专注展示与交互，不再内置个人待办/提醒管理表单；落库、幂等、重启恢复与勿扰预算约束不变 |
| 模板轻陪伴 | 无模型的原创模板碎碎念与“来一句”互动，遵守勿扰、暂停与独立预算 | 零 LLM、零语音、零网络调用；不自动写提醒或系统通知 |

**明确非目标**：自建通用 LLM 对话大脑、长期记忆库（如 EverNook）、语音采音与播报（ASR/TTS）、工程任务派发与代审批、内容平台备料/发布、云端多用户 SaaS 或暴露公网控制面（如直连纯云端 Agent）。

### 架构不变量

1. **依赖向 Core 收敛**：`packages/core` 为纯 TypeScript，不依赖 UI、Node/Rust IO、SQLite 或宿主 SDK；`packages/runtime` 负责装配、持久化、鉴权与调度；`apps/desktop`（Shell）仅通过本机 HTTP/WS 与 Runtime 通信。
2. **本机回环 + 最小授权**：Runtime 只监听 `127.0.0.1`，请求校验 Host 与 Origin。除健康发现外，需要可撤销的 Bearer Token，并按 scope 分权。
3. **外部内容即数据**：所有来自 Agent/Bot 的项目名、摘要、表达气泡、提醒正文一律作为不可信数据校验、截断并以纯文本渲染，禁止注入指令或修改策略。
4. **单实例与明确生命周期**：每个配置目录仅运行一个 Runtime，Windows 由内核级文件句柄锁（Rust `napi-rs`）保证；关闭桌宠窗口或宿主插件不停止后台提醒调度，明确“退出助理”才结构化关闭并释放锁。
5. **确定性主动打扰**：是否弹窗、冒泡或发系统通知完全由确定性规则（勿扰 + 冷却 + 配额预算）裁决。

## 2. 仓库结构与模块分工

```text
apps/
  desktop/          # Tauri v2 透明桌宠、动作包渲染、守夜看板、提醒/待办与轻陪伴 UI
  dsh-plugin/       # dsh 轻量化会话观察与唤起/退出管理入口
packages/
  core/             # 纯 TS：PetState 仲裁、动作包校验、动画链、会话观察、简报、提醒规则、轻陪伴策略
  runtime/          # 共享本机 Node Runtime：HTTP/WS、鉴权、OS 单实例锁、SQLite、提醒调度、轻陪伴、观察聚合
  sdk/              # Node 客户端 SDK（统一配对传输：observe / express / briefing / remind）
  cli/              # 统一 CLI：maneki pair / revoke / mcp / hook / report / state / briefing / remind
  adapters/
    dsh/            # dsh 事件到会话观察的纯归一适配器
```

## 3. 统一安全、鉴权与配对契约

### 3.1 客户端权限（Scope）

管理根令牌（`root`）仅保存在配置目录私有文件，仅供本机受信管理入口使用。外部客户端与桌面端采用清晰、最小化的 scope 集：

| Scope | 允许的操作 |
|---|---|
| `admin` | 客户端配对/撤销、清单查询、结构化关闭 Runtime（仅本机管理会话，需逐次 challenge 绑定同一 TCP socket） |
| `desktop` | 桌面壳管理本机设置、待办、提醒、轻陪伴与外部授权，读取会话观察和订阅额度，订阅实时事件 |
| `observe` | 上报本机 Agent 会话快照（`POST /v1/observations/sessions`）或增量会话事件（`POST /v1/observations/event`）。已配对的 `claude-code-usage` 客户端可上报 Claude Code 额度 |
| `express` | 读写表现状态租约（`GET/POST /v1/expressions/state`）、发送桌面气泡（`POST /v1/expressions/say`）、点播动作（`POST /v1/expressions/play`） |
| `briefing` | 只读查询跨 Agent 实时进度与到期待办（`GET /v1/briefing`） |
| `remind` | 创建、查询、改期、取消**该客户端自己安排的**单次与重复提醒（每日/工作日/指定星期） |

### 3.2 统一配对与身份验证

- **一条配对命令**：`maneki pair <name> --preset <watchdog|bot|full>` 或 `--scopes observe,express,briefing,remind`（支持 `--config-dir`、`--port` 覆盖默认值）。
  - 预设映射：
    - `watchdog`：`observe`（适合 Claude Code / Codex / Gemini CLI / Copilot CLI / ZCode 的 Hook 上报）
    - `bot`：`express,briefing,remind`（适合 Orca bot 或 MCP 客户端）
    - `full`：`observe,express,briefing,remind`（同时上报状态并使用表达/提醒/简报）
- **凭证文件**：保存在配置目录 `clients/<name>.json`（含 `instanceId`、`clientId`、`name`、`scopes`、`token`、`baseUrl`），重复对同名客户端配对可按明确操作更新或拒绝（若已撤销需使用新名称或显式清理，不静默恢复撤销凭证）。
- **撤销授权**：`maneki revoke <name>` 走本机管理入口，桌面可按客户端 ID 撤销外部授权。撤销需要 `admin` 或 `desktop`。桌面只能撤销权限全部属于 `observe / express / briefing / remind` 的客户端。管理员可管理其他配对身份，安装根身份始终受保护。撤销使凭证、WS 票据、表达租约和观察来源失效。已安排的提醒保留。
- **同 socket 身份证明**：SDK/CLI/MCP 在发送 Bearer token 前，均先在**同一 TCP 连接**上向 `GET /v1/health` 发送随机 challenge 与 `x-maneki-client-id`，校验 Runtime 返回的 `HMAC-SHA256(tokenHash, ["maneki-client-proof-v2", clientId, challenge, instanceId, boundPort])`，防止端口被冒名顶替窃取凭证。

## 4. 多 Agent 守夜协议（Session Observations v2）

Runtime 在内存中维护按 `clientId + sourceId` 隔离的会话观察表，支持两种上报模式共存：

### 4.1 增量事件上报（`POST /v1/observations/event`，需 `observe`）

面向 **Claude Code / Codex / Gemini CLI / Copilot CLI / ZCode** 等 Hook 驱动或 CLI 短进程调用方：

- 请求体（严格 JSON 对象，上限 16 KiB）：
  ```json
  {
    "host": "claude-code",
    "sourceId": "claude-local",
    "sessionId": "session-123",
    "projectName": "maneki-pet",
    "phase": "waiting_input",
    "summary": "等待确认执行 pnpm test",
    "observedAt": 1764427200000
  }
  ```
- 字段约束：
  - `host`：`claude-code | codex | gemini-cli | copilot-cli | cursor | opencode | dsh | zcode | orca | custom`（必填）
  - `sourceId`：可选，1–64 字符，允许字母、数字、下划线和连字符。默认按宿主生成 `hook-<host>`。
  - `sessionId`：1–160 字符 `[A-Za-z0-9_.:-]`（必填）
  - `projectName`：1–80 字符，不含路径分隔符或换行（必填）
  - `projectParent`：可选，当前项目目录的直接父目录名，最多 64 字符。禁止路径分隔符、冒号、控制字符以及 `.`、`..`。仅用于本机守夜看板和复制定位，省略时沿用会话 ID。Hook 和 dsh 不上报完整路径或祖先目录名。
  - `focusHint`：可选本机内存态切窗线索对象 `{ pid?, app? }`，用于 Windows L1 一键聚焦宿主窗口：
    - `pid`：可选正整数（`1..4294967295`），由 Hook 短进程直接取 `process.ppid`（零子进程开销），仅用于本机进程树向上匹配已有可见窗口；
    - `app`：可选固定枚举 `windows-terminal | vscode | cursor | windsurf | codex | dsh | terminal`，仅根据本机环境变量或宿主标识推导；
    - 仅存 Runtime 内存观察表（同会话后续事件省略时保留既有线索，随租约过期清除），**不落盘、不写入诊断日志、不向 `/v1/briefing` 或外部 MCP 暴露**。SDK 复用同连接的健康检查。身份校验成功后，仅在本次 `GET /v1/health` 响应头含 `x-maneki-focus-hint: 1` 时，才为 `/v1/observations/event` 传入该字段。不缓存能力，不新增探测，不改变身份校验或授权。老版本没有该头，保留原有的父目录与会话关停语义。对仍拒绝扩展的更早版本，Hook CLI 仅在 400 后重试一次基础事件。
    - 快照来源显式离线或心跳租约到期时清除该来源全部会话的 `focusHint` 和 `focusPidAt`，保留最后阶段与项目文本。为避免 WebView 缓存已失效的定位信息与日常偏好，`/v1/assistant/*` 响应统一设置 `Cache-Control: no-store`，桌面请求禁用 HTTP 缓存。
    - dsh 插件在 Windows 仅对已通过 `POST /v1/observations/sessions` 的 202 响应头 `x-maneki-focus-hint: 1` 声明能力的 Runtime 随后续快照发送宿主进程自身 PID 和相同规则推断的应用枚举。旧版不发，能力消失立即降级，400 时去掉可选扩展重试至多一次，沿用既有快照超时。
    - 携带 PID 时 Runtime 在桌面快照行附加只读 `focusPidAt`（该 PID 的观测时间与本机接收时间取较早者，UTC 毫秒）。后续事件未更新 PID 时沿用原时刻，外部输入不可指定，不向事件回执、简报或日志提供。原生 `focus_host_window` 接收该可选字段并核对进程创建时间，缺少时刻、进程已重建或父进程晚于子进程时不采信该段链。仍可独立按白名单进程与项目标题定位。仅应用名、空白欢迎页或中性标题不能单独作为定位依据。标题匹配前排除对应的应用标题后缀，保留项目段内真实出现的同名目录。
  - `phase`：`thinking | working | waiting_input | completed | failed | cancelled`（必填）
  - `summary`：可选纯文本，最多 120 字符，移除控制字符，展示时严格按纯文本转义
  - `observedAt`：可选 UTC 毫秒（缺省由 Runtime 取当前时钟；不得超前超过 60 秒）
- **事件驱动生命周期（无需 15 秒心跳）**：
  - `thinking` 和 `working` 保留 30 分钟，`waiting_input` 保留 8 小时，终态保留 10 分钟。事件来源只要还有有效会话就在线。
  - 新观测更新阶段；较旧事件不得覆盖新阶段。聚合状态控制持续动画。
  - 等待身份默认由已鉴权的客户端、来源、宿主和会话 ID 组成。仅 Claude Code、Codex、dsh 的规范 UUID 会话可以在同一客户端、profile 和宿主内跨来源合并。聚合优先采用在线来源的最新观测，同一逻辑会话在看板、简报和等待计数中各占一项。项目显示名拒绝路径分隔符及控制字符。
  - 新等待在勿扰关闭时向桌面发送 observations.waiting，携带 waitingId（用于撤下提示）、clientId、sourceId、host、projectName、sessionId、selectionId（与当前看板快照相同的选择标识）、可选 summary 与当前 waitingCount。等待结束、失效或用户标为已看见时，桌面收到 observations.waiting_cleared（同一 waitingId 和最新 waitingCount）并撤下对应提示。两类等待消息使用同一授权边界。
  - 桌面从收到气泡时就保留 selectionId。点击时复核来源、宿主、会话及该标识，已换轮的旧气泡不能切窗或选中新一轮。旧版 Runtime 未附该字段时沿用首次快照定位，显式收到无效标识时仅打开普通看板。同源同会话仍在等待时，原定位结束后保留当前卡片并提示待答已更新，不沿用上一轮操作菜单和焦点。简报、MCP 和宿主上报不增加此字段。
  - 桌面使用 desktop 权限向 /v1/observations/ack 提交 clientId / sourceId / host / sessionId / sequence，标为已看见。已看见保持宿主的等待状态，看板显示 acknowledged，简报仍计入。宿主恢复后的新等待可再次招手。既有 /v1/observations/dismiss 保留隐藏语义。看板快照为每一轮可操作的观察提供 Runtime 生成的 selectionId。新桌面确认或忽略时必须回传；Runtime 对 ack 强制校验，对兼容的旧版 dismiss 仅在调用方提供时校验。即使观察到期重建或 Runtime 重启且序号复用，旧选择仍应冲突。

### 4.2 全量快照上报（`POST /v1/observations/sessions`，需 `observe`）

保留给 **dsh 插件**等常驻心跳型宿主：沿用 `{ host?, sourceId, reportSequence, profileId, connected, truncated, sessions }` 格式（`host` 缺省 `"dsh"`），15 秒心跳租约、严格单调序号与 64 来源 / 每来源 64 会话上限不变。

dsh 插件只观察主会话，跳过显式标记为子代理的事件，宿主明确释放会话后从快照移除，停止续期。按申请或工具调用标识匹配等待与解除，最后一项结束才退出待答，不读取回答内容。支持逐会话观察时，活动状态和完成反馈以快照为准，不再把等待、工作和庆祝作为第二份独立表情租约续报。旧端点不支持观察或原有手工凭证只能表达时，保留受限的状态兼容路径。手工接入建议使用 `observe,express`，不增加管理授权。

- **等待轮次。** Runtime 在快照成功响应中声明 `X-Maneki-Wait-Start: 1`。dsh 插件仅在收到此信号后为 `waiting_input` 行发送可选的 `waitStartSequence`，取连续等待开始时的事件序号（非负安全整数，最大为该行 `sequence`）。并行提问、部分回答、其他工具活动和心跳沿用同一轮。全部解除后再等待或进入新回合时重新取值。标识只在同一来源同一会话内比较，不传提问、工具调用 ID 或回答。旧端拒绝扩展时与其他可选字段一同降级。
- **断连和重开。** 同轮心跳恢复保持已看见或忽略，不补招手。新等待起点晚于上次观察序号时，即使中间状态被合并，也撤回旧提示、清除旧处置并更新选择标识。旧插件没有轮次标记时保留连续在线的按阶段去重，失联后序号前进视为新的等待。会话释放后，新加入的会话等到不含已释放行的快照被受理再上报，其他持续在线的会话仍正常续租。释放快照失败可重试，禁止通过放宽序号校验来接收回退。
- **时钟回拨。** 新增和变化的快照行仍不得超前超过 60 秒。仅 dsh 同一客户端、来源、配置和会话已受理的原样心跳，可以沿用回拨前的时间。比较时排除 Runtime 自行推算的进程采样时间，不借重发延长进程线索。新行、改动以及其他来源不能借用旧时间。遇到 400 时仍可去掉扩展字段重试一次，只有成功响应才更新已协商的能力。

快照中的会话可带同样的 `projectParent`。当旧 Runtime 拒绝包含此字段的上报时，内置 Hook 和 dsh 插件会用原有字段重试。支持该字段的 Runtime 在快照成功响应中返回 `X-Maneki-Project-Parent: 1`，已降级的 dsh 在 Runtime 升级并重新接收快照后恢复父目录上报。看板与概览对同名项目显示可用的 `父目录/项目名`，包括来自不同宿主的同名项目。同一宿主同目录的并行会话加短 ID，遇到标识重合时用更长的标识或来源区分。

**守夜快照读取。** `GET /v1/assistant/snapshot?view=sessions` 只读当前会话 `observations` 和可选的最近上报 `observationReport`。与完整快照共享聚合和选择标识，沿用 `assistant`、`desktop` 或 `admin` 鉴权及 `no-store`，不读取个人设置、消息、待办和提醒列表。省略 `view` 保持原有完整响应。指定 `view` 时只接受单个 `view=sessions` 参数，其他值、重复参数或混用参数返回 400。无新增上报权限或事件。

概览、快捷键和切回前复核使用守夜快照。已加载的看板单独更新会话时也只取这两项，最新响应缺失的上报信息要清空。旧 Runtime 忽略查询参数时只采用同样两项，避免用迟到的完整响应覆盖提醒和设置。初次打开、重新连接、读取失败后的恢复和个人数据变化仍使用完整快照。合并刷新时保留完整读取意图，迟到的守夜快照不能覆盖更晚的状态。

Windows 看板对 Codex 规范 UUID 会话优先提供绑定官方 Codex 包族与固定线程 URI 格式的精确返回；打开成功仅表示 Windows 接受交接，不能证明宿主已展示会话。对其他在线宿主（或 Codex 协议不可用时），原生壳提供只读 L1 一键切窗命令 `focus_host_window`：先按内存态 `focusHint.pid` 沿本机进程树向上（最多 12 层）匹配白名单内的可见顶层窗口，未命中时再按 `focusHint.app` / `host` 对应的本机受限进程名白名单（Windows Terminal、VS Code、Cursor、Windsurf、Codex、dsh 及常见终端）结合 `projectName` 匹配窗口标题，仅恢复最小化并切至前台，不启动新进程、不注入输入或操作宿主界面。无可靠线索、同等候选有歧义、目标已失效或前台切换失败时自动回退至守夜看板与复制定位。

Windows 桌面壳在运行期间优先注册全局快捷键 `Ctrl+Alt+M`，仅遇到系统报告该键已被注册时再试 `Ctrl+Alt+Shift+M`。只持有一个组合键，退出释放，无持久化设置。触发后按未看见的在线待答、已看见的在线待答、在线进行中依次定位，同一优先级内按观测时间倒序。没有可定位的目标时打开守夜看板。桌面只读命令 `session_hotkey` 返回 `primary`、`alternate`、`unavailable` 或 `unsupported`，看板按实际注册结果提示。注册失败不弹窗、不阻断启动，不改其他程序的键位。非 Windows 平台不注册也不显示快捷键，仍保留看板与复制定位。

### 4.3 跨 Agent 开工简报（`GET /v1/briefing`，需 `briefing`）

返回：
- 按用户时区计算的当日及逾期未完成待办（最多 8 条 + `moreTodos`）；
- 所有在线来源中正在 `waiting_input` 的会话列表（含 `host`、`projectName`、`sessionId`、`summary`、`observedAt`，最多 8 条 + `partialSessions`）；
- 所有在线来源中仍在 `working` / `thinking` 的活跃计数，以及 `onlineSources` / `offlineSources`。

## 5. 统一表达接口与唯一 MCP 桥

### 5.1 外部表达 HTTP 接口（需 `express`）

- `GET/POST /v1/expressions/state`：读/写当前来源的 15 秒状态租约（`idle | thinking | working | waiting_input | celebrating | error`），仲裁返回当前聚合 `PetState`。
- `POST /v1/expressions/say`：`{ text, ttlMs? }`（`text` 1–160 字符纯文本，`ttlMs` 2000–15000 ms，受每秒/每分钟频率限额与勿扰控制），通过 WS 推送到已连接桌面壳展示气泡。
- `POST /v1/expressions/play`：`{ action }`。Runtime 校验 ID 格式并投递事件。桌宠仅播放当前动作包中的动作，结束后回到仲裁状态。HTTP 受理不代表动作已播放。

### 5.2 唯一 MCP stdio 桥（`maneki mcp`）

stdio 桥读取 `MANEKI_RUNTIME_URL`（缺省 `http://127.0.0.1:18100`）与 `MANEKI_TOKEN_FILE`，启动时根据凭证文件的 `scopes` 动态注册可用工具：

| 所需 Scope | 暴露的 MCP 工具 | 说明 |
|---|---|---|
| `express` | `maneki_set_state`、`maneki_say`、`maneki_play` | 驱动桌宠状态、冒泡说话、播放动作 |
| `briefing` | `maneki_get_briefing` | 一次查询到期待办 + 跨所有本地 Agent 的等待/运行进度 |
| `observe` | `maneki_report_session` | 由无 Hook 的 Agent/Bot 直接上报自身会话进度 |
| `remind` | `maneki_remind`、`maneki_list_reminders`、`maneki_cancel_reminder`、`maneki_reschedule_reminder`、`maneki_remind_recurring`、`maneki_list_recurring_reminders`、`maneki_cancel_recurring_reminder`、`maneki_reschedule_recurring_reminder` | 完整管理该客户端自己的单次与重复提醒（支持 `daily` / `weekdays` / `weekly` 统一参数） |

所有工具调用均经过严格参数校验、幂等 `requestId` 去重、单客户端配额限流；不提供任何执行命令、改设置、删除他人提醒或代批操作的工具。

## 6. 多 Agent Hook CLI

`maneki hook <claude-code|codex|gemini-cli|copilot-cli|cursor> --token-file <path>` 为单次 Hook 指定独立配对文件。显式路径优先，省略时沿用 `MANEKI_TOKEN_FILE`。配置在 hook 命令里，`notify` 的 JSON 参数仍可追加在其后。

- OpenCode 2 使用独立的用户级只读服务端插件（[加载目录](https://opencode.ai/docs/plugins/)、[事件订阅](https://opencode.ai/docs/build/plugins/server/)）。`maneki setup opencode` 只管理 `~/.config/opencode/plugins/maneki-watchdog.js`，配置根目录依次使用绝对的 `OPENCODE_CONFIG_DIR`、`XDG_CONFIG_HOME/opencode` 或默认值。模板只嵌入固定的本机 Node、CLI 与 `opencode-watchdog` 独立 observe 凭证绝对路径及本机端口，禁止嵌入令牌值。插件不读取凭证，以无 shell 的 `execFile` 调用内部命令 `opencode-event`，stdin 只传白名单字段，经现有 SDK 同连接校验服务身份后再发送凭证。不改宿主 JSON 或项目配置。已有同名文件须严格匹配托管模板才允许操作，实际改写前备份，卸载将自有文件移出可加载范围，保留凭证。支持 `--check`、`--check --json` 和 `--uninstall`，状态按 1 个插件计，`mode: "plugin"`，无托管项时 mode 和 lastDrop 为 null。
- OpenCode 托管模板 v2 在插件内部从已校验的当前目录提取可选的 `projectParent`，供同名项目消歧。只传直接父目录的合法名称，省略盘符、共享根、扩展路径、含点路径段或不合规的提示。内部命令按通用规则复核，拒绝非法字段。不得传完整目录或将共享服务 PID 当作前台窗口。旧 Runtime 拒绝新增字段时只重试一次基础事件。v1 已有插件仍可上报，检查时标为待更新。只对逐字节匹配的 v1、v2 托管模板允许明确操作下的备份升级或移除，保留用户改过的文件。
- 插件仅观察有明确来源的会话事件，按事件的位置与当前加载位置校验归属。即使事件自带位置，也以该事件的 sessionID 经 `ctx.session.get` 校验 ID、父会话与所属位置，不读取消息或历史。跳过子会话、归属不明或位置冲突的事件。订阅 `session.execution.started` → 思考，`session.step.first-token` → 工作，`session.execution.succeeded/failed/interrupted` → 完成 / 失败 / 取消。校验会话标识和时间，按会话去重、合并短时间重复的工作事件，长任务仍可在新工作事件到达时续期，无轮询。限制待发队列和缓存，优先保留终态，按序异步上报已有 `/v1/observations/event`，仅限 127.0.0.1，禁止重定向，单次上报限 1.5 秒。插件卸载或结束时停止订阅并取消未完成的传输。不读日志、对话历史、宿主账号或模型结果，不输出内容，失败时安静降级，不触发待答或额度提示。只支持 2.x 已验证的事件形态。
- Cursor 的宿主标识为 `cursor`。按 [Cursor Hooks 文档](https://cursor.com/docs/agent/hooks) 只在用户选择接入后修改 `~/.cursor/hooks.json`。使用标准 JSON、version 1、独立 `cursor-watchdog` 的 observe 凭证、两组直接命令处理器和 2 秒宿主超时。Windows 通过 PowerShell 安全引用 Node、CLI 和凭证的绝对路径，CLI 内部仍限 1.5 秒，离线静默退出 0，正常输出空 JSON 对象。沿用备份、原位修复、移除、保留他人配置和丢弃诊断；不写项目级或团队配置。
- 仅接收 `postToolUse` → 工作，`stop` 的 completed / aborted / error → 完成 / 取消 / 失败。以合法的 `conversation_id` 为会话 ID。仅从唯一有效的 `workspace_roots` 提取目录定位，多根或无有效路径使用固定名称。不转发对话、工具内容、用户信息或绝对路径，不挂接提交前或决策事件，不改变宿主结果，不声明任务开始、待答和额度支持。
- GitHub Copilot CLI 的宿主标识为 `copilot-cli`，独立使用 `copilot-cli-watchdog` 的 observe 凭证。依据 [GitHub Hooks 参考](https://docs.github.com/en/copilot/reference/hooks-reference)，仅在用户主动选择后写入 `$COPILOT_HOME/hooks/maneki.json`（默认 `~/.copilot/hooks/maneki.json`，覆盖目录须为绝对路径）。使用 version 1、直接处理器数组与 `exec` + `args`，不经过 shell。宿主超时 2 秒，CLI 内部硬超时仍为 1.5 秒。沿用备份、标记、检查、原位更新与移除，保留他人条目及有效的空 hooks 对象，不写项目配置。
- 使用 PascalCase 事件的 `session_id`、`cwd`、`timestamp` 与固定摘要。UserPromptSubmit → 思考，PostToolUse → 工作，Stop → 完成，SessionEnd 的 complete → 完成，error / timeout → 失败，abort / user_exit → 取消并以 `eventKind=session_ended` 保留已知终态。跳过子代理和未识别事件，不接收异步通知，不声明待答或额度支持。无决策或上下文输出，不转发提示词、工具内容、日志和路径。旧版 Runtime 不识别此来源时静默降级，须成套升级。
- Gemini CLI 的宿主标识为 `gemini-cli`，使用独立的 `gemini-cli-watchdog`。按 [Gemini CLI Hook 参考](https://geminicli.com/docs/hooks/reference/) 在用户主目录（可由绝对路径 `GEMINI_CLI_HOME` 指定）下的 `.gemini/settings.json` 安装五项命令 Hook，支持桌面安装、检查、更新和移除。仅处理标准 JSON，不改宿主全局启用开关。宿主端超时 1500 ms，正常返回空 JSON 对象，不返回决策。只传有效会话 ID、目录定位、阶段、固定摘要和观测时间，不转发输入、回答、通知或工具正文。
- `BeforeAgent` → 思考，`Notification` 仅 `ToolPermission` → 等待，`AfterTool` → 工作，`AfterAgent` → 完成。`SessionEnd` 由宿主尽力送达，沿用 Claude 的 `eventKind=session_ended` 与 cancelled，保留已知终态。Gemini CLI 不跨来源合并，不推算额度。旧 Runtime 不识别该宿主时静默降级，须成套升级。
- `maneki hook claude-code`：从 stdin 读取 Claude Code Hook JSON，自动提取 `session_id`、`cwd` 目录名与 `hook_event_name`，映射会话阶段并上报 `/v1/observations/event`；Hook 入口计时最多 1.5 秒，离线或超时静默降级并退出 0。Node 进程启动开销单独测量。
- `maneki hook codex` 读取 Codex 生命周期 Hook 的 stdin（含等待确认），或 `notify` 的回合完成 JSON 参数。生命周期事件使用 `session_id`，旧版 `notify` 优先使用 `thread-id`。缺少标识或原值不符合观察接口的会话 ID 规则时，跳过上报，避免产生无法清除的待答或合并不同会话。Codex 在审批策略为 `never` 时也可能发出 `PermissionRequest`。当事件的 `permission_mode` 为 `bypassPermissions` 时忽略此事件，宿主不会展示确认请求。缺省该字段的旧事件沿用原映射。同步 Hook 会计入宿主耗时，CLI 离线或超时后静默退出 0。
- `maneki report --host <host> --session <id> --project <name> --phase <phase> [--summary <text>]`：通用单次上报命令，供 ZCode 或任意脚本使用。

- `maneki setup <claude-code|codex|gemini-cli|copilot-cli|cursor>` 使用独立 `observe` 凭证配置用户级 Hook。仅修改各宿主的 JSON Hook 配置，变更前备份原文件，重复执行不产生重复条目。`--uninstall` 移除 Maneki 管理的 Hook，保留配置中其他条目及配对凭证。Codex Hook 仍遵循宿主的信任确认。
- `setup <宿主> --check --json` 只读本机配置和诊断，不配对或探测宿主。成功时退出 0（含缺失、部分或旧配置），stdout 仅一个对象：`{ configured, installedEvents, totalEvents, legacyPreToolUse, mode, lastDrop, staleManaged?, postToolEvent? }`。两个计数分别为符合当前托管匹配规则的事件数与应配置数（Codex 7、Claude Code 8、Gemini CLI 5、Copilot CLI 4、Cursor 2）。OpenCode 检出旧路径或旧端口的托管插件，或 Copilot CLI、Cursor 检出路径已变、超时不符或重复的托管命令时，附加 `staleManaged: true`，此类事件不计入已配置数，桌面仍可更新或移除。全部齐备且没有旧版前置匹配器时 `configured` 为 true。OpenCode 的 `mode` 单独表示插件。其他宿主的 `mode` 表示托管 PostToolUse、postToolUse 或 AfterTool 的类型（`command`、`mcp`，缺失为 null）。`lastDrop` 为 null 或 `{ at, reason }`，时间为 UTC ISO 8601，原因为 `input_too_large`、`invalid_input`、`missing_credential` 或 `report_failed`。读取或解析失败时退出非零，无状态对象，仅输出固定错误提示。纯文本 `--check` 沿用原退出码。检查结果不含配置路径、凭证和宿主正文。
- 安装版「设置 → 连接」按宿主显示本机配置与最近丢弃记录。固定 Tauri 命令 `watchdog_status` 和 `uninstall_watchdog` 只接受与 `setup_watchdog` 相同的宿主枚举，分别调用随包 CLI 的只读检查和托管移除。更新或移除由用户点击触发，完成后重新读取。宿主信任与实际上报仍需在宿主内验证。
- Codex 托管配置包含 `UserPromptSubmit`、`PermissionRequest`、`PostToolUse`、`Stop`、`SessionEnd` 与 `Interrupt`，以及仅匹配 `request_user_input` 或 `AskUserQuestion` 的 `PreToolUse`。提问在用户回答前进入等待。普通工具从首次完成时开始上报工作阶段，`PostToolUse` 清除已回答提问与已结束工具的等待。`Stop` 表示本轮成功，`Interrupt` 表示中断。`SessionEnd` 只表示会话关闭，使用 `eventKind=session_ended` 与 `cancelled`，沿用已知完成、失败或取消状态，不能凭关闭事件触发庆祝。重新执行 `setup` 会收窄旧版托管的 `PreToolUse`，保留用户手工配置和匹配规则。
- 支持 Codex `mcp_tool` Hook 和服务器工具隐藏的宿主可显式切换 `maneki setup codex --post-tool-use mcp`。须先在 Codex 注册名为 `maneki-watchdog` 的本机 MCP 服务器，调用 `maneki mcp --codex-hook` 并引用原有 `codex-watchdog` 独立 `observe` 凭证。服务器使用 `omit_tools_from = ["direct", "deferred", "code_mode"]` 隐藏模型工具。桥核对 Codex 0.172.0 请求元数据，要求有效的 `_meta.threadId` 并拒绝含模型工具调用标记的请求。会话归属沿用 Hook 事件的会话 ID，子线程可能与该 ID 不同。桥只暴露工具完成上报，Hook 只传入会话 ID、当前目录和工具名，处理后回复空对象。Codex 同步等待最多 1 秒，Runtime 失败时静默返回。其余事件沿用命令 Hook。重新运行普通 `setup` 保留已有选择，可用 `--post-tool-use command` 恢复默认。两种方式仍需 Codex 的信任确认。MCP 模式为每个已连接的宿主会话保留一个桥进程，初次接入默认使用命令。
- Claude Code 托管的 `PreToolUse` 仅匹配 `AskUserQuestion`。默认在 `PostToolUse` 更新工作阶段，保留同步上报顺序，使下一次等待或结束事件不会被延迟的工具事件覆盖。重新执行 `setup` 会收窄旧版托管配置并保留用户的匹配组。`Notification` 仅在明确的权限提示或输入对话框时上报等待，空闲、无类型和普通通知忽略。StopFailure 上报失败，Claude SessionEnd 以可选的结构化 eventKind=session_ended 配合 cancelled 清除活动状态，已知终态保留。该标记只允许 Codex、Claude Code、Gemini CLI 和 Copilot CLI 关闭事件使用，摘要仅用于展示；旧 Runtime 拒绝扩展字段时退回原格式。Hook 对大输入设置明确上限，超限后静默退出，本机 setup --check 可查看无正文的丢弃原因。
- 支持 [PostToolBatch](https://code.claude.com/docs/en/hooks#posttoolbatch) 的 Claude Code（本机 2.1.341 已观察到该事件）可通过 `maneki setup claude-code --post-tool-use batch` 将托管的 `PostToolUse` 换为无匹配器的 `PostToolBatch`。手动拒绝提问时可能缺少单个工具的成功事件，整批结束、宿主继续推理时再将该会话恢复为工作。只使用原有会话和项目定位、固定摘要，忽略批次正文。两种方式各占一项，仍为 8 项，`mode` 均为 `command`，批次模式的 `--check --json` 另带 `postToolEvent: "PostToolBatch"`。重复或两种并存的托管结束项标记为 `staleManaged`，更新时合并为一项。首次接入默认兼容单工具事件，常规更新保留已选的批次模式，`--post-tool-use command` 切回单工具。更新和移除均保留第三方配置，不主动执行宿主探测版本。
- Windows 安装版随同桌宠交付统一 CLI。通过安装目录内的 `maneki-runtime.exe` 运行 `resources/maneki-cli-bundle.mjs`，复用随包 Node。安装版 `setup` 写入这两个文件的绝对路径，并可替换之前由源码 CLI 写入的托管 Hook。Copilot CLI 始终使用运行 setup 的 Node 绝对路径，其他源码 CLI 配置继续使用原有的 `node` 入口。原目录升级时，宿主配置仍指向相同路径。
- 安装版 CLI 仍有一个公开入口。常用的 `hook` 路径只加载上报所需代码，其他子命令在同一进程内按需加载相邻的 `resources/maneki-cli-commands.mjs`。两份脚本随安装器一起升级和卸载。命令行、凭证、权限和 1.5 秒 Hook 截止时间保持不变。
- Windows 安装版主动执行 `setup codex` 时，运行器、同目录下的 `resources/maneki-cli-bundle.mjs` 与 `clients/codex-watchdog.json` 都使用仅含 ASCII 字母、数字、点、下划线和连字符的规范盘符绝对路径时，可由宿主直接调用运行器。其他受支持的路径沿用系统目录的 `cmd.exe /d /c call`，不从项目或 PATH 查找命令。新格式只识别完整匹配的托管命令，不接管其他路径布局、额外参数或只有标记的命令。
- 升级不重写宿主文件或信任。旧版命令继续可用，检查只读，主动更新可在原位置替换托管项，改变命令后由用户在 Codex 重新审阅。新 CLI 能移除两种命令。若要回退到不认识新格式的版本，先用新 CLI 移除 Codex 接入，回退后按需重新接入。
- **旧命令的归属。** Codex、Claude Code 和 Gemini CLI 的命令 Hook 只管理完整的 Maneki 调用。源码版须为 `node` 加同种引号包裹的绝对入口和凭证路径，识别现有 CLI 入口、历史 `cli.js`、`main.js`、`main.ts` 与 `maneki`，以及使用对应 `clients/<宿主>-watchdog.json` 的自定义入口。Windows 兼容旧版裸 `cmd.exe` 和系统目录命令，校验随包运行器、相邻脚本及对应凭证。Claude Code 的结构化参数也校验同一布局。检查、更新和移除使用同一规则，保留带额外参数、改写前缀、凭证错配的安装版命令和其他仅有相同标记的条目。
- Windows 安装根目录的 `maneki.cmd` 提供手动调用入口，按自身目录找到随包 Node 和 CLI，并原样传递参数与退出码。Hook 和 MCP 配置沿用各自的绝对路径。
- **Windows 桌面入口归属。** dsh 从 `%APPDATA%\com.manekipet.desktop\installation.json` 读取桌面可执行文件的绝对路径。安装器显式调用 `--assistant register` 更新入口，带同目录 `uninstall.exe` 的安装版启动时也可修复登记。无卸载器的预览构建只能在缺少登记时创建，不能抢占已有入口。登记须有完整的 Runtime 及脚本，发布完整文件，不改变已有的 v1 格式或配对。卸载仍只清理自己的登记。
- `maneki pair <name> --preset bot --mcp-config` 可直接输出 stdio 的 `command`、`args`、`env` 配置对象。凭证以 `MANEKI_TOKEN_FILE` 路径引用，输出不含 token。常规 `pair` 的输出结构保持兼容。
- dsh 的连接指引与 Codex 相邻，按实际快照展示收到上报、上报已中断或尚未收到，不替用户安装插件或确认授权。Windows 安装版的「设置 → 连接」提供 Codex、Claude Code、Gemini CLI、GitHub Copilot CLI、Cursor、OpenCode 2 的接入按钮。用户点击后，桌面通过固定的 Tauri 命令以独立参数调用随包 `setup`（包括 `opencode` 插件），复用备份及 `observe` 配对流程。Codex 仍需在宿主内审阅信任。Bot 入口接受用户填写的客户端名称，调用 `pair --preset bot --mcp-config --unique-name` 并复制配置；桌面只获得令牌文件路径。重复复制可复用本 CLI 已验证且权限符合的凭证。新建时，`/v1/pair` 的可选 `uniqueName: true` 会在写入前检查活动客户端，名称冲突时返回 409。常规 CLI 配对及撤销沿用原约定。

- 桌面只在打开或刷新「连接」时调用无参数内部命令 `detect_watchdog_hosts`，按 `codex | claude-code | gemini-cli | copilot-cli | cursor | opencode` 返回 `command`（找到命令文件）、`settings`（仅找到配置文件）或 `unknown`（未确认）。Windows 限定在 PATH 前 64 项的本地绝对目录与约定的用户配置位置，只查固定文件名的元数据，跳过网络盘和重解析路径。不运行宿主、不读文件内容、不返回路径、不持久化。失败或其他平台按未确认处理。线索与托管 Hook 检查分开，不能代表已安装、已授权或已上报，所有宿主均可手动选择。

## 7. 桌面壳、提醒可靠性与模板轻陪伴

- **桌面壳（Tauri v2）**保留透明置顶主窗（300×360，宠物中心在 150,236）、轮廓穿透、托盘、拖动与边界夹取。内置星夜小招 `starlight-neko`、桃桃猴 `momo-monkey`、青团龙 `taro-dragon`。首次使用、已移除的橘子猫 `mikan-cat` 或无法识别的 `maneki.selectedPack` 都显示星夜小招，只有用户主动选择才写偏好。三套角色使用同一份动作包 v1 校验、透明视频与精灵图降级机制，同步头像、气泡和界面配色。
- **Windows 首次启动。** 安装结束页的「Open Maneki」与开始菜单按普通模式启动桌宠，只显示角色，进度、用量和设置等用户主动打开。安装时只登记桌面入口，不接入 Agent。调用方明确传入 `--assistant-view` 时仍在主窗展开进度。
- **宠物快捷菜单。** 主窗右键或 `Shift+F10` 在桌宠头顶与双肩外侧展开「进度、用量、来一句、勿扰、设置」。托盘提供进度、用量、设置的直接入口。进度就是守夜看板，显示谁在等回复、谁还在运行。没有上报时只给一句说明和可选的连接入口，不自动安装 Hook 或显示接入向导。看板和头顶概览沿用快捷键优先顺序，先排序后截取。概览显示前两条在线待答或进行中会话，看板显示至多 20 项并保留完整计数，明确选中的气泡或卡片优先定位原会话、原轮次。保留切回、复制、已看见、忽略和提醒记录。切窗不改变宿主状态。
- **形象与素材版本。** 星夜小招保留星夜手账主题。桃桃猴以朱红发带、桃花刺绣、信包和卷尾配暖色纸笺，青团龙以金角、云纹、渐变长发配青玉色纸笺。三者共享金铃、手绘细节和界面层次。星夜小招 `1.1.0`、桃桃猴与青团龙 `3.1.0` 保留 ID、七种状态及原十六个动作，增加 `walk`（散步）、`run`（小跑）、`skip`（蹦跳）、`scout`（远眺）。设置点播和外部 `play` 只原地播放一次，不授予移动权限。离线合成透明原画和动作层，主视频 384×384，降级精灵图单帧 192×192，320×320 头像与待机首帧同源。发行仅包含 `animals-delivery-v4.json` 批准的三套角色、头像和对应清单。历史素材与许可保留在仓库，旧版角色、原画和制作工具不进入安装包。
- **随音乐起舞（Windows，可选）**：仅在用户开启桌面偏好 `maneki.musicDance` 后，桌面壳通过无参数内部命令 `music_playing` 查询 Windows 系统媒体会话。只判断播放状态及内容类型，明确为正在播放的 Music 才返回 true。无会话、类型未知或视频返回 false，系统接口不可用时返回固定错误并退避。不采集音频、曲名、应用身份或播放历史，不控制媒体，不向 Runtime、Agent 或网络转发。使用已有 windows crate 的 Media_Control 功能，不增设服务或外部权限。
- 仅在桌宠可见、无交互、无气泡、状态已同步且空闲时查询，间隔至少 5 秒，单次只允许一个在途读取。勿扰、系统减少动态效果、会话活动、用户点播、隐藏或关闭时让位，丢弃过期结果。播放时周期性触发主动作 dance 或 paw-tap，可与动作包内的 spin 或 tail-swish 轮换。暂停后停止续播，不分析节拍。无主动作时跳过。
- **单窗交互。** Windows 沿用 300×360 的透明主窗，展开二级菜单不改变原生尺寸、不移动桌宠窗口、不创建独立看板或额外 WebView。角色仍可见。进度、用量和设置共用头顶空间，按需加载较重的设置和操作。设置提供形象与动作、日常、连接和常用开关。`--assistant-view`、等待气泡、全局快捷键和宿主入口保留原有语义，需展开时都定位到主窗内的相应内容。托盘入口用固定目标通知主窗，启动期间只保留最后一次未送达的请求。全局快捷键仅在不能直达会话且仍需展开进度时，由主窗调用无参数的 `activate_pet_menu`，沿用托盘找回桌宠的焦点与穿透恢复行为。正常展开不改变窗口几何，靠边探头时先回到可交互位置。手动拖动松手或甩抛停止时按工作区夹取完整主窗，避免菜单标题和操作越界。
- **返回和关闭。** 返回键和 `Esc` 逐层返回，关闭直接回到桌宠。保留输入、输入法、展开项及键盘焦点的正常行为。收起时中止可取消读取、清空选择和未提交的密钥，已提交的写入允许完成。重新打开后读取已保存状态，旧请求不得切换新页面。主窗独占播放器、配对、事件订阅、提醒和偏好。删除原副窗的创建、定位与跨窗口消息接口，不扩大桌面权限。
- **状态和预览。** 状态预览 3 秒到期、关闭、离开动作页或收到新任务时还原。带 waitingId 的待答受阻时可合并延后，撤回、断线、勿扰时清理。外部 Agent/Bot 通过 Runtime 触发的提醒仍可在桌宠主窗以高优先级气泡展示。
- **本地用量偏好。** 快捷菜单与来源设置使用主窗同一份 `maneki.usageProviderOrder`。只保存所有已知来源各一次的完整序列，读取旧版偏好时忽略未知项、去重并补齐新增平台。不再传递跨窗排序消息。
- **用量恢复。** OpenRouter 周期限额在手动读取后回到阈值以上时，按配置更新时间、固定额度标签、周期和采样时间解除对应的告警去重。仅接受新鲜成功的读取，不触发通知或额外采集，丢弃已收起页面的迟到结果。
- **快捷菜单命中。** 五项快捷操作的图标圆章和文字分别按可见圆角轮廓上报，保留中间和两侧的透明空隙。点击、键盘焦点与无障碍名称仍由原按钮或勿扰标签承载。展开二级菜单时只上报可见菜单本身的圆角区域，未显示的页面、外部空白、圆角外侧保持穿透。
- **会话概览**在收起的 300×360 窗口内复用气泡位置。入口按已同步的工作、思考或等待状态显示，持续忙碌 5 分钟后显示本次连续忙碌时间。点击或键盘激活时复用看板的助手配对流程与快照，取排序前两条在线待答或进行中会话。其余数量包括结束和离线记录。展开时焦点落在收起按钮，前 2.5 秒内的单次失焦暂缓收起。切到会话行后按普通失焦处理，Esc 和主动关闭立即生效。展开期间按观察变更合并刷新，收起后中止在途快照读取，清空会话按钮。显示过的待答仅从本地待播队列移除。从概览或待答气泡返回 Codex 前重读并核对来源、会话、阶段及可用的选择标识，过期、失败或无法直达时回看板。关闭、断线和隐藏使未完成的定位失效。
- **桌宠动作与空闲**借用当前片段的自然结束点。星夜小招、桃桃猴、青团龙连续空闲约 95、70、85 秒后分别尝试伸懒腰、挠耳和张望等动作。指针停在角色上满 650 ms 后可回应一次，冷却 30 秒。当地 23 时至次日 7 时自发动作间隔加倍，偏好打哈欠、揉脸等安静动作。短时间连点最多排队一次，切换形象、真实阶段或隐藏时撤销。空闲动作让位工作、交互、音乐、提醒、隐藏、勿扰和减少动态效果，恢复时重新累计，不补播。待答气泡显示时可招手一次，随后回到等待状态。任务进行或待答时轻点桌宠打开守夜看板，外部点播不能盖住任务状态。系统减少动态效果时，状态动画只展示静帧，保留用户主动点播和待答入口。
- **按距离读取轮廓。** 原生 `maneki://pointer-region` 在现有布尔状态上增加可选的 `nearPet`，以角色外框向四周各扩 192 个逻辑像素作为预读范围。只传范围内外，不传坐标。首次加载、缺少有效外框、命中图已过期或原生定位失败时省略该标记，前端继续采样，原生不保留光标位置。Windows 命中线程请求最多等待 12 ms，实际调度受系统时钟精度影响。收到新图时唤醒线程，避免等待下一个轮询周期。该范围不参与实际命中、不触发悬停或暂停游走。确认远离且未按下时清空角色轮廓和帧缓存，暂停像素读取，仍按原有格式更新可见控件、按压状态和两秒有效期。重新靠近、按下或从隐藏恢复时立即按实际画面取样。收不到新范围状态、原生位置不可用或旧版事件缺字段时恢复每 80 ms 检查。手动穿透和过期降级优先。
- **游走素材复用。** 只在角色当前动作包内复用完成校验的空闲、自动散步、小跑、蹦跳与远眺视频。按需读取，不预下载。以清单声明且实测一致的文件字节计，至多 5 项、合计 2 MiB，先淘汰最久未用项。单项超过缓存预算、其他动作、任务状态与精灵图只保留当前素材，仍遵守原文件和像素上限。切换目标时取消未完成的旧读取，换装、隐藏、播放失败和退出释放相应资源。缓存之外再次加载必须重新验证长度和内容哈希。
- **切换视频。** 只播放当前片段，不预解码后续动作。前后文件各不超过 1 MiB、已显示的旧帧宽高各不超过 384 像素时，可留下暂停的上一帧，在第二个视频元素中按需启动新片段。最多复用两个元素，画面里只放一个。新片段通过校验并开始播放后才替换，随即卸载旧元素的媒体源。换装时立即清空旧包缓存，过渡画面不用于后续播放。新目标抢占、启动超时或失败时卸载未显示的片段，过期回调不能替换当前画面。隐藏、回退到占位图或退出时卸载所有视频。较大素材与精灵图切换仍先释放旧视频，需要保留画面时只复制最长边不超过 384 像素的一帧。
- **轮廓缓存。** 一个原生窗口只需当前视频源和朝向的轮廓。前端按 128×128 一位透明度图缓存至多 128 帧，位图字节合计至多 256 KiB。发送时仍转换成原生接口接收的 2,048 项字节数组。像素、按压状态、角色外框或控件变化立即更新，内容完全相同时每秒续约。每次最多有一个在途请求和一份待发的最新图。
- **空闲开销**沿用一个播放器和既有轮廓采样。静止画面可复用轮廓，控件和原生有效期独立更新。页面隐藏或确认原生窗口不可见时暂停采样，确认恢复后立即重算。Windows 在命中线程读取光标，只向前端传递所在区域。窗口移动、尺寸或缩放变化时重读窗口几何，最长 250 ms 复核一次。看板收起时同步清空会话与已配对客户端的展示节点。桌面端在助手凭证已具备 `desktop` 与 `express` 权限时，将事件流收敛为单条本机 WebSocket 连接，避免同页维护重复长连接。Runtime 在没有在线观察租约时停止会话过期检查。同一快照来源恢复原序号和时间的待答时只恢复展示，新等待仍可招手。
- **连接页**按需读取各宿主的托管配置，最多同时运行两个状态检查。返回其他页或收起面板后，跳过未启动的检查并丢弃迟到的结果。已提交的接入或移除继续执行，再次进入时重新读取。
- **资源管理**：启动时校验动作包及清单的完整结构、路径与资源预算。实际播放时只取所需素材，按清单限制字节数，核对长度与 SHA-256 后用同一份数据解码；视频核对尺寸和时长，精灵图先核对像素预算再检查解码尺寸。失败按来源顺序降级，耗尽则显示安全占位，不影响会话通知。发布及测试仍对全部素材做完整校验。桌宠隐藏时停止播放并释放媒体资源，恢复时只显示最新状态，不重放错过的动作。并发唤醒复用正在启动的 Runtime，不重复启动后台或绕过身份校验。
- **结果反馈**：仅 Runtime 内部的 `expression.say` 可带 `reason: "session_completed"` 或 `"session_failed"`，不开放给外部表达请求。成功时鼓掌或轻跳，明确失败时歪头或张望，取消和会话关闭不触发。只展示固定来源名与同批结果数量，不展示项目路径、报错或会话正文。首次快照及离线恢复不补播，成功与失败共用 15 秒冷却和 4 秒气泡，同批失败优先。仅在气泡显示成功且桌宠可见、已同步、空闲、无交互、未开启减少动态效果时播放一次动作。工作、待答、系统提醒优先，不增加通知或状态租约。
- **Runtime 数据库初始化。** 沿用 SQLite v6 和现有备份路径。启动持有单实例锁，先确保版本表存在，再读取版本。拒绝高于 v6 的数据库。需要建表或升级时，文件库先备份到同目录的 `runtime.db.bak-<原版本>`，内存库不写文件。所有待执行的建表、变更和版本记录在一个事务里提交。任何一步失败都终止启动并保留事务前的状态，首次初始化失败允许留下空版本表。排除故障后可重试。对已有的异常表不自动删除或推断版本。
- **提醒调度与持久化**：保留 SQLite 单文件存储、单次提醒、每日/工作日/指定星期重复提醒、乐观锁 `version` 改期、幂等 `requestId`、每本地日单次认领防重投、勿扰延后与 Windows 原生通知投递。
- **单次提醒容量。** `pending` 与 `sending` 合计最多 200 项，创建和失败重试均在事务中检查。历史受理、失败和取消记录不占活动名额。按 ID 查找、待办关联、到期扫描、恢复与幂等回执独立于展示范围，不删除历史或变更已配对客户端的权限。
- **提醒记录。** 桌面快照返回全部活动单次提醒和至多 200 条历史，优先完整保留最近一次单次投递的受理或失败项，其余按原定时间从近到远取。投递结算时在同一事务的 `assistant.lastReminderBatch` 键保存本批 ID 数组，不另存正文。最新批次的历史行可带 `latestDelivery: true`，兼容没有此键的旧库。系统通知最多列四项，更多时指向「进度 → 提醒记录」。记录默认折叠，展开才展示逐条纯文本、原定时间与状态。失败可通过已有带版本校验的 `reminder.retry` 手动重试。不恢复个人待办和提醒编辑表单。周期提醒沿用各自调度与投递规则。
- **模板轻陪伴**：沿用 [ADR-0006](./adr/0006-template-first-companionship.md) 的原创模板、独立持久预算、暂停两小时/关闭、“来一句”及勿扰让位；按本地日期、时段和最近主题轮换台词，同日与最近 24 小时已用内容继续去重。自动碎碎念仅在已同步且空闲时展示，进入工作或等待即让位，可复用已有伸懒腰或招手动作。用户主动「来一句」独立于自动展示门槛，系统提醒与等待输入事件优先级始终高于闲聊碎碎念。
- **角色台词**沿用轻陪伴协议 v1。仅在 `/companion/status` 返回 `characterTemplates: true` 时，桌面在展示租约申请和续期的 `state` 中发送可选 `character`，支持 `cat`、`monkey`、`dragon`。收到 `starlightTemplates: true` 时也可发送 `starlight`，旧版 Runtime 以猫形象兼容。未协商时沿用原请求，未指定角色时 Runtime 使用原橘子猫模板。角色参与租约幂等校验，不增加权限或持久化配置。
- Runtime 按该展示端的角色选择自动与手动台词，请求指定角色时在候选中回传 `character`。四套模板各有独立 ID，按实际台词计算去重摘要，共用原有打扰预算与冷却。切换角色时仅撤下原角色的轻陪伴气泡，过期候选不得显示。提醒、待答、用量和外部消息不随角色切换撤下。

- **登录启动**：Windows 桌面在设置中显式开启后，登记当前安装路径的 HKCU Run 项，默认关闭。关闭开关和卸载只清理该安装拥有的登记。

### Windows 会话分组与桌面游走

- 守夜看板默认按待回应、进行中、其余在线和离线分组，允许切换到按宿主分组。标题数字统计该组在当前列表里的可见条目，总数和截断提示仍按完整快照。会话定位优先展开匹配项，保留来源、父目录、短 ID 消歧和操作前的二次核对。不把离线或结束会话列为可直达目标。
- Windows 桌宠新增主窗本地偏好 `maneki.desktopMotion`。未设置、未知值或 `off` 沿用手动拖动。可选 `roam`（自由漫游）、`bounce`（松手下落、碰壁反弹）、`patrol`（沿当前显示器工作区下缘短距离往返）、`peek`（靠边探头）或 `perch`（落在当前前台窗口上缘）。没有可用窗口时落在工作区下缘。只有用户明确选择才自动移动，形象与日常菜单共用主窗的移动偏好，切换后同步显示。关闭、靠近或从托盘找回时可从边缘回到可交互位置。
- **自由漫游。** 主窗只在空闲时分段选择当前显示器工作区内的新落点，兼顾水平和纵向移动，按距离与上一段步态交替散步、小跑和休息。抵达后可蹦跳、远眺或安静停留。手动拖动后先原地停留，鼠标靠近时让路。自由漫游不会被停放的鼠标长时间拦住。原生命中线程在预读范围内仅临时保留上次光标位置和变动时刻，使用既有采样判定连续静止 8 秒，离开范围或定位失败时清空。`pointer-region` 只增加 `stationary` 布尔值，缺失时保留原悬停保护。静止只解除自由漫游的悬停暂停，鼠标重新移动到角色上立即暂停。其他模式、真实轮廓、点击、拖动和菜单交互不变。可用空间不足时保持静止。沿用原有场景与移动命令，不存储路径，不增加输入采集。
- **步态与位置同步。** 自由漫游和任务栏水平巡逻等对应步态的首帧可用再移动。只有自动行进时循环步态，向左时画面与轮廓同时镜像。高刷新率下合并相隔不足 9 ms 的步态位置更新，从上次推进时刻累计时间，保持抵达位置和步速。中断检查仍逐帧生效，手动拖动、甩抛和其他物理运动不合并。结束或中断即停止步态，释放给当前状态或新动作。素材均不可用、窗口拒绝移动、帧间隔异常时放弃该段，下次重新读取场景，不追赶旧目标。
- 仅主窗可调用原生命令 `desktop_scene` 和 `move_pet`。前者返回自身矩形、显示器工作区、缩放、全屏状态、可选的同屏前台窗口外框和 Windows 最近输入的空闲秒数。不取标题、应用名、键击或光标轨迹。后者只接受物理像素目标和受限移动模式，只对调用者自身用 `SetWindowPos`，不改变 Z 序、不激活窗口。工作区夹取时按桌宠脚底和真实可见部分处理，保留探头的可点击区域。手动拖动、自动运动串行写入，迟到的场景读取不能覆盖新的拖动。
- `desktop_scene({ readIdle })` 返回 `{ window, workArea, scale, fullscreen, foreground, idleSeconds, leftEdge, rightEdge }`。矩形按物理像素 `{ x, y, width, height }` 表示。仅开启久坐提醒时请求空闲时长，否则为 null。左右外缘排除同高度相邻屏幕，避免探头时停在两个屏幕之间。`move_pet({ x, y, mode })` 限 `travel`（常规）、`peek`（边缘）和 `recover`（回到可交互区），返回本次移动是否被接受。无权控制其他窗口。
- 全屏、勿扰、系统减少动态效果、桌宠隐藏、未同步、工作、待答、用户交互和面板打开均暂停主动移动。仅在开启相关能力时低频读取场景，运动期间按帧推进，限制最长步长，不重播休眠期间的轨迹。非 Windows 不暴露自动游走和输入检测开关。

### 日常陪伴与天气

- 沿用安装时的逐客户端鉴权，以下路径只允许 `desktop` 或 `admin`。不向 Hook、Bot、普通观察或只读简报授权开放。旧版 Runtime 不支持时禁用新增选项，保留守夜和原有的轻陪伴。详见 [ADR-0008](adr/0008-opt-in-weather.md)。
- `GET /v1/assistant/routine` 仅返回本地配置与缓存。配置为 `{ version, frequency, hourly, breakMinutes, place, morning }`，另有可空的 `forecast`。使用当前 SQLite 的独立键 `routine.v1`，无需迁移，不修改旧偏好格式。初始版本 0。写入用 `PUT /v1/assistant/routine`，携带当前版本和至少一个修改项。未知字段与非法值拒绝，冲突返回 409。保存后只通过 `assistant.changed` 广播本机配置变化提示（`routine: true`），城市和预报不上事件流。切回旧版本时忽略新增键。
- `frequency` 为 `often`（默认，最短 2 小时）、`normal`（4 小时）或 `quiet`（8 小时）。只延长自动台词间隔，沿用首次暖机、每日与滚动 24 小时各最多四次、暂停和勿扰规则。运行中改变频次不重置预算，手动点播不受影响。
- `hourly` 为布尔值，默认关闭。`breakMinutes` 为 0（默认关闭）、30、45、60 或 90。主窗按本地时间取整点，仅在当分钟提示一次。久坐依据持续在线且有输入的时间估算，长时间无输入、隐藏和休眠后重新计时。整点、休息和天气晨报仅为短暂气泡，服从勿扰、全屏和任务优先级，不写提醒、不发通知、不追补。晨报仅在已选城市并开启 `morning` 后，于设备本地 7–10 时首次空闲时尝试，当地日最多展示一次。
- 去重只在主窗本地存储 `maneki.lastHour`（本地日期加小时）与 `maneki.lastMorning`（本地日期），不存城市、气温或输入历史。久坐计时仅在内存中，连续五分钟无输入即清零。
- 天气默认关闭，`place` 为 null，`morning` 为 false。`POST /v1/assistant/weather/search` 只接收 `{ name }`，由用户主动搜索，返回最多五项 `{ id, name, region, country }`。启用或切换城市时 PUT 只传 `placeId`，必须出自该客户端近十分钟搜索结果。保存经过校验的名称与约两位小数的城市中心坐标，响应不返回坐标。设 `placeId: null` 会关闭天气和晨报、清空预报并取消在途请求。
- `POST /v1/assistant/weather/refresh` 只接收配置 `{ version }`。按已选城市读取单日气温范围、天气代码与最高降水概率，返回更新后的日常配置与预报，`forecast` 字段为 `{ date, updatedAt, low, high, code, precipitation }`，日期为城市当地 `YYYY-MM-DD`，更新时间为 UTC 毫秒，气温单位为摄氏度，降水概率为百分数或 null。每城市一小时内复用同一份有效预报，并发合并，失败退避，换城或关闭后即使请求迟到也不能回填。断网时保留同一城市当天的上次读数并标注时间，旧预报不用于晨报。HTTP 请求仅由 Runtime 访问固定 HTTPS 端点，不允许自定义地址或跳转。

### Windows 原生渲染验证（0.2.0-alpha.9）

- **边界。** `apps/desktop/native` 是独立构建的 Windows x64 预览窗口。安装版、注册信息、开机启动和现有 Tauri 入口保持原样。预览复用日用版的本机 Node Runtime，不启动第二个服务，不修改配对或宿主配置。关闭预览只退出窗口。没有 Runtime 或助手授权时仍可播放、拖动和漫游，用量标明不可用。托盘、完整设置、会话回跳、主动气泡与提醒等仍由日用版承担，验证通过前不替换默认壳。
- **素材。** 只用 `animals-delivery-v4.json` 批准并通过动作包 v1 校验的三个角色。构建期对已验哈希的 WebM 字节用 libvpx 解码 VP9 及透明通道，按原顺序保留 384×384、30 fps 的全部画面，生成仅供预览读取的无损 PNG 图集。内嵌索引固定角色、动作、帧数、字节长度与 SHA-256。运行时拒绝任意路径及外部动作包，先限长、验哈希和尺寸，再用 Windows WIC 解码同一份字节。资源读取在后台完成，切换前保留上一个有效画面，迟到的结果不能抢回播放权。只保留有界的预乘透明帧数据和显示缓冲，播放时不启动 FFmpeg，不引入浏览器。
- **窗口。** 每显示器 DPI 感知，按 224 逻辑像素显示角色。Win32 分层窗口逐像素合成，透明空白和低于原命中阈值的边缘穿透，朝向与轮廓同步。按单调时间选择源帧，移动和动画分开调度，间隔异常不补播。支持轻点、捕获拖动、右键快捷菜单、角色切换和用户主动打开的自由漫游。遵守工作区边界，拖动、菜单和指针靠近时暂停自动移动。临时原生菜单贴近角色，不创建 WebView 或常驻设置窗。
- **用量。** 仅打开速览和手动刷新时按需运行固定的短时读取程序。复用 SDK 的同连接身份验证和已存在的 `assistant-client`，固定回环地址与路径白名单。只读已有的用量、平台配置摘要和必要的 Claude 上报状态，仅允许请求已有来源的额度刷新。各来源独立返回展示字段，不向预览转交令牌、用户配置或客户端列表，不记录额度正文。超时或收起即结束读取，过期结果不能覆盖新菜单。最低余量、轮换、旧读数和无可比比例遵守第 8 节。
- **验收。** 日用版与预览同机、同角色、同尺寸，分别统计桌面窗口、所有子进程与同一份 Runtime 的私有内存和 CPU，计入打开菜单时的短时进程。预览空闲整树目标低于 100 MiB、常驻 WebView2 为零。对照屏幕实际画面变化、帧间隔和源帧，区分调度、提交与实际可见帧。资源消耗、画面质量和交互分别验收，短测不代替 24 小时验收。

### Windows 原生日用版（0.2.0-alpha.10）

以下约定取代 Windows 预览的只读与临时窗口限制，以及旧版的 WebView 布局和视频缓存细节。保留本节其余用户行为、预算和权限。旧版仍可从原提交重建。

- **窗口与入口。** 沿用安装 ID、`maneki-desktop.exe`、单实例、托盘、快捷键、启动项、管理命令和 NSIS 升级检查。Tauri 仅承担系统集成，不创建常驻 WebView。Win32 独占一个分层角色窗口，用贴近角色的临时原生菜单、气泡和标准按钮或输入框显示内容。角色按 224 逻辑像素、当前屏幕 DPI 呈现。菜单按工作区定位，超长列表分页。右键和 Shift+F10 展开进度、用量、来一句、勿扰、设置。Esc 逐级返回，失焦关闭，输入时保留焦点，离开页面清除未提交密钥。托盘可恢复穿透、置顶和显示。关闭窗口不停止提醒。退出助理仍需明确确认。
- **素材与发行。** 构建时从通过原哈希和清单校验的 WebM 中提取逐帧彩色、透明度两条 VP9 码流，不重新编码。每段按原顺序存放每帧的两个长度（小端 u32）和两段原始数据，内嵌索引固定角色、动作、帧数、字节长度和 SHA-256。仅打开本安装白名单中的本地普通文件，拒绝重解析点、超限、截断、余字节和摘要不符。静态链接固定版本 libvpx 1.17.0，包含其 LICENSE、x86inc 许可及 PATENTS。后台逐帧检查 384×384、8 位 4:2:0 及透明度，沿用预乘、缩放、镜像和透明命中规则。保留 alpha.9 无损图集构建作为对照与回退；日用包只交付一套动画。保留动作包许可及既有离线授权素材。
- **原生显示与后台。** 桌面通过继承的标准输入输出管道与随包固定入口交换有界 UTF-8 JSON 行，单行最多 256 KiB。只处理已知的页面、交互、状态、定时和系统操作，页面回调绑定当前页面版本与可见控件。外部文本只作纯文本，拒绝任意程序、路径、URL 和命令。涉及系统的写操作须由明确的用户操作触发。只在进程内持有未提交的输入，不把用户输入、凭证、会话和额度正文写入日志。
- **快捷菜单布局。** 原生 `page` 消息的可选布尔字段 `quick` 缺省为 `false`。仅当首页显式指定 `quick: true`、恰有五行、无返回按钮和输入框时使用快捷菜单布局。标题或会话文本不参与布局选择。
- **待答与分页。** 气泡正文定位该条会话，底部可查看概览与其他待答数。进度页自动更新时尽量保留当前页。原生窗口仅在成功布局后回报当前版本、起始行和可见行数。只撤下这些行对应的本地排队提醒，不自动标记会话已看见，也不把未翻到的行当作已展示。
- **生命周期与权限。** 新启动的共享 Node Runtime 可在同一进程中托管桌面客户端，已运行时只连接现有服务。关闭窗口释放客户端、取消读取和计时器，不关闭共享服务。已提交的写入允许完成。客户端仍须走本机固定回环、同连接身份校验、既有 desktop / assistant 客户端及单条 WS 一次性票据订阅。仅在用户操作时建立新的助手配对，启动只复用已有授权。凭证、root 与 WebSocket 票据均不传给绘图层。SDK 的同连接传输允许本机客户端按现有 HTTP 契约发出 PUT 和 DELETE，不新增对外路由或权限。
- **偏好。** 持久化仅包含原有显示偏好、位置、游走、用量来源排序、告急开关和去重数据等白名单项。按用户保存在应用数据目录的独立版本化 JSON 中，限制大小并原子替换。保留原 WebView 数据和 Runtime 数据库，不迁移密钥或修改宿主配置。首次升级只读导入已有的有效本地偏好，未能导入时保留原数据并提供手动选择。原安装包和升级前备份用于回退。
- **用量。** 沿用第 8 节的最低余量、窗口切换、来源管理、配置与旧读数规则。优先复用现有客户端和读取结果，重叠请求合并，避免同一时刻启动多个高占用宿主 CLI。宿主进程调优仅针对本次只读查询，不修改用户全局环境或登录信息。区分待机、读缓存与强制刷新的进程树峰值，退出或隐藏页面后不再启动排队的读取。
- **Antigravity 查询进程。** Windows 优先使用 `agy --no-server usage --json`。仅在不支持该选项时回退到常规命令，沿用同一次读取的 12 秒期限。查询子进程默认使用 [CLI 的更新检查开关](https://antigravity.google/docs/cli/troubleshooting/) `AGY_CLI_DISABLE_AUTO_UPDATE=true`，避免只读查询顺带启动更新任务。保留用户已经设置的环境值，不改系统环境、终端启动文件、更新记录或锁。用户正常打开宿主时的更新行为保持不变。
- **并行试用。** 已打包的同一份 Windows 程序可用 `--native-trial` 独立启动，固定回环端口 18110，产品 ID 与数据目录后缀 `.trial`，独立单实例、配对和数据库。沿用正式鉴权和全部渲染逻辑。试用实例跳过安装登记、全局快捷键和旧版导入，禁止修改开机启动或宿主配置。日用实例仍用 18100，保持现有入口。
- **替换条件。** 用已打包的 Windows 候选版本隔离验证干净启动、功能、原位升级、回退和退出。连续实测 24 小时，核对版本、进程存活、采样覆盖、私有内存趋势和关键功能。不中途切换二进制、拼接样本或用旧版本时长抵扣。目标为空闲全树低于 100 MiB、Runtime 不超过 75 MiB、无常驻 WebView2，首尾同场景稳定段全树私有内存中位数增长不超过 10 MiB。发生异常退出、采样不完整、功能回归或超预算时先排查，保留日用版。

## 8. Agent 订阅额度

- Windows 桌宠的快捷菜单和托盘提供「用量」，支持多平台并列展示，一个来源慢、过期或失败不阻塞另一个。单来源告急提醒直达相应来源，多来源合并提醒打开速览。支持两类官方受控来源：
  - **本机 CLI / 宿主官方通道（免填密钥）**：`codex`（Codex CLI App Server）、`claude-code`（终端 `statusLine` 推送）、`antigravity`（Google Antigravity CLI `agy usage --json`，旧版回退 `agy -p /usage --output-format json`）。
  - **用户显式配置 API 密钥的官方平台（默认关闭、无密钥不联网）**：`kimi-code`（Kimi Code 会员额度）、`glm`（智谱 GLM / Z.ai Coding Plan 额度）、`deepseek`（DeepSeek 开放平台余额）、`openrouter`（OpenRouter 密钥额度与日/月消费）。
- 仅有 `desktop` 权限的客户端可以调用 `GET /v1/usage/providers` 读取配置摘要（仅返回是否已配置、区域与目标额度，绝不返回明文密钥）、`GET /v1/usage/:provider` 读取内存缓存、`POST /v1/usage/:provider/refresh` 请求刷新（`codex`、`antigravity` 及四个 API 平台），以及对 API 平台调用 `PUT/DELETE /v1/usage/:provider/config` 保存或清除配置。响应统一带 `Cache-Control: no-store`，结构包含 `status`（`idle | ready | unavailable`）、可选 `reason`（`not_installed | auth_required | not_configured | invalid_key | rate_limited | network_error`）、可选 `plan` / `sourceTag` 与 `snapshot`（`null` 或 `{ observedAt, windows }`）。窗口为 `{ durationMinutes, usedPercent, resetsAt, label?, valueText?, detail? }`，时间戳统一为 UTC 毫秒，缺失的时长或重置时间为 `null`。查询失败可返回上次快照，界面标示为旧数据；已过重置时间的窗口也视为旧数据。
- **Codex**：Runtime 短时调用本机 Codex CLI 的 App Server `account/rateLimits/read`，采用响应中的 Codex 主额度窗口及其可识别的 `planType`，只通过现有可选 `plan` 字段返回套餐名。不把其他池的套餐或旧账号的套餐拼到新读数上。由 CLI 管理登录。Maneki 不读取账号凭证文件、不向桌面传账号身份，额度快照只保存在内存中。采集有超时、并发合并和最短 30 秒刷新间隔。字段缺失或未登录时显示暂无数据。
- **Antigravity**：Runtime 按 PATH 与默认安装目录（Windows `%LOCALAPPDATA%\agy\bin\agy.exe`、POSIX `~/.local/bin/agy`）定位官方 `agy` 可执行文件，以关闭标准输入、隐藏控制台窗口、12 秒超时和 256 KiB 输出上限的方式调用 `agy usage --json`（旧版回退 `agy -p /usage --output-format json`）。不探测未公开本地端口，不读取应用凭证库。若输出包含 OAuth 登录提示，立即终止子进程并返回 `reason: "auth_required"`，提示用户在终端运行 `agy login`。解析各模型组/周期桶（如 Gemini 与第三方模型的 5 小时/每周窗口），保留池标签 `label`、剩余比例换算的 `usedPercent` 与重置时间（Unix 纪元 `<= 0` 视作尚未起算的 `resetsAt: null`）。周期优先使用明确的分钟数，其次识别周期字段、桶标识或标签内的独立周期标记，包括 `-weekly`、`_monthly` 和「5 小时」。分别解析各字段，不能拼接不同字段或截取小数的尾部来补全周期。无法判定时保留未知。即使时长未知，也按来源给出的周期字段区分同一桶内不同窗口，原始字段不额外写入展示名。按来源提供的组和桶标识区分不同读数，不能按缩短后的展示名去重。相同的池名和周期从第二项起在池名后加序号，额外标识不写入显示名。具备并发合并与最短 30 秒刷新间隔。快捷菜单主行已显示周期时，副行只去掉与该窗口时长完全匹配的标准周期后缀，保留模型池和重置时间。Runtime、详情、提醒与无障碍名称仍使用完整标签。
- **官方 API 密钥平台（`kimi-code` / `glm` / `deepseek` / `openrouter`）**：仅在用户通过桌面设置显式保存密钥后才允许联网查询；密钥与区域/目标余额配置以私有权限（`0o600`）原子写入 Runtime 配置目录 `usage-providers.json`，绝不向前端、日志、事件流或 `/v1/briefing` 暴露原文，更新非密钥参数时保留既有密钥，删除配置立即清除密钥与内存快照。Runtime 仅访问固定官方 HTTPS 端点（`kimi-code`：`api.kimi.com` / `api.kimi.ai`；`glm`：`open.bigmodel.cn` / `api.z.ai`；`deepseek`：`api.deepseek.com`；`openrouter`：`openrouter.ai`），禁止自定义地址、禁止 HTTP 重定向（`redirect: "error"`）、响应上限 64 KiB、8 秒超时、并发合并与最短 30 秒刷新间隔。
- **配置提交与刷新隔离。** 保存和删除先写独占临时文件，替换成功才更新内存、撤销旧刷新并重置该来源缓存。写入失败返回 `503 usage_config_write_failed`，尽力清除本次临时文件，不改变原配置或缓存，不回显路径或密钥。新配置不复用旧请求，迟到的成功与失败均不得写回。API 读数可附带 `configUpdatedAt`（与配置摘要中的更新时间一致）以区分配置，DeepSeek 另带 `balanceTargetConfigured` 表示是否设定目标余额。菜单收起后已提交的配置写入继续完成；隐藏清除未提交密钥、丢弃失效读取，不启动后续联网刷新。
- **单次刷新时限。** 同一 API 刷新的区域回退共用 8 秒，失败响应主动取消正文。Antigravity 两种 CLI 调用合计最多 12 秒，超时不采用部分输出。桌面等待该刷新 15 秒，其余用量请求维持 10 秒。
- 「用量告急时提醒」默认关闭，在用量卡片中按来源独立开启。桌宠可见、Runtime 已连接并同步当前状态、勿扰关闭且没有待答或桌宠交互时，桌面使用既有刷新接口低频检查（拉取型来源最多每 10 分钟，Claude Code 缓存每 30 秒）。连接后的状态同步失败会退避重试，断线或对应的新事件会使旧请求失效。手动刷新独立可用，后台检查不会连接新的账号或创建桌面配对。
- **未知重置时间。** OpenRouter 日、周、月限额有周期而无重置时刻时，同一配置、标签和周期在连续低余量期间只提示一次，跨重启保留。新鲜成功读数恢复到 10% 以上后再跌至阈值才重新提示，不推测自然日边界。没有周期的余额仍按 12 小时冷却；DeepSeek 未设目标时 100 仅作进度环刻度，不据此主动提示。去重最多保存最近 16 条，不记录密钥、余额正文或账户身份。
- **读数与配置一致性。** 手动刷新和后台轮询都可确认恢复，按 API 原始比例判断阈值，显示时才舍入。规范化后的密钥、区域与目标余额均未改变时保留配置更新时间、缓存、在途请求和去重状态。总览加载和手动刷新重叠时，只按最新配置结果决定卡片可见性。
- 仅对两分钟内成功观测、尚未重置且剩余不超过 10% 的窗口（或配置了目标余额且余额剩余不超过 10% 的平台）显示短气泡。气泡可打开用量卡片，系统提醒、待答和用户操作优先。同一窗口只提醒一次，桌面本地按窗口标识与重置时间保存已提示记录，过期记录可丢弃。刷新失败、隐藏桌宠或开启勿扰时不主动展示。
- 告急提示以宿主和窗口分别去重。同次读取中多个未提示窗口合为一条，多个来源在短时间内同时告急时共用气泡，点击进入用量总览。只有一个来源时直达该来源。不得为合并增加采集次数或长时间等待另一个来源。气泡实际显示成功后才计入去重；展示期间不得超出最近重置时间、读数新鲜度或默认展示时长。新等待、提醒、勿扰和用户操作优先，自动碎碎念应在额度气泡展示时让位，主动「来一句」仍为用户交互。
- **Claude Code** 通过用户明确接入的终端 `statusLine` 提供 `rate_limits.five_hour` 和 `rate_limits.seven_day`。不读登录凭证、会话日志或 API 网关账单。短时 CLI `maneki claude-usage` 从 stdin 提取窗口时长、已用比例与重置时间，其他字段留在宿主。`POST /v1/usage/claude-code/report` 仅允许已配对的 `claude-code-usage` 客户端以 `observe` 权限提交 `{ windows }`。撤销上报客户端时清除它留下的快照。窗口字段与 Codex 一致，只接受 300 和 10080 分钟的独立窗口。
- `GET /v1/usage/claude-code` 仅供 `desktop` 权限读取。沿用统一响应格式，Runtime 在内存中保存最新有效样本，由 Runtime 记录接收时间。无窗口时继续等待宿主上报。打开用量页和手动刷新只读取缓存。Claude 提醒启用后，每 30 秒最多轮询一次本机缓存，沿用可见性、勿扰、待答优先、10% 阈值和新鲜度判断。各来源独立选择是否提醒，按来源隔离去重。
- `maneki setup-claude-usage` 独立于会话 Hook 安装。配置支持显式启用、拆除以及输出用于已有状态栏的上报命令。安装保留其他设置并备份原文件，已有状态栏默认保留，用户可显式选择合并。Claude CLI 未提供订阅窗口、终端未运行或快照过期时，用量页保留相应的暂无数据或旧读数提示。
- 桌面在 Claude 额度为空时按需读取已有 `GET /v1/clients`，区分未授权、额度上报授权已撤销和已配对待上报。授权状态不能证明终端已安装状态栏。手动查看可复制接入命令，后台检查不读取客户端清单。窗口重置后、读数超过 5 分钟或刷新失败时不显示当前告急标记。
- **用量速览。** 用户主动打开用量时先展示缓存，按需更新缺失或过期的读数。手动刷新沿用同一来源限频和超时规则。只读取三个本机来源与用户已配置的平台，Claude Code 仅读取状态栏缓存。收起时取消在途页面读取，不引入新的常驻轮询或隐式授权。速览仅复用已有助手凭证，首次缺失时提供明确的本机配对按钮，点击后才创建已有作用域的助手凭证，不替用户安装任何 Agent 接入或第三方授权。菜单保持展开时，即使读数已变旧，也按下一次有效重置时间在本地重算可选窗口和余量，不额外请求。窗口在采集后重置时，下一次打开补读来源，采集时已经失效的分项不反复触发刷新。无数据时给出简短状态和可选的处理入口。
- **读数语义。** 每个来源展示已知套餐与窗口。优先展示有效可比较窗口中剩余百分比最低的一项，点击该行在本来源的实际周期或模型池间轮换，区分 5 小时、周、月等周期、重置时间和旧数据。仅有余额而未设目标、消费统计或无上限时保留数值语义，不能展示虚构的订阅、周期、告急或百分比。会员等级、账号状态和未提供的窗口均不可从其他来源、额度数值或 Antigravity 模型名推断。排序、告警、补充授权说明、来源配置和详情都在主窗内操作。

## 9. 性能与安全预算

- **内存预算**：
  - 安全硬红线：Windows 空闲全相关进程树私有内存 ≤ 300 MiB（其中 Runtime ≤ 75 MiB）。
  - **v3 纯 Rust 工程目标**：Windows 空闲全相关进程树私有内存 **≤ 30 MiB**（其中 Runtime **≤ 12 MiB**），常驻 WebView2 为 **0 MiB**，24 小时驻留首尾同场景稳定段中位数增长 ≤ 5 MiB。
  - **开窗测量口径**：只在隔离试用主窗标记内置角色、物理边长、粗粒度场景（空闲动画、临时动作、浮层、其他）和成功提交源帧的循环计数（模 4096，片头未加载完时的末帧占位不计）。桌宠不写测量文件，不含窗口内容、宿主、会话和凭证。采样器校验试用目录、端口及进程，报告全部样本的峰值，单列空闲数据和相邻同场景空闲采样间的平均提交帧率。比较第 15 至 45 分钟和最后 30 分钟同角色、同边长的空闲段，两段内空闲采样均须过半。丢失窗口、退回静态占位、空闲帧计数停滞或缺少可比空闲样本不能视为通过。
- 桌宠每 5 秒**续约**时可复用固定读查询的 SQLite 预编译语句（Rust `rusqlite::Connection::prepare_cached`）与显式时区解析。语句归各自数据库连接所有，每次重新绑定并执行。权限、勿扰、偏好与预算不缓存查询结果。
- **延迟预算**：
  - 事件到动画首帧：v3 目标 p95 **< 100 ms**（硬预算 < 300 ms）；
  - 提醒到系统通知调用（原生 WinRT Toast）：v3 目标 p95 **< 200 ms**（硬预算 < 1 s）；
  - Hook CLI 单次执行（零 Tokio 同步快路径）：v3 目标 p95 **< 25 ms**（硬预算 < 200 ms，硬超时 1.5 s 且不阻塞宿主）。
- **体积预算**：v3 核心原生二进制与安装器开销 **< 25 MiB**（不含约 32 MiB 压缩 VP9 角色素材；含全套三角色 VP9 素材整包 ≤ 50 MiB，不再携带 Node.js 运行时）。
- **验证纪律**：
  - Rust Workspace 改动必须通过 `cargo build --workspace`、`cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`；
  - 保留的 TypeScript/dsh 边界改动必须通过 `pnpm --filter @maneki-pet/dsh-plugin... build && pnpm --filter @maneki-pet/dsh-plugin... typecheck && pnpm --filter @maneki-pet/dsh-plugin... test`（过渡期全仓 TS 仍存时维持 `pnpm -r build && pnpm -r typecheck && pnpm -r test`）；
  - Windows 安装包与实机体验变更必须核验隔离安装、原位升级/回退、端到端闭环与长时驻留指标。

## 10. v3 纯 Rust 架构、可扩展抽象、可观测审计与原生体验

本节依据 [ADR-0009](./adr/0009-v3-pure-rust-architecture.md) 定义 v3 纯 Rust 演进的模块布局、核心抽象、新增契约与原生交互规范。第 1–8 节确立的全部 v2 兼容契约继续有效，除本节明确标记为增量扩展或替代旧版 GDI/Node 实现的部分外，均不得破坏。

### 10.1 Cargo Workspace 布局与最小保留 JS/TS 边界

```text
crates/
  maneki-core          # 纯领域模型、校验、状态仲裁、模板与核心 Trait（零 IO / 零平台依赖）
  maneki-protocol      # 线协议 DTO、HMAC 证明、单连接同 socket HTTP/1.1 传输、WS 客户端、installation.json
  maneki-storage       # SQLite v6（rusqlite bundled）、原生 OS 内核锁、原子 JSON 配置与审计仓库
  maneki-runtime       # 共享本机回环后台（tokio current_thread + axum 0.8 + tokio-tungstenite + rustls reqwest）
  maneki-cli           # 单一原生 CLI 与 MCP stdio 桥（maneki.exe：同步快路径 hook + rmcp + doctor + test-ping）
  maneki-platform-win  # Windows 原生集成（托盘、命名管道单实例、全局快捷键、窗口聚焦、宿主探测、SMTC、WinRT Toast、电源与自启）
  maneki-render        # 静态 libvpx 1.17.0 VP9+alpha 解码、WIC 缩放、Direct2D + DirectWrite + DWM「笺纸星阁」引擎
  maneki-desktop       # Windows 原生桌面主程序（maneki-desktop.exe），进程内直连渲染、系统能力与 Protocol 客户端
apps/
  dsh-plugin/          # 保留的 TS/JS Cordis 插件（dsh 进程内加载），经 installation.json 与 --assistant 协作
packages/
  adapters/dsh/        # 保留的纯 TS dsh 事件归一适配器，仅供 apps/dsh-plugin 使用
```

- **彻底移除的运行时包袱**：随包 `node.exe`（89.9 MB）、`maneki-runtime-bundle.js`、`maneki-cli-{bundle,commands}.mjs`、`maneki-native-host.mjs`、`maneki-instance-lock.node`（napi-rs）、Windows 端 Tauri/WebView2 运行时、GDI 菜单绘制与 `powershell.exe` 通知子进程。
- **独立生命周期不变量不变**：`maneki-runtime.exe` 与 `maneki-desktop.exe` 保持独立进程生命周期（关闭桌宠窗口不停止后台 Runtime 与提醒调度；明确“退出助理”才经鉴权结构化停服并释放内核锁）。单线程异步运行时 `tokio::runtime`（`current_thread`）配合专用 SQLite 写线程与 `WAL` / `PRAGMA foreign_keys=ON`，确保低内存与零阻塞。
- **OpenCode 2 托管模板**：`maneki setup opencode` 输出的自包含 ESM 插件（`~/.config/opencode/plugins/maneki-watchdog.js`）继续保持 JS 形态供 OpenCode 2 加载，但模板升级为通过无 shell `execFile` 直接调用原生 `maneki.exe opencode-event <tokenFile> <port>`，并向后兼容识别旧版 v1/v2 节点模板。

### 10.2 不可破坏的 v2 兼容清单与协议协商

纯 Rust 实现必须对 alpha.8 / alpha.10 既有数据目录与外部集成保持 100% 兼容：

| 兼容域 | 精确不变量 |
|---|---|
| **SQLite v6 (`runtime.db`)** | 保持 `schema_migrations` 版本 `6` 与全部 **12 张表**（含历史兼容表 `broker_tasks`、`assistant_voice_requests`）及 `assistant_reminders_due` 索引；保持全部 `runtime_kv` 键与 JSON 结构；拒绝打开版本 `> 6` 的数据库；迁移前写入 `runtime.db.bak-<ver>` 并在单事务内提交。 |
| **配置文件与凭证** | 保持 `installation.json` v1、`root-token`、`clients/<name>.json`、`desktop-client.json`、`assistant-client.json`、`dsh-client-<profile>.json`、`config.json` v1、`usage-providers.json` v1（`0o600` 原子替换）、`native-preferences.json` v1（≤ 64 KiB 原子替换；v3 在 `values` 内增量白名单化 3 个可选键：`maneki.appearanceMode` 取 `"auto"\|"light"\|"dark"`、`maneki.petSize` 取 `"compact"\|"standard"\|"cozy"`、`maneki.onboardingCompleted` 取 `"true"\|"false"`，回退 alpha.10 时安全忽略）、`hook-diagnostics/<host>/<reason>` 空标记文件与 OS 内核句柄锁格式（`osLockVersion: 1`）。 |
| **HTTP `/v1/*` 与 WS `/v1/events`** | 保持第 3–8 节全部路由路径、请求/响应字段、错误码、scope 授权边界、`Cache-Control: no-store`、`maneki-client-proof-v2` 与 `maneki-runtime-identity-v1` 同 socket HMAC 证明、响应头 `x-maneki-focus-hint: 1` / `x-maneki-project-parent: 1` / `x-maneki-wait-start: 1` 及一次性 WS 票据握手。 |
| **协议版本协商解耦** | `GET /v1/health` 保持 `protocolVersion: 2` 与现有字段，可增量附带 `capabilities` 字符串数组（如 `["focus-hint","wait-start","project-parent","audit","diagnostics","test-ping"]`）。管理会话与客户端改为按 `protocolVersion == 2` + HMAC 证明 + 能力列表协商，**取消旧版 `health.version === RELEASE_VERSION` 的硬拒绝约束**，保障原位升级与滚动兼容。 |
| **dsh 与外部 CLI / MCP** | 保持 `<exe> --assistant <connect\|pair\|status\|show\|assistant\|quit\|register\|unregister> --client <profileId>` 退出码与单行 JSON 回执（≤ 16 KiB）；保持既有全部 CLI 子命令与 `--check --json` 输出结构；保持 MCP 既有 13 个按 scope 动态注册的工具与 `--codex-hook` 专用 `maneki_codex_tool_finished` 工具（校验 `_meta.threadId` 并拒绝 `_meta.sessionId`/`_meta.callId`）；`maneki setup` 必须继续识别、原位升级并清理旧版 Node/`cmd.exe` 托管 Hook。**alpha.10 原位升级兼容分发**：纯 Rust 版 `maneki-runtime.exe` 在启动入口检测 `argv[1]` 是否匹配原安装目录的 `*maneki-cli-bundle.mjs`（针对 `hook` / `opencode-event` / `claude-usage` / `mcp` 子命令），命中时跳过服务启动、无需 `.mjs` 文件存在，直接零开销分发至原生 CLI 对应路径；同时保留 `maneki.cmd` 转发至 `maneki.exe`，确保既有 Codex `/hooks` 信任、各宿主 Hook 与 Bot MCP 配置原位升级零中断。 |
| **素材与许可声明** | 保留 `animals-delivery-v4.json` 批准的三套角色、`ASSET-LICENSE.txt` 及 `libvpx 1.17.0` 全套许可声明（`libvpx-LICENSE.txt`、`libvpx-PATENTS.txt`、`x86inc-LICENSE.txt`，构建期校验 SHA-256）；保留 `TAURI-LICENSE-MIT`（若 NSIS 脚本源自其模板）。 |

### 10.3 核心可扩展 Trait 蓝图

在 `maneki-core` 与 `maneki-protocol` 中定义以下高内聚 Trait，使新增 AI Agent 宿主或额度平台无需跨层散点修改：

1. **`AgentHostSpec` 与 `HostRegistry`**：单一静态声明注册表，集中定义每个宿主的 `id`、`display_name`、`capabilities`（`supports_waiting`、`supports_session_ended`、`supports_uuid_merge`、`supports_usage_push`）、`detection`（PATH 可执行名、配置环境变量、特征配置文件）、`window_focus`（首选/允许进程白名单、待剥离应用标题后缀）及 `setup`（`GroupedJson` / `DirectJson` / `PluginTemplate` / `Manual`）。Runtime、CLI、Windows 平台集成与桌面连接页统一消费 `HostRegistry`。
2. **`HookParser` 与 `HookInstaller`**：
   - `HookParser` 负责将宿主原始 JSON 载荷安全映射为 `SessionObservationEventInput`（并提取可选 `cwd` 用于直接父目录消歧），严禁透传提示词、工具输出或完整路径。
   - `HookInstaller` 封装 `check` / `install` / `uninstall`，复用统一原子备份（`.maneki-<uuid>.bak`）与变更冲突检测逻辑，默认写入原生 `maneki.exe hook <host> --token-file <path> --maneki-managed`（消除 Windows 下的 `cmd.exe /d /c call` 嵌套转义），同时保持对旧版 Node 命令的完整归属识别。
3. **`UsageProvider` 与 `UsageManager`**：
   - 每个额度来源实现 `UsageProvider`（声明 `ProviderDescriptor`、`ProviderKind::{LocalCli, PushCache, ApiKey}`、配置 Schema 及 `fetch` 逻辑）。
   - `UsageManager` 统一提供并发单飞合并、最短 30 秒刷新冷却、CLI 串行峰控、8 秒 / 12 秒硬超时、HTTPS 禁止重定向（`redirect = none`）与 64 KiB 响应上限、配置变更即取消旧在途请求，以及 Last-Known-Good 状态机管理。
4. **`Transport`（`maneki-protocol`）**：统一客户端传输抽象；默认实现 `LoopbackVerifiedTransport` 绑定单条 `127.0.0.1` TCP 连接，先完成 `/v1/health` HMAC 身份核验并读取能力头，再在同一 socket 上发出 Bearer 请求。`maneki hook` 快速路径使用同步 `std::net::TcpStream` 实现，零异步运行时启动开销。
5. **`AuditSink` 与 `DiagnosticsProvider`**：统一脱敏审计写入与只读诊断聚合接口；内置字段红线过滤器确保任何令牌、密钥、路径与正文永不进入审计表、内存环形缓冲或导出文件。
6. **`SystemNotifier` 与 `Clock`**：`SystemNotifier` 在 Windows 生产环境直接调用 WinRT `ToastNotificationManager`（零 PowerShell 进程）；`Clock` 统一提供墙钟与单调时钟接口，支撑全确定性单元测试。

### 10.4 可观测性、安全审计与脱敏诊断契约

在保持“零外部遥测栈、零云端上报、零敏感正文落盘”的前提下，提供桌面可见、可审计、可导出的只读接口（均设置 `Cache-Control: no-store`，仅允许 `desktop` 或 `admin` scope，不向 `observe` / `express` / `briefing` / `remind` 开放）：

- **`GET /v1/assistant/audit`**：
  - 查询参数：`limit`（可选整数 `1..=200`，默认 `50`）、`kind`（可选枚举 `all | session | drop | auth | reminder | system`，默认 `all`）。
  - 数据来源：合并 SQLite `audit_events`（持久配对、撤销、勿扰、生命周期事件）与 Runtime 内存脱敏环形缓冲（容量 512 条，记录会话阶段切换、投递延迟毫秒、Hook 丢弃与提醒结算状态）。
  - 响应：`{ entries: Array<{ id, occurredAt, category, kind, subject, host?, phase?, reason?, latencyMs?, detail? }> }`。所有字段经严格白名单脱敏：仅包含客户端 ID/名称、宿主枚举、阶段/错误码、耗时毫秒与计数；**禁止包含明文 token、API 密钥、绝对文件路径、项目父目录以外路径、`focusHint` PID、对话或提醒正文**。
- **`GET /v1/assistant/diagnostics`**：
  - 响应：`{ schemaVersion: 1, version, protocolVersion, capabilities, mode, boundPort, uptimeSeconds, memoryPrivateBytes, sqlite: { schemaVersion, healthy }, wsClients, pairedClients: { activeCount, revokedCount, items }, observations: { onlineSources, offlineSources, activeSessions, waitingSessions }, hookDrops }`。
  - `mode` 为 `"standard" | "trial" | "portable"`；`pairedClients.items` 复用既有非 `root` 客户端脱敏投影（不含 `token` / `tokenHash`），可选附加内存态 `lastSeenAt`；`hookDrops` 汇总各托管宿主最近丢弃记录（`{ at, reason } | null`）。
- **隐私安全诊断导出（`maneki-diagnostics-v1`）**：桌面「设置 → 诊断」将 Runtime `diagnostics`、最近 50 条脱敏 `audit` 与本机桌面只读指标（全局快捷键状态、桌面进程私有内存、进程树总内存、DPI 档位、当前主题/角色 ID、已检测宿主线索枚举）合并为单个脱敏 JSON 文件，经 Windows 标准保存对话框由用户主动导出，界面明示“不含密钥、凭证、文件路径或对话正文”。

### 10.5 闭环验证契约（`doctor` 与 `test-ping`）

- **`maneki doctor [--host <id>] [--json]`**：
  - 纯本地只读自检命令，**不修改宿主配置、不触发配对、不启动外部 Agent**。
  - 逐项核查：（1）本机 CLI/桌面可执行文件完整性；（2）`installation.json` 登记状态；（3）本机回环 Runtime 健康、同 socket HMAC 证明与 `protocolVersion` 兼容性；（4）各指定（或全部已配置）宿主的 JSON 配置语法、托管事件数、`staleManaged` / `legacyPreToolUse` 状态、独立凭证文件可读性与最近 Hook 丢弃原因。
  - 文本输出给出明确中文修复建议；`--json` 输出固定结构供桌面或自动化验收脚本消费，绝不打印令牌或宿主配置正文。
- **`maneki test-ping --host <id>` 与临时测试招手协议**：
  - 允许用户或桌面「连接」页通过真实 `clients/<host>-watchdog.json`（`observe` 权限）发起端到端通路自检。
  - 在既有 `POST /v1/observations/event` 请求体上增量支持可选布尔字段 `testPing: true`（仅接受合法 `host` 与固定前缀合成会话 ID `maneki-ping-<uuid>`，长度与字符集沿用现有规则；不携带路径或正文）。Runtime 对 `testPing: true` 施加逐客户端限流（每客户端每分钟最多 6 次，超限返回 `429 test_ping_rate_limited`），防止被攻陷的 `observe` 客户端刷屏扰动桌宠。
  - Runtime 鉴权通过后返回 `202 { accepted: true, testPing: true, receivedAt }`，仅向桌面广播临时 WS 事件 `observations.test_ping`（`{ host, clientId, receivedAt }`），**不写入活动会话表、不改变 `waitingCount` 或聚合 `PetState`、不触发完成庆祝、3 秒自动过期**。
  - 桌面收到 `observations.test_ping` 后，无论勿扰开关是否开启，均在当前打开的「连接」详情卡或新手引导显示“✓ 本机通道正常”。只有本机发起并实际测量了往返耗时才在卡片上追加毫秒数。外部 WS 回执只有接收时间，不沿用其他请求的延迟。勿扰关闭时招手一次并展示简短确认气泡，待答与提醒优先。勿扰开启时抑制桌面气泡弹出。下方继续展示宿主真实事件等待状态，收到首个真实 Hook 事件即自动转为“✓ 已收到真实事件”。若目标 Runtime 为旧版并拒绝 `testPing`（HTTP 400），CLI 返回 `runtime_upgrade_required` 且不发送脏会话。

### 10.6 v3 订阅额度保鲜与消耗速率语义

在完整保留第 8 节路由、字段与不虚构原则基础上，v3 对额度展示与状态机作两项确定性增强：

1. **Last-Known-Good 保鲜状态机**：每个来源在内存中维护 `{ snapshot, freshness, lastSuccessAt, lastAttemptAt, reason? }`，其中 `freshness` 严格区分为 `fresh | stale | auth_expired | rate_limited | error`（对外兼容保留既有 `status` / `reason` / `snapshot` 顶层字段）。遇瞬时网络失败、限流或休眠唤醒时**绝不擦除**上次有效 `snapshot`，界面降饱和标注“上次 · X 分钟前”并提供一键重试或认证指引；一旦 `now >= window.resetsAt` 或上游报告提前重置，立即令该窗口过期并禁止用于告急判定。
2. **确定性时间标尺与消耗速率提示**：仅当上游来源**同时真实提供**正整数 `durationMinutes` 与有效 `resetsAt` 时，计算当前窗口时间推进比例 `elapsedRatio = clamp((durationMs - (resetsAt - now)) / durationMs, 0, 1)`，在额度进度条绘制 2 dip 垂直时间标尺；仅当 `elapsedRatio > 0.15` 且 `usedRatio > elapsedRatio + 0.20` 时显示“消耗偏快”语义徽标。无周期或无重置时刻的余额/消费来源严禁推算速率或百分比。
3. **API 密钥保存即测闭环**：设置抽屉提交密钥时执行“前端格式校验 → 原子 `PUT /v1/usage/:provider/config` → 立即 `POST /v1/usage/:provider/refresh`”，并在原抽屉内呈现连接结果（成功显示当前余量；401/403 提示核对密钥并保留输入焦点；区域不匹配提供一键切换区域重试）。

### 10.7 v3「笺纸星阁 · Atelier Folio」原生 UI、交互闭环与安装初始化

以下规范取代第 7 节中 alpha.10 的 GDI 列表绘制、分页菜单与 WebView2 迁移方式，保留三套角色、动作包校验、桌宠游走、勿扰与安全边界：

- **两级原生渲染与零空闲 GPU 占用**：
  - **角色画布窗口**：保持轻量化 `UpdateLayeredWindow` + 静态 `libvpx 1.17.0` VP9 预乘帧解码与精确透明轮廓命中（默认 `224×224 dip`，设置可选 `小 176` / `标准 224` / `大 264 dip`）。按 30 fps 的源时间轴提交，后台校验文件与包边界后可先交付片头。长循环按实际像素相等复用缓存，对其余像素无损保存颜色差值，保持原始缩放、透明度和逐帧命中。浮层绘制停止 500 ms 后可回收绘图表面，保留窗口、原生输入与焦点。
  - **本机小剧场**是单主窗和原地点播的特例。只有用户在「形象」里主动选择影分身、跳舞或捣乱，才可在当前工作区内短时编排动作与位移。影分身临时创建两个不激活、穿透输入的分层窗口，共用主角的解码数据。结束、打断或解码失败后释放分身并恢复位置。普通单动作预览和外部 `play` 仍只原地播放一次，不暴露编舞、分身或移动接口。
  - **图文碎碎念**复用轻陪伴 v1 和本机角色头像，以正文为主。素材不可用时退回文字和本地装饰。外部表达与系统提醒仅排版纯文本，不能指定图片或触发下载。
  - **环境状态胶囊、气泡与星弧浮坞（Arc Dock）**：采用 `WS_EX_LAYERED` + 懒加载 Direct2D 预乘 BGRA 位图 + 柔和多层投影（彻底废除 `CreateRoundRectRgn`）；透明表面文字强制使用 `D2D1_TEXT_ANTIALIAS_MODE_GRAYSCALE` 与调优 `IDWriteRenderingParams`，避免 ClearType 彩边。
  - **功能浮出面板（进度 / 用量 / 设置 / 引导）**：采用 `WS_POPUP | WS_EX_TOOLWINDOW` + Win11 `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND` + `DWMWA_BORDER_COLOR` + `DWMSBT_TRANSIENTWINDOW`（Acrylic，Win10 自动降级为高质感半透明纸笺）+ Direct2D + ClearType。共享单个 `ID2D1Factory1` 与 `IDWriteFactory`，**浮窗与气泡渲染目标在打开时懒创建、关闭时立即销毁并释放位图缓冲**。
  - **DPI 与排版**：声明 `PER_MONITOR_AWARE_V2`，`WM_DPICHANGED` 按物理像素重建表面；字体栈为 `Microsoft YaHei UI`（CJK）+ `Segoe UI Variable Text`（拉丁）+ `Cascadia Mono`（百分比、倒计时、内存、端口、短 ID 强制启用 OpenType `tnum` 等宽数字）；1 dip 边框吸附物理半像素；按需步进微动效（180 ms 星弧展开、160 ms 气泡、140 ms 面板切换、240 ms 进度条），检测 `SPI_GETCLIENTAREAANIMATION == false` 时立即关闭动效。
- **三角色双极性（浅色笺纸 / 深色墨笺 / 默认跟随系统）色彩系统**：
  - 默认模式为 `跟随系统 (Auto)`，支持手动切换 `晴日笺纸 (Light)` / `星夜墨纸 (Dark)`。
  - **星夜小招（Starlight Neko）**：浮层 `#F9FAFF` / `#181C2B`，卡片 `#FFFFFF` / `#21263B`，主色 `#4A60B8` / `#859EFF`，铃星金 `#D89F24` / `#F2C45A`，主文字 `#1F253D` / `#EEF1FC`。
  - **桃桃猴（Momo Monkey）**：浮层 `#FFF9F5` / `#24191C`，卡片 `#FFFEFD` / `#2F2024`，主色 `#BA3E43` / `#F27B76`，暖金 `#D48622` / `#F0B254`，主文字 `#3B222C` / `#FCEEEB`。
  - **青团龙（Taro Dragon）**：浮层 `#F5FCFA` / `#142224`，卡片 `#FFFFFF` / `#1B2D30`，主色 `#11746A` / `#4FD1BA`，角金 `#CC9028` / `#ECC05B`，主文字 `#162C3B` / `#E9F7F4`。
  - **统一语义状态色（Light / Dark）**：待答琥珀 `#B45309` / `#FBBF24`；健康验证绿 `#15803D` / `#4ADE80`；告急/错误红 `#C23B38` / `#F87171`；过期/离线灰 `#64748B` / `#94A3B8`；键盘焦点环 `2.0 dip` 主色外框（仅键盘操作显现，指针移入即清除）。
- **四层空间层级与核心闭环**：
  - **Tier 0 角色与环境状态胶囊**：仅在线、收起且处于 `thinking | working | waiting_input` 时在头顶展示 `24 dip` 胶囊（琥珀脉动圆点 + 待答数或已忙碌分钟数），点击直达进度。
  - **Tier 1 气泡（148–288 dip）**：左侧 `3 dip` 语义竖条 + 顶部来源标签与关闭按钮 + 最多 3 行纯文本正文 + 可操作三联底栏（`切回宿主` / `已看` / `另有 N 项`）+ 底部 `2 dip` 倒计时细线（悬停或键盘聚焦立即暂停）。
  - **Tier 2 星弧浮坞（312×104 dip）**：右键或 `Shift+F10` 在桌宠上方按微弧展开 5 枚 `44×44 dip` 圆形图标徽章（`1 进度` 含待答计数徽标、`2 用量` 含告急/过期点、`3 来一句`、`4 勿扰` 含点亮态、`5 设置` 含配置过期提醒点），支持 `1–5` 快捷键、`←/→/Tab` 与 `Esc`。
  - **Tier 3 浮出面板**：所有浮窗在角色四周按 4 象限自动避让并夹取至当前屏幕工作区，失焦（`WM_ACTIVATE(WA_INACTIVE)`）自动轻关闭并与托盘点击保留约 150 ms 去抖窗口（点击托盘图标干净切换收起，不瞬间重开）；内置平滑虚拟滚动与 Direct2D 边框包装的原生无边框 `EDIT`（完整支持中文 IME、剪贴板与密码遮罩）：
    - **进度（348 dip）**：支持 `状态 | 宿主` 分组、单卡内联 `切回宿主 / 已看 / 复制 / 移出`；切窗成功展示桌宠轻点头 + 1.2 秒微确认；失败或歧义展示单屏**回退卡片**（明确原因 + 一键复制 `已复制 ✓` + 重试 + 标记已看见）。
    - **用量（348 dip）**：每来源一张卡片，展示套餐、燃料进度条（含时间标尺与速率提示）、原位周期切换胶囊；`来源与提醒` 支持直接 `↑/↓` 排序、独立告急开关与内联密钥保存即测抽屉。
    - **设置（384 dip）**：顶部 5 标签栏 **`形象 | 陪伴 | 连接 | 偏好 | 诊断`** 取代深层分页：`形象` 含 3 角色高清头像卡片与分类动作网格；`陪伴` 含真实拨动开关、碎碎念频次/静默、游走 6 选网格与天气；`连接` 一览展示探测+配置+验证融合徽章，点入提供一键接入、宿主下一步指引与「发送测试招手」实时闭环；`诊断` 展示运行健康/内存预算条/快捷键、已配对客户端与内联一键撤销、脱敏审计时间线及脱敏诊断导出。
  - **全键盘与无障碍**：全部控件支持键盘焦点树与 Windows UI Automation 名称（`UIA_NamePropertyId`），外部文本继续严格清洗控制字符与双向覆盖字符（`\p{Cc}\p{Cf}`）后纯文本排版。
- **安装部署、便携模式、优雅升级与两步轻引导**：
  - **标准安装与便携版**：单安装器默认安装至 `%LOCALAPPDATA%\Maneki`（无需 UAC、零 Node.js、零 WebView2），提供中文两项可选设置（默认勾选「将 `maneki` CLI 加入用户 PATH」、默认关闭「登录 Windows 自动启动」）。同构 ZIP 发行版通过可执行文件同目录的 `maneki.portable` 标记文件（或 `--portable` 参数）启用**便携模式**：数据写入 `./data/`、跳过注册表/自启与 `installation.json` 全局抢占，并在「诊断」页标示“便携模式”。
  - **中文优雅原位升级与零 WebView2 数据迁移**：安装器检测到运行中的 Maneki 时，弹出中文确认框（「检测到小招正在运行… [暂停并升级] [取消]」），经本机鉴权触发优雅停服并等待最多 5 秒释放 `runtime.lock`（绝不静默强杀进程；用户取消或文件仍被占用时仍以退出码 32 安全中止），随后自动备份原数据至 `%APPDATA%\com.manekipet.desktop\backups\pre-v3-<YYYYMMDD-HHMM>\`，替换二进制并依托 §10.2 定义的 `maneki-runtime.exe` 旧版参数兼容分发与 `maneki.cmd` 转发入口，避免破坏既有 Codex `/hooks` 信任及已配置宿主 Hook。首次启动直接读取 alpha.10 SQLite v6 与 `native-preferences.json`；若从 alpha.8 直接升级且缺少 `native-preferences.json` 但存在 `EBWebView/Default/Local Storage/leveldb`，使用纯 Rust 只读 LevelDB 扫描提取白名单 `maneki.*` 偏好（彻底删除 `--read-web-settings` WebView2 进程）。升级后仅展示 6 秒温和气泡，不弹出初次引导。
  - **可跳过两步初次引导卡（384×392 dip）**：仅在全新安装（缺失 `onboardingCompleted` 且无任何已配置守夜宿主）时锚定在已就绪桌宠旁展示，右上角随时可点「跳过」：（1）选择桌面伙伴（点击即刻换装、招手并实时切换引导卡主题色 + 外观/开机自启快捷项）；（2）自动只读扫描并一键接入已检测 AI Agent（明示自动备份与只读边界），接入后原位展示宿主下一步指引与「发送测试招手」闭环验证，确认通路正常后一键开始使用。
