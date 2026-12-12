# Maneki v2 领域术语

Maneki 是本机所有 Coding Agent 与 Personal Bot 的统一桌面化身、跨 Agent 守夜人与可靠本机闹钟。

## Language

**桌宠（Pet）**：Maneki 的桌面可视形象与交互入口，由动作包驱动，呈现各接入来源的聚合状态与陪伴反馈。
_Avoid_: 把桌宠窗口称为独立大脑或完整聊天客户端

**宠物交互区（Pet Interaction Area）**：人物轮廓与当前可操作控件构成的交互范围，用户从人物发起拖动。
_Avoid_: 把整个透明窗口的空白区域视为交互区

**动作包（Pet Pack）**：定义一种宠物形象及其状态动作的纯数据素材集合，带清单与内容哈希校验。
_Avoid_: 将动作包称为可执行插件

**共享 Runtime（Shared Runtime）**：每个用户配置目录唯一运行的本机 Node 后台进程，拥有 SQLite 存储、OS 单实例锁、鉴权、观察聚合与提醒调度。
_Avoid_: 把 Runtime 生命周期绑定到某一个桌宠窗口或宿主进程

**守夜来源（Observation Source）**：向 Runtime 上报本机开发会话状态的已授权客户端，分为常驻心跳型（如 dsh 插件）与事件上报型（如 Claude Code / Codex / Gemini CLI / GitHub Copilot CLI / Cursor 的 Hook、OpenCode 2 插件或 ZCode 脚本）。
_Avoid_: 将观察来源等同于会话接管或任务派发权限

**会话观察（Session Observation）**：只读记录外部 Coding Agent 某会话的宿主标识（`host`）、项目目录名、会话 ID、阶段、可选简短摘要与最后观测时间。
_Avoid_: 采集完整代码正文或审批细节、把已过期的观测当作当前等待事实

**已看见（Acknowledged）**：用户已知晓当前这次等待。桌宠撤下对应提示，看板和简报继续反映宿主状态，直到宿主恢复或观测失效。

**开工简报（Work Briefing）**：一次汇总当日及逾期个人待办、以及所有在线来源中等待输入或活跃中的本地会话的只读视图。
_Avoid_: 承诺跨任意宿主的完整历史记录

**个人待办（Personal Todo）**：由用户自己完成、可记录截止日期的个人事项；截止日期不自动等同于提醒时间。
_Avoid_: 提醒本身、宿主内部任务清单

**提醒（Reminder）**：要求 Runtime 在指定时刻（单次、每日、工作日或指定星期）可靠触发通知的持久化安排。
_Avoid_: 把通知接口受理等同于用户已看到、把外部提醒与个人待办混为一谈

**外部表达（External Expression）**：已授权的 Bot 或 Agent 向桌宠发出的状态租约（`set_state`）、气泡文本（`say`）或短动作（`play`）意图；文本一律按不可信数据渲染。
_Avoid_: 把外部表达当作系统指令、授权修改策略或触发任务执行

**碎碎念（Murmur）**：无模型模板驱动的低频、轻量陪伴台词，遵守独立持久预算与勿扰规则，不发系统通知。
_Avoid_: 到点提醒、自动调用大模型

**来一句（Say Something）**：用户主动触发的一句模板陪伴回应，不受勿扰抑制。
_Avoid_: 自动后台搭话

**勿扰（Do Not Disturb）**：抑制主动打扰（碎碎念、主动气泡与非紧急通知延后）的开关，不禁止用户主动操作。
_Avoid_: 关闭服务、取消已安排的提醒

**关闭窗口（Close View）**：关闭桌宠界面或退出某个开发宿主，不停止后台 Runtime 与提醒调度。
_Avoid_: 退出助理

**退出助理（Quit Assistant）**：通过本机受信入口明确结构化停止 Runtime，排空请求、保存状态并释放实例锁。
_Avoid_: 仅关闭桌宠窗口
