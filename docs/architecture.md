# Maneki v2 架构设计

> v2.0 基线（2026-11-29），依据 [ADR-0007](./adr/0007-v2-desktop-watchdog-and-body.md) 彻底收敛。
> 本文是架构、契约与安全规则的唯一事实来源。领域术语见 [GLOSSARY.md](../GLOSSARY.md)，里程碑与验收见 [roadmap.md](./roadmap.md)。

## 1. 定位、范围与不变量

**Maneki（小招）**首先是 Windows 上的跨 Agent 守夜人。它汇总 Claude Code、Codex、dsh、ZCode 等本地 Coding Agent 的会话状态，帮助用户及时发现等待并回到对应宿主处理。已配对的本机 Bot 也可通过同一桌宠表达、查简报与设提醒。个人待办和模板轻陪伴保留为辅助能力。

| 能力域 | 职责 | 边界 |
|---|---|---|
| 多 Agent 守夜 | 观察多个本地 Coding Agent 的会话进度（工作 / 等待确认 / 完成 / 失败 / 取消），汇总到桌宠与简报 | 只读观察，只传项目名、会话 ID、阶段与简短纯文本摘要；不接管、不代批、不执行工程命令 |
| 统一桌面化身 | 透明视频桌宠、动作包换装、拖拽与轮廓穿透；接收外部 Bot/Agent 的 `state` / `say` / `play` 表达 | 动作包纯数据、哈希校验；外部表达文本一律按纯数据渲染，受长度与频率约束 |
| 可靠提醒与待办 | SQLite 持久化的个人待办、单次提醒、每日/工作日/指定星期重复提醒及改期/取消、开工简报 | 落库后才返回成功，支持幂等与重启恢复；受勿扰与通知预算控制 |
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
    - `watchdog`：`observe`（适合 Claude Code / Codex / ZCode 的 Hook 上报）
    - `bot`：`express,briefing,remind`（适合 Orca bot 或 MCP 客户端）
    - `full`：`observe,express,briefing,remind`（同时上报状态并使用表达/提醒/简报）
- **凭证文件**：保存在配置目录 `clients/<name>.json`（含 `instanceId`、`clientId`、`name`、`scopes`、`token`、`baseUrl`），重复对同名客户端配对可按明确操作更新或拒绝（若已撤销需使用新名称或显式清理，不静默恢复撤销凭证）。
- **撤销授权**：`maneki revoke <name>` 走本机管理入口，桌面可按客户端 ID 撤销外部授权。撤销需要 `admin` 或 `desktop`。桌面只能撤销权限全部属于 `observe / express / briefing / remind` 的客户端。管理员可管理其他配对身份，安装根身份始终受保护。撤销使凭证、WS 票据、表达租约和观察来源失效。已安排的提醒保留。
- **同 socket 身份证明**：SDK/CLI/MCP 在发送 Bearer token 前，均先在**同一 TCP 连接**上向 `GET /v1/health` 发送随机 challenge 与 `x-maneki-client-id`，校验 Runtime 返回的 `HMAC-SHA256(tokenHash, ["maneki-client-proof-v2", clientId, challenge, instanceId, boundPort])`，防止端口被冒名顶替窃取凭证。

## 4. 多 Agent 守夜协议（Session Observations v2）

Runtime 在内存中维护按 `clientId + sourceId` 隔离的会话观察表，支持两种上报模式共存：

### 4.1 增量事件上报（`POST /v1/observations/event`，需 `observe`）

面向 **Claude Code / Codex / ZCode** 等 Hook 驱动或 CLI 短进程调用方：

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
  - `host`：`claude-code | codex | dsh | zcode | orca | custom`（必填）
  - `sourceId`：可选，1–64 字符，允许字母、数字、下划线和连字符。默认按宿主生成 `hook-<host>`。
  - `sessionId`：1–160 字符 `[A-Za-z0-9_.:-]`（必填）
  - `projectName`：1–80 字符，不含路径分隔符或换行（必填）
  - `projectParent`：可选，当前项目目录的直接父目录名，最多 64 字符。禁止路径分隔符、冒号、控制字符以及 `.`、`..`。仅用于本机守夜看板和复制定位，省略时沿用会话 ID。Hook 和 dsh 不上报完整路径或祖先目录名。
  - `phase`：`thinking | working | waiting_input | completed | failed | cancelled`（必填）
  - `summary`：可选纯文本，最多 120 字符，移除控制字符，展示时严格按纯文本转义
  - `observedAt`：可选 UTC 毫秒（缺省由 Runtime 取当前时钟；不得超前超过 60 秒）
