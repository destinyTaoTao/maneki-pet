import assert from "node:assert/strict";
import { execFile, fork } from "node:child_process";
import { randomUUID } from "node:crypto";
import { on, once } from "node:events";
import { mkdirSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { acceptanceProfile } from "./windows-profile.mjs";
import { promisify } from "node:util";

// 由已校验安装身份和隔离目录的 Windows 首帧验收入口调用。
export async function verifyInstalledDsh({ meta, lab, appdata, evidence, cdp, openBoard, until, wave, briefing, quiet, codexObserver }) {
  const config = join(appdata, "com.manekipet.desktop/runtime");
  const env = acceptanceProfile(appdata, evidence);
  const cwd = join(evidence, quiet ? "watchdog-quiet" : "watchdog-demo");
  const projectName = basename(cwd);
  const codex = { host: "codex", sessionId: randomUUID(), projectName, projectParent: "codex-parallel" };
  mkdirSync(cwd, { recursive: true });
  const client = (quiet ? "dsh-quiet-" : "dsh-desktop-") + basename(evidence).slice(-6).toLowerCase();
  const cli = (...args) => promisify(execFile)(join(meta.install, "maneki-runtime.exe"),
    [join(meta.install, "resources/maneki-cli-bundle.mjs"), ...args, "--config-dir", config, "--port", "18100"],
    { env, windowsHide: true, timeout: 6000 });
  const entry = process.env.MANEKI_DSH_ENTRY ?? join(process.env.APPDATA, "npm/node_modules/@deepseek-ai/dsh/lib/bin.js");
  const patch = join(evidence, "question.patch.yml");
  const plugins = ["system-prompt", "tools", "tool-executor-native", "session-projection", "agent", "llm", "agent-loop", "user-questions", "tool-ask-user"];
  writeFileSync(patch, JSON.stringify([
    { id: "maneki-observer", config: { profileId: "desktop-test", showOnConnect: false,
      baseUrl: "http://127.0.0.1:18100", tokenFile: join(config, "clients", client + ".json") } },
    { insert: [...plugins.map(id => ({ id, name: "@deepseek-ai/dsh-" + id })), {
      id: "maneki-desktop-question", name: fileURLToPath(new URL("./dsh-desktop-question.mjs", import.meta.url)).replaceAll("\\", "/"),
    }] },
  ]));
  await cli("pair", client, "--scopes", "observe,express");
  let board;
  let codexReported = false;
  try {
    if (quiet) await setDnd(true);
    const host = fork(entry, ["--profile", "maneki-acceptance", "--patch", patch], {
      cwd, env, windowsHide: true, execArgv: [], stdio: ["ignore", "ignore", "inherit", "ipc"],
    });
    const closed = once(host, "close");
    const proof = { stages: [], dnd: quiet };
    let cursor, answerSentAt;
    try {
      for await (const [message] of on(host, "message", { signal: AbortSignal.timeout(60000), close: ["close"] })) {
        const id = message.sessionId;
        switch (message.type) {
          case "ready":
            if (!quiet) await cdp.evaluate("window.armFrame(" + JSON.stringify(wave) + ")");
            cursor = cdp.events.length;
            host.send("ask");
            break;
          case "question": {
            const waiting = await until(async () => (await briefing()).waiting.find(row => row.sessionId === id), "waiting in briefing");
            assert.equal(waiting.projectName, projectName);
            const bubble = 'document.querySelector(".status-bubble[data-visible=true] .waiting-action")';
            if (quiet) {
              assert.equal(await cdp.evaluate(`Boolean(${bubble}?.textContent.includes("watchdog-quiet"))`), false);
              await cdp.evaluate('document.querySelector(".pet-button").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true }))');
              await cdp.evaluate('document.querySelector(".quick-watch").click()');
            } else {
              const frame = await cdp.evaluate("window.frameResult");
              assert.ok(!frame.error, frame.error);
              assert.equal(frame.hash, wave);
              proof.frame = frame;
              await until(() => cdp.evaluate(`${bubble}?.checkVisibility() && ${bubble}.textContent.includes("watchdog-demo")`), "actionable waiting bubble");
              await cdp.capture(join(evidence, "pet-waiting.png"));
              await cdp.evaluate(bubble + ".click()");
            }
            board = await openBoard();
            proof.waiting = await visibleCard(id, "waiting_input");
            await codexObserver.reportSession({ ...codex, phase: "waiting_input" });
            codexReported = true;
            if (!quiet) {
              assert.equal(proof.waiting.selected, true, "dsh waiting bubble selects the corresponding session");
              await until(async () => {
                const { waiting } = await briefing();
                return [id, codex.sessionId].every(sessionId => waiting.some(row => row.sessionId === sessionId));
              }, "both hosts waiting in briefing");
              // 当前待答默认折叠其他会话，展开后检查同名项目仍可按宿主区分。
              await until(() => board.evaluate(`(() => {
                const disclosure = [...document.querySelectorAll('#watchdog-panel details')].find(details =>
                  [...details.children].some(child => child.tagName === 'ARTICLE' && [...child.querySelectorAll('small')].some(s => s.title === ${JSON.stringify(codex.sessionId)})));
                if (!disclosure) return false;
                disclosure.open = true;
                return true;
              })()`), "Codex waiting card in other sessions");
              proof.parallel = {
                dsh: await visibleCard(id, "waiting_input"),
                codex: await visibleCard(codex.sessionId, "waiting_input", "Codex"),
              };
              assert.equal(proof.parallel.dsh.selected, true, "new Codex wait preserves the selected dsh session");
              assert.equal(proof.parallel.codex.selected, false);
              assert.equal(proof.parallel.dsh.project, basename(evidence) + "/" + projectName);
              assert.equal(proof.parallel.codex.project, codex.projectParent + "/" + projectName);
            } else {
              // 从菜单进入不会锁定气泡目标。先确认最新的 Codex，仍未处理的 dsh 应升到首位。
              await visibleCard(codex.sessionId, "waiting_input", "Codex", "available");
              const order = () => board.evaluate(`[...document.querySelectorAll('#watchdog-panel article[data-phase="waiting_input"]')]
                .map(card => card.querySelector('.session-host').textContent)`);
              const before = await order();
              assert.deepEqual(before, ["Codex", "dsh"]);
              await visibleCard(codex.sessionId, "waiting_input", "Codex", "click");
              await visibleCard(codex.sessionId, "waiting_input", "Codex", "seen");
              const after = await order();
              assert.deepEqual(after, ["dsh", "Codex"]);
              const sessionReads = board.events.filter(event => event.kind === "session-snapshot").length;
              assert.ok(sessionReads > 0, "independent panel read the session-only snapshot");
              proof.priority = { before, after, sessionReads };
              await board.capture(join(evidence, "quiet-priority.png"));
            }
            await board.capture(join(evidence, quiet ? "quiet-board-waiting.png" : "board-waiting.png"));
            await visibleCard(id, "waiting_input", "dsh", "click");
            await visibleCard(id, "waiting_input", "dsh", "seen");
            host.send("answer");
            break;
          }
          case "next-question": {
            assert.equal(id, proof.waiting.sessionId);
            proof.nextQuestion = await visibleCard(id, "waiting_input", "dsh", "available");
            assert.equal(proof.nextQuestion.selected, false);
            assert.equal(proof.nextQuestion.moreOpen, false);
            assert.equal(proof.nextQuestion.focused, false);
            const updated = await board.evaluate('document.querySelector("#watchdog-panel").innerText.includes("同一会话的待答已更新")');
            assert.equal(updated, !quiet, "only the old bubble selection needs a changed-wait hint");
            const { waiting } = await briefing();
            assert.equal(waiting.filter(row => row.sessionId === id).length, 1);
            assert.ok(waiting.some(row => row.sessionId === codex.sessionId));
            await board.capture(join(evidence, quiet ? "quiet-board-next.png" : "board-next.png"));
            answerSentAt = performance.now();
            host.send("answer");
            break;
          }
          case "completed":
            proof.completed = await visibleCard(id, "completed");
            proof.answerToCompletedCardMs = Math.ceil(performance.now() - answerSentAt);
            const { waiting } = await briefing();
            assert.ok(!waiting.some(row => row.sessionId === id));
            assert.ok(waiting.some(row => row.sessionId === codex.sessionId), "answering dsh preserves the Codex wait");
            if (!quiet) {
              proof.parallel.remaining = await visibleCard(codex.sessionId, "waiting_input", "Codex");
            }
            const frames = cdp.events.slice(cursor).filter(e => e.kind === "observations.waiting" && e.sessionId === id);
            proof.waitingEvents = new Set(frames.map(e => e.eventId)).size;
            proof.subscriberFrames = frames.length;
            assert.equal(new Set(frames.map(e => e.connection + "/" + e.eventId)).size, frames.length, "duplicate on one WebSocket");
            assert.equal(proof.waitingEvents, quiet ? 0 : 2);
            proof.selections = new Set(frames.map(e => e.selectionId)).size;
            assert.equal(proof.selections, proof.waitingEvents, "one distinct selection per waiting round");
            assert.ok(frames.every(e => typeof e.selectionId === "string" && e.selectionId.length === 36));
            await board.capture(join(evidence, quiet ? "quiet-board-completed.png" : "board-completed.png"));
            host.send("finish");
            break;
          case "passed": break;
          default: throw new Error(message.error ?? "Unexpected dsh fixture message");
        }
        proof.stages.push(message.type);
      }
      assert.equal((await closed)[0], 0);
      assert.deepEqual(proof.stages, ["ready", "question", "next-question", "completed", "passed"]);
      return proof;
    } finally {
      if (host.exitCode === null && host.signalCode === null) host.kill();
      await closed;
    }
  } finally {
    try {
      if (board) await closeBoard();
      if (quiet) await setDnd(false);
      if (codexReported) await codexObserver.reportSession({ ...codex, phase: "cancelled" });
    }
    finally { await cli("revoke", client); }
  }

  async function closeBoard() {
    const { socket } = board;
    try {
      // 点击后原生窗口可能先于 CDP 回应销毁，最终以独立页面断开为准。
      await board.evaluate(`setTimeout(() => [...document.querySelectorAll("#watchdog-panel button")]
        .find(b => b.textContent === "回到桌宠").click(), 0); true`);
      await until(() => socket.readyState === WebSocket.CLOSED, "secondary WebView destroyed");
    } finally { socket.close(); }
  }

  async function setDnd(enabled) {
    const toggle = 'document.querySelector(".quick-switch")';
    if (!await cdp.evaluate(`${toggle}.checkVisibility()`)) await toggleQuickMenu();
    await until(() => cdp.evaluate(`${toggle}.checkVisibility() && !${toggle}.disabled`), "quick menu DND switch");
    if (await cdp.evaluate(toggle + ".checked") !== enabled) {
      const start = cdp.events.length;
      await cdp.evaluate(toggle + ".click()");
      await until(() => cdp.events.slice(start).some(e => e.kind === "dnd.changed" && e.enabled === enabled), "DND change broadcast");
    }
    await toggleQuickMenu();
    await until(() => cdp.evaluate(`!${toggle}.checkVisibility()`), "close quick menu");
  }

  async function toggleQuickMenu() {
    await cdp.evaluate('document.querySelector(".pet-button").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }))');
  }

  async function visibleCard(id, phase, host = "dsh", acknowledgement = null) {
    return until(() => board.evaluate(`(() => {
      const cards = [...document.querySelectorAll('#watchdog-panel article')];
      const card = cards.find(c => c.dataset.phase === ${JSON.stringify(phase)} && c.checkVisibility() &&
        [...c.querySelectorAll('small')].some(s => s.title === ${JSON.stringify(id)}) &&
        c.querySelector('.session-host')?.textContent === ${JSON.stringify(host)} &&
        c.querySelector('.session-project')?.textContent.split("/").at(-1) === ${JSON.stringify(projectName)});
      if (!card) return;
      const stage = ${JSON.stringify(acknowledgement)};
      if (stage) {
        const ack = [...card.querySelectorAll('.session-actions > button')]
          .find(b => b.textContent === '我看到了' && b.checkVisibility());
        const seen = [...card.querySelectorAll('.session-actions > small')]
          .some(s => s.textContent === '已看见 · 宿主仍在等待' && s.checkVisibility());
        if (stage === 'seen' ? !seen || ack : seen || !ack || ack.disabled) return;
        if (stage === 'click') ack.click();
      }
      return { phase: card.dataset.phase, project: card.querySelector('strong').textContent,
        host: ${JSON.stringify(host)}, sessionId: ${JSON.stringify(id)}, selected: card.dataset.selected === 'true',
        moreOpen: card.querySelector('.session-actions > details').open, focused: card.contains(document.activeElement),
        primaryAction: card.querySelector('.session-primary')?.textContent };
    })()`), `visible ${host} watchdog card: ${phase} ${acknowledgement ?? ""}`);
  }
}
