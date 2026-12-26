import { isMotionMode, type MotionMode } from "./desktop-physics.js";
import { isUsageProvider, usageProviders, type UsageProvider } from "@maneki-pet/core";
import { Channel, invoke } from "@tauri-apps/api/core";
import { AssistantClientError } from "./assistant-client.js";
import type { PanelChange } from "./assistant-connection.js";
import type { FromPanel, PanelRequest, PanelSettings, Preview, ToPanel } from "./panel-protocol.js";

export interface PanelTransport {
  create(id: number, receive: (message: FromPanel) => void): Promise<boolean>;
  send(id: number, message: ToPanel): Promise<void>;
  destroy(id: number): Promise<void>;
}

const native: PanelTransport = {
  create: (id, receive) => invoke("create_panel", { id, messages: new Channel(receive) }),
  send: (id, message) => invoke("panel_message", { id, message }),
  destroy: id => invoke("destroy_panel", { id }),
};

interface Owner {
  settings(): PanelSettings;
  access(): Promise<void>;
  say(): Promise<void>;
  choose(pack: string): void;
  preview(pack: string, preview: Preview): void;
  restore(): void;
  motion(mode: MotionMode): void;
  usageOrder?(order: UsageProvider[]): void;
  usageRecovered?(key: string, observedAt: number): void;
  setting(name: keyof PanelSettings["enabled"], enabled: boolean): void;
  shown(compact: boolean): void;
  preparing(pending: boolean): void;
  closed(): void;
  fallback(request: PanelRequest): void;
  unavailable(): void;
}

interface Session {
  id: number;
  request: PanelRequest;
  revision: number;
  created: boolean;
  ready: boolean;
  phase: "starting" | "opening" | "visible" | "closing" | "destroying";
  fallback: boolean;
  timeout?: ReturnType<typeof setTimeout>;
  next?: PanelRequest;
  pendingMotion?: MotionMode;
  pendingUsageOrder?: UsageProvider[];
}

