import { observationHostLabel, type ObservedSession, type SessionObservationSource } from "@maneki-pet/core";
import { assistantText } from "./assistant-text.js";

function priority(source: SessionObservationSource, session: ObservedSession): number {
  if (!source.connected) return 3;
  if (session.phase === "waiting_input") return 0;
  if (session.phase === "thinking" || session.phase === "working") return 1;
  return 2;
}

/** 计数覆盖本次快照全部会话，先排序再截断，避免新完成的任务挤走进行中的任务。 */
export function sessionBoard(sources: SessionObservationSource[], selected?: ObservedSession) {
  const rows = sources.flatMap(source => source.sessions.map(session => ({
    source, session, host: session.host ?? source.host ?? "dsh",
    rank: priority(source, session),
  })));
  rows.sort((a, b) => {
    if (a.rank !== b.rank) return a.rank - b.rank;
    // 已看见仍属于在线待答，只调整同组内的顺序，不改变计数或明确选择的目标。
    if (a.rank === 0 && !!a.session.acknowledged !== !!b.session.acknowledged) {
      return a.session.acknowledged ? 1 : -1;
    }
    return b.session.observedAt - a.session.observedAt;
  });
  const index = selected ? rows.findIndex(row => row.session === selected) : -1;
  if (index > 0) rows.unshift(rows.splice(index, 1)[0]!);
  return {
    rows,
    visible: rows.slice(0, 20),
    waiting: rows.filter(row => row.rank === 0).length,
    active: rows.filter(row => row.rank === 1).length,
    partial: rows.length > 20 || sources.some(source => source.truncated),
  };
}

export type SessionRow = ReturnType<typeof sessionBoard>["rows"][number];

export type SessionGrouping = "phase" | "host";

/** 截断后再分组。按首条记录的优先级排列各组，组内保留原顺序。定位项单独置顶。 */
export function groupSessions(visible: SessionRow[], mode: SessionGrouping, selected?: ObservedSession) {
  const groups = new Map<string | number, SessionRow[]>();
  for (const row of visible) {
    if (row.session === selected) continue;
    const key = mode === "phase" ? row.rank : row.host;
    const group = groups.get(key);
    if (group) group.push(row);
    else groups.set(key, [row]);
  }
  const items: { row: SessionRow; heading?: string }[] = [];
  const pinned = selected && visible.find(row => row.session === selected);
  if (pinned) items.push({ row: pinned });
  for (const rows of groups.values()) {
    const first = rows[0]!;
    const label = mode === "phase" ? assistantText.sessionGroups[first.rank]! : observationHostLabel[first.host];
    rows.forEach((row, i) => items.push(i ? { row } : { row, heading: assistantText.groupCount(label, rows.length) }));
  }
  return items;
}

/** 始终用整份看板消歧，概览收成两行后仍能分辨同名目录、同仓库和不同来源。 */
export function sessionLocation(row: SessionRow, rows: SessionRow[]) {
  const { source, session, host } = row;
  const sameName = rows.filter(other => other !== row && other.session.projectName === session.projectName);
  const projectName = session.projectName || assistantText.unknownProject;
  const project = sameName.length && session.projectParent ? `${session.projectParent}/${projectName}` : projectName;
  const sameHost = sameName.filter(other => other.host === host);
  const sameLocation = sameHost.filter(other => other.session.projectParent === session.projectParent);
  let identifier = "";
  if (sameLocation.length || (sameHost.length && !session.projectParent)) {
    const suffix = session.sessionId.slice(-8);
    const unique = sameLocation.every(other => other.session.sessionId.slice(-8) !== suffix);
    identifier = session.sessionId.length > 8 && unique ? `…${suffix}` : session.sessionId;
  }
  const origin = sameLocation.some(other => other.session.sessionId === session.sessionId)
    ? [source.profileId, source.clientId, source.sourceId].join(" / ") : "";
  return { project, identifier, origin };
}