- **事件驱动生命周期（无需 15 秒心跳）**：
  - `thinking` 和 `working` 保留 30 分钟，`waiting_input` 保留 8 小时，终态保留 10 分钟。事件来源只要还有有效会话就在线。
  - 新观测更新阶段；较旧事件不得覆盖新阶段。聚合状态控制持续动画。
  - 等待身份默认由已鉴权的客户端、来源、宿主和会话 ID 组成。仅 Claude Code、Codex、dsh 的规范 UUID 会话可以在同一客户端、profile 和宿主内跨来源合并。聚合优先采用在线来源的最新观测，同一逻辑会话在看板、简报和等待计数中各占一项。项目显示名拒绝路径分隔符及控制字符。
  - 新等待在勿扰关闭时向桌面发送 observations.waiting，携带 waitingId（供桌面作等值比较的标识）、clientId、sourceId、host、projectName、sessionId、可选 summary 与当前 waitingCount。等待结束、失效或用户标为已看见时，桌面收到 observations.waiting_cleared（同一 waitingId 和最新 waitingCount）并撤下对应提示。两类等待消息使用同一授权边界。
  - 桌面使用 desktop 权限向 /v1/observations/ack 提交 clientId / sourceId / host / sessionId / sequence，标为已看见。已看见保持宿主的等待状态，看板显示 acknowledged，简报仍计入。宿主恢复后的新等待可再次招手。既有 /v1/observations/dismiss 保留隐藏语义。看板快照为每一轮可操作的观察提供 Runtime 生成的 selectionId。新桌面确认或忽略时必须回传；Runtime 对 ack 强制校验，对兼容的旧版 dismiss 仅在调用方提供时校验。即使观察到期重建或 Runtime 重启且序号复用，旧选择仍应冲突。

### 4.2 全量快照上报（`POST /v1/observations/sessions`，需 `observe`）

保留给 **dsh 插件**等常驻心跳型宿主：沿用 `{ host?, sourceId, reportSequence, profileId, connected, truncated, sessions }` 格式（`host` 缺省 `"dsh"`），15 秒心跳租约、严格单调序号与 64 来源 / 每来源 64 会话上限不变。

快照中的会话可带同样的 `projectParent`。当旧 Runtime 拒绝包含此字段的上报时，内置 Hook 和 dsh 插件会用原有字段重试。支持该字段的 Runtime 在快照成功响应中返回 `X-Maneki-Project-Parent: 1`，已降级的 dsh 在 Runtime 升级并重新接收快照后恢复父目录上报。看板仅在有同宿主同名会话时显示 `父目录/项目名`，同一父目录下的多个会话仍显示短 ID。

Windows 看板仅对 Codex 规范 UUID 会话提供用户点击的精确返回。原生层校验标识并绑定已注册的官方 Codex 包族及固定线程 URI 格式。打开成功仅表示 Windows 接受交接，不能证明宿主已展示会话。缺少能力或标识时仍可复制定位。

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

`maneki hook <claude-code|codex> --token-file <path>` 为单次 Hook 指定独立配对文件。显式路径优先，省略时沿用 `MANEKI_TOKEN_FILE`。配置在 hook 命令里，`notify` 的 JSON 参数仍可追加在其后。

