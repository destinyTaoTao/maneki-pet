# `@maneki-pet/dsh-plugin`（v2 精简版）

dsh 只读会话观察与小招管理插件。

## 安装

支持 dsh `0.2.1-rc.5`、`0.2.2-rc.1` 和 `0.2.2-rc.5`。

在仓库根目录构建 workspace，再打包插件。将命令中的版本和路径替换为打包输出，重启对应 dsh profile。

```powershell
corepack pnpm --filter @maneki-pet/dsh-plugin pack
dsh plugin --profile web add 'C:\src\maneki-pet\apps\dsh-plugin\maneki-pet-dsh-plugin-0.4.0.tgz'
```

## 命令

- `/maneki pair`：首次通过本机原生确认窗口配对 dsh（仅授予 `observe,express` 权限）
- `/maneki connect`：连接或按需启动共享小招 Runtime
- `/maneki show` / `/maneki assistant`：唤起桌宠或打开守夜与提醒面板
- `/maneki status`：检查小招后台状态
- `/maneki quit`：明确退出小招后台（不影响 dsh 自身会话）

旧版只持有 `express` 的 dsh 凭证需要重新授权观察。可在桌宠设置中撤销旧凭证，在插件配置中选择新的 `profileId`，再运行 `/maneki pair`。

## 让 dsh 使用小招表达、简报与本机提醒（1 个 MCP）

运行一次统一配对命令：

```powershell
node packages/cli/dist/main.js pair dsh-bot --preset bot
```

再按 [mcp.patch.example.yml](./mcp.patch.example.yml) 配置唯一 `maneki` MCP 服务即可同时获得状态表达、桌宠冒泡、跨 Agent 简报与单次/重复本机提醒工具。
