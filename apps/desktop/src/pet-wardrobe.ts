import type { CompanionCharacter } from "@maneki-pet/core";
import packIds from "../config/builtin-packs.json" with { type: "json" };
import { button, el } from "./panel-elements.js";
import { uiText } from "./ui-text.js";

const variants = new Map<string, CompanionCharacter>([
  ["starlight-neko", "starlight"],
  ["mikan-cat", "cat"],
  ["momo-monkey", "monkey"],
  ["taro-dragon", "dragon"],
] as const);

export function petVariantForPack(packId: string) {
  return variants.get(packId) ?? "custom";
}

export function petPortrait(packId: string) {
  const variant = petVariantForPack(packId);
  return `/variants/${variant === "custom" ? "starlight" : variant}.png`;
}

// 只改变读取顺序，衣柜里的位置固定。旧偏好保留到用户亲自做选择。
export function preferredPackOrder(saved: string | null): string[] {
  if (!saved || !packIds.includes(saved)) return packIds;
  return [saved, ...packIds.filter(id => id !== saved)];
}

/** 衣柜只用静态立绘。点选即换装，始终复用桌面上的同一个播放器。 */
export function createPetWardrobe(onSelect: (id: string) => void) {
  const root = el("div");
  root.className = "pet-wardrobe";
  const choices = el("div");
  choices.className = "wardrobe-choices";
  choices.setAttribute("role", "group");
  choices.setAttribute("aria-label", uiText.packLabel);
  const status = el("span", uiText.loading);
  status.className = "wardrobe-status";
  status.setAttribute("role", "status");
  root.append(choices, status);

  const entries = new Map<string, { choice: HTMLButtonElement; name: HTMLSpanElement }>();
  for (const id of packIds) {
    const variant = petVariantForPack(id);
    const choice = button("", () => onSelect(id));
    choice.disabled = true;
    choice.setAttribute("aria-pressed", "false");
    choice.dataset.variant = variant;
    const portrait = el("img");
    portrait.alt = "";
    portrait.draggable = false;
    portrait.loading = "lazy";
    portrait.src = petPortrait(id);
    portrait.addEventListener("error", () => { portrait.hidden = true; });
    const name = el("span");
    choice.append(portrait, name);
    choices.append(choice);
    entries.set(id, { choice, name });
  }

  function add(id: string, packName: string) {
    const entry = entries.get(id);
    if (!entry) return;
    entry.name.textContent = packName.replace(/^小招 · /, "");
    entry.choice.setAttribute("aria-label", packName);
    entry.choice.disabled = false;
  }

  function select(id: string, packName: string) {
    for (const [key, { choice }] of entries) choice.setAttribute("aria-pressed", String(key === id));
    status.textContent = `${uiText.currentPack}，${packName}`;
  }

  function showError(id?: string) {
    const entry = id && entries.get(id);
    if (entry) {
      entry.name.textContent = uiText.themeFailed;
      entry.choice.title = uiText.loadFailure;
    } else {
      status.textContent = uiText.loadFailure;
    }
  }
  return { root, add, select, showError };
}
