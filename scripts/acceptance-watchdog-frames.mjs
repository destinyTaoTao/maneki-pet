import assert from "node:assert/strict";
import { execFile, spawn } from "node:child_process";
import { once } from "node:events";
import { existsSync, mkdtempSync, readFileSync, readdirSync, realpathSync, writeFileSync } from "node:fs";
import { tmpdir, release, cpus } from "node:os";
import { basename, dirname, join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { promisify } from "node:util";
import { createManekiClient } from "../packages/sdk/dist/index.js";
import { acceptanceProfile } from "./fixtures/windows-profile.mjs";
import { verifyInstalledDsh } from "./fixtures/installed-dsh-watchdog.mjs";
import { exerciseInstalledMenu, recordFirstUsage, verifyFirstMenu, verifyInstalledPanel } from "./fixtures/installed-panel.mjs";

// 用法：prepare --headless 后运行本脚本，最后由 acceptance:windows finish 卸载。
const read = (path) => JSON.parse(readFileSync(path, "utf8"));
const meta = read(process.env.MANEKI_WINDOWS_ACCEPTANCE_RECORD ?? new URL("../dist/acceptance-current.json", import.meta.url));
assert.equal(process.platform, "win32");
const lab = realpathSync(meta.lab);
assert.equal(dirname(lab), realpathSync(tmpdir()));
assert.match(basename(lab), /^maneki-install-acceptance-[A-Za-z0-9]{6}$/);
assert.match(meta.binary, /^maneki-acceptance-[0-9a-f]{8}\.exe$/);
const executable = join(realpathSync(meta.install), meta.binary);
assert.equal(realpathSync(meta.install), join(lab, "安装 目录"));
const appdata = realpathSync(meta.appdata);
assert.equal(dirname(appdata), lab);
assert.match(basename(appdata), /^appdata(?:-repeat-[0-9a-f]{8})?$/);
assert.equal(realpathSync(read(join(appdata, "com.manekipet.desktop/installation.json")).executable), realpathSync(executable));
const clients = join(appdata, "com.manekipet.desktop/runtime/clients");
const clientFor = (name) => createManekiClient({ tokenFile: join(clients, name + ".json"), baseUrl: "http://127.0.0.1:18100", timeoutMs: 3000 });
const observer = clientFor("codex-watchdog");
const session = { host: "codex", sessionId: "acceptance-frame-timing", projectName: "frame-timing" };
const sdkCycles = 24;
const hookCycles = 12;
const dshMode = process.argv[2] === "--dsh";
const panelMode = process.argv[2] === "--panel";
const firstMode = process.argv[2] === "--first-menu";
const menuMode = process.argv[2] === "--menu";
const frameMode = process.argv.length === 2;
assert.ok(frameMode || (process.argv.length === 3 && (dshMode || panelMode || menuMode || firstMode)), "Usage: node scripts/acceptance-watchdog-frames.mjs [--dsh|--panel|--menu|--first-menu]");
const result = { release: meta.evidence.release, os: release(), cpu: cpus()[0].model,
  ...(dshMode && { dshVersion: meta.evidence.dshVersion }),
  ...(frameMode && { sampleCountPlanned: 2 * (sdkCycles + hookCycles), samples: [] }) };
const evidence = mkdtempSync(join(lab, "frame-timing-"));

async function until(check, label, timeoutMs = 15000) {
  const end = Date.now() + timeoutMs;
  let last;
  while (Date.now() < end) {
    try { const value = await check(); if (value) return value; } catch (error) { last = error; }
    await delay(100);
  }
  throw new Error(label + " timed out", { cause: last });
}

// 只从本轮隔离主窗读取系统分配的回环端口，并核对同一浏览器的随机路径。
async function connect() {
  const file = join(evidence, "webview", "main", "EBWebView", "DevToolsActivePort");
  const endpoint = await until(async () => {
    const [rawPort, identity] = readFileSync(file, "utf8").trim().split(/\r?\n/);
    assert.match(rawPort, /^\d{1,5}$/);
    assert.match(identity, /^\/devtools\/browser\/[a-f\d-]+$/i);
    const host = "127.0.0.1:" + rawPort;
    const json = async path => {
      const res = await fetch("http://" + host + "/json/" + path, {
        redirect: "error", signal: AbortSignal.timeout(900),
      });
      assert.ok(res.ok);
      return res.json();
    };
    const version = await json("version");
    assert.equal(version.webSocketDebuggerUrl, "ws://" + host + identity);
    const page = (await json("list")).find(item => {
      if (item.type !== "page") return false;
      const { origin, pathname } = new URL(item.url);
      return origin === "http://tauri.localhost" &&
        (pathname === "/" || pathname === "/index.html");
    });
    if (!page) return;
    const url = new URL(page.webSocketDebuggerUrl);
    assert.equal(url.protocol, "ws:");
    assert.equal(url.host, host);
    assert.match(url.pathname, /^\/devtools\/page\/[a-z\d-]+$/i);
    return url;
  }, "installed pet WebView");
  const socket = new WebSocket(endpoint);
  await once(socket, "open", { signal: AbortSignal.timeout(3000) });
  const requests = new Map();
  const events = [];
  let nextId = 0;
  socket.addEventListener("message", ({ data }) => {
    const msg = JSON.parse(data);
    if (firstMode) recordFirstUsage(events, msg);
    if (dshMode && msg.method === "Network.responseReceived" &&
        msg.params.type === "Fetch" && msg.params.response.status === 200 &&
        msg.params.response.url === "http://127.0.0.1:18100/v1/assistant/snapshot?view=sessions") {
      events.push({ kind: "session-snapshot" });
    }
    if (msg.method === "Network.webSocketFrameReceived") {
      if (msg.params.response.opcode !== 1) return;
      const frame = JSON.parse(msg.params.response.payloadData);
      if (frame.type === "event") {
        const { kind, payload } = frame.event;
        if (kind === "expression.state") events.push({ kind, state: payload.state, receivedAt: Date.now() });
        if (kind === "observations.waiting") events.push({ kind, sessionId: payload.sessionId,
          eventId: frame.event.eventId, selectionId: payload.selectionId, connection: msg.params.requestId });
        if (kind === "dnd.changed") events.push({ kind, enabled: payload.enabled });
      }
    }
    requests.get(msg.id)?.(msg);
  });
  async function send(method, params) {
    const id = ++nextId;
    try {
      return await new Promise((resolve, reject) => {
        const timer = setTimeout(() => reject(new Error("Timed out: " + method)), 8000);
        requests.set(id, (msg) => {
          clearTimeout(timer);
          if (msg.error) reject(new Error(msg.error.message));
          else resolve(msg.result);
        });
        socket.send(JSON.stringify({ id, method, params }));
      });
    } finally { requests.delete(id); }
  }
  async function evaluate(expression) {
    const reply = await send("Runtime.evaluate", { expression, awaitPromise: true, returnByValue: true });
    if (reply.exceptionDetails) throw new Error(reply.exceptionDetails.exception?.description ?? reply.exceptionDetails.text);
    return reply.result.value;
  }
  // 验收只读请求元数据和 WS 事件。限制调试器保留的响应体，避免循环视频撑大页面进程。
  if (!menuMode) await send("Network.enable", {
    maxTotalBufferSize: 2 * 1024 * 1024, maxResourceBufferSize: 32 * 1024, maxPostDataSize: 0,
  });
  async function capture(path) {
    const { data } = await send("Page.captureScreenshot", { format: "png" });
    writeFileSync(path, Buffer.from(data, "base64"));
  }
  return { socket, evaluate, events, capture, send };
}

// 该函数在验收 WebView 内运行。保留新 URL 对应的实际 Blob，首帧回调记时后再校验内容。
function installFrameProbe() {
  const blobs = new Map();
  const create = URL.createObjectURL.bind(URL);
  const revoke = URL.revokeObjectURL.bind(URL);
  URL.createObjectURL = (blob) => {
    const url = create(blob);
    blobs.set(url, blob);
    return url;
  };
  URL.revokeObjectURL = (url) => { blobs.delete(url); revoke(url); };
  async function digest(blob) {
    const bytes = await crypto.subtle.digest("SHA-256", await blob.arrayBuffer());
    return [...new Uint8Array(bytes)].map((value) => value.toString(16).padStart(2, "0")).join("");
  }
  window.showingClip = async (expectedHash, paused) => {
    const video = document.querySelector(".player-root video");
    const url = video?.currentSrc;
    const blob = blobs.get(url);
    const visible = () => video?.isConnected && video.currentSrc === url && video.readyState >= 2 &&
      video.checkVisibility() && document.visibilityState === "visible" && (paused === undefined || video.paused === paused);
    if (!blob || !visible()) return false;
    // 散列期间可能已换源、撤销 URL 或隐藏窗口。
    return await digest(blob) === expectedHash && blobs.get(url) === blob && visible();
  };
  window.armFrame = (expectedHash) => {
    const root = document.querySelector(".player-root");
    const previous = root?.querySelector("video")?.currentSrc;
    if (!previous || document.visibilityState !== "visible") throw new Error("Visible baseline video required");
    window.frameResult = new Promise((done) => {
      // 小片段在挂入前就会 play。预先监听帧回调，只计入实际挂入且可见的匹配视频。
      const play = HTMLMediaElement.prototype.play;
      let watched, source, handle, paint;
      HTMLMediaElement.prototype.play = function (...args) {
        if (this instanceof HTMLVideoElement) watch(this);
        return play.apply(this, args);
      };
      function cancel() {
        if (handle !== undefined) watched.cancelVideoFrameCallback(handle);
        if (paint !== undefined) cancelAnimationFrame(paint);
        watched = undefined;
      }
      function stop() {
        HTMLMediaElement.prototype.play = play;
        cancel();
      }
      const timer = setTimeout(() => {
        stop();
        done({ error: "No visible first frame of expected clip within 4 s" });
      }, 4000);
      function watch(video) {
        const url = video.src;
        const blob = blobs.get(url);
        if (url === previous || !blob || (watched === video && source === url)) return;
        cancel();
        watched = video;
        source = url;
        handle = video.requestVideoFrameCallback((_, { expectedDisplayTime, mediaTime, presentedFrames }) => {
          // 可能先收到未挂载的第一帧。届时未可见，至少等到挂载后一次绘制机会。
          const callbackAt = Date.now();
          const displayAt = callbackAt + Math.max(0, expectedDisplayTime - performance.now());
          const current = () => video === watched && source === url && video.currentSrc === url && blobs.get(url) === blob;
          const visible = () => video.readyState >= 2 && root.contains(video) && video.isConnected &&
            video.checkVisibility() && document.visibilityState === "visible";
          function present() {
            if (!current()) return;
            if (!visible()) {
              paint = requestAnimationFrame(present);
              return;
            }
            const receivedAt = Date.now();
            const expectedDisplayAt = Math.max(receivedAt, displayAt);
            void digest(blob).then((hash) => {
              if (hash !== expectedHash || !current() || !visible()) return;
              clearTimeout(timer);
              stop();
              done({ callbackAt, receivedAt, expectedDisplayAt, mediaTime, presentedFrames, hash });
            }).catch((error) => {
              if (!current()) return;
              clearTimeout(timer);
              stop();
              done({ error: error.message });
            });
          }
          present();
        });
      }
    });
  };
}

async function clearSetupSessions() {
  // prepare 上报的隔离 Hook 等待会优先于 working。使用原客户端关闭这些已知的测试会话。
  const { waiting } = await clientFor("acceptance-installed-bot").getBriefing();
  for (const row of waiting) {
    const setup = /^(codex|codex-powershell|claude-code)-(before|after|direct)$/.exec(row.sessionId);
    const known = setup && row.host === (setup[1] === "codex-powershell" ? "codex" : setup[1]) &&
      (setup[2] !== "direct" || meta.evidence.directCodexHook === true);
    // SDK 与 Claude Hook 的首帧测量共用同一条测试会话标识。
    const timing = row.sessionId === session.sessionId && (row.host === session.host || row.host === "claude-code");
    assert.ok(known || timing, "Unexpected waiting session in acceptance profile");
    await clientFor(row.host + "-watchdog").reportSession({
      host: row.host, sessionId: row.sessionId, projectName: row.projectName, phase: "cancelled",
    });
  }
}

async function configureHook(env) {
  const runtime = join(meta.install, "maneki-runtime.exe");
  const bundle = join(meta.install, "resources/maneki-cli-bundle.mjs");
  const hookEnv = { ...env, CLAUDE_CONFIG_DIR: join(evidence, "claude"), MANEKI_TOKEN_FILE: "", MANEKI_CONFIG_DIR: join(appdata, "com.manekipet.desktop/runtime") };
  await promisify(execFile)(runtime, [bundle, "setup", "claude-code"], { env: hookEnv, windowsHide: true, timeout: 5000 });
  const { hooks } = read(join(hookEnv.CLAUDE_CONFIG_DIR, "settings.json"));
  const handlers = {};
  for (const event of ["PermissionRequest", "PostToolUse"]) {
    const handler = hooks[event][0].hooks[0];
    assert.equal(realpathSync(handler.command), realpathSync(runtime));
    assert.equal(realpathSync(handler.args[0]), realpathSync(bundle));
    assert.deepEqual(handler.args.slice(1, 4), ["hook", "claude-code", "--token-file"]);
    assert.equal(realpathSync(handler.args[4]), realpathSync(join(clients, "claude-code-watchdog.json")));
    assert.deepEqual(handler.args.slice(5), ["--maneki-managed"]);
    handlers[event] = handler;
  }
  return (phase) => {
    const event = phase === "waiting_input" ? "PermissionRequest" : "PostToolUse";
    const payload = JSON.stringify({ hook_event_name: event, cwd: evidence, session_id: session.sessionId, tool_name: "Read" });
    const { command, args } = handlers[event];
    return new Promise((resolve, reject) => {
      const child = execFile(command, args, { env: hookEnv, cwd: evidence, windowsHide: true, timeout: 3000 }, (error, stdout, stderr) => {
        if (error || stdout || stderr) reject(error ?? new Error("Unexpected installed Hook output"));
        else resolve();
      });
      child.stdin.on("error", reject);
      child.stdin.end(payload);
    });
  };
}

async function measure(cdp, clips, path, cycles, report) {
  for (let index = 0; index < 2 * cycles; index++) {
    const clip = index % 2 === 0 ? "working" : "wave";
    const phase = clip === "working" ? "working" : "waiting_input";
    // 两次 waiting 通知间隔超过产品的 900 ms 合并窗口。
    if (clip === "wave") await delay(1000);
    const sample = { index: index + 1, path, clip, phase };
    result.samples.push(sample);
    await cdp.evaluate("window.armFrame(" + JSON.stringify(clips[clip]) + ")");
    const cursor = cdp.events.length;
    sample.startUtcMs = Date.now();
    await report(phase);
    sample.reportMs = Date.now() - sample.startUtcMs;
    const frame = await cdp.evaluate("window.frameResult");
    assert.ok(!frame.error, frame.error);
    sample.frame = frame;
    sample.elapsedMs = Math.ceil(frame.expectedDisplayAt - sample.startUtcMs);
    assert.ok(sample.elapsedMs >= 0 && frame.receivedAt >= sample.startUtcMs, "Frame predates observation");
    const events = cdp.events.slice(cursor);
    const state = events.find((event) => event.kind === "expression.state" && event.state === phase);
    assert.ok(state, "Missing WebView WS state event");
    sample.stateObservedMs = state.receivedAt - sample.startUtcMs;
    if (clip === "wave") assert.ok(events.some((event) => event.kind === "observations.waiting" && event.sessionId === session.sessionId), "Missing WebView WS waiting event");
  }
  const timing = {};
  for (const clip of ["working", "wave", "all"]) {
    const group = result.samples.filter((s) => s.path === path && (clip === "all" || s.clip === clip));
    const sorted = group.map((s) => s.elapsedMs).sort((a, b) => a - b);
    timing[clip] = {
      count: sorted.length, minMs: sorted[0], maxMs: sorted.at(-1), p95Ms: sorted[Math.ceil(0.95 * sorted.length) - 1],
      // 浏览器可能合并回调。首次观察到第 2 帧或之后时，耗时只能作为首帧上界。
      laterFrames: group.filter(s => s.frame.presentedFrames > 1).length,
    };
  }
  return timing;
}

async function verifyLongBubble(cdp) {
  const message = "提醒：<b>到点</b> " + "检查材料和附件。".repeat(20);
  const text = message.slice(0, 160);
  await clientFor("acceptance-installed-bot").say(text, { ttlMs: 4000 });
  const locate = (expected) => {
    const bubble = document.querySelector('.status-bubble[data-visible="true"]');
    const body = bubble?.querySelector(":scope > span");
    if (body?.textContent !== expected || !body.checkVisibility() || bubble.getAnimations().length) return;
    const { top, left, right, bottom } = bubble.getBoundingClientRect();
    return { plain: body.childElementCount === 0, visible: body.clientHeight > 0 &&
      top >= 0 && left >= 0 && right <= innerWidth && bottom <= innerHeight && body.scrollWidth <= body.clientWidth };
  };
  const state = await until(() => cdp.evaluate("(" + locate.toString() + ")(" + JSON.stringify(text) + ")"), "long message");
  assert.ok(state.plain && state.visible, "long message must be plain text and fit above the pet");
}

async function verifyFrames(cdp, env) {
  const defaultPack = read(new URL("../apps/desktop/config/builtin-packs.json", import.meta.url))[0];
  const manifest = await cdp.evaluate(`fetch(${JSON.stringify("/packs/" + defaultPack + "/assets.manifest.json")}).then((response) => response.json())`);
  const clips = Object.fromEntries(["thinking", "wave", "working"].map((id) =>
    [id, manifest.files.find((asset) => asset.path === "assets/" + id + ".webm").sha256]));
  await cdp.evaluate("(" + installFrameProbe.toString() + ")()");
  const showingThinking = () => cdp.evaluate("window.showingClip(" + JSON.stringify(clips.thinking) + ")");
  await observer.reportSession({ ...session, phase: "thinking" });
  await until(showingThinking, "visible thinking video matching the installed manifest");
  if (panelMode) {
    await observer.reportSession({ ...session, phase: "cancelled" });
    await verifyLongBubble(cdp);
    result.panel = await verifyInstalledPanel({
      cdp, evidence, appdata, install: meta.install, env, until,
      testToast: process.env.MANEKI_TOAST_ACCEPTANCE === "1",
    });
    console.log("PASS installed panel", JSON.stringify(result.panel));
  } else if (dshMode) {
    const options = { meta, lab, appdata, evidence, cdp, until, wave: clips.wave, codexObserver: observer,
      briefing: () => clientFor("acceptance-installed-bot").getBriefing() };
    result.normal = await verifyInstalledDsh({ ...options, quiet: false });
    result.quiet = await verifyInstalledDsh({ ...options, quiet: true });
    console.log("PASS installed dsh consecutive questions, acknowledgement reset, waiting bubble, parallel Codex wait, priority, session snapshots and DND");
  } else {
    // 减少动态效果下没有持续的逐帧回调。先独立验证静帧，再切回动画测量。
    const motion = (value) => cdp.send("Emulation.setEmulatedMedia", {
      features: [{ name: "prefers-reduced-motion", value }],
    });
    const ready = (hash, paused) => cdp.evaluate("window.showingClip(" + JSON.stringify(hash) + "," + paused + ")");
    await motion("reduce");
    await until(() => ready(clips.thinking, true), "paused thinking video");
    await observer.reportSession({ ...session, phase: "working" });
    await until(() => ready(clips.working, true), "paused working video after handoff");
    result.reducedMotion = true;
    await motion("no-preference");
    await observer.reportSession({ ...session, phase: "thinking" });
    await until(() => ready(clips.thinking, false), "resumed animation");
    result.timing = {};
    result.timing.sdk = await measure(cdp, clips, "sdk", sdkCycles, async (phase) => {
      const row = await observer.reportSession({ ...session, phase });
      assert.equal(row.phase, phase);
    });
    await clientFor("claude-code-watchdog").reportSession({ ...session, host: "claude-code", phase: "thinking" });
    await observer.reportSession({ ...session, phase: "cancelled" });
    await until(showingThinking, "Claude Hook thinking video matching the installed manifest");
    result.timing.claudeHook = await measure(cdp, clips, "claudeHook", hookCycles, await configureHook(env));
    console.log(JSON.stringify(result.timing, null, 2));
    assert.ok(Object.values(result.timing.sdk).every((group) => group.p95Ms < 300), "Event to frame p95 must be below 300 ms");
  }
}

async function verifyMenu(cdp, desktopId, env) {
  const lock = join(appdata, "com.manekipet.desktop/runtime/runtime.lock");
  const { pid, heldSince } = read(lock);
  assert.ok([desktopId, pid].every(n => Number.isSafeInteger(n) && n > 0) && typeof heldSince === "string");
  const player = () => {
    const video = document.querySelector(".player-root video");
    if (document.visibilityState === "visible" && video?.checkVisibility() &&
        video.readyState >= 2 && !video.paused && !video.ended) return performance.timeOrigin;
  };
  const playing = page => until(() => page.evaluate("(" + player.toString() + ")()"), "visible playing video");
  const pageOrigin = await playing(cdp);
  await delay(15000);
  const cycles = await exerciseInstalledMenu(cdp, until);
  assert.equal(await playing(cdp), pageOrigin, "main WebView reloaded during menu interaction");
  const closed = once(cdp.socket, "close", { signal: AbortSignal.timeout(3000) });
  cdp.socket.close();
  await closed;

  const shell = join(env.SystemRoot, "System32/WindowsPowerShell/v1.0/powershell.exe");
  const { stdout } = await promisify(execFile)(shell, ["-NoProfile", "-NonInteractive", "-Command",
    `& ./scripts/measure-windows-resources.ps1 -DesktopId ${desktopId} -RuntimeId ${pid} -WebViewBreakdown -DurationSeconds 90 -IntervalSeconds 5 | ConvertTo-Json -Compress`,
  ], { cwd: new URL("../", import.meta.url), env, windowsHide: true, timeout: 120000 });
  const rows = JSON.parse(stdout);
  result.menu = { cycles, rows };
  const owner = read(lock);
  assert.ok(owner.pid === pid && owner.heldSince === heldSince, "Runtime changed during measurement");
  assert.ok(Array.isArray(rows) && rows.length === 19 &&
    rows.every((r, i) => Math.floor(r.ElapsedSeconds / 5) === i), "incomplete 5-second sampling windows");
  assert.ok(rows.every(r => r.RuntimeProcesses === 1 && r.DesktopMiB > 0 && r.RuntimeMiB > 0 &&
    r.WebView2RendererMiB > 0 && r.TotalMiB > 0), "missing desktop, Runtime or WebView2 renderer");
  const after = await connect();
  try {
    assert.equal(await playing(after), pageOrigin, "main WebView reloaded during measurement");
  } finally { after.socket.close(); }
  const idle = rows.filter(r => r.ElapsedSeconds >= 30);
  assert.equal(idle.length, 13);
  const total = idle.map(r => r.TotalMiB).sort((a, b) => a - b);
  const summary = { cycles, samples: idle.length, medianMiB: total[Math.floor(total.length / 2)],
    peakMiB: total.at(-1), runtimePeakMiB: Math.max(...idle.map(r => r.RuntimeMiB)),
    overBudget: idle.filter(r => r.TotalMiB > 300 || r.RuntimeMiB > 75).length };
  result.menu = { ...summary, rows };
  console.log("Menu idle memory", JSON.stringify(summary));
  assert.equal(summary.overBudget, 0, "menu idle memory exceeds Windows budget");
}

// 新用户首开独占本轮隔离安装。最后运行，再交由 acceptance:windows finish 卸载。
async function stopTestRuntime(profile) {
  const config = join(profile, "com.manekipet.desktop/runtime");
  assert.equal(realpathSync(config), config);
  const { stdout } = await promisify(execFile)(join(meta.install, "maneki-runtime.exe"), [
    join(meta.install, "resources/maneki-runtime-bundle.js"), "--config-dir", config,
    "--port", "18100", "--assistant-manager", "quit", "--client", "acceptance",
  ], { env: acceptanceProfile(profile), windowsHide: true, timeout: 10000 });
  assert.equal(JSON.parse(stdout).state, "stopped");
}
const profile = firstMode ? join(evidence, "appdata") : appdata;
let app, cdp, env;
try {
  await clearSetupSessions();
  // 清除同一隔离夹具上次可能残留的状态，避免在探针装好前就创建 thinking 的 Blob。
  await observer.reportSession({ ...session, phase: "cancelled" });
  if (firstMode) {
    assert.ok(!existsSync(profile));
    await stopTestRuntime(appdata);
  }
  env = {
    ...acceptanceProfile(profile, evidence),
    WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS: "--remote-debugging-address=127.0.0.1 --remote-debugging-port=0",
  };
  app = spawn(executable, [], { stdio: "ignore", windowsHide: true, env });
  await once(app, "spawn");
  cdp = await connect();
  await until(() => cdp.evaluate('!!document.querySelector(".player-root")'), "desktop player");
  if (firstMode) {
    result.firstMenu = await verifyFirstMenu(cdp, until, evidence, profile);
    console.log("PASS installed first usage", JSON.stringify(result.firstMenu));
  } else if (menuMode) await verifyMenu(cdp, app.pid, env);
  else await verifyFrames(cdp, env);
  assert.deepEqual(readdirSync(join(evidence, "webview")), ["main"], "no second WebView user data directory");
  result.passed = true;
} catch (error) {
  result.passed = false;
  result.error = error.message;
  throw error;
} finally {
  writeFileSync(join(evidence, "frames.json"), JSON.stringify(result, null, 2));
  console.log("Frame evidence:", join(evidence, "frames.json"));
  cdp?.socket.close();
  if (app?.pid && app.exitCode === null && app.signalCode === null) {
    try {
      await promisify(execFile)(executable, ["--close-view"], { env, windowsHide: true, timeout: 5000 });
      await until(() => app.exitCode !== null || app.signalCode !== null, "close acceptance view", 5000);
    } finally {
      if (app.exitCode === null && app.signalCode === null) app.kill();
    }
  }
  if (firstMode && app?.pid && existsSync(join(profile, "com.manekipet.desktop/runtime/runtime.lock"))) {
    await stopTestRuntime(profile);
  }
}
