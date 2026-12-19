import { petStates, type PetPack, type PetState } from "@maneki-pet/core";
import { button, el } from "./panel-elements.js";
import { uiText } from "./ui-text.js";

const pageSize = 8;

/** 状态只在本机短暂预览，宿主上报时立即交还控制。 */
export function createMotionPicker(
  display: (state: PetState) => void,
  restore: () => void,
  play: (action: string) => void,
) {
  const root = el("div");
  root.className = "wardrobe-motion";
  const tabs = el("div");
  tabs.className = "motion-tabs";
  tabs.setAttribute("role", "group");
  tabs.setAttribute("aria-label", uiText.tryMotion);

  let selected: HTMLButtonElement | undefined;
  let timer: ReturnType<typeof setTimeout> | undefined;
  const actions = new Map<string, () => void>();
  const states = new Map<string, () => void>();
  function stop(restoreDisplay = true) {
    if (!selected) return;
    clearTimeout(timer);
    selected.setAttribute("aria-pressed", "false");
    selected = undefined;
    if (restoreDisplay) restore();
  }

  function preview(choice: HTMLButtonElement, start: () => void) {
    selected = choice;
    choice.setAttribute("aria-pressed", "true");
    start();
    timer = setTimeout(stop, 3000);
  }

  function update<T extends Pick<PetPack["actions"][number], "id">>(pack: { id?: string; actions: readonly T[] }) {
    stop();
    actions.clear();
    states.clear();
    const pages: { tab: HTMLButtonElement; options: HTMLElement }[] = [];
    tabs.replaceChildren();
    root.replaceChildren(tabs);
    function show(index: number) {
      if (!pages[index]!.options.hidden) return;
      stop();
      pages.forEach(({ tab, options }, i) => {
        tab.setAttribute("aria-pressed", String(i === index));
        options.hidden = i !== index;
      });
    }
    function page(label: string) {
      const index = pages.length;
      const tab = button(label, () => show(index));
      const options = el("div");
      options.hidden = true;
      options.className = "motion-choices";
      options.setAttribute("role", "group");
      options.setAttribute("aria-label", label);
      tabs.append(tab);
      root.append(options);
      pages.push({ tab, options });
      return options;
    }

    for (let i = 0; i < pack.actions.length; i += pageSize) {
      const group = page(uiText.actionGroups[i / pageSize] ?? uiText.motionPage(i / pageSize + 1));
      for (const { id } of pack.actions.slice(i, i + pageSize)) {
        const label = id === "knead" && (pack.id === "momo-monkey" || pack.id === "taro-dragon")
          ? uiText.softPush : Object.hasOwn(uiText.actions, id) ? uiText.actions[id]! : id;
        const start = () => {
          stop();
          preview(choice, () => play(id));
        };
        const choice = button(label, start);
        actions.set(id, start);
        choice.setAttribute("aria-pressed", "false");
        group.append(choice);
      }
    }
    const stateList = page(uiText.stateGroup);
    stateList.setAttribute("aria-label", uiText.previewState);
    for (const state of petStates) {
      const start = () => {
        if (choice === selected) return stop();
        stop(false);
        preview(choice, () => display(state));
      };
      const choice = button(uiText.states[state], start);
      states.set(state, start);
      choice.setAttribute("aria-pressed", "false");
      stateList.append(choice);
    }
    const hint = el("small", uiText.previewHint);
    hint.className = "motion-hint";
    stateList.append(hint);
    show(0);
  }
  return {
    root, update, stop, get active() { return !!selected; },
    // 副窗点播复用已验证动作和同一个还原计时器。
    start(type: "state" | "action", value: string) {
      (type === "state" ? states : actions).get(value)?.();
    },
  };
}
