import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync, readFileSync, realpathSync } from "node:fs";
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

// 使用隔离的 CLI、运行目录和合成的状态栏输入，不读取或修改真实 Claude 配置。
function reportUsage(install, env, appdata) {
  const runtime = join(install, "maneki-runtime.exe");
  const entry = join(install, "resources/maneki-cli-bundle.mjs");
  const config = join(appdata, "com.manekipet.desktop/runtime");
  assert.equal(realpathSync(config), config);
  const args = { env, windowsHide: true, timeout: 6000, encoding: "utf8" };
  const client = "claude-code-usage";
  const paired = JSON.parse(execFileSync(runtime, [entry, "pair", client, "--scopes", "observe",
    "--config-dir", config, "--port", "18100"], args));
  assert.deepEqual(paired.scopes, ["observe"]);
  assert.equal(realpathSync(paired.tokenFile), join(config, "clients", client + ".json"));
  const now = Math.floor(Date.now() / 1000);
  const input = JSON.stringify({ rate_limits: {
    five_hour: { used_percentage: 26, resets_at: now + 3600 },
    seven_day: { used_percentage: 92, resets_at: now + 86400 },
  } });
  const output = execFileSync(runtime, [entry, "claude-usage", "--token-file", paired.tokenFile, "--port", "18100"],
    { ...args, input });
  assert.equal(output, "");
}

async function verifyCycle(cdp, until, evidence) {
  const read = click => {
    const row = document.querySelector('.usage-summary-row[data-provider="claude-code"]');
    const button = row?.querySelector(".usage-cycle");
    if (!button?.checkVisibility()) return;
    if (click) button.click();
    const text = cls => row.querySelector(cls).textContent.replace(/\s+/g, " ").trim();
    return [document.querySelector("#app").dataset.menu, text(".usage-summary-value"), text(".usage-position"),
      text(".usage-plan"), row.querySelector(".usage-plan").hidden];
  };
  const smallest = ["usage", "周 8%", "2/2 ⇄", "", true];
  const hourly = ["usage", "5h 74%", "1/2 ⇄", "", true];
  const value = await until(async () => {
    const result = await cdp.evaluate("(" + read.toString() + ")(false)");
    if (result?.[2]) return result;
  }, "two reported Claude quota windows");
  assert.deepEqual(value, smallest);
  if (evidence) await cdp.capture(join(evidence, "usage-weekly.png"));
  const cycle = () => cdp.evaluate("(" + read.toString() + ")(true)");
  assert.deepEqual(await cycle(), hourly);
  if (evidence) await cdp.capture(join(evidence, "usage-hourly.png"));
  assert.deepEqual(await cycle(), smallest);
  assert.deepEqual(await cycle(), hourly); // 下次重开必须仍优先显示最少余量。
}

