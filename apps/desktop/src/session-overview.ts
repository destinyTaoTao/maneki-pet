import { observationHostLabel, type PetState, type SessionObservationSource } from "@maneki-pet/core";
import { button, el, syncChildren } from "./panel-elements.js";
import { sessionBoard, sessionLocation } from "./session-board.js";
import { isCodexSession, type SessionTarget } from "./session-return.js";
import { assistantText } from "./assistant-text.js";
import { uiText as t } from "./ui-text.js";

/** 省略共同前缀，保留差异前的两个字符。按码点取片段，避免切开中文扩展字符。 */
function distinguish(left: string, right: string, limit?: number): [string, string] {
  const a = Array.from(left), b = Array.from(right);
  let offset = 0;
  while (offset < a.length && a[offset] === b[offset]) offset++;
  const start = offset > 3 ? offset - 2 : 0;
  const slice = (value: string[]) => (start ? "…" : "") + value.slice(start, limit ? start + limit : undefined).join("");
  return [slice(a), slice(b)];
}

function overviewRows(sources: SessionObservationSource[]) {
  const { rows, waiting, active } = sessionBoard(sources);
  const items = rows.slice(0, Math.min(2, waiting + active)).map(row => {
    const { source, session, host } = row;
    const phase = session.phase === "waiting_input" || session.phase === "thinking" ? session.phase : "working";
    const target = {
      clientId: source.clientId, sourceId: source.sourceId, host, sessionId: session.sessionId, phase,
      ...(session.selectionId ? { selectionId: session.selectionId } : {}),
    } satisfies SessionTarget;
    const { project, origin, identifier } = sessionLocation(row, rows);
    const seen = phase === "waiting_input" && session.acknowledged;
    return {
      target, project, origin, host: observationHostLabel[host],
      identifier: origin ? `…${target.sourceId.slice(-6)}` : identifier,
      phase: t.overviewPhases[phase], seen,
    };
  });
  const [a, b] = items;
  if (a && b && a.host === b.host && a.project === b.project &&
      a.identifier.slice(0, 9) === b.identifier.slice(0, 9)) {
    const field = (["sessionId", "clientId", "sourceId"] as const).find(key => a.target[key] !== b.target[key]);
    if (field) [a.identifier, b.identifier] = distinguish(a.target[field], b.target[field], 7);
  }
  return { items, waiting, active, more: rows.length - items.length, truncated: sources.some(s => s.truncated) };
}

