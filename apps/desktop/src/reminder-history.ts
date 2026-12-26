import { validTimeZone, type PersonalReminder } from "@maneki-pet/core";
import { assistantText as t } from "./assistant-text.js";
import { button, el } from "./panel-elements.js";

const PAGE = 12;

/** 只在用户展开时渲染通知正文，收起、断连或关闭面板时释放节点。 */
export function createReminderHistory(retry: (id: string, version: number) => Promise<void>) {
  const root = el("details");
  root.className = "reminder-history";
  root.hidden = true;
  const title = el("summary");
  const list = el("ol");
  const more = button(t.reminderMore, () => {
    limit += PAGE;
    render();
    if (more.hidden) title.focus();
  });
  root.append(title, list, more);
  let rows: PersonalReminder[] = [];
  let limit = PAGE;
  const retrying = new Set<string>();

  function render() {
    more.hidden = !root.open || rows.length <= limit;
    if (!root.open) {
      list.replaceChildren();
      limit = PAGE;
      return;
    }
    list.replaceChildren(...rows.slice(0, limit).map(row => {
      const item = el("li");
      const failed = row.status === "failed";
      item.dataset.status = row.status;
      const status = failed
        ? row.code === "notifications_blocked" ? t.reminderBlocked : t.reminderFailed
        : t.reminderAccepted;
      const zone = validTimeZone(row.timeZone) ? row.timeZone : "UTC";
      const at = new Date(row.remindAt).toLocaleString("zh-CN", { timeZone: zone, hour12: false });
      item.append(el("p", row.message), el("small", t.reminderMeta(status, at, zone, !!row.latestDelivery)));
      if (failed) {
        const again = button(t.reminderRetry, () => {
          if (retrying.has(row.id)) return;
          retrying.add(row.id);
          again.disabled = true;
          void retry(row.id, row.version).finally(() => {
            retrying.delete(row.id);
            again.disabled = false;
            if (root.open && !list.contains(again)) render();
          });
        });
        again.disabled = retrying.has(row.id);
        item.append(again);
      }
      return item;
    }));
  }
  root.addEventListener("toggle", render);
  return {
    root,
    update(reminders: PersonalReminder[]) {
      const next = reminders.filter(row => row.status === "accepted" || row.status === "failed");
      if (next.length === rows.length && next.every((r, i) => {
        const previous = rows[i]!;
        return previous.id === r.id && previous.version === r.version && previous.latestDelivery === r.latestDelivery;
      })) return;
      rows = next;
      root.hidden = rows.length === 0;
      if (root.hidden) root.open = false;
      title.textContent = t.reminderHistory(rows.length, rows.filter(row => row.status === "failed").length);
      render();
    },
  };
}
