import { uiText } from "./ui-text.js";

export function petVariantForPack(packId: string): "orange" | "white" | "black" | "cloud-kitten" | "custom" {
  if (packId === "cloud-kitten") return "cloud-kitten";
  if (packId === "xiaozhao-default") return "orange";
  if (packId === "xiaozhao-white") return "white";
  if (packId === "xiaozhao-black") return "black";
  return "custom";
}

/** 只为当前形象展示一张静态立绘，动作仍由桌面上的同一个播放器播放。 */
export function createPetWardrobe(onSelect: (id: string) => void) {
  const root = document.createElement("div");
  root.className = "pet-wardrobe";
  const scene = document.createElement("div");
  scene.className = "wardrobe-scene";
  const caption = document.createElement("div");
  const label = document.createElement("span");
  label.textContent = uiText.currentPack;
  const name = document.createElement("strong");
  name.textContent = uiText.loading;
  caption.append(label, name);
  const portrait = document.createElement("div");
  portrait.className = "wardrobe-portrait";
  portrait.setAttribute("aria-hidden", "true");
  scene.append(caption, portrait);

  const choices = document.createElement("div");
  choices.className = "wardrobe-choices";
  choices.setAttribute("role", "group");
  choices.setAttribute("aria-label", uiText.packLabel);
  root.append(scene, choices);
  const buttons = new Map<string, HTMLButtonElement>();

  function add(id: string, packName: string) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = packName.replace(/^小招 · /, "");
    button.setAttribute("aria-label", packName);
    button.setAttribute("aria-pressed", "false");
    button.dataset.variant = petVariantForPack(id);
    button.addEventListener("click", () => onSelect(id));
    choices.append(button);
    buttons.set(id, button);
  }

  function select(id: string, packName: string) {
    for (const [key, button] of buttons) button.setAttribute("aria-pressed", String(key === id));
    name.textContent = packName;
    const variant = petVariantForPack(id);
    portrait.textContent = packName.slice(0, 1);
    if (variant === "custom") return;
    const image = document.createElement("img");
    image.alt = "";
    image.draggable = false;
    image.src = `/variants/${variant}.png`;
    image.addEventListener("error", () => {
      if (portrait.contains(image)) portrait.textContent = packName.slice(0, 1);
    });
    portrait.replaceChildren(image);
  }
  return { root, add, select, showError() { name.textContent = uiText.loadFailure; } };
}
