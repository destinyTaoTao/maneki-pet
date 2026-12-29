import { progressText as copy } from "./text.js";
import {
  observationHostLabel, sessionPhaseText, type PersonalReminder, type SessionObservationSource,
} from "@maneki-pet/core";
import type { AssistantSnapshot } from "../assistant-client.js";
import { sessionBoard, groupSessions, sessionLocation, type SessionGrouping, type SessionRow } from "../session-board.js";
import { isCodexSession, findCurrentSession, sessionTarget, type SessionTarget } from "../session-return.js";
import { assistant, type NativeApi } from "./api.js";
import { confirm, showGroup, plain, type Page, type Row, type Screen } from "./menu.js";

const statusText = { pending:copy.pending, sending:copy.sending, accepted:copy.accepted, failed:copy.failed, cancelled:copy.cancelled };
const shortTime = (at: number) => new Date(at).toLocaleString("zh-CN", { dateStyle: "short", timeStyle:"short" });

export function progressScreens(api: NativeApi, connections: Screen, presented: (rows: SessionTarget[]) => void, revision: () => number) {
  let grouping: SessionGrouping = "phase";
  const read = async (signal: AbortSignal): Promise<SessionObservationSource[]> => {
    const snapshot = await assistant<AssistantSnapshot>(api, "/snapshot?view=sessions", undefined, signal);
    return snapshot.observations ?? [];
  };

  // 首次配对会主动重建连接。配对完成后才把本次定位绑定到该连接。
  let location: { page: Page; paired: boolean } | undefined;
  async function locating(page: Page, run: () => Promise<void>) {
    const attempt = { page, paired: false };
    location = attempt;
    try {
      await api.pair();
      if (page.signal.aborted) return;
      attempt.paired = true;
      await run();
    } finally {
      if (location === attempt) location = undefined;
    }
  }
  function cancelLocation(reason: "hidden" | "disconnected") {
    if (location && (reason === "hidden" || location.paired)) location.page.close();
  }
  const reminder = (item: PersonalReminder): Screen => page => {
    const rows: Row[] = [{ label: statusText[item.status], detail: shortTime(item.remindAt) }];
    const chars = Array.from(plain(item.message, 4096));
    for (let i = 0; i < chars.length; i += 40) {
      rows.push({label: chars.slice(i, i+16).join(""), detail:chars.slice(i+16, i+40).join("")});
    }
    if (item.status === "failed") rows.push({ label: copy.retry, pick: () => page.go(confirm(copy.resend, copy.resendHint, async field => {
      await assistant(api, "/mutations", { requestId: crypto.randomUUID(), action:"reminder.retry", id:item.id, version:item.version });
      field.replace(next => next.show(copy.submitted, [{ label:copy.records, pick: () => next.replace(history) }]));
    })) });
    page.show(copy.details, rows);
  };
  const history: Screen = async page => {
    if (!page.refreshing) page.show(copy.history, [{ label: copy.reading }]);
    await api.pair();
    const { reminders } = await assistant<AssistantSnapshot>(api, "/snapshot", undefined, page.signal);
    const items = [...reminders].sort((a,b) => Number(!!b.latestDelivery)-Number(!!a.latestDelivery) || b.remindAt-a.remindAt);
    showGroup(page, copy.history + " · " + items.length, items, item => ({
      label: (item.latestDelivery ? copy.recent : "") + item.message,
      detail: shortTime(item.remindAt) + " · " + statusText[item.status],
      pick: () => page.go(reminder(item)),
    }), {label:copy.emptyLog, detail:copy.logHint}, {label:copy.refreshHistory, pick:page.reload});
  };

  async function currentSelection(page: Page, target: SessionTarget) {
    // 版本号也会因其他项目变化。快照在途被更新时再读一次，持续变化则退回进度页。
    for (let attempt = 0; attempt < 2; attempt++) {
      const at = revision();
      const sources = await read(page.signal);
      if (page.signal.aborted) return;
      const session = findCurrentSession(sources, target);
      if (!session) {
        page.replace(list(false, target));
        return;
      }
      if (revision() === at) return { sources, session };
    }
    page.replace(progress);
    return;
  }

  async function focus(page: Page, target: SessionTarget, direct = false) {
    let current = await currentSelection(page, target);
    if (!current) return;
    const { host, sessionId } = target;
    const methods = isCodexSession(host, sessionId) ? ["codex", "focus"] as const : ["focus"] as const;
    for (const method of methods) {
      const { session } = current;
      const args = method === "codex" ? { sessionId } : {
        host, projectName: session.projectName,
        ...(session.focusHint?.pid && { pid:session.focusHint.pid, focusPidAt:session.focusPidAt }),
        ...(session.focusHint?.app && { app:session.focusHint.app }),
      };
      const focused = await api.system<boolean>(method, args).catch(() => false);
      if (page.signal.aborted) return;
      // 成功和失败都复核。宿主返回时换轮事件可能还在路上。
      current = await currentSelection(page, target);
      if (!current) return;
      if (focused) return page.close();
    }
    if (direct) {
      const board = sessionBoard(current.sources, current.session);
      page.replace(details(board.rows[0]!, board.rows, true));
    } else page.go(info => info.show(copy.missing, [{label:copy.back, detail:copy.copyHint,pick:info.back}]));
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
      if (missed) rows.unshift({label:copy.missing, detail:copy.retryHint});
      if (row.rank <= 1) rows.push({label:copy.focus, detail:copy.checkFocus, pick:() => locating(page,()=>focus(page,target))});
      if (row.rank === 0 && session.selectionId && !session.acknowledged) {
        rows.push({ label:copy.seen, detail:copy.seenHint, pick: () => update("ack",page) });
      }
      rows.push({ label:copy.copy, detail: session.sessionId, pick:async () => {
        await api.system("copy", {text:plain([hostName,project,session.sessionId,origin].filter(Boolean).join(" / "),768)});
        page.go(done => done.show(copy.copied, [{label:copy.back,pick:done.back}]));
      } });
      if (session.selectionId) rows.push({label:copy.dismiss, detail:copy.dismissHint, pick:() => update("dismiss",page)});
      page.show(project, rows);
    };
  }

  // 快捷键只在本次触发时定位一次，返回或刷新列表不能重放切窗。
  const locate = (requested?: SessionTarget): Screen => page => locating(page, async () => {
    const sources = await read(page.signal);
    if (page.signal.aborted) return;
    const selected = requested && findCurrentSession(sources,requested);
    const board = sessionBoard(sources,selected);
    const first = requested ? board.rows.find(row => row.session === selected) : board.visible[0];
    if (!first || first.rank > 1) return page.replace(requested ? list(false, requested) : progress);
    return focus(page, sessionTarget(first), true);
  });

  const lists = new WeakSet<Screen>();
  function list(overview: boolean, changed?: SessionTarget) {
    const screen: Screen = page => showList(page, overview, changed);
    lists.add(screen);
    return screen;
  }
  async function showList(page: Page, overview: boolean, changed?: SessionTarget) {
    if (!page.refreshing) page.show(changed ? copy.changed : copy.progress, [{label:copy.loading}]);
    await api.pair();
    if (page.signal.aborted) return;
    const sources = await read(page.signal);
    if (page.signal.aborted) return;
    // 只为列表置顶同源的新待答。新一轮的操作必须由用户重新选择。
    const pinned = changed && findCurrentSession(sources, {
      clientId:changed.clientId, sourceId:changed.sourceId, host:changed.host, sessionId:changed.sessionId,
    });
    const board = sessionBoard(sources, pinned);
    const visible = overview ? board.rows.filter(r=>r.rank <= 1).slice(0,2) : board.visible;
    const rows: Row[] = [];
    if (changed) rows.push({label:pinned ? copy.updated : copy.stale,detail:copy.latest});
    if (!visible.length) rows.push({ label: overview ? copy.noActive : copy.empty,
      detail: copy.connectHint, pick:() => page.go(connections) });
    for (const {row,heading} of groupSessions(visible,grouping,pinned)) {
      const {project,identifier} = sessionLocation(row,board.rows);
      const {host,session} = row;
      rows.push({
        label: observationHostLabel[host]+" · "+project+(identifier ? " "+identifier:""),
        detail: [heading,session.acknowledged ? copy.acknowledged : sessionPhaseText[session.phase], session.summary].filter(Boolean).join(" · "),
        pick:() => page.go(details(row,board.rows)),
        presented:() => presented([sessionTarget(row)]),
      });
    }
    if (overview) rows.push({ label: copy.all(board.rows.length), pick:() => page.replace(progress) });
    else if (visible.length) {
      if (board.partial) rows.push({label:copy.truncated,detail:copy.partial});
      rows.push({label:grouping === "phase" ? copy.groupHost : copy.groupPhase,pick:() => {
        grouping = grouping === "phase" ? "host" : "phase"; page.reload();
      }});
    }
    rows.push({label:copy.history,pick:() => page.go(history)}, {label:copy.refresh,pick:page.reload});
    page.show(changed && !page.refreshing ? copy.changed : copy.count(board.waiting, board.active),rows);
  }
  const progress = list(false), overview = list(true);
  return {progress, overview, locate, cancelLocation, history,
    showingList:(screen: Screen | undefined) => !!screen && lists.has(screen)};
}
