# `@maneki-pet/dsh-plugin`（v2 精简版）

dsh 只读会话观察与小招管理插件。

## 安装

支持 dsh `0.2.1-rc.5`、`0.2.2-rc.1` 和 `0.2.2-rc.5`。

先在仓库根目录构建 workspace。下面以普通 CLI 的 `web` 配置为例，打包后请按实际输出替换版本和路径。安装后重启对应的 dsh。

```powershell
corepack pnpm --filter @maneki-pet/dsh-plugin pack
dsh plugin --profile web add 'C:\src\maneki-pet\apps\dsh-plugin\maneki-pet-dsh-plugin-0.4.4.tgz'
```

**DeepSeek Harness Desktop** 的 `desktop` 配置由桌面版专管。以 dsh `0.2.2-rc.5` 为例，先启动一次 Desktop 完成初始化，再完全退出。使用 Desktop 自带的 dsh 入口执行 `plugin --profile desktop add <插件包路径>`，全局 npm 安装的 `dsh` 无法管理该配置。更新后重新启动 Desktop。

宿主的 `--profile` 决定插件装到哪里。插件自己的 `profileId` 用于区分小招的配对身份，多份配置并用时请分别设置。

插件 0.4.4 在 Windows 收到本机 Runtime 的支持信号后，才会在快照中附带 dsh 进程号和宿主应用类型。小招只用这些内存线索查找已有窗口，不保存窗口标题和完整目录。匹配失败时，仍可在看板查看项目和会话标识。旧版 Runtime 继续接收进度。

配合桌面版 `0.2.0-alpha.6`，插件用事件序号区分等待轮次。部分回答后保留「已看见」或「忽略」，新的等待会重新招手。快速关闭再打开同一会话时，插件会先确认旧会话已从看板移除。仅升级桌面而未更新插件时，连续在线期间被合并的两轮等待仍可能无法区分。

## 命令

- `/maneki pair` 首次通过本机原生确认窗口配对 dsh，确认后自动连接，仅授予 `observe,express` 权限
- `/maneki connect`：连接或按需启动共享小招 Runtime
- `/maneki show` / `/maneki assistant`：唤起桌宠或打开守夜与提醒面板
- `/maneki status`：检查小招后台状态
- `/maneki quit`：明确退出小招后台（不影响 dsh 自身会话）

旧版只持有 `express` 的 dsh 凭证需要重新授权观察。可在桌宠设置中撤销旧凭证，在插件配置中选择新的 `profileId`，再运行 `/maneki pair`。

## 只读会话观察

插件只展示当前 profile 的主会话。dsh 释放会话时，小招随即从看板移除该会话。遇到并行提问或授权，最后一项得到回应后才结束待答。小招只匹配请求标识，不读取问答正文或工具输出。

手工接入可通过 [观察配置示例](./observer.patch.example.yml) 加载插件，用 `MANEKI_TOKEN_FILE` 指向独立客户端凭证。支持逐会话观察的 Runtime 仅需 `observe`。建议授予 `observe,express` 以兼容旧版 Runtime。旧端点或仅有 `express` 的凭证只联动表情。手工模式不开放上面的管理命令。

## 让 dsh 使用小招表达、简报与本机提醒（1 个 MCP）

运行一次统一配对命令：

```powershell
node packages/cli/dist/main.js pair dsh-bot --preset bot
```

再按 [mcp.patch.example.yml](./mcp.patch.example.yml) 配置唯一 `maneki` MCP 服务即可同时获得状态表达、桌宠冒泡、跨 Agent 简报与单次/重复本机提醒工具。