- `maneki hook claude-code`：从 stdin 读取 Claude Code Hook JSON，自动提取 `session_id`、`cwd` 目录名与 `hook_event_name`，映射会话阶段并上报 `/v1/observations/event`；Hook 入口计时最多 1.5 秒，离线或超时静默降级并退出 0。Node 进程启动开销单独测量。
- `maneki hook codex`：读取 Codex 生命周期 Hook 的 stdin（含等待确认），或 `notify` 的回合完成 JSON 参数。Codex 在审批策略为 `never` 时也可能发出 `PermissionRequest`。当事件的 `permission_mode` 为 `bypassPermissions` 时忽略此事件，宿主不会展示确认请求。缺省该字段的旧事件沿用原映射。同步 Hook 会计入宿主耗时，CLI 离线或超时后静默退出 0。
- `maneki report --host <host> --session <id> --project <name> --phase <phase> [--summary <text>]`：通用单次上报命令，供 ZCode 或任意脚本使用。

- `maneki setup <claude-code|codex>` 使用独立 `observe` 凭证配置用户级 Hook。仅修改各宿主的 JSON Hook 配置，变更前备份原文件，重复执行不产生重复条目。`--uninstall` 移除 Maneki 管理的 Hook，保留配置中其他条目及配对凭证。Codex Hook 仍遵循宿主的信任确认。
- `setup <宿主> --check --json` 只读本机配置和诊断，不配对或探测宿主。成功时退出 0（含缺失、部分或旧配置），stdout 仅一个对象：`{ configured, installedEvents, totalEvents, legacyPreToolUse, mode, lastDrop }`。两个计数分别为符合当前托管匹配规则的事件数与应配置数（Codex 7、Claude Code 8）。全部齐备且没有旧版前置匹配器时 `configured` 为 true。`mode` 表示托管 PostToolUse 的类型（`command`、`mcp`，缺失为 null）。`lastDrop` 为 null 或 `{ at, reason }`，时间为 UTC ISO 8601，原因为 `input_too_large`、`invalid_input`、`missing_credential` 或 `report_failed`。读取或解析失败时退出非零，无状态对象，仅输出固定错误提示。纯文本 `--check` 沿用原退出码。检查结果不含配置路径、凭证和宿主正文。
- 安装版「设置 → 高级设置 → 连接」按宿主显示本机配置与最近丢弃记录。固定 Tauri 命令 `watchdog_status` 和 `uninstall_watchdog` 只接受与 `setup_watchdog` 相同的宿主枚举，分别调用随包 CLI 的只读检查和托管移除。更新或移除由用户点击触发，完成后重新读取。宿主信任与实际上报仍需在宿主内验证。
- Codex 托管配置包含 `UserPromptSubmit`、`PermissionRequest`、`PostToolUse`、`Stop`、`SessionEnd` 与 `Interrupt`，以及仅匹配 `request_user_input` 或 `AskUserQuestion` 的 `PreToolUse`。提问在用户回答前进入等待。普通工具从首次完成时开始上报工作阶段，`PostToolUse` 清除已回答提问与已结束工具的等待。重新执行 `setup` 会收窄旧版托管的 `PreToolUse`，保留用户手工配置和匹配规则。
- 支持 Codex `mcp_tool` Hook 和服务器工具隐藏的宿主可显式切换 `maneki setup codex --post-tool-use mcp`。须先在 Codex 注册名为 `maneki-watchdog` 的本机 MCP 服务器，调用 `maneki mcp --codex-hook` 并引用原有 `codex-watchdog` 独立 `observe` 凭证。服务器使用 `omit_tools_from = ["direct", "deferred", "code_mode"]` 隐藏模型工具。桥核对 Codex 0.172.0 请求元数据，要求有效的 `_meta.threadId` 并拒绝含模型工具调用标记的请求。会话归属沿用 Hook 事件的会话 ID，子线程可能与该 ID 不同。桥只暴露工具完成上报，Hook 只传入会话 ID、当前目录和工具名，处理后回复空对象。Codex 同步等待最多 1 秒，Runtime 失败时静默返回。其余事件沿用命令 Hook。重新运行普通 `setup` 保留已有选择，可用 `--post-tool-use command` 恢复默认。两种方式仍需 Codex 的信任确认。MCP 模式为每个已连接的宿主会话保留一个桥进程，初次接入默认使用命令。
- Claude Code 托管的 `PreToolUse` 仅匹配 `AskUserQuestion`。普通工具在 `PostToolUse` 更新工作阶段，保留同步上报顺序，使下一次等待或结束事件不会被延迟的工具事件覆盖。重新执行 `setup` 会收窄旧版托管配置并保留用户的匹配组。`Notification` 仅在明确的权限提示或输入对话框时上报等待，空闲、无类型和普通通知忽略。StopFailure 上报失败，Claude SessionEnd 以可选的结构化 eventKind=session_ended 配合 cancelled 清除活动状态，已知终态保留。该标记只允许 Claude 关闭事件使用，摘要仅用于展示；旧 Runtime 拒绝扩展字段时退回原格式。Hook 对大输入设置明确上限，超限后静默退出，本机 setup --check 可查看无正文的丢弃原因。
- Windows 安装版随同桌宠交付统一 CLI。通过安装目录内的 `maneki-runtime.exe` 运行 `resources/maneki-cli-bundle.mjs`，复用随包 Node。安装版 `setup` 写入这两个文件的绝对路径，并可替换之前由源码 CLI 写入的托管 Hook。源码 CLI 继续使用原有的 `node` 入口。原目录升级时，宿主配置仍指向相同路径。
- Windows 安装根目录的 `maneki.cmd` 提供手动调用入口，按自身目录找到随包 Node 和 CLI，并原样传递参数与退出码。Hook 和 MCP 配置沿用各自的绝对路径。
- `maneki pair <name> --preset bot --mcp-config` 可直接输出 stdio 的 `command`、`args`、`env` 配置对象。凭证以 `MANEKI_TOKEN_FILE` 路径引用，输出不含 token。常规 `pair` 的输出结构保持兼容。
- Windows 安装版的「设置 → 高级设置 → 连接」提供 Codex、Claude Code 的接入按钮。用户点击后，桌面通过固定的 Tauri 命令以独立参数调用随包 `setup`，复用备份及 `observe` 配对流程。Codex 仍需在宿主内审阅信任。Bot 入口接受用户填写的客户端名称，调用 `pair --preset bot --mcp-config --unique-name` 并复制配置；桌面只获得令牌文件路径。重复复制可复用本 CLI 已验证且权限符合的凭证。新建时，`/v1/pair` 的可选 `uniqueName: true` 会在写入前检查活动客户端，名称冲突时返回 409。常规 CLI 配对及撤销沿用原约定。