/** 只在明确展开时读取。合并在途更新，关闭后不保留会话或接收上一轮响应。 */
export function createSessionOverview(deps: {
  read(signal: AbortSignal): Promise<SessionObservationSource[]>;
  canReturn(): boolean;
  canFocusHost?(): boolean;
  openBoard(): void;
  locate(target: SessionTarget): void;
  presented(targets: SessionTarget[]): void;
  onToggle(): void;
  focusPet?(): void;
}) {
  const entry = button(t.overview, open);
  entry.className = "overview-entry";
  entry.hidden = true;
  const root = el("aside");
  root.className = "session-overview";
  root.id = "session-overview";
  root.hidden = true;
  root.setAttribute("aria-label", t.overview);
  entry.setAttribute("aria-controls", root.id);
  entry.setAttribute("aria-expanded", "false");
  const header = el("header");
  const count = el("strong");
  count.setAttribute("role", "status");
  const board = button(t.overviewMore(0, false), deps.openBoard);
  board.title = t.openWatchdog;
  const collapse = button("", () => close(true));
  collapse.className = "overview-close";
  collapse.setAttribute("aria-label", t.closeOverview);
  collapse.title = t.closeOverview;
  header.append(count, board, collapse);
  const list = el("div");
  root.append(header, list);
  let request: AbortController | undefined;
  let openedAt: number | undefined;
  let dirty = false;
  let rendered: { choice: HTMLButtonElement; name: HTMLElement; signature: string }[] = [];
  let runningSince: number | undefined;
  let available = false;
  let empty = false;
  let lastState: PetState | undefined;

  function setEntry(state: PetState | undefined, unobstructed: boolean) {
    const running = state === "working" || state === "thinking";
    runningSince = running ? runningSince ?? performance.now() : undefined;
    if (state !== lastState) empty = false;
    lastState = state;
    const active = running || state === "waiting_input";
    available = unobstructed && active;
    const minutes = runningSince === undefined ? 0 : Math.floor((performance.now() - runningSince) / 60_000);
    const label = state === "waiting_input" ? t.overviewWaiting : minutes >= 5 ? t.overviewBusy(minutes)
      : state === "thinking" ? t.overviewPhases.thinking : t.overviewPhases.working;
    if (entry.textContent !== label) {
      entry.textContent = label;
      entry.setAttribute("aria-label", `${t.overview}，${label}`);
    }
    entry.hidden = !available || empty || !root.hidden;
    // 首次配对升级事件流时会重新同步快照。暂时未知只隐藏入口，保留用户已打开的概览。
    // 真正断线或窗口隐藏时，主页面会另行关闭概览并取消读取。
    if (state !== undefined && !active && !root.hidden) close(root.contains(document.activeElement));
  }

  function render(sources: SessionObservationSource[]) {
    const { items, waiting, active, more, truncated } = overviewRows(sources);
    // 外部 Bot 的短时表达也可驱动动画。确认没有活动会话后，等下一条观察再显示入口。
    empty = items.length === 0;
    const label = t.overviewCount(waiting, active) || t.overview;
    if (count.textContent !== label) count.textContent = label;
    const link = t.overviewMore(more, truncated);
    if (board.textContent !== link) {
      board.textContent = link;
      board.setAttribute("aria-label", `${t.openWatchdog}，${link}`);
    }
    deps.presented(items.map(item => item.target));
    const focused = list.contains(document.activeElement) ? (document.activeElement as HTMLElement).dataset.key : undefined;
    const canReturn = deps.canReturn();
    const canFocusHost = deps.canFocusHost?.() ?? false;
    const nodes = items.map((item, index) => {
      const previous = rendered[index];
      const signature = JSON.stringify([canReturn, canFocusHost, item]);
      if (previous?.signature === signature) return previous;
      const { target, project, host, identifier, origin, phase, seen } = item;
      const directCodex = canReturn && isCodexSession(target.host, target.sessionId);
      const key = JSON.stringify(target);
      // 同一位置只保留同一目标。换行或换轮次时，按下中的点击不能转到新目标。
      const choice = previous?.choice.dataset.key === key ? previous.choice : button("", () => deps.locate(target));
      choice.className = "overview-session";
      choice.dataset.phase = target.phase;
      choice.dataset.key = key;
      const actionHint = directCodex ? assistantText.returnToCodex : canFocusHost ? assistantText.focusHostWindow : t.viewSession;
      choice.title = [host, project, target.sessionId, origin, phase, seen && t.overviewSeen,
        actionHint].filter(Boolean).join(" · ");
      choice.setAttribute("aria-label", choice.title);
      const name = el("strong", project);
      choice.replaceChildren(el("span", host), name);
      if (identifier) choice.append(el("small", identifier));
      const status = el("span", phase);
      if (seen) status.append(el("small", t.overviewSeen));
      choice.append(status);
      return { choice, name, signature };
    });
    if (nodes.length && nodes.length === rendered.length && nodes.every((node, i) => node === rendered[i])) return;
    syncChildren(list, nodes.length ? nodes.map(node => node.choice) : [el("p", t.overviewEmpty)]);
    rendered = nodes;
    const names = nodes.map(({ name }, index) => {
      const project = items[index]!.project;
      if (name.textContent !== project) name.textContent = project;
      return name;
    });
    const [first, second] = names;
    if (first?.textContent && second?.textContent && first.textContent !== second.textContent &&
        names.some(name => name.scrollWidth > name.clientWidth)) {
      [first.textContent, second.textContent] = distinguish(first.textContent, second.textContent);
    }
    if (focused && !list.contains(document.activeElement)) {
      (nodes.find(n => n.choice.dataset.key === focused)?.choice ?? collapse).focus({ preventScroll: true });
    }
  }

  async function refresh(): Promise<void> {
    if (root.hidden) {
      empty = false;
      entry.hidden = !available;
      return;
    }
    if (request) { dirty = true; return; }
    const current = new AbortController();
    request = current;
    try {
      do {
        dirty = false;
        let sources: SessionObservationSource[];
        try { sources = await deps.read(current.signal); }
        catch {
          if (current.signal.aborted) return;
          if (dirty) continue;
          rendered = [];
          if (list.contains(document.activeElement)) collapse.focus();
          count.textContent = t.overviewFailed;
          board.textContent = t.overviewMore(0, false);
          board.setAttribute("aria-label", t.openWatchdog);
          list.replaceChildren(button(t.retryOverview, () => void refresh()));
          return;
        }
        if (current.signal.aborted) return;
        if (!dirty) render(sources);
      } while (dirty);
    } finally {
      if (request === current) request = undefined;
    }
  }

  function open() {
    if (!root.hidden) return;
    openedAt = performance.now();
    entry.hidden = true;
    root.hidden = false;
    entry.setAttribute("aria-expanded", "true");
    count.textContent = t.overviewLoading;
    board.textContent = t.overviewMore(0, false);
    board.setAttribute("aria-label", t.openWatchdog);
    deps.onToggle();
    collapse.focus({ preventScroll: true });
    void refresh();
  }

  function close(restoreFocus = false) {
    if (root.hidden) return;
    openedAt = undefined;
    request?.abort();
    request = undefined;
    rendered = [];
    root.hidden = true;
    list.replaceChildren();
    entry.setAttribute("aria-expanded", "false");
    entry.hidden = !available || empty;
    deps.onToggle();
    if (restoreFocus) {
      if (entry.hidden) deps.focusPet?.();
      else entry.focus({ preventScroll: true });
    }
  }

  return {
    entry, root, open, close, refresh, setEntry,
    // 展开时焦点落在收起按钮。一旦用户开始选择会话，失焦就按正常节奏处理。
    get initialFocusAt() { return document.activeElement === collapse ? openedAt : undefined; },
  };
}
