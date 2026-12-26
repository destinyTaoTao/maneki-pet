import type { AssistantTarget, createAssistantPanel } from "./assistant-panel.js";

export type MenuRoot = "sessions" | "settings" | "usage";
type Page = MenuRoot | "sources" | "closed" | "quick";
type Details = Pick<ReturnType<typeof createAssistantPanel>, "open" | "close" | "dispose" | "backOrClose">;
const isDetail = (page: Page) => page === "sessions" || page === "settings" || page === "sources";

/** 先注册再领取启动请求。如果较新的托盘事件先到，旧的启动响应不能将页面切回。 */
export async function listenForMenu(
  register: (listener: (value: unknown) => void) => Promise<unknown>,
  startup: () => Promise<MenuRoot | null>,
  open: (target: MenuRoot) => void,
) {
  let delivered = false;
  function receive(value: unknown) {
    if (value !== "sessions" && value !== "usage" && value !== "settings") return;
    delivered = true;
    open(value);
  }
  await register(receive);
  const pending = await startup();
  if (!delivered) receive(pending);
}

/** 菜单的唯一可见页面。加载模块和读取数据可以晚到，只有最后一次请求能展示。 */
export function createPetMenu(
  load: () => Promise<Details>,
  changed: (page: Page, focus?: MenuRoot) => void,
  failed: () => void,
) {
  let page: Page = "closed";
  let revision = 0;
  let disposed = false;
  let details: Details | undefined;
  let loading: Promise<Details> | undefined;
  let showing = false;

  function move(next: Page, focus?: MenuRoot) {
    if (disposed || (next === "closed" && page === "closed")) return;
    revision++;
    if (showing) details!.close();
    showing = false;
    page = next;
    changed(next, focus);
  }
  const close = () => move("closed");
  const quick = (focus: MenuRoot = "sessions") => move("quick", focus);
  const summary = () => move("usage");
  function parent() {
    if (page === "sources") summary();
    else if (page === "sessions" || page === "settings" || page === "usage") quick(page);
    else close();
  }

  return {
    get page() { return page; },
    get inDetails() { return isDetail(page); },
    quick, summary, parent, close,
    back() {
      if (showing) details!.backOrClose();
      else parent();
    },
    async open(...args: Parameters<Details["open"]>) {
      if (disposed) return;
      const target: AssistantTarget = args[0] ?? "sessions";
      move(target === "sessions" || target === "settings" ? target : "sources");
      const current = revision;
      try {
        if (!details) {
          loading ??= load().then(panel => {
            if (disposed) panel.dispose();
            else details = panel;
            return panel;
          }).finally(() => { loading = undefined; });
          await loading;
        }
        if (disposed || current !== revision || !details) return;
        showing = true;
        await details.open(...args);
      } catch {
        if (disposed || current !== revision) return;
        close();
        failed();
      }
    },
    dispose() {
      if (disposed) return;
      close();
      disposed = true;
      details?.dispose();
    },
  };
}