function menuGeometry() {
  const items = [...document.querySelectorAll(".orbit-item")].filter(el => el.checkVisibility());
  if (items.length !== 5) return;
  if (items.some(item => item.getAnimations().some(animation => animation.playState === "running"))) return;
  const hits = items.map(item => {
    const badge = item.querySelector(".orbit-disc");
    const icon = getComputedStyle(badge, "::before");
    const hasGlyph = icon.fontFamily.includes("Maneki Menu") && /[\ue000-\uf8ff]/u.test(icon.content);
    if (!hasGlyph && !icon.maskImage.includes("data:image/svg+xml")) return false;
    const disc = badge.getBoundingClientRect();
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
    const body = page.querySelector("main") ?? page;
    const { left, top, right, bottom, width, height } = page.getBoundingClientRect();
    return { menu, size: [innerWidth, innerHeight], origin: performance.timeOrigin, width, height,
      inset: left > 0 && top > 0 && right < innerWidth && bottom < innerHeight,
      petVisible: player.getBoundingClientRect().bottom > bottom + 110,
      fitsHorizontally: page.scrollWidth <= page.clientWidth + 1 && body.scrollWidth <= body.clientWidth + 1,
      main: location.pathname === "/" || location.pathname === "/index.html" };
  };
  const view = await until(async () => {
    const state = await cdp.evaluate("(" + read.toString() + ")()");
    if (state?.menu === name) return state;
  }, "menu page " + name);
  // 分数 DPI 对原生物理像素取整时允许不到一个逻辑像素的偏差。
  assert.ok(Math.abs(view.size[0] - 300) <= 1 && Math.abs(view.size[1] - 360) <= 1);
  assert.ok(view.width <= 278 && view.height <= 206 && view.inset && view.petVisible && view.main && view.fitsHorizontally);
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

// 只记录事件类别和用于配对的请求 ID，不保留鉴权头、令牌或响应正文。
export function recordFirstUsage(events, { method, params }) {
  const base = "http://127.0.0.1:18100/v1/usage/";
  if (method === "Network.requestWillBeSent" && params.request.url.startsWith(base)) {
    const providers = params.request.method === "GET" && params.request.url === base + "providers";
    events.push({ kind: "usage-request", ...(providers && { providersRequest: params.requestId }) });
  }
  if (method === "Network.responseReceived" && params.type === "Fetch" &&
      params.response.url === base + "providers" && params.response.status === 200 &&
      typeof params.requestId === "string" && events.some(event => event.providersRequest === params.requestId)) {
    events.push({ kind: "usage-authorized" });
  }
}

async function clickAt(cdp, x, y) {
  for (const type of ["mousePressed", "mouseReleased"]) {
    await cdp.send("Input.dispatchMouseEvent", { type, x, y, button: "left", buttons: type === "mousePressed" ? 1 : 0, clickCount: 1 });
  }
}

// 用 WebView 内的真实输入序列验证焦点切换，避免只给 DOM 派发事件漏掉 :focus-visible。
async function verifyPetFocus(cdp, until, evidence) {
  const key = async (key, code, modifiers = 0) => {
    for (const type of ["keyDown", "keyUp"]) {
      await cdp.send("Input.dispatchKeyEvent", {
        type, key, code: key, modifiers, windowsVirtualKeyCode: code, nativeVirtualKeyCode: code,
      });
    }
  };
  const inspect = () => {
    const pet = document.querySelector(".pet-button");
    const frame = pet.getBoundingClientRect();
    const marker = getComputedStyle(pet, "::after");
    const video = pet.querySelector("video");
    return {
      menu: document.querySelector("#app").dataset.menu,
      marker: marker.content !== "none",
      outline: getComputedStyle(pet).outlineStyle,
      x: frame.left + frame.width / 2, y: frame.top + frame.height / 2,
      plainVideo: !!video && !video.controls && video.disablePictureInPicture && video.disableRemotePlayback,
    };
  };
  const state = () => cdp.evaluate("(" + inspect.toString() + ")()");
  await cdp.evaluate('document.querySelector(".pet-button").focus()');
  await key("F10", 121, 8);
  await until(async () => (await state()).menu === "quick", "open shortcuts with Shift+F10");
  await key("Escape", 27);
  const keyboard = await until(async () => {
    const view = await state();
    if (view.menu === "closed" && view.marker && view.plainVideo) return view;
  }, "pet keyboard marker and video without native controls");
  assert.equal(keyboard.outline, "none");
  await cdp.capture(join(evidence, "pet-keyboard.png"));
  const { x, y } = keyboard;
  await clickAt(cdp, x, y);
  const pointer = await state();
  assert.ok(!pointer.marker && pointer.outline === "none" && pointer.menu === "closed");
  await cdp.capture(join(evidence, "pet-pointer.png"));
}

// 头顶气泡和透明宠物按钮的矩形会相交，必须按实际屏幕命中验证。
async function verifyBubbleDismiss(cdp, until) {
  await openMenu(cdp, until);
  const start = performance.now();
  await cdp.evaluate('document.querySelector("[data-orbit=say]").click()');
  const locate = () => {
    const close = document.querySelector('.status-bubble[data-visible="true"] .bubble-close');
    if (!close || !close.checkVisibility() || close.parentElement.getAnimations().length) return;
    const rect = close.getBoundingClientRect();
    const x = rect.left + rect.width / 2;
    const y = rect.top + rect.height / 2;
    return { x, y, hit: [y, y + rect.height / 4].every(at => close.contains(document.elementFromPoint(x, at))) };
  };
  const { x, y, hit } = await until(() => cdp.evaluate("(" + locate.toString() + ")()"), "manual bubble");
  assert.ok(hit, "pet intercepted the bubble close button");
  await clickAt(cdp, x, y);
  // 在 6 秒自动消失之前核对点击结果。
  assert.ok(await cdp.evaluate('!document.querySelector(".bubble-close")'), "bubble still visible after click");
  assert.ok(performance.now() - start < 5000, "must dismiss before automatic timeout");
}

// 独立的新用户目录，不复用升级用例预先创建的助手凭证。
export async function verifyFirstMenu(cdp, until, evidence, profile) {
  const runtime = join(profile, "com.manekipet.desktop/runtime");
  const credential = join(runtime, "assistant-client.json");
  await until(() => existsSync(join(runtime, "desktop-client.json")), "pet ready before pairing");
  assert.equal(realpathSync(runtime), runtime);
  assert.ok(!existsSync(credential));
  const idle = () => document.querySelector("#app").dataset.menu === "closed" &&
    document.querySelector(".pet-button").checkVisibility() &&
    document.querySelector(".pet-quick-menu").hidden && !document.querySelector("#watchdog-panel:not([hidden])");
  await until(() => cdp.evaluate("(" + idle.toString() + ")()"), "only the pet is visible on first start");
  await openMenu(cdp, until);
  await cdp.evaluate('document.querySelector("[data-orbit=usage]").click()');
  await verifyMenuPage(cdp, until, "usage");
  const waiting = () => cdp.evaluate('document.querySelector(".usage-pair").checkVisibility()');
  await until(waiting, "first usage consent");
  await cdp.evaluate('document.querySelector(".brief-refresh").click()');
  await until(waiting, "refresh still requires consent");
  assert.ok(!existsSync(credential));
  assert.ok(!cdp.events.some(e => e.kind === "usage-request"));
  await cdp.capture(join(evidence, "first-usage.png"));
  await cdp.evaluate('document.querySelector(".usage-pair").click()');
  await until(() => existsSync(credential) && cdp.events.some(e => e.kind === "usage-authorized"), "authorized GET of usage sources after pairing");
  assert.equal(realpathSync(credential), credential);
  await cdp.evaluate('document.querySelector(".brief-close").click()');
  await until(() => cdp.evaluate("(" + idle.toString() + ")()"), "back to pet");
  await verifyPetFocus(cdp, until, evidence);
  await verifyBubbleDismiss(cdp, until);
  return { petOnly: true, consentBeforeUsage: true, pairedByButton: true, sourcesAuthorized: true, focusRestored: true, bubbleDismissed: true };
}

export async function verifyInstalledPanel({ cdp, evidence, appdata, install, env, until, testToast }) {
  reportUsage(install, env, appdata);
  const evaluate = (page, fn) => page.evaluate("(" + fn.toString() + ")()");
  const cards = () => [...document.querySelectorAll(".usage-cards-stack > [data-provider]")]
    .filter(el => el.checkVisibility()).map(card => card.dataset.provider);
  const summary = () => [...document.querySelectorAll(".usage-summary-row")]
    .filter(el => el.checkVisibility()).map(row => row.dataset.provider);
  const stored = () => JSON.parse(localStorage.getItem("maneki.usageProviderOrder") || "[]");
  async function openUsage(expected) {
    const icons = await openMenu(cdp, until);
    await evaluate(cdp, () => document.querySelector('[data-orbit="usage"] .orbit-disc').click());
    const entry = await until(async () => {
      if (await cdp.evaluate('document.querySelector(".usage-pair")?.checkVisibility()')) return "pair";
      if ((await evaluate(cdp, summary)).length) return "ready";
    }, "explicit local pairing or existing assistant credential");
    if (entry === "pair") {
      assert.ok(!expected, "pairing should persist");
      await evaluate(cdp, () => document.querySelector(".usage-pair").click());
    }
    const order = await until(async () => {
      const names = await evaluate(cdp, summary);
      if (names.length >= 3) return names;
    }, "usage summary");
    if (expected) assert.deepEqual(order, expected);
    await verifyMenuPage(cdp, until, "usage");
    await verifyCycle(cdp, until, expected ? undefined : evidence);
    await evaluate(cdp, () => document.querySelector(".usage-summary-details").click());
    const page = cdp;
    await verifyMenuPage(cdp, until, "sources");
    await until(async () => {
      const names = await evaluate(page, cards);
      return names.length === order.length && await page.evaluate('document.querySelector(".usage-sort-toggle")?.checkVisibility()');
    }, "inline usage sources");
    assert.deepEqual(await evaluate(page, cards), order);
    if (order.length === 3) {
      await until(() => page.evaluate('document.querySelector(".usage-add-toggle")?.checkVisibility()'), "optional usage sources");
      const layout = await evaluate(page, () => {
        const main = document.querySelector(".assistant-paper main");
        const add = main.querySelector(".usage-add-toggle");
        const more = main.querySelector(".usage-more-providers");
        const compact = main.scrollHeight <= main.clientHeight + 1 && main.scrollWidth <= main.clientWidth + 1;
        const collapsed = more.hidden && add.getAttribute("aria-expanded") === "false";
        add.click();
        const expanded = more.checkVisibility() && add.getAttribute("aria-expanded") === "true";
        const first = [...more.querySelectorAll("button")].find(button => button.checkVisibility());
        first.focus();
        first.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
        return { compact, collapsed, expanded, restored: more.hidden && document.activeElement === add };
      });
      assert.deepEqual(layout, { compact: true, collapsed: true, expanded: true, restored: true });
    }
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
  const proof = { icons, order, reopened: next, size, menu: [width, height], sameWebView: true, quotaCycle: ["week", "5h", "week", "5h"], minimumOnReopen: true };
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
