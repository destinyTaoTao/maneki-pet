import assert from "node:assert/strict";
import { randomUUID } from "node:crypto";
import { readFileSync, realpathSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";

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
  if (items.some(item => item.getAnimations().some(animation => animation.playState === "running"))) return;
  const hits = items.map(item => {
    const disc = item.querySelector(".orbit-disc").getBoundingClientRect();
    const label = item.querySelector(".orbit-label").getBoundingClientRect();
    const bounds = item.getBoundingClientRect();
    const x = disc.left + disc.width / 2;
    const y = disc.top + disc.height / 2;
    // DOM 只能看到主窗底层和桌宠按钮，原生层再按视频透明度决定是否穿透。
    const gap = (left, top) => document.elementFromPoint(left, top)?.matches("html,body,#app,.pet-button,.pet-button *");
    return document.elementFromPoint(x, y)?.closest(".orbit-item") === item &&
      document.elementFromPoint(x, label.top + label.height / 2)?.closest(".orbit-item") === item &&
      label.top > disc.bottom && gap(x, (disc.bottom + label.top) / 2) &&
      disc.left > bounds.left && disc.right < bounds.right &&
      gap((bounds.left + disc.left) / 2, y) && gap((disc.right + bounds.right) / 2, y);
  });
  return hits.every(Boolean) && items.map(el => el.dataset.orbit);
}

async function openMenu(cdp, until, keyboard = false) {
  const open = useKeyboard => {
    const button = document.querySelector(".pet-button");
    if (button.getAttribute("aria-expanded") === "true") return;
    if (useKeyboard) {
      button.focus();
      button.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true, cancelable: true }));
    } else {
      button.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }));
    }
  };
  await cdp.evaluate(`(${open})(${keyboard})`);
  await delay(450);
  const icons = await until(() => cdp.evaluate("(" + menuGeometry.toString() + ")()"), "five menu icons and labels with transparent gaps");
  assert.deepEqual(icons, ["watch", "usage", "say", "dnd", "settings"]);
  return icons;
}

// 只操作一级菜单，不读用量、不截图。轮流覆盖右键和键盘路径。
export async function exerciseInstalledMenu(cdp, until) {
  const count = 6;
  for (let i = 0; i < count; i++) {
    await openMenu(cdp, until, i % 2 === 1);
    assert.ok(await cdp.evaluate('document.activeElement.matches(".quick-watch")'));
    await cdp.evaluate('document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }))');
    assert.ok(await cdp.evaluate('document.querySelector(".pet-quick-menu").hidden && document.activeElement.matches(".pet-button")'));
    await delay(400);
  }
  return count;
}

export async function verifyMenuPage(cdp, until, name) {
  const read = () => {
    const menu = document.querySelector("#app").dataset.menu;
    const page = menu === "usage" ? document.querySelector(".usage-summary") :
      document.querySelector("#watchdog-panel .assistant-paper");
    const player = document.querySelector(".pet-button");
    if (!page?.checkVisibility() || !player?.checkVisibility()) return;
    const { left, top, right, bottom, width, height } = page.getBoundingClientRect();
    return { menu, size: [innerWidth, innerHeight], origin: performance.timeOrigin, width, height,
      inset: left > 0 && top > 0 && right < innerWidth && bottom < innerHeight,
      petVisible: player.getBoundingClientRect().bottom > bottom + 110,
      scrollable: page.scrollWidth <= page.clientWidth + 1,
      main: location.pathname === "/" || location.pathname === "/index.html" };
  };
  const view = await until(async () => {
    const state = await cdp.evaluate("(" + read.toString() + ")()");
    if (state?.menu === name) return state;
  }, "menu page " + name);
  // 分数 DPI 对原生物理像素取整时允许不到一个逻辑像素的偏差。
  assert.ok(Math.abs(view.size[0] - 300) <= 1 && Math.abs(view.size[1] - 360) <= 1);
  assert.ok(view.width <= 278 && view.height <= 206 && view.inset && view.petVisible && view.main && view.scrollable);
  return view;
}

