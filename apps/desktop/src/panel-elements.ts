export const el = <K extends keyof HTMLElementTagNameMap>(
  tag: K,
  text?: string,
): HTMLElementTagNameMap[K] => {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  return node;
};

export function button(text: string, action: () => void): HTMLButtonElement {
  const node = el("button", text);
  node.type = "button";
  node.addEventListener("click", action);
  return node;
}

/** 列表只复用位置和目标都未变的元素。整表 replaceChildren 会中断尚未松开的点击。 */
export function syncChildren(parent: HTMLElement, children: HTMLElement[]): void {
  children.forEach((child, index) => {
    const old = parent.children[index];
    if (!old) parent.append(child);
    else if (old !== child) parent.replaceChild(child, old);
  });
  while (parent.children.length > children.length) parent.removeChild(parent.children[children.length]!);
}
