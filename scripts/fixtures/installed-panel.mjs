import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync, realpathSync } from "node:fs";
import { join } from "node:path";

// 仅在已验证的隔离安装目录上显式启用。通过正式接口排到同一毫秒，会产生一条 Windows 测试通知。
async function scheduleBatch(appdata) {
  const credential = join(appdata, "com.manekipet.desktop/runtime/assistant-client.json");
  assert.equal(realpathSync(credential), credential);
  const { token } = JSON.parse(readFileSync(credential, "utf8"));
  assert.ok(typeof token === "string" && token.length > 20);
  const id = randomUUID().slice(0, 8);
  const messages = Array.from({ length: 6 }, (_, i) => "小招验收 " + id + " <b>" + (i + 1) + "/6</b>");
  const remindAt = Date.now() + 5000;
  for (const [i, message] of messages.entries()) {
    const res = await fetch("http://127.0.0.1:18100/v1/assistant/mutations", {
      method: "POST", redirect: "error", signal: AbortSignal.timeout(3000),
      headers: { authorization: "Bearer " + token, "content-type": "application/json" },
      body: JSON.stringify({ action: "reminder.create", requestId: "panel-" + id + "-" + i, message, remindAt }),
    });
    await res.body?.cancel();
    assert.equal(res.status, 200);
  }
  assert.ok(Date.now() < remindAt, "all six reminders scheduled before due time");
  return messages;
}

function menuGeometry() {
  const items = [...document.querySelectorAll(".orbit-item")].filter(el => el.checkVisibility());
  if (items.length !== 5) return;
  const hits = items.map(item => {
    const disc = item.querySelector(".orbit-disc").getBoundingClientRect();
    const label = item.querySelector(".orbit-label").getBoundingClientRect();
    const x = disc.left + disc.width / 2;
    const at = y => document.elementFromPoint(x, y)?.closest(".orbit-item");
    return at(disc.top + disc.height / 2) === item && at(label.top + label.height / 2) === item &&
      label.top > disc.bottom && !at((disc.bottom + label.top) / 2);
  });
  return hits.every(Boolean) && items.map(el => el.dataset.orbit);
}

export async function verifyInstalledPanel({ cdp, evidence, appdata, until, openBoard, testToast }) {
  const evaluate = (page, fn) => page.evaluate("(" + fn.toString() + ")()");
  const cards = () => [...document.querySelectorAll(".usage-cards-stack > [data-provider]")]
    .filter(el => el.checkVisibility()).map(card => card.dataset.provider);
  const summary = () => [...document.querySelectorAll(".usage-summary-row")]
    .filter(el => el.checkVisibility()).map(row => row.dataset.provider);
  const stored = () => JSON.parse(localStorage.getItem("maneki.usageProviderOrder") || "[]");
  const openMenu = async () => {
    await evaluate(cdp, () => {
      const button = document.querySelector(".pet-button");
      if (button.getAttribute("aria-expanded") !== "true") {
        button.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
      }
    });
    return until(() => evaluate(cdp, menuGeometry), "five menu icons and labels with transparent gaps");
  };
  async function openUsage(expected) {
    const icons = await openMenu();
    await evaluate(cdp, () => document.querySelector('[data-orbit="usage"] .orbit-disc').click());
    const order = await until(async () => {
      const names = await evaluate(cdp, summary);
      if (names.length >= 3) return names;
    }, "usage summary");
    if (expected) assert.deepEqual(order, expected);
    await evaluate(cdp, () => document.querySelector(".usage-summary-details").click());
    const page = await openBoard();
    await until(async () => {
      const names = await evaluate(page, cards);
      return names.length === order.length && await page.evaluate('document.querySelector(".usage-sort-toggle")?.checkVisibility()');
    }, "standalone usage cards");
    assert.deepEqual(await evaluate(page, cards), order);
    return { page, order, icons };
  }
  async function close(page) {
    try {
      await page.evaluate('setTimeout(() => [...document.querySelectorAll("#watchdog-panel button")].find(b => b.textContent === "回到桌宠").click(), 0); true');
      await until(() => page.socket.readyState === WebSocket.CLOSED, "standalone panel destroyed");
    } finally { page.socket.close(); }
  }

  const { page, order, icons } = await openUsage();
  const next = [order[1], order[0], ...order.slice(2)];
  const origin = await page.evaluate("performance.timeOrigin");
  await evaluate(page, () => {
    document.querySelector(".usage-sort-toggle").click();
    const down = [...document.querySelectorAll(".usage-card-order-btn")].find(el => el.checkVisibility() && !el.disabled);
    if (!down || down.textContent !== "↓") throw new Error("missing first card down button");
    down.click();
  });
  await until(async () => {
    const saved = await evaluate(cdp, stored);
    return saved.length === 7 && new Set(saved).size === saved.length && saved[0] === next[0];
  }, "primary WebView accepted and stored the new order");
  assert.deepEqual(await evaluate(page, cards), next);
  await close(page);
  const reopened = await openUsage(next);
  assert.notEqual(await reopened.page.evaluate("performance.timeOrigin"), origin);
  await reopened.page.capture(join(evidence, "usage-reopened.png"));
  await close(reopened.page);
  const proof = { icons, order, reopened: next };
  if (!testToast) return proof;

  await openMenu();
  await evaluate(cdp, () => document.querySelector(".quick-watch .orbit-label").click());
  const board = await openBoard();
  try {
    const messages = await scheduleBatch(appdata);
    const rows = await until(async () => {
      const items = await evaluate(board, () => {
        const history = document.querySelector(".reminder-history");
        if (!history?.checkVisibility()) return [];
        history.open = true;
        return [...history.querySelectorAll("li")].filter(li => li.querySelector("small").textContent.includes("最近一批"))
          .map(li => ({ message: li.querySelector("p").textContent, status: li.dataset.status, markup: !!li.querySelector("b") }));
      });
      if (items.length === messages.length && items.every(item => messages.includes(item.message))) return items;
    }, "six grouped reminders in the installed watchdog", 20000);
    assert.deepEqual(rows.map(item => item.message).sort(), messages.sort());
    assert.ok(rows.every(item => item.status === "accepted" && !item.markup));
    await board.capture(join(evidence, "reminder-history.png"));
    proof.acceptedReminders = rows.length;
  } finally { await close(board); }
  return proof;
}