export async function closeInstalledMenu(cdp, until) {
  await cdp.evaluate('document.querySelector("#watchdog-panel .panel-close").click()');
  const closed = () => document.querySelector("#app").dataset.menu === "closed" &&
    document.querySelector("#watchdog-panel").hidden &&
    document.querySelector(".pet-quick-menu").hidden &&
    document.querySelector(".pet-button").getAttribute("aria-expanded") === "false" &&
    !document.querySelector("#watchdog-panel article[data-phase]") &&
    [...document.querySelectorAll(".usage-api-config input[type=password]")].every(el => !el.value);
  await until(() => cdp.evaluate("(" + closed.toString() + ")()"), "pet restored in the same WebView");
  assert.equal(cdp.socket.readyState, WebSocket.OPEN);
}

export async function verifyInstalledPanel({ cdp, evidence, appdata, until, testToast }) {
  const evaluate = (page, fn) => page.evaluate("(" + fn.toString() + ")()");
  const cards = () => [...document.querySelectorAll(".usage-cards-stack > [data-provider]")]
    .filter(el => el.checkVisibility()).map(card => card.dataset.provider);
  const summary = () => [...document.querySelectorAll(".usage-summary-row")]
    .filter(el => el.checkVisibility()).map(row => row.dataset.provider);
  const stored = () => JSON.parse(localStorage.getItem("maneki.usageProviderOrder") || "[]");
  async function openUsage(expected) {
    const icons = await openMenu(cdp, until);
    await evaluate(cdp, () => document.querySelector('[data-orbit="usage"] .orbit-disc').click());
    const order = await until(async () => {
      const names = await evaluate(cdp, summary);
      if (names.length >= 3) return names;
    }, "usage summary");
    if (expected) assert.deepEqual(order, expected);
    await verifyMenuPage(cdp, until, "usage");
    await evaluate(cdp, () => document.querySelector(".usage-summary-details").click());
    const page = cdp;
    await verifyMenuPage(cdp, until, "sources");
    await until(async () => {
      const names = await evaluate(page, cards);
      return names.length === order.length && await page.evaluate('document.querySelector(".usage-sort-toggle")?.checkVisibility()');
    }, "inline usage sources");
    assert.deepEqual(await evaluate(page, cards), order);
    return { page, order, icons };
  }
  const close = () => closeInstalledMenu(cdp, until);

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
  await close();
  const reopened = await openUsage(next);
  assert.equal(await reopened.page.evaluate("performance.timeOrigin"), origin, "same WebView after reopening");
  await reopened.page.capture(join(evidence, "usage-reopened.png"));
  await evaluate(cdp, () => document.querySelector(".settings-back").click());
  await verifyMenuPage(cdp, until, "usage");
  assert.deepEqual(await evaluate(cdp, summary), next);
  await evaluate(cdp, () => document.querySelector(".usage-summary-back").click());
  assert.ok(await cdp.evaluate('document.activeElement.matches("[data-orbit=usage]")'));
  await evaluate(cdp, () => document.querySelector(".quick-all").click());
  const { size, width, height } = await verifyMenuPage(cdp, until, "settings");
  await until(() => cdp.evaluate('document.querySelectorAll(".wardrobe-choices button:enabled").length === 3'), "three characters");
  await cdp.capture(join(evidence, "menu-settings.png"));
  await evaluate(cdp, () => document.querySelector('[aria-controls="pet-settings-wardrobe"]').click());
  assert.ok(await cdp.evaluate('document.querySelector(".motion-tabs").checkVisibility()'));
  const escape = () => document.activeElement.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  await evaluate(cdp, escape);
  assert.ok(await cdp.evaluate('document.querySelector(".pet-preferences").checkVisibility() && document.activeElement.matches("[aria-controls=pet-settings-wardrobe]")'));
  await evaluate(cdp, escape);
  assert.ok(await cdp.evaluate('document.activeElement.matches(".quick-all")'));
  await evaluate(cdp, escape);
  assert.equal(await cdp.evaluate("performance.timeOrigin"), origin);
  const proof = { icons, order, reopened: next, size, menu: [width, height], sameWebView: true };
  if (!testToast) return proof;

  await openMenu(cdp, until);
  await evaluate(cdp, () => document.querySelector(".quick-watch .orbit-label").click());
  await verifyMenuPage(cdp, until, "sessions");
  const board = cdp;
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
    await board.evaluate('document.querySelector(".reminder-history").scrollIntoView({ block: "start" })');
    await board.capture(join(evidence, "reminder-history.png"));
    proof.acceptedReminders = rows.length;
  } finally { await close(); }
  return proof;
}
