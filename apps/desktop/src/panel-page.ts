import { Channel, invoke } from "@tauri-apps/api/core";
import { usageProviders, type UsageProvider } from "@maneki-pet/core";
import { AssistantClientError } from "./assistant-client.js";
import { createLayoutController } from "./assistant-layout.js";
import { createAssistantPanel } from "./assistant-panel.js";
import { createPanelElements } from "./panel-shell.js";
import type { FromPanel, PanelRequest, PanelSettings, Preview, ToPanel } from "./panel-protocol.js";
import { createMotionPicker } from "./pet-motion.js";
import { createPetWardrobe, petVariantForPack } from "./pet-wardrobe.js";
import { normalizeUsageOrder } from "./usage-order.js";
import "./style.css";
import "./assistant-window.css";

/** 独立看板没有播放器、事件订阅或本地偏好存储。所有数据读取仍由助手客户端鉴权。 */
export async function startPanel(id: number) {
  const app = document.querySelector<HTMLElement>("#app")!;
  const { panel, assistantHost, runtimeInfo, runtimeStateLine, runtimeLimitsLine, runtimeDndLine } = createPanelElements();
  app.dataset.assistantOpen = "true";
  app.append(panel, assistantHost);
  const send = (message: FromPanel) => invoke<void>("panel_message", { id, message });
  const failed = () => { void send({ kind: "error" }).catch(() => undefined); };
  const post = (message: FromPanel) => { void send(message).catch(failed); };
  let closing = false;
  let revision = 0;
  let activate = false;
  let serial = 0;
  const calls = new Map<number, (error?: string) => void>();
  function request(kind: "access" | "say"): Promise<void> {
    const call = ++serial;
    return new Promise((resolve, reject) => {
      const done = (error?: string) => {
        if (!calls.delete(call)) return;
        clearTimeout(timer);
        if (error) reject(new AssistantClientError(error));
        else resolve();
      };
      const timer = setTimeout(() => done("runtime_unavailable"), 15_000);
      calls.set(call, done);
      void send({ kind, call }).catch(() => done("runtime_unavailable"));
    });
  }

  // 先在隐藏页安装导航、草稿和主题，再通知原生显示。副窗始终不透明，无需上报轮廓。
  const layout = createLayoutController(async () => {
    if (!activate || closing) return;
    activate = false;
    await invoke("present_panel");
    if (!closing) await send({ kind: "shown", compact: false });
  }, failed);

  let settings: PanelSettings;
  let assistant: ReturnType<typeof createAssistantPanel> | undefined;
  let selected: string | undefined;
  const wardrobe = createPetWardrobe(pack => post({ kind: "choose", pack }));
  function preview(preview: Preview) {
    if (selected) post({ kind: "preview", pack: selected, preview });
  }
  const motion = createMotionPicker(
    value => preview({ type: "state", value }),
    () => post({ kind: "restore" }),
    value => preview({ type: "action", value }),
  );
  panel.append(motion.root);

  function preference(name: keyof PanelSettings["enabled"]) {
    return {
      ...(name === "openrouter" && { recover: (key: string, observedAt: number) =>
        post({ kind: "usageRecovered", key, observedAt }) }),
      isEnabled: () => settings.enabled[name],
      setEnabled(enabled: boolean) {
        settings.enabled[name] = enabled;
        post({ kind: "setting", name, enabled });
      },
    };
  }

  function sync(next: PanelSettings) {
    settings = next;
    runtimeStateLine.textContent = settings.runtime.state;
    runtimeLimitsLine.textContent = settings.runtime.limits;
    runtimeDndLine.textContent = settings.runtime.dnd;
    assistant?.setCompanionAvailability(next.companion);
    assistant?.syncMotionPreference();
    assistant?.syncUsageOrder();
    for (const pack of next.packs) wardrobe.add(pack.id, pack.name);
    for (const id of next.failed) wardrobe.showError(id);
    const pack = next.packs.find(p => p.id === next.selected);
    if (pack && selected !== pack.id) {
      selected = pack.id;
      document.documentElement.dataset.petTheme = petVariantForPack(selected);
      wardrobe.select(selected, pack.name);
      assistant?.setPetAppearance(selected);
      motion.update({ id: pack.id, actions: pack.actions.map(id => ({ id })) });
    }
  }

  function close() {
    if (!assistant || closing) return;
    closing = true;
    post({ kind: "closing", revision });
    layout.dispose();
    assistant.close();
    void assistant.waitIdle().then(() => send({ kind: "closed" })).catch(failed);
  }

  function show({ target, waiting, message }: PanelRequest) {
    if (closing || !assistant) return;
    activate = true;
    void assistant.open(target, waiting, message).catch(failed);
  }

  function receive(message: ToPanel) {
    if (message.kind === "result") {
      calls.get(message.call)?.(message.error);
      return;
    }
    if (closing) return;
    switch (message.kind) {
      case "init":
        if (assistant) return;
        settings = message.settings;
        assistant = createAssistantPanel(assistantHost, close, () => {}, panel, {
          onEvent() {}, onReady() {}, onDisconnected() {}, say: () => request("say"),
        }, runtimeInfo, Object.fromEntries(
          usageProviders.map(provider => [provider, preference(provider)]),
        ) as Record<UsageProvider, ReturnType<typeof preference>>, {
          ...preference("music"), get unavailable() { return settings.musicUnavailable; },
        }, {
          wardrobe: wardrobe.root,
          stopPreview: motion.stop,
          standalone: true,
          ...(settings.motion && { travel: {
            current: () => settings.motion ?? "off",
            setMode(mode) { settings.motion = mode; post({ kind: "motion", mode }); },
          } }),
          usageOrder: {
            current: () => normalizeUsageOrder(settings.usageOrder),
            setOrder(order) {
              const normalized = normalizeUsageOrder(order);
              settings.usageOrder = normalized;
              post({ kind: "usageOrder", order: normalized });
            },
          },
          onLayout: () => layout.request("panel", activate),
        }, { requestAccess: () => request("access") });
        sync(message.settings);
        show(message.request);
        break;
      case "open": revision = message.revision; show(message.request); break;
      case "sync": sync(message.settings); break;
      case "change": assistant?.notify(message.change); break;
      case "back": assistant?.backOrClose(); break;
      case "close": close(); break;
      case "stop": motion.stop(false); break;
    }
  }

  window.addEventListener("keydown", event => {
    if (event.key !== "Escape" || event.defaultPrevented || event.isComposing || event.repeat) return;
    if (!(event.target instanceof Node) || !assistantHost.contains(event.target)) assistant?.backOrClose();
  });
  window.addEventListener("pagehide", () => {
    layout.dispose();
    motion.stop(false);
    assistant?.dispose();
    for (const done of calls.values()) done("runtime_unavailable");
  }, { once: true });
  const messages = new Channel<ToPanel>(message => {
    try { receive(message); } catch { failed(); }
  });
  await invoke("attach_panel", { messages });
}
