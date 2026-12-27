import {
  observationHostLabel, sessionPhaseText, type PersonalReminder, type SessionObservationSource,
} from "@maneki-pet/core";
import type { AssistantSnapshot } from "../assistant-client.js";
import { sessionBoard, groupSessions, sessionLocation, type SessionGrouping, type SessionRow } from "../session-board.js";
import { isCodexSession, findCurrentSession, sessionTarget, type SessionTarget } from "../session-return.js";
import { assistant, type NativeApi } from "./api.js";
import { confirm, plain, type Page, type Row, type Screen } from "./menu.js";

const statusText = { pending:"待提醒", sending:"投递中", accepted:"系统已接收", failed:"投递失败", cancelled:"已取消" };
const shortTime = (at: number) => new Date(at).toLocaleString("zh-CN", { dateStyle: "short", timeStyle:"short" });

export function progressScreens(api: NativeApi, connections: Screen, presented: (rows: SessionTarget[]) => void, revision: () => number) {
  let grouping: SessionGrouping = "phase";
  const read = async (signal: AbortSignal): Promise<SessionObservationSource[]> => {
    await api.pair();
    const snapshot = await assistant<AssistantSnapshot>(api, "/snapshot?view=sessions", undefined, signal);
    return snapshot.observations ?? [];
  };
  const reminder = (item: PersonalReminder): Screen => page => {
    const rows: Row[] = [{ label: statusText[item.status], detail: shortTime(item.remindAt) }];
    const chars = Array.from(plain(item.message, 4096));
    for (let i = 0; i < chars.length; i += 40) {
      rows.push({label: chars.slice(i, i+16).join(""), detail:chars.slice(i+16, i+40).join("")});
    }
    if (item.status === "failed") rows.push({ label: "重试提醒", pick: () => page.go(confirm("重新投递", "按原来的内容重试这条提醒", async field => {
      await assistant(api, "/mutations", { requestId: crypto.randomUUID(), action:"reminder.retry", id:item.id, version:item.version });
      field.replace(next => next.show("已提交重试", [{ label:"查看记录", pick: () => next.replace(history) }]));
    })) });
    page.show("提醒详情", rows);
  };
  const history: Screen = async page => {
    if (!page.refreshing) page.show("提醒记录", [{ label: "正在读取…" }]);
    await api.pair();
    const { reminders } = await assistant<AssistantSnapshot>(api, "/snapshot", undefined, page.signal);
    const items = [...reminders].sort((a,b) => Number(!!b.latestDelivery)-Number(!!a.latestDelivery) || b.remindAt-a.remindAt);
    let offset = 0;
    function render() {
      const rows: Row[] = items.slice(offset,offset+20).map(item => ({
        label: (item.latestDelivery ? "最近 · " : "") + item.message, detail: shortTime(item.remindAt) + " · " + statusText[item.status],
        pick: () => page.go(reminder(item)),
      }));
      if (!items.length) rows.push({label:"还没有提醒记录",detail:"本机收到的提醒会显示在这里"});
      if (offset > 0) rows.push({label:"上一组", pick:() => {offset -= 20;render();}});
      if (offset+20 < items.length) rows.push({label:"下一组", pick:() => {offset += 20;render();}});
      rows.push({label:"刷新记录",pick:page.reload});
      page.show("提醒记录 · " + items.length, rows);
    }
    render();
  };

  async function focus(page: Page, target: SessionTarget, fallback?: Screen) {
    const at = revision();
    const session = findCurrentSession(await read(page.signal), target);
    if (page.signal.aborted) return;
    if (!session || revision() !== at) {
      page.show("会话有变化", [{label:"刷新进度",pick:page.back}]);
      return;
    }
    const { host, sessionId } = target;
    const codex = isCodexSession(host, sessionId) &&
      await api.system<boolean>("codex", {sessionId}).catch(() => false);
    if (page.signal.aborted) return;
    const window = !codex && revision() === at && await api.system<boolean>("focus", {
      host, projectName: session.projectName,
      ...(session.focusHint?.pid && { pid:session.focusHint.pid, focusPidAt:session.focusPidAt }),
      ...(session.focusHint?.app && { app:session.focusHint.app }),
    }).catch(() => false);
    if (codex || window) page.close();
    else if (fallback) page.replace(fallback);
    else page.go(info => info.show("未定位到宿主窗口", [{label:"返回会话", detail:"可复制定位信息",pick:info.back}]));
  }

  function details(row: SessionRow, all: SessionRow[], missed = false): Screen {
    const { host, session, source } = row;
    const target = sessionTarget(row);
    const {project, origin} = sessionLocation(row, all);
    const hostName = observationHostLabel[host];
    return page => {
      const update = async (action: "ack"|"dismiss", current: Page) => {
        await api.exchange("POST", "/v1/observations/" + action, {
          clientId:source.clientId, sourceId:source.sourceId, host, sessionId:session.sessionId, sequence:session.sequence,
          ...(session.selectionId && { selectionId:session.selectionId }),
        });
        current.back();
      };
      const rows: Row[] = [{
        label: hostName + " · " + sessionPhaseText[session.phase], detail: session.summary || session.sessionId,
      }];
      if (missed) rows.unshift({label:"未定位到宿主窗口", detail:"可复制定位信息，或手动重试"});
      if (row.rank <= 1) rows.push({label:"返回宿主", detail:"重新核对后切换窗口", pick:() => focus(page,target)});
      if (row.rank === 0 && session.selectionId && !session.acknowledged) {
        rows.push({ label:"标记已看见", detail:"仅更新小招中的提示", pick: () => update("ack",page) });
      }
      rows.push({ label:"复制定位信息", detail: session.sessionId, pick:async () => {
        await api.system("copy", {text:plain([hostName,project,session.sessionId,origin].filter(Boolean).join(" / "),768)});
        page.go(done => done.show("已复制", [{label:"返回会话",pick:done.back}]));
      } });
      if (session.selectionId) rows.push({label:"从列表移除", detail:"宿主任务会继续运行", pick:() => update("dismiss",page)});
      page.show(project, rows);
    };
  }

  const list = (overview: boolean, requested?: SessionTarget, jump = false): Screen => async page => {
    if (!jump && !page.refreshing) page.show("进度", [{label:"正在查看会话…"}]);
    const sources = await read(page.signal);
    if (page.signal.aborted) return;
    const selected = requested && findCurrentSession(sources,requested);
    const board = sessionBoard(sources,selected);
    const visible = overview ? board.rows.filter(r=>r.rank <= 1).slice(0,2) : board.visible;
    const first = selected ? visible.find(row => row.session === selected) : !requested ? visible[0] : undefined;
    if (jump && first && first.rank <= 1) {
      return focus(page,sessionTarget(first),details(first, board.rows, true));
    }
    const rows: Row[] = [];
    if (requested && !selected) rows.push({label:"原会话已变化",detail:"下面是最新进度"});
    if (!visible.length) rows.push({ label: overview ? "暂时没有活跃会话" : "还没收到会话进度",
      detail: "按需连接 Agent，任务进度会显示在这里", pick:() => page.go(connections) });
    for (const {row,heading} of groupSessions(visible,grouping,selected)) {
      const {project,identifier} = sessionLocation(row,board.rows);
      const {host,session} = row;
      rows.push({
        label: observationHostLabel[host]+" · "+project+(identifier ? " "+identifier:""),
        detail: [heading,session.acknowledged ? "已看见" : sessionPhaseText[session.phase], session.summary].filter(Boolean).join(" · "),
        pick:() => page.go(details(row,board.rows)),
        presented:() => presented([sessionTarget(row)]),
      });
    }
    if (overview) rows.push({ label: "全部进度（" + board.rows.length + "）", pick:() => page.replace(progress) });
    else if (visible.length) {
      if (board.partial) rows.push({label:"优先显示前 20 条",detail:"部分来源或列表已截断"});
      rows.push({label:grouping === "phase" ? "按宿主分组" : "按状态分组",pick:() => {
        grouping = grouping === "phase" ? "host" : "phase"; page.reload();
      }});
    }
    rows.push({label:"提醒记录",pick:() => page.go(history)}, {label:"刷新进度",pick:page.reload});
    page.show("进度 · " + board.waiting + " 待答 · " + board.active + " 进行中",rows);
  };
  const progress: Screen = list(false);
  return {progress, overview:list(true), locate:(target?:SessionTarget)=>list(false,target,true), history};
}