## 7. 桌面壳、提醒可靠性与模板轻陪伴

- **桌面壳（Tauri v2）**：保留透明置顶窗、人物轮廓鼠标穿透、托盘（显示/穿透/勿扰/退出）、手动拖拽与边界夹取、动作包 v1 校验与 LRU 缓存、以及三色猫娘正式素材与配方。面板精简为 **守夜看板 / 提醒与待办 / 设置** 三页。设置首页展示勿扰与自动碎碎念，高级设置容纳装扮、启动和连接。等待气泡使用现有摘要与来源标识，用户点击后直达可定位的 Codex 会话或定位看板待答，旧事件可打开完整看板。守夜与待办页的底部快捷输入框仅走确定性本地指令解析（设提醒、记待办、查进度、“来一句”），零 LLM 依赖。
- **提醒调度与持久化**：保留 SQLite 单文件存储、单次提醒、每日/工作日/指定星期重复提醒、乐观锁 `version` 改期、幂等 `requestId`、每本地日单次认领防重投、勿扰延后与 Windows 原生通知投递。
- **模板轻陪伴**：沿用 [ADR-0006](./adr/0006-template-first-companionship.md) 的原创模板、独立持久预算、暂停两小时/关闭、“来一句”及勿扰让位；系统提醒与等待输入事件优先级始终高于闲聊碎碎念。

- **登录启动**：Windows 桌面在设置中显式开启后，登记当前安装路径的 HKCU Run 项，默认关闭。关闭开关和卸载只清理该安装拥有的登记。

## 8. Agent 订阅额度

