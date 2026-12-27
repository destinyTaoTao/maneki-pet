# Maneki 小招

**多个 AI Agent 一起跑，不用盯着每个窗口。哪个在等你，小招会招手。**

Maneki（小招）是 Windows 上的多 Agent 桌宠。右键小招就能看任务进度、查剩余额度、换角色，托盘图标也有相同入口。小招只观察已连接的会话，回答问题和批准操作都留在原宿主。

<p align="center">
  <img width="156" alt="星夜小招，银发和月牙发夹" src="apps/desktop/public/variants/starlight.png" />
  <img width="156" alt="桃桃猴，系红发带的送信员" src="apps/desktop/public/variants/monkey.png" />
  <img width="156" alt="青团龙，金角和青玉云纹外套" src="apps/desktop/public/variants/dragon.png" />
</p>

**先用桌宠，按需连接。** 打开小招就能互动。右键小招或聚焦后按 **Shift+F10**，在「进度、用量、来一句、勿扰、设置」中选择。菜单会根据可用空间在小招附近展开。按 Esc 逐层返回，点 × 收起。

**用量。** 每个来源一行，默认显示剩余比例最低的有效额度和重置时间。来源有提供时显示会员等级。点带 `1/2` 等周期序号的行依次切换 5h、周、月或模型额度，重新打开恢复默认。点「来源与提醒」调整顺序、开关告急提示或添加平台。没有返回的套餐或周期不会补猜。首次查看若缺本机凭证，点「配对本机助手」后读取，不改动 Agent 配置。

**进度。** 原先的「守夜」收进了这个菜单，优先列出谁在等你回复。可选接入 Claude Code、Codex、Gemini CLI、GitHub Copilot CLI、Cursor、OpenCode 2、dsh 或 ZCode。需要会话提醒时，从「设置 → 连接 Agent」展开对应宿主，查看本机状态和接入方法。详见[安装版接入指南](docs/install-windows.md)。

## Windows 首次试用

本轮面向 Windows x64，桌面版 `0.2.0-alpha.10`，dsh 插件 `0.4.4`。使用本机试用包时先按[安装指南](docs/install-windows.md)核对校验文件。插件单独安装。默认保留命令 Hook，桌宠不会替你确认操作。

1. 从开始菜单或安装完成页打开小招。右键点「设置 → 形象与动作」切换星夜小招、桃桃猴或青团龙。点「日常陪伴 → 桌面游走 → 自由漫游」，收起菜单，小招空闲时会自己走动。
2. 右键点「用量」。Codex 使用已登录的本机 CLI，Claude Code 需单独启用终端状态栏上报。用量和会话进度相互独立。
3. 需要进度时，按「设置 → 连接 Agent」里的提示接入实际使用的 Agent，再让它运行一次需要你选择的任务。等小招招手，点待答气泡或按 **Ctrl+Alt+M**，回到原宿主回答。没有唯一窗口时，从「进度」核对项目和会话。

本机试用的范围和已验证项目见[路线图](docs/roadmap.md)。

## Windows 原生桌面 · alpha.10

角色、气泡和菜单都由 Rust / Win32 绘制。Tauri 负责托盘、全局快捷键与安装管理。日常使用不启动 WebView2，升级时可能短暂打开隐藏的 WebView 导入旧偏好。原安装与偏好的备份、回退方法见[安装指南](docs/install-windows.md)。

使用已构建的 `maneki-desktop.exe --native-trial` 可单独试跑，使用独立数据目录与回环端口 `18110`。试用实例不登记启动项、不更改宿主接入。退出试用时只操作对应实例的托盘。