/** 原生创建与页面注册可能以任意顺序完成。两者就绪后发送初始化消息。 */
export function createPanelWindow(owner: Owner, transport: PanelTransport = native) {
  let serial = 0;
  let active: Session | undefined;
  let inline = false;
  let compact = false;

  function finish(session: Session) {
    if (active !== session) return;
    clearTimeout(session.timeout);
    active = undefined;
    compact = false;
    owner.preparing(false);
    owner.restore();
    if (session.fallback) {
      // 发生初始化故障后，余下的本次运行都沿用单窗。
      inline = true;
      owner.fallback(session.next ?? session.request);
    } else if (session.next) open(session.next);
    else owner.closed();
  }

  function destroy(session: Session) {
    if (session !== active || session.phase === "destroying") return;
    session.phase = "destroying";
    clearTimeout(session.timeout);
    void transport.destroy(session.id).catch(() => {
      if (session !== active) return;
      owner.unavailable();
      finish(session);
    });
  }

  function failed(session: Session) {
    if (session !== active || session.phase === "destroying") return;
    session.fallback = session.phase !== "closing";
    destroy(session);
  }

  function post(session: Session, message: ToPanel) {
    if (session !== active || session.phase === "destroying") return;
    void transport.send(session.id, message).catch(() => failed(session));
  }

  function initialize(session: Session) {
    if (!session.created || !session.ready || session.phase !== "starting") return;
    session.phase = "opening";
    post(session, { kind: "init", request: session.request, settings: owner.settings() });
  }

  function receive(session: Session, message: FromPanel) {
    if (session !== active) return;
    if (message.kind === "destroyed") {
      if (session.phase === "starting" || session.phase === "opening") session.fallback = true;
      finish(session);
      return;
    }
    if (session.phase === "destroying") return;
    switch (message.kind) {
      case "ready":
        session.ready = true;
        initialize(session);
        break;
      case "shown":
        if (session.phase !== "opening" && session.phase !== "visible") return;
        clearTimeout(session.timeout);
        session.phase = "visible";
        owner.preparing(false);
        compact = message.compact;
        owner.shown(compact);
        if (session.pendingMotion !== undefined) {
          const mode = session.pendingMotion;
          delete session.pendingMotion;
          owner.motion(mode);
        }
        if (session.pendingUsageOrder) {
          const order = session.pendingUsageOrder;
          delete session.pendingUsageOrder;
          owner.usageOrder?.(order);
        }
        break;
      case "closing":
        clearTimeout(session.timeout);
        // 用户在主窗再次打开时，副窗可能已经点了关闭，尚未送达通知。
        if (message.revision < session.revision && !session.next) session.next = session.request;
        session.phase = "closing";
        owner.restore();
        break;
      case "closed":
        destroy(session);
        break;
      case "error":
        failed(session);
        break;
      case "access":
      case "say": {
        const call = message.call;
        const job = message.kind === "access" ? owner.access() : owner.say();
        void job.then(
          () => post(session, { kind: "result", call }),
          error => post(session, { kind: "result", call,
            error: error instanceof AssistantClientError ? error.code : "runtime_unavailable" }),
        );
        break;
      }
      case "choose": owner.choose(message.pack); break;
      case "preview": owner.preview(message.pack, message.preview); break;
      case "restore": owner.restore(); break;
      case "motion":
        if (!isMotionMode(message.mode)) return;
        // present_panel 返回前表单可能已可操作。仅在同一次打开确认显示后应用最后一次选择。
        if (session.phase === "opening") session.pendingMotion = message.mode;
        else if (session.phase === "visible") owner.motion(message.mode);
        break;
      case "usageRecovered":
        if ((session.phase === "opening" || session.phase === "visible") &&
            typeof message.key === "string" && message.key.length <= 192 &&
            /:period-(1440|10080|43200)$/.test(message.key) && Number.isSafeInteger(message.observedAt)) {
          owner.usageRecovered?.(message.key, message.observedAt);
        }
        break;
      case "usageOrder":
        if (!Array.isArray(message.order) || message.order.length !== usageProviders.length ||
            !message.order.every(isUsageProvider) || new Set(message.order).size !== message.order.length) return;
        if (session.phase === "opening") session.pendingUsageOrder = message.order;
        else if (session.phase === "visible") owner.usageOrder?.(message.order);
        break;
      case "setting": owner.setting(message.name, message.enabled); break;
    }
  }

  function open(request: PanelRequest): boolean {
    if (inline) return false;
    if (active) {
      if (active.phase === "closing" || active.phase === "destroying") active.next = request;
      else {
        active.request = request;
        if (active.phase !== "starting") post(active, { kind: "open", request, revision: ++active.revision });
      }
      return true;
    }
    const session: Session = {
      id: ++serial, request, revision: 0, created: false, ready: false, phase: "starting", fallback: false,
    };
    active = session;
    owner.preparing(true);
    session.timeout = setTimeout(() => failed(session), 8000);
    const unavailable = () => {
      if (session !== active || session.phase === "destroying") return;
      session.fallback = session.phase !== "closing";
      finish(session);
    };
    void transport.create(session.id, message => receive(session, message)).then(created => {
      if (!created) return unavailable();
      if (session !== active) return;
      session.created = true;
      if (session.phase === "closing") { destroy(session); return; }
      initialize(session);
    }, unavailable);
    return true;
  }

  function send(message: ToPanel) {
    if (active && (active.phase === "opening" || active.phase === "visible")) post(active, message);
  }

  return {
    open,
    get active() { return !!active; },
    get compact() { return compact; },
    sync() { if (active) send({ kind: "sync", settings: owner.settings() }); },
    notify(change: PanelChange) { send({ kind: "change", change }); },
    stopPreview: () => send({ kind: "stop" }),
    back: () => send({ kind: "back" }),
    close() {
      if (!active || active.phase === "closing" || active.phase === "destroying") return;
      const starting = active.phase === "starting";
      active.phase = "closing";
      if (starting) {
        if (active.created) destroy(active);
        return;
      }
      post(active, { kind: "close" });
    },
  };
}
