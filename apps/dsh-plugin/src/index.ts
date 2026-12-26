import { randomUUID } from "node:crypto";
import { readFileSync, statSync } from "node:fs";
import { win32 } from "node:path";

import { DshSessionObserver, type DshSessionEvent } from "@maneki-pet/adapter-dsh";
import { inferFocusHint, isObservationProjectName, observationProjectParent, type ObservedSession, type PetState } from "@maneki-pet/core";
import { controlAssistant, type ControlAction } from "./assistant-control.js";

interface DshLifecycle {
  effect?(setup: () => () => Promise<void>): unknown;
  on(event: "dispose", listener: () => Promise<void>): unknown;
}

function onUnload(ctx: DshLifecycle, release: () => Promise<void>): void {
  if (ctx.effect) ctx.effect(() => release);
  else ctx.on("dispose", release);
}

export interface DshSession {
  id: string;
  header?: { cwd?: string; origin?: string; parentSession?: string };
}

/** 仅使用已安装 dsh 的只读事件订阅面，无工程执行钩子或语音宿主。 */
export interface DshPluginContext extends DshLifecycle {
  on(event: "session/event", listener: (session: DshSession, event: DshSessionEvent["event"]) => void): () => void;
  on(event: "session/disposed", listener: (session: DshSession) => void): () => void;
  on(event: "dispose", listener: () => Promise<void>): () => void;
  commands: {
    register(definition: {
      name: string;
      description: string;
      input: { hint: string };
      recordInput: boolean;
      handler(invocation: { rawInput: string; signal: AbortSignal }): Promise<{ kind: "success" | "error"; text: string }>;
    }): () => void;
  };
}

export interface Config {
  baseUrl?: string;
  tokenFile?: string;
  profileId?: string;
  showOnConnect?: boolean;
}

export const name = "maneki-observer";
export const inject = ["sessions", "commands"];