Windows x64 使用固定的 [libvpx 1.17.0](https://github.com/webmproject/libvpx/tree/v1.17.0) 静态库。声明、专利条款和 x86inc 许可见 [notices](apps/desktop/native/notices/)。原 WebM 的彩色与透明度帧直接提取，无二次有损编码。构建机需要 PowerShell 7、Git、MSVC、Windows SDK、FFmpeg 和 ffprobe。首次构建会从固定版本的 vcpkg 拉取并编译依赖。完成工作区构建后在仓库根目录运行以下命令验证两条解码路径。

```powershell
./scripts/prepare-libvpx.ps1
node apps/desktop/scripts/prepare-native.mjs --vp9
node apps/desktop/scripts/prepare-native.mjs
cargo test --release --locked --features vp9 --manifest-path apps/desktop/native/Cargo.toml
```

## Windows 原生渲染预览 · alpha.9

独立预览使用 Rust 和 Win32，保留日用安装版。一次[同机对照](docs/roadmap.md#alpha9-同机对照)中，含共享后台的待机私有内存中位数从 264.0 降至 49.4 MiB，两版待机动画均接近每秒 30 次可见变化。预览功能范围较小，主动刷新额度可能短时启动占用较高的宿主 CLI。

完成下方依赖安装和工作区构建后，在 Windows x64 上运行以下命令。FFmpeg 需包含 libvpx VP9 解码器。

```powershell
node apps/desktop/scripts/prepare-native.mjs
node packages/runtime/scripts/build-native-usage.mjs
cargo build --locked --release --manifest-path apps/desktop/native/Cargo.toml
Copy-Item -LiteralPath apps/desktop/native/target/release/maneki-native.exe -Destination apps/desktop/native/target/
.\apps\desktop\native\target\maneki-native.exe
```

轻点角色触发动作，按住拖动。右键可查看用量、切换形象、点播动作、开启自由漫游或退出预览。也可用 `--character momo-monkey`、`--character taro-dragon` 和 `--roam` 指定初始状态。预览不会替换日用版的托盘、快捷键或开机启动项。

用量读取程序沿用安装版的 Node 24.12.0 x64 构建要求，运行时通过已有配对连接到日用版的 Runtime。预览不创建配对。带 ⇄ 的行可以点击轮换。

要打包已提交的预览，在工作区构建完成后用 PowerShell 7 运行 `./scripts/package-native-windows.ps1`。需要 Windows SDK 和 MSVC x64 工具链。脚本重建图集和读取程序、运行原生测试，输出未签名的独立文件夹、ZIP 和校验文件到 `dist/releases/`。使用时完整解压，打开 `maneki-native.exe`。[预览用法](apps/desktop/native/PREVIEW.zh-CN.md) · [同机测量](docs/handoff.md#原生预览与安装版同机对照)

## 从源码启动

Windows 安装版固定使用 Node.js 24.12.0 x64，另需 Corepack、PowerShell 7、FFmpeg、ffprobe、Rust MSVC 工具链、Windows SDK 和 Visual Studio C++ Build Tools。在仓库根目录运行下列命令。

```powershell
corepack pnpm install --frozen-lockfile
corepack pnpm -r build
./scripts/prepare-libvpx.ps1
corepack pnpm --filter @maneki-pet/desktop tauri build --no-bundle
.\apps\desktop\src-tauri\target\release\maneki-desktop.exe
```

三套角色媒体随仓库提供，常规构建无需重新生成。星夜小招的离线配方见[星夜原画](apps/desktop/recipes/starlight-neko)。桃桃猴与青团龙使用[分镜原画](apps/desktop/recipes/star-guardians)和[离线合成脚本](apps/desktop/scripts/build-star-guardians.mjs)。本机准备好构建后的 core、Playwright、Chromium 与 FFmpeg 后，可设置 `MANEKI_PLAYWRIGHT` 指向 Playwright 包，执行 `node apps/desktop/scripts/build-star-guardians.mjs`。三位角色的[出游分镜](apps/desktop/recipes/roaming)由 `node apps/desktop/scripts/build-roaming.mjs` 合成，保留[上一版](apps/desktop/recipes/animals-delivery-v3.json)的全部状态、动作和头像。两个脚本都只写入 `renders` 下的独立目录。复核画面后再同步媒体和[发布指纹](apps/desktop/recipes/animals-delivery-v4.json)。[第一版](apps/desktop/recipes/animals-v1)和[第二版](apps/desktop/recipes/animals-v2)仅留档。

当前源码预览版本为 `0.2.0-alpha.10`。从旧预览切换前，先通过旧桌宠托盘退出后台，再成套运行当前桌宠和 Runtime。

想试试多会话，可以接入 [Codex](#一键接入-agent) 和 [dsh](#dsh)，在两个项目里并行工作。

- **看进度**时，点小招旁边的状态。概览最多列出两条在线会话，待答优先。同名项目尽量带上父目录，同一目录的会话用短标识区分。「全部进度」的数量包含已结束或离线的记录，点它或右键选「进度」可展开任务列表。按 Esc 收起，鼠标经过不会展开。
- **看时长**时，「已忙碌」表示小招连续观察到思考或工作的时间，满 5 分钟后才显示。多个任务接续时一起计时。
- **处理待答**时，点气泡正文可返回能定位的会话。按 Ctrl+Alt+M 先找还没点过「标记已看见」的在线待答，再找已看见的待答和进行中的会话。主键被占用时会尝试 Ctrl+Alt+Shift+M，可在「设置 → 桌面偏好」核对生效的快捷键。其他宿主尽量切回已有窗口，无法确定时回到「进度」复制定位信息。可按状态或宿主分组查看。停留在待答气泡上可以慢慢读。小招有键盘焦点时，按 Tab 在正文和底部的概览入口间切换，按 Enter 或空格打开，Esc 把焦点还给小招。处理后提示会撤下。勿扰期间仍可主动查看。

桌宠启动本机 Runtime，默认监听 `127.0.0.1:18100`。空闲时轻点小招，它会按形象轮换回应。思考、工作或待答时，轻点直接展开「进度」。右键或聚焦后按 Shift+F10 可打开快捷菜单，托盘可找回窗口或切换勿扰。关闭桌宠视图后，Runtime 继续调度已保存的提醒。通过托盘的退出入口可关闭 Runtime。

- **进度**展示宿主、项目、会话阶段及摘要，优先显示在线且等待输入的会话。
- 让鼠标在小招身上停一会儿，星夜小招会招手或比心，桃桃猴会挥手，青团龙会歪头。连点时当前动作放完再接一次回应。空闲时它们偶尔会伸懒腰、挠耳朵或四处张望，夜里动作更少。
- 任务完成时小招有空会庆祝，明确失败时会歪头或张望。Codex 中断或关闭会话不会触发庆祝。开启系统「减少动态效果」后，状态动画停在静帧，仍可手动点播。
- 已配对的本机 Bot 也能共用小招的桌面形象，通过 MCP 显示气泡、播放动作、查简报或安排本机提醒通知（桌面壳专注展示与交互，个人待办与定时任务归各 Agent 自身管理）。
- 单次提醒合并通知时，打开「进度 → 提醒记录」展开最近一批的全部正文、原定时间和结果。系统已受理只表示通知调用成功。投递失败时可手动重试。待投递与发送中合计最多 200 项，历史记录不占名额。
- 在「设置 → 形象与动作」里点角色名称换装。「日常陪伴」可以开关起舞、暂停碎碎念 2 小时，「桌面偏好」可以设置登录自启动。切换角色会记住选择，原有偏好保留。每位角色各有 24 句专属台词，点「来一句」看看小招会说什么。已退役的形象自动回到星夜小招，不覆盖原偏好。
- **让小招自己走走。** 在「设置 → 日常陪伴 → 桌面游走」选「自由漫游」，收起菜单。空闲时小招会在当前屏幕内散步、小跑，歇脚时偶尔蹦跳或远眺。按住就能拖到别处，选回「手动拖动」可关闭。默认保持手动，工作、待答、全屏、勿扰或系统减少动态效果时暂停。
- **设置 → 日常陪伴**可以调整自动碎碎念的最短间隔（2/4/8 小时）、久坐提醒（关闭/30/45/60/90 分钟）、整点报时和默认关闭的城市天气与晨报。起舞默认关闭，只读取 Windows 报告的音乐播放状态，不录音或获取曲名。[数据来源与关闭方法](docs/install-windows.md#选一只小招)。
- **设置 → 形象与动作**里有 20 个动作和 7 种状态。「试试动作」里的散步、小跑、蹦跳、远眺可原地点播。预览最多 3 秒，收到新会话状态时立即切回。通过「连接 Agent」检查本机宿主、托管配置和授权状态。实际收到的任务显示在「进度」里。

## 一条配对命令，一个 MCP 服务

桌宠启动后，运行以下命令，为每个宿主使用独立名称。以下命令中的 `$cli` 是编译后的 CLI 绝对路径。

```powershell
$cli = (Resolve-Path .\packages\cli\dist\main.js).Path
node $cli pair orca-bot --preset bot
```

把配对输出的 `tokenFile` 路径填入宿主的本机 stdio MCP 配置。下面是配置对象示例，JSON 中的路径可用正斜杠。

```json
{
  "command": "node",
  "args": ["C:/src/maneki-pet/packages/cli/dist/main.js", "mcp"],
  "env": {
    "MANEKI_TOKEN_FILE": "C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/orca-bot.json"
  }
}
```

`watchdog` 只允许上报，`bot` 允许表达、简报和提醒，`full` 包含两者。也可以用 `--scopes` 选取所需能力。工具列表随授权变化。凭证文件只交给对应的本机宿主。可在桌宠设置中撤销，或运行 `node $cli revoke orca-bot`。该客户端此前安排的提醒仍会照常触发。

### 一键接入 Agent

小招运行后，按需选择对应的 setup 命令。每个宿主使用独立的观察凭证。OpenCode 2 使用用户级插件，其余使用用户级 Hook。

```powershell
node $cli setup claude-code
node $cli setup codex
node $cli setup gemini-cli
node $cli setup copilot-cli
node $cli setup cursor
node $cli setup opencode
node $cli setup codex --check
```

更改前会备份已有配置。使用 `setup <宿主> --uninstall` 移除 Maneki 管理的 Hook 或插件。Codex 首次接入默认安装 7 个命令 Hook，需在 `/hooks` 中审阅并信任。已有的 `PostToolUse` 上报方式在重复接入时保留。「进度」显示最近收到的更新，可复制会话定位信息，或忽略已无需处理的状态。

Windows 原位升级后可以继续用原来的 Codex Hook。主动更新接入时，路径条件允许就会直接调用随包运行器，命令改变后请在 `/hooks` 重新审阅。回退到不识别新命令的版本前，先用新版移除 Codex 接入，回退后再添加。详见[安装说明](docs/install-windows.md)。

Gemini CLI 接入使用 [五种 Hook 事件](https://geminicli.com/docs/hooks/reference/)，只显示会话进度和工具权限等待。重启 Gemini CLI 会话，确认 Hook 已启用并跑一次任务。检查配置用 `node $cli setup gemini-cli --check`。详见[安装说明](docs/install-windows.md)。

GitHub Copilot CLI 接入独立的[用户级 Hook 文件](https://docs.github.com/en/copilot/how-tos/copilot-cli/customize-copilot/use-hooks)。重启 CLI 后可显示任务开始、工具执行后、回合完成和会话结束，暂不提供待答或订阅额度。可用 `node $cli setup copilot-cli --check` 核对配置。

Cursor 通过 [postToolUse 和 stop](https://cursor.com/docs/agent/hooks) 展示工具执行后的进度和回合结果。重新加载窗口后运行一次任务。小招不挂接提交前或审批事件。

OpenCode 2 使用[只读服务端插件](https://opencode.ai/docs/build/plugins/server/)。重启宿主后，在对应项目中运行一次任务。小招按会话归属展示进度和结果，忽略子会话与无法确定归属的事件。Cursor 和 OpenCode 暂无待答提醒和额度数据。配置位置和排障见 [Windows 接入指南](docs/install-windows.md)。

支持 [PostToolBatch](https://code.claude.com/docs/en/hooks#posttoolbatch) 的 Claude Code 可运行 `node $cli setup claude-code --post-tool-use batch`，整批工具结束后更新状态。此方式也覆盖拒绝提问后继续推理的情况。首次接入默认按单个工具上报，使用 `--post-tool-use command` 可以切回。

### Claude Code 手动配置

运行 `node $cli pair claude-code --preset watchdog`。将以下配置合入本机的 `~/.claude/settings.json`，将 CLI 与配对输出的 `tokenFile` 替换为实际路径。已使用 `setup` 的用户可跳过手动配置，旧配置重新执行 `setup claude-code` 即可补上 `StopFailure`。

当 Claude 请求权限、调用 `AskUserQuestion` 或打开 MCP 输入对话框时，小招显示等待。`Stop` 表示本轮完成，后续空闲通知保持原状态。`StopFailure` 表示本轮失败，关闭会话会清除尚未结束的活动状态。Hook 从标准输入接收最多 1 MiB 的 JSON，只上报会话、项目、阶段等元数据。超限整条丢弃，可用 `setup claude-code --check` 查看最近一次丢弃的时间和原因。 [Claude Code Hooks 参考](https://code.claude.com/docs/en/hooks)

```json
{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "PreToolUse": [{"matcher": "^AskUserQuestion$", "hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "PermissionRequest": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "PostToolUse": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "Notification": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "StopFailure": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook claude-code --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/claude-code.json"}]}]
  }
}
```

需要从 Claude Code 调用小招提醒、简报等工具时，另外配对 `claude-bot --preset bot`，把前面的 MCP 对象放在本机 MCP 配置的 `mcpServers.maneki` 下。Hook 与 MCP 使用各自的凭证。 [Claude Code 配置文档](https://code.claude.com/docs/en/settings)

#### 查看 Claude Code 订阅额度

保持小招运行，在安装目录执行 `maneki.cmd setup-claude-usage`。从源码运行时可改用 `node $cli setup-claude-usage`。它只配置终端状态栏的额度上报，和会话 Hook 独立。已有自定义状态栏时，默认保留原配置。在 Windows 上使用 Git Bash 的 Claude Code 可加 `--wrap` 合并并保留原状态栏输出。其他环境可用 `--print-command` 获取上报命令，把同一份 stdin 分给原状态栏和上报命令。用 `--uninstall` 移除 Maneki 的接入层并恢复原命令。

在 Claude Code 终端完成一次回复后，右键小招，在「用量」找到 Claude Code。有数据时可查看 5 小时或 7 天窗口，缺失的窗口会省略。「用量告急时提醒」单独开启，使用和 Codex 一样的 10% 阈值、按窗口去重与勿扰规则。此处只展示宿主状态栏给出的订阅额度，桌面版、IDE 或 API 登录可能不提供这些数据。[Claude Code 状态栏文档](https://code.claude.com/docs/en/statusline)

### Codex 手动配置

运行 `node $cli pair codex --preset watchdog`。将配对输出的 `tokenFile` 填入下方命令。若宿主支持 Codex 生命周期 Hooks，将下列配置合入本机 `~/.codex/hooks.json`，然后在 Codex 的 `/hooks` 中检查并信任对应脚本。权限事件只上报等候状态。

```json
{
  "hooks": {
    "UserPromptSubmit": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "PreToolUse": [{"matcher": "^(request_user_input|AskUserQuestion)$", "hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "PermissionRequest": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "PostToolUse": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "Stop": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "SessionEnd": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}],
    "Interrupt": [{"hooks": [{"type": "command", "command": "node C:/src/maneki-pet/packages/cli/dist/main.js hook codex --token-file C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"}]}]
  }
}
```

仅需回合完成通知时，也可使用 `~/.codex/config.toml` 顶层的 `notify`。已有 `notify` 的用户可使用上面的 Hook 配置保留原通知。

```toml
notify = ["node", "C:/src/maneki-pet/packages/cli/dist/main.js", "hook", "codex", "--token-file", "C:/Users/you/AppData/Roaming/com.manekipet.desktop/runtime/clients/codex.json"]
```

需要 MCP 工具时，另配对一个带 `bot` 预设的客户端，在 `[mcp_servers.maneki]` 下填写 `command`、`args`，在 `[mcp_servers.maneki.env]` 下填写该客户端的 `MANEKI_TOKEN_FILE`。 [Codex Hooks 文档](https://learn.chatgpt.com/docs/hooks)

右键小招点「用量」，或从托盘右键菜单直接进入。Codex 需要已登录的本机 CLI，套餐和额度只展示该账号返回的项目。点 Codex 行的 `•••` 看各周期与最近更新时间。刷新失败时，上次读数会标为旧数据。无需为此安装会话 Hook。

在「管理」或各来源详情里可开启「用量告急时提醒」。桌宠可见且空闲时会低频检查，额度剩余 10% 或更少时，同一窗口提醒一次。勿扰或有待答会话时，仍可手动查额度。OpenRouter 只给周期、未给具体重置时刻时，余额恢复到 10% 以上再降到阈值才重新提示。DeepSeek 需设置目标余额才会告急，未设置时只显示金额。无周期的余额提示间隔至少 12 小时。

### Google Antigravity 与多平台用量

在「用量」中还能查看其他平台的读数。

- **Google Antigravity** 在本机安装并登录官方 `agy` CLI（终端执行 `agy login`）后，Windows 优先通过 `agy --no-server usage --json` 读取各配额池，兼容旧版 `agy usage --json` 与 `agy -p /usage --output-format json`。用量查询进程默认跳过 CLI 后台更新检查，尊重已有 `AGY_CLI_DISABLE_AUTO_UPDATE` 设置。小招不探测未文档化端口，不读取私有凭证文件。
- **Kimi Code / 智谱 GLM（Z.ai） / DeepSeek / OpenRouter** 在「管理 → 添加更多平台」中选择平台，填入官方 API 密钥（可选国内站/海外站自动识别，DeepSeek 支持自定义目标余额）。密钥仅保存在本机 Runtime 的私有配置文件，只发往对应官方 HTTPS 域名。未配置前不会发出任何网络请求。

### ZCode

运行 `node $cli pair zcode --preset watchdog`，将输出路径设为上报进程的 `MANEKI_TOKEN_FILE`。在本机脚本中按宿主实际提供的事件调用 CLI，同一会话使用稳定的 ID：

```powershell
node $cli report --host zcode --session zcode-42 --project sample --phase waiting_input --summary "等待确认"
```

也可把带 `observe` 权限的凭证配置给本机 MCP 客户端，调用 `maneki_report_session`。这是显式上报入口，自动生命周期覆盖取决于本机 ZCode 提供的集成接口。

### dsh

在日常使用的 dsh 配置中执行 `/maneki status`。该命令只检查小招后台。没有这条命令时，先为当前配置安装 [dsh 插件](apps/dsh-plugin/README.md) 并重启 dsh。Desktop 用户通过桌面版自带入口管理插件。首次运行 `/maneki pair` 并确认后会自动连接，断线时可用 `/maneki connect` 重连。插件 `0.4.4` 支持并行提问和授权，最后一项回应后才退出待答。dsh 目前展示会话进度和待答，不提供订阅额度。需要 MCP 工具时，使用 [统一 MCP 配置示例](apps/dsh-plugin/mcp.patch.example.yml)。

### Orca bot

为运行在同一台 Windows 机器上的 Bot 配置上面的 stdio 服务及 `orca-bot` 凭证。可以先调用 `maneki_get_briefing`，再用 `maneki_say` 显示一句气泡或用 `maneki_remind` 安排本机提醒。若 Bot 的 MCP 执行环境在远端，则无法访问这个本机回环服务。ChatGPT Dots 同样在本机直连范围之外。

## 开发与验收

```powershell
corepack pnpm -r build
corepack pnpm -r typecheck
corepack pnpm -r test
cargo test --manifest-path apps/desktop/src-tauri/Cargo.toml
corepack pnpm --filter @maneki-pet/desktop tauri build --no-bundle
```

参阅[架构与协议](docs/architecture.md)、[路线图和验收状态](docs/roadmap.md)、[迭代交接](docs/handoff.md) 与 [ADR-0007](docs/adr/0007-v2-desktop-watchdog-and-body.md)。
