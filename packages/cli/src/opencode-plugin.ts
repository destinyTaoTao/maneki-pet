import { basename, isAbsolute } from "node:path";

type Template = 1 | 2;
const marker = (version: Template) => `// Maneki OpenCode 2 watchdog v${version}\nconst target = `;

/** 静态模块仅注入 JSON 值。v1 只用于逐字节识别旧版，实际安装始终写 v2。 */
export function openCodePlugin(node: string, cli: string, tokenFile: string, port: number, version: Template = 2): string {
  return marker(version) + JSON.stringify([node, cli, tokenFile, port]) + body(version);
}

/** 不执行已有模块。按它声明的原参数重建，逐字节检查后才允许升级或移除。 */
export function isManagedOpenCodePlugin(bytes: Buffer): boolean {
  const text = bytes.toString("utf8");
  const version = text.startsWith(marker(1)) ? 1 : 2;
  const prefix = marker(version);
  const suffix = body(version);
  if (!text.startsWith(prefix) || !text.endsWith(suffix)) return false;
  try {
    const [node, cli, tokenFile, port] = JSON.parse(text.slice(prefix.length, -suffix.length));
    return [node, cli, tokenFile].every(value => typeof value === "string" && isAbsolute(value)) &&
      basename(tokenFile) === "opencode-watchdog.json" && Number.isInteger(port) && port >= 1 && port <= 65535 &&
      bytes.equals(Buffer.from(openCodePlugin(node, cli, tokenFile, port, version)));
  } catch { return false; }
}

// 独立插件不能加载工作区包，先在宿主内去掉路径，CLI 再用领域规则复核。
const parentHint = String.raw`
    const folder = dirname(location.directory);
    const label = basename(folder).trim();
    const projectParent = folder !== parse(folder).root && label && label.length <= 64 &&
      !/[\\/:\x00-\x1f\x7f-\x9f]/.test(label) && label !== "." && label !== ".." &&
      !/^[\\/]{2}[?.][\\/]|[\\/]\.{1,2}(?:[\\/]|$)/.test(location.directory) ? label : undefined;`;

const body = (version: Template) => String.raw`;
import { execFile } from "node:child_process";
import { basename, isAbsolute${version === 2 ? ", dirname, parse" : ""} } from "node:path";

const phases = {
  "session.execution.started": "thinking",
  "session.step.first-token": "working",
  "session.execution.succeeded": "completed",
  "session.execution.failed": "failed",
  "session.execution.interrupted": "cancelled",
};

export default {
  id: "maneki.watchdog",
  async server() { return {}; },
  setup(ctx) {
    if (!ctx.app?.version?.startsWith("2.") || !ctx.event?.subscribe) return;
    const location = ctx.location;
    if (typeof location?.directory !== "string" || !isAbsolute(location.directory)) return;
    const projectName = basename(location.directory).trim().slice(0, 80);
    if (!projectName || /[\\/\x00-\x1f\x7f-\x9f]/.test(projectName)) return;${version === 2 ? parentHint : ""}
    const controller = new AbortController();
    const { signal } = controller;
    const recent = new Map();
    const pending = [];
    let sending = false;

    function owns(ref) {
      return ref?.directory === location.directory && ref.workspaceID === location.workspaceID;
    }

    async function belongsToSession(item) {
      // 执行事件可能没有 location，子会话也可沿用父会话位置。仅校验当前会话元数据。
      const query = new AbortController();
      const abort = () => query.abort();
      signal.addEventListener("abort", abort, { once: true });
      const timer = setTimeout(abort, 500);
      try {
        const info = await Promise.race([
          ctx.session.get({ sessionID: item.sessionId }, { signal: query.signal }),
          new Promise(resolve => query.signal.addEventListener("abort", () => resolve(null), { once: true })),
        ]);
        return info?.id === item.sessionId && !info.parentID && owns(info.location);
      } finally {
        clearTimeout(timer);
        signal.removeEventListener("abort", abort);
      }
    }

    function report({ sessionId, phase, observedAt }) {
      const [node, cli, tokenFile, port] = target;
      return new Promise(resolve => {
        const child = execFile(node, [cli, "opencode-event", tokenFile, String(port)], {
          signal, shell: false, windowsHide: true, timeout: 1500, maxBuffer: 4096,
          env: { SystemRoot: process.env.SystemRoot },
        }, () => resolve());
        child.stdin?.on("error", () => {});
        child.stdin?.end(JSON.stringify({ sessionId, phase, observedAt, projectName${version === 2 ? ", projectParent" : ""} }));
      });
    }

    async function drain() {
      if (sending) return;
      sending = true;
      try {
        while (!signal.aborted && pending.length) {
          const item = pending.shift();
          try {
            const previous = recent.get(item.sessionId);
            if (previous && (item.seq <= previous.seq || item.observedAt < previous.observedAt)) continue;
            if (!await belongsToSession(item) || signal.aborted) continue;
            recent.delete(item.sessionId);
            if (recent.size >= 64) recent.delete(recent.keys().next().value);
            // 去重水位始终前进，工作续期则只参考上次实际尝试上报的事件时间。
            const send = previous?.phase !== item.phase ||
              (item.phase === "working" && item.observedAt - previous.reportedAt >= 60_000);
            recent.set(item.sessionId, { ...item, reportedAt: send ? item.observedAt : previous.reportedAt });
            if (!send) continue;
            await report(item);
          } catch { /* 单次失败不影响后续事件。 */ }
        }
      } finally { sending = false; }
    }

    function enqueue(item) {
      const index = pending.findLastIndex(entry => entry.sessionId === item.sessionId);
      if (index >= 0) {
        const previous = pending[index];
        if (item.seq <= previous.seq || item.observedAt < previous.observedAt) return;
        if (item.phase === previous.phase) pending.splice(index, 1);
      }
      if (pending.length >= 32) {
        // 优先丢弃进行中的阶段，保留已经排队的终态。
        const active = entry => entry.phase === "thinking" || entry.phase === "working";
        const expendable = pending.findIndex(active);
        if (expendable < 0 && active(item)) return;
        pending.splice(Math.max(0, expendable), 1);
      }
      pending.push(item);
      void drain();
    }

    async function watch() {
      for await (const event of ctx.event.subscribe({ types: Object.keys(phases), signal })) {
        if (signal.aborted) break;
        const sessionId = event?.data?.sessionID;
        const seq = event?.durable?.seq;
        const observedAt = event?.created;
        if (!Object.hasOwn(phases, event?.type) || event.data?.parentID ||
            typeof sessionId !== "string" || !/^ses[A-Za-z0-9_.:-]{1,157}$/.test(sessionId) ||
            !Number.isSafeInteger(seq) || seq < 0 || event.durable.aggregateID !== sessionId ||
            !Number.isSafeInteger(observedAt) || observedAt <= 0 || observedAt > Date.now() ||
            (event.location !== undefined && !owns(event.location))) continue;
        enqueue({ sessionId, seq, phase: phases[event.type], observedAt });
      }
    }

    const close = () => {
      controller.abort();
      pending.length = 0;
      recent.clear();
    };
    void watch().then(close, close);
    return close;
  },
};
`;