/** v2 只读守夜插件：将 dsh 会话阶段上报给共享 Runtime。 */
export async function apply(ctx: DshPluginContext, config: Config = {}): Promise<void> {
  const base = new URL(config.baseUrl ?? process.env.MANEKI_RUNTIME_URL ?? "http://127.0.0.1:18100");
  if (base.protocol !== "http:" || base.hostname !== "127.0.0.1" || base.username || base.password || base.search || base.hash || base.pathname !== "/") {
    throw new Error("Maneki Runtime 地址必须为 http://127.0.0.1:<port>");
  }
  const tokenFile = config.tokenFile ?? process.env.MANEKI_TOKEN_FILE;
  const managed = !tokenFile && !config.baseUrl && !process.env.MANEKI_RUNTIME_URL;
  const profileId = config.profileId ?? "web";
  if (typeof profileId !== "string" || !/^[A-Za-z0-9_-]{1,64}$/.test(profileId)) throw new Error("profileId 格式无效");
  if (config.showOnConnect !== undefined && typeof config.showOnConnect !== "boolean") throw new Error("showOnConnect 必须为布尔值");

  let token: string | undefined;
  if (!managed) {
    if (!tokenFile) throw new Error("手工观察配置必须提供独立客户端凭证文件");
    if (statSync(tokenFile).size > 4096) throw new Error("Maneki 客户端凭证文件过大");
    const raw = readFileSync(tokenFile, "utf8").trim();
    if (raw.startsWith("{")) {
      const parsed = JSON.parse(raw) as { token?: unknown };
      if (typeof parsed.token !== "string" || !/^[A-Za-z0-9_-]{32,}$/.test(parsed.token)) {
        throw new Error("Maneki 客户端凭证格式无效");
      }
      token = parsed.token;
    } else {
      if (!/^[A-Za-z0-9_-]{32,}$/.test(raw)) throw new Error("Maneki 客户端凭证格式无效");
      token = raw;
    }
  }

  const sourceId = randomUUID();
  const endpoint = new URL("/v1/expressions/state", base).href;
  const observationEndpoint = new URL("/v1/observations/sessions", base).href;
  const controller = new AbortController();
  let delivery = new AbortController();
  const observer = new DshSessionObserver();
  // 每行记录加入时的移除次数。只有服务端确认过此前的移除，才允许新行从序号零重新加入。
  const sessions = new Map<string, ObservedSession & { afterRelease: number }>();
  let releases = 0;
  let confirmedReleases = 0;
  let reportSequence = 0;
  let truncated = false;
  let fallbackStatus: 403 | 404 | undefined;
  let expressionActive = false;
  let projectParentsSupported = true;
  let focusSupported = false;
  let waitStartSupported = false;
  let pulse: PetState = "idle";
  let pulseTimer: ReturnType<typeof setTimeout> | undefined;
  let closed = false;
  let dirty = false;
  let pending: Promise<void> | undefined;
  let online: boolean | undefined;
  let controlPending: Promise<void> | undefined;

  const current = (): PetState => {
    const states = new Set([...sessions.values()].map((row) => row.phase));
    return (["waiting_input", "working", "thinking"] as const).find((state) => states.has(state)) ?? pulse;
  };

  const postObservations = async (connected: boolean, signal: AbortSignal): Promise<202 | 403 | 404> => {
    const released = releases;
    const rows = [...sessions.values()].filter(row => row.afterRelease <= confirmedReleases);
    const withheld = rows.length < sessions.size;
    const sendSnapshot = (snapshot: ObservedSession[]) => fetch(observationEndpoint, {
      method: "POST",
      headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
      body: JSON.stringify({
        host: "dsh",
        sourceId,
        reportSequence: ++reportSequence,
        profileId,
        connected,
        truncated,
        sessions: snapshot,
      }),
      signal,
      redirect: "error",
    });
    // 仅声明支持此字段的本机 Runtime 可以接收。旧 Runtime 不会因首条快照携带新字段而丢帧。
    const hint = focusSupported && process.platform === "win32" && rows.length
      ? inferFocusHint("dsh", process.env, process.pid) : undefined;
    const snapshot = rows.map(({ afterRelease: _, projectParent, waitStartSequence, ...row }) => ({
      ...row,
      ...(projectParentsSupported && projectParent ? { projectParent } : {}),
      ...(waitStartSupported && waitStartSequence !== undefined ? { waitStartSequence } : {}),
      ...(hint ? { focusHint: hint } : {}),
    }));
    let response = await sendSnapshot(snapshot);
    await response.body?.cancel();
    signal.throwIfAborted();
    if (response.status === 400 && snapshot.some(row => row.projectParent || row.focusHint || row.waitStartSequence !== undefined)) {
      focusSupported = false;
      waitStartSupported = false;
      response = await sendSnapshot(snapshot.map(({ projectParent: _p, focusHint: _h, waitStartSequence: _s, ...row }) => row));
      await response.body?.cancel();
      signal.throwIfAborted();
      if (response.status === 202) projectParentsSupported = false;
    }
    const { status } = response;
    if (status === 202) {
      // 暂不可用时保留协商结果，否则恢复后的第一条新待答会被当成旧轮的心跳。
      focusSupported = response.headers.get("x-maneki-focus-hint") === "1";
      waitStartSupported = response.headers.get("x-maneki-wait-start") === "1";
      if (response.headers.get("x-maneki-project-parent") === "1") projectParentsSupported = true;
      confirmedReleases = released;
      if (withheld && connected) dirty = true;
    }
    if (status === 202 || status === 403 || status === 404) return status;
    throw new Error("session observations unavailable");
  };

  const postState = async (state: PetState, signal: AbortSignal): Promise<void> => {
    const response = await fetch(endpoint, {
      method: "POST",
      headers: { authorization: `Bearer ${token}`, "content-type": "application/json" },
      body: JSON.stringify({ sourceId, state }),
      signal,
      redirect: "error",
    });
    await response.body?.cancel();
    signal.throwIfAborted();
    if (response.status !== 202) throw new Error("expression state unavailable");
    expressionActive = state !== "idle";
  };

  const report = async (signal: AbortSignal): Promise<void> => {
    const deadline = () => AbortSignal.any([signal, AbortSignal.timeout(2_000)]);
    const status = await postObservations(true, deadline());
    if (status !== 202) {
      await postState(current(), deadline());
      if (status !== fallbackStatus) console.error(status === 404
        ? "[maneki] 当前 Runtime 尚不支持逐会话进度，请更新 Runtime 和桌面；状态表情继续联动"
        : "[maneki] 当前凭证缺少 observe 权限，请重新配对；状态表情继续联动");
      fallbackStatus = status;
      return;
    }
    // 现代 Runtime 统一按会话派生状态。仅在从兼容模式恢复时撤回旧租约。
    fallbackStatus = undefined;
    clearTimeout(pulseTimer);
    pulse = "idle";
    if (expressionActive) {
      expressionActive = false;
      await postState("idle", deadline()).catch(() => undefined);
    }
  };

  const send = (): void => {
    if (closed || !token) return;
    dirty = true;
    if (pending) return;
    pending = (async () => {
      while (dirty && !closed && token) {
        dirty = false;
        const { signal } = delivery;
        try {
          await report(signal);
          if (signal.aborted) return;
          if (online === false) console.error("[maneki] 已恢复共享 Runtime 状态联动");
          online = true;
        } catch {
          if (signal.aborted) return;
          if (online !== false) console.error("[maneki] Runtime 不可用或凭证失效，状态联动暂不可用；dsh 继续运行");
          online = false;
          clearTimeout(pulseTimer);
          pulse = "idle";
        }
      }
    })().finally(() => {
      pending = undefined;
      if (dirty && !closed) send();
    });
  };

  const stopEvents = ctx.on("session/event", (session, event) => {
    // 历史普通分支也可能带 parentSession，只有 origin 明确标识子代理。
    if (closed || session.header?.origin === "subagent") return;
    const update = observer.process({ sessionId: session.id, event });
    if (!update) return;

    if (fallbackStatus && (update.phase === "completed" || update.phase === "failed" || update.phase === "cancelled")) {
      clearTimeout(pulseTimer);
      pulse = update.phase === "completed" ? "celebrating" : update.phase === "failed" ? "error" : "idle";
      pulseTimer = setTimeout(() => {
        pulse = "idle";
        send();
      }, 3_000);
      pulseTimer.unref();
    }

    if (!sessions.has(update.sessionId) && sessions.size >= 64) {
      const settled = [...sessions.values()]
        .filter((row) => ["completed", "failed", "cancelled"].includes(row.phase))
        .sort((a, b) => a.observedAt - b.observedAt)[0];
      truncated = true;
      if (!settled) {
        send();
        return;
      }
      sessions.delete(settled.sessionId);
      releases++;
    }

    const directory = win32.basename(session.header?.cwd ?? "").trim().slice(0, 80);
    const projectParent = observationProjectParent(session.header?.cwd);
    sessions.set(update.sessionId, {
      ...update,
      afterRelease: sessions.get(update.sessionId)?.afterRelease ?? releases,
      projectName: isObservationProjectName(directory) ? directory : "",
      ...(projectParent ? { projectParent } : {}),
    });
    send();
  });

  const stopDisposals = ctx.on("session/disposed", (session) => {
    if (closed || session.header?.origin === "subagent") return;
    observer.release(session.id);
    if (sessions.delete(session.id)) {
      releases++;
      send();
    }
  });

  const heartbeat = setInterval(send, 5_000);
  heartbeat.unref();

  const manage = async (action: ControlAction, signal: AbortSignal): Promise<string> => {
    if (!managed) throw new Error("手工观察模式仅联动状态；切换到原生管理配对后可使用此命令");
    if (closed || signal.aborted) throw new Error("操作已取消");
    const result = await controlAssistant(action, profileId, AbortSignal.any([controller.signal, signal]));
    if (closed) return "插件已停用";
    if (action === "connect" || action === "pair") {
      delivery.abort();
      delivery = new AbortController();
      token = result.token;
      online = undefined;
      send();
      if (config.showOnConnect !== false) await controlAssistant("show", profileId, AbortSignal.any([controller.signal, signal]));
      return "已连接共享小招 Runtime，仅启用 dsh 只读会话观察";
    }
    if (action === "quit") {
      delivery.abort();
      dirty = false;
      token = undefined;
      fallbackStatus = undefined;
      expressionActive = false;
      truncated = false;
      observer.clear();
      sessions.clear();
      releases++;
      clearTimeout(pulseTimer);
      pulse = "idle";
      return "助理后台已停止；外部 dsh 任务可能继续，未被取消。重新启用请执行 /maneki connect";
    }
    return action === "assistant"
      ? "已请求打开小招守夜与提醒面板"
      : action === "show"
        ? "已请求显示小招"
        : result.state === "ready"
          ? "小招后台正在运行"
          : "小招后台已停止";
  };

  const runControl = async (action: ControlAction, signal: AbortSignal): Promise<string> => {
    if (controlPending) throw new Error("另一个管理操作正在进行，请稍后重试");
    let text = "";
    controlPending = manage(action, signal).then((result) => {
      text = result;
    });
    try {
      await controlPending;
      return text;
    } finally {
      controlPending = undefined;
    }
  };

  const unregister = ctx.commands.register({
    name: "maneki",
    description: "连接、配对、打开小招面板或退出小招后台",
    input: { hint: "status | connect | pair | show | assistant | quit" },
    recordInput: false,
    handler: async ({ rawInput, signal }) => {
      const action = rawInput.trim() || "status";
      if (!["status", "connect", "pair", "show", "assistant", "quit"].includes(action)) {
        return { kind: "error", text: "用法：/maneki status|connect|pair|show|assistant|quit" };
      }
      try {
        return { kind: "success", text: await runControl(action as ControlAction, signal) };
      } catch (error) {
        return { kind: "error", text: error instanceof Error ? error.message : "助手管理操作失败" };
      }
    },
  });

  onUnload(ctx, async () => {
    closed = true;
    unregister();
    stopEvents();
    stopDisposals();
    observer.clear();
    clearInterval(heartbeat);
    clearTimeout(pulseTimer);
    controller.abort();
    delivery.abort();
    await controlPending?.catch(() => undefined);
    await pending;
    if (token && !fallbackStatus) {
      try {
        await postObservations(false, AbortSignal.timeout(2_000));
      } catch {
        // 最迟 15 秒标记来源失联
      }
    }
    sessions.clear();
    if (token && expressionActive) {
      try {
        await postState("idle", AbortSignal.timeout(2_000));
      } catch {
        // 失联时由 15 秒租约回收
      }
    }
  });

  if (managed) {
    void runControl("connect", controller.signal).catch((error) => {
      if (!closed) console.error(`[maneki] ${error instanceof Error ? error.message : "助手不可用"}；dsh 继续运行`);
    });
  } else {
    send();
  }
}
