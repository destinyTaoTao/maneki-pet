import assert from "node:assert/strict";
import { execFile, fork } from "node:child_process";
import { on, once } from "node:events";
import { mkdirSync, writeFileSync } from "node:fs";
import { basename, join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";

// 由已校验安装身份和隔离目录的 Windows 首帧验收入口调用。
export async function verifyInstalledDsh({ meta, lab, appdata, evidence, cdp, until, wave, briefing, quiet }) {
  const config = join(appdata, "com.manekipet.desktop/runtime");
  const profileSuffix = basename(appdata).slice("appdata".length);
  const env = Object.fromEntries(["SystemRoot", "COMSPEC", "PATH", "PATHEXT"].map(key => [key, process.env[key]]));
  Object.assign(env, {
    APPDATA: appdata, DSH_HOME: join(lab, "dsh-home" + profileSuffix), DSH_TELEMETRY_DISABLED: "1",
    USERPROFILE: join(evidence, "user"), HOME: join(evidence, "user"), LOCALAPPDATA: join(evidence, "local"),
    TEMP: join(evidence, "tmp"), TMP: join(evidence, "tmp"),
  });
  const cwd = join(evidence, quiet ? "watchdog-quiet" : "watchdog-demo");
  for (const dir of [cwd, env.USERPROFILE, env.LOCALAPPDATA, env.TEMP]) mkdirSync(dir, { recursive: true });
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
            assert.equal(waiting.projectName, basename(cwd));
            const bubble = 'document.querySelector(".status-bubble[data-visible=true] button")';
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
            proof.waiting = await visibleCard(id, "waiting_input");
            await cdp.capture(join(evidence, quiet ? "quiet-board-waiting.png" : "board-waiting.png"));
            answerSentAt = performance.now();
            host.send("answer");
            break;
          }
          case "completed":
            proof.completed = await visibleCard(id, "completed");
            proof.answerToCompletedCardMs = Math.ceil(performance.now() - answerSentAt);
            assert.ok(!(await briefing()).waiting.some(row => row.sessionId === id));
            const frames = cdp.events.slice(cursor).filter(e => e.kind === "observations.waiting" && e.sessionId === id);
            proof.waitingEvents = new Set(frames.map(e => e.eventId)).size;
            proof.subscriberFrames = frames.length;
            assert.equal(new Set(frames.map(e => e.connection + "/" + e.eventId)).size, frames.length, "duplicate on one WebSocket");
            assert.equal(proof.waitingEvents, quiet ? 0 : 1);
            await cdp.capture(join(evidence, quiet ? "quiet-board-completed.png" : "board-completed.png"));
            host.send("finish");
            break;
          case "passed": break;
          default: throw new Error(message.error ?? "Unexpected dsh fixture message");
        }
        proof.stages.push(message.type);
      }
      assert.equal((await closed)[0], 0);
      assert.deepEqual(proof.stages, ["ready", "question", "completed", "passed"]);
      return proof;
    } finally {
      if (host.exitCode === null && host.signalCode === null) host.kill();
      await closed;
    }
  } finally {
    try { if (quiet) await setDnd(false); }
    finally { await cli("revoke", client); }
  }

  async function setDnd(enabled) {
    await cdp.evaluate('document.querySelector(".pet-button").dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true }))');
    const toggle = 'document.querySelector(".quick-switch")';
    await until(() => cdp.evaluate(`${toggle}.checkVisibility() && !${toggle}.disabled`), "quick menu DND switch");
    if (await cdp.evaluate(toggle + ".checked") !== enabled) {
      const start = cdp.events.length;
      await cdp.evaluate(toggle + ".click()");
      await until(() => cdp.events.slice(start).some(e => e.kind === "dnd.changed" && e.enabled === enabled), "DND change broadcast");
    }
    await cdp.evaluate('[...document.querySelectorAll("#watchdog-panel button")].find(b => b.textContent === "回到桌宠").click()');
    await until(() => cdp.evaluate('document.querySelector("#watchdog-panel").hidden'), "return to pet");
  }

  async function visibleCard(id, phase) {
    return until(() => cdp.evaluate(`(() => {
      const cards = [...document.querySelectorAll('#watchdog-panel article')];
      const card = cards.find(c => c.dataset.phase === ${JSON.stringify(phase)} && c.checkVisibility() &&
        [...c.querySelectorAll('small')].some(s => s.title === ${JSON.stringify(id)}) &&
        c.querySelector('small')?.textContent === 'dsh' && c.querySelector('strong')?.textContent === ${JSON.stringify(basename(cwd))});
      return card && { phase: card.dataset.phase, project: card.querySelector('strong').textContent, sessionId: ${JSON.stringify(id)} };
    })()`), "visible dsh watchdog card: " + phase);
  }
}