- Windows 桌宠的快捷菜单和守夜看板提供「查看用量」。查看时先显示最近一次读取结果，再尝试刷新；卡片按当前 Codex CLI 登录环境展示账号共享的各个额度窗口，显示剩余比例、重置时间和最近更新时间。会话数不影响窗口数量。
- 仅有 `desktop` 权限的客户端可以调用 `GET /v1/usage/codex` 读取缓存、`POST /v1/usage/codex/refresh` 请求刷新。响应包含 `status`（`idle | ready | unavailable`）和 `snapshot`（`null` 或 `{ observedAt, windows }`）。窗口为 `{ durationMinutes, usedPercent, resetsAt }`，时间戳统一为 UTC 毫秒，缺失的时长或重置时间为 `null`。查询失败可返回上次快照，界面标示为旧数据；已过重置时间的窗口也视为旧数据。
- Runtime 短时调用本机 Codex CLI 的 App Server `account/rateLimits/read`，采用响应中的 Codex 主额度窗口。由 CLI 管理登录。Maneki 不读取账号凭证文件、不向桌面传账号身份，额度快照只保存在内存中。采集有超时、并发合并和最短刷新间隔。字段缺失或未登录时显示暂无数据。
- 「用量告急时提醒」默认关闭，在用量卡片中开启。桌宠可见、Runtime 已连接并同步当前状态、勿扰关闭且没有待答或桌宠交互时，桌面使用既有刷新接口，最多每 10 分钟检查一次。连接后的状态同步失败会退避重试，断线或对应的新事件会使旧请求失效。手动刷新独立可用，后台检查不会连接新的账号或创建桌面配对。
- 仅对两分钟内成功观测、尚未重置且剩余不超过 10% 的窗口显示短气泡。气泡可打开用量卡片，系统提醒、待答和用户操作优先。同一窗口只提醒一次，桌面本地按窗口时长与重置时间保存已提示记录，过期记录可丢弃。刷新失败、缺少重置时间、隐藏桌宠或开启勿扰时不主动展示。

- Claude Code 通过用户明确接入的终端 `statusLine` 提供 `rate_limits.five_hour` 和 `rate_limits.seven_day`。不读登录凭证、会话日志或 API 网关账单。短时 CLI `maneki claude-usage` 从 stdin 提取窗口时长、已用比例与重置时间，其他字段留在宿主。`POST /v1/usage/claude-code/report` 仅允许已配对的 `claude-code-usage` 客户端以 `observe` 权限提交 `{ windows }`。撤销上报客户端时清除它留下的快照。窗口字段与 Codex 一致，只接受 300 和 10080 分钟的独立窗口。
- `GET /v1/usage/claude-code` 仅供 `desktop` 权限读取。沿用 Codex 的响应格式，Runtime 在内存中保存最新有效样本，由 Runtime 记录接收时间。无窗口时继续等待宿主上报。打开用量页和手动刷新只读取缓存。Claude 提醒启用后，每 30 秒最多轮询一次本机缓存，沿用可见性、勿扰、待答优先、10% 阈值和新鲜度判断。两个宿主独立选择是否提醒，按宿主隔离去重。
- `maneki setup-claude-usage` 独立于会话 Hook 安装。配置支持显式启用、拆除以及输出用于已有状态栏的上报命令。安装保留其他设置并备份原文件，已有状态栏默认保留，用户可显式选择合并。Claude CLI 未提供订阅窗口、终端未运行或快照过期时，用量页保留相应的暂无数据或旧读数提示。

## 9. 性能与安全预算

- **内存预算**：Windows 空闲全相关进程树私有内存 ≤ 300 MiB（其中 Runtime ≤ 75 MiB）。
- **延迟预算**：事件到动画首帧 p95 < 300 ms；提醒到通知调用 p95 < 1 s；Hook CLI 单次执行总耗时目标 < 200 ms（硬超时 1.5 s 且不阻塞宿主）。
- **验证纪律**：每次代码变更必须通过 `pnpm -r build`、`pnpm -r typecheck`、`pnpm -r test`；Windows 原生壳改动额外验证 `tauri build --no-bundle` 与实机运行。
