import type { ObservedSession, SessionObservationSource } from "@maneki-pet/core";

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
  rows.sort((a, b) => a.rank - b.rank || b.session.observedAt - a.session.observedAt);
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
