import { menuText as copy } from "./text.js";
/** Windows 原生菜单。回调始终留在当前进程，绘图端只得到纯文本和当前页的行号。 */
export interface Row {
  label: string;
  /** 右侧独立的读数或开关值，外部正文不能通过空格伪造。 */
  value?: string;
  detail?: string;
  presented?: () => void;
  pick?: (input: string) => void | Promise<void>;
}
export interface Edit { hint: string; max: number; secret?: boolean }
export type Send = (value: Record<string, unknown>) => void;
export type Screen = (page: Page) => void | Promise<void>;
export interface Page {
  readonly signal: AbortSignal;
  readonly refreshing: boolean;
  show(title: string, rows: Row[], options?: Edit | { quick: true }): void;
  go(screen: Screen): void;
  replace(screen: Screen): void;
  reload(): void;
  back(): void;
  close(): void;
}

export function plain(value: unknown, max = 120): string {
  return typeof value === "string" ? Array.from(value.replace(/[\p{Cc}\p{Cf}\u2028\u2029]/gu, " ").trim()).slice(0, max).join("") : "";
}

const failed: Screen = page => page.show(copy.failure, [
  { label: copy.checkAccess, detail: copy.retryHint },
  { label: copy.back, pick: page.back },
]);

export class NativeMenu {
  private abort = new AbortController();
  private stack: Screen[] = [];
  private rows: Row[] = [];
  private edit: Edit | undefined;
  private rev = 0;
  private pending = false;

  constructor(private send: Send, private changed: (open: boolean) => void) {}

  get visible() { return this.stack.length > 0; }
  get submitting() { return this.pending; }
  get screen() { return this.stack.at(-1); }
  presented(rev: number, offset: number, count: number) {
    if (!this.visible || rev !== this.rev || !Number.isInteger(offset) || !Number.isInteger(count)
      || offset < 0 || count < 1 || count > 7 || offset + count > this.rows.length) return;
    for (const row of this.rows.slice(offset, offset + count)) row.presented?.();
  }
  refresh() {
    if (!this.pending && !this.edit) this.redraw(true);
  }
  open(screen: Screen, parent?: Screen) {
    this.stack = parent ? [parent, screen] : [screen];
    this.redraw();
  }
  back() {
    if (this.stack.length <= 1) return this.close();
    this.stack.pop();
    this.redraw();
  }
  close() {
    this.stack = [];
    this.abort.abort();
    this.rows = [];
    this.edit = undefined;
    this.send({ kind: "close" });
    this.changed(false);
  }
  async choose(rev: number, index: number, input = "") {
    if (rev !== this.rev || !Number.isInteger(index) || !this.visible || this.pending) return;
    const pick = this.rows[index]?.pick;
    if (!pick || typeof input !== "string" || input.length > (this.edit?.max ?? 0) || /[\p{Cc}\u2028\u2029]/u.test(input)) return;
    const { signal } = this.abort;
    this.pending = true;
    try { await pick(input); }
    catch { if (!signal.aborted) this.push(failed); }
    finally { if (!signal.aborted) this.pending = false; }
  }

  private push(screen: Screen) {
    this.stack.push(screen);
    this.redraw();
  }

  redraw(refreshing = false) {
    const screen = this.screen;
    if (!screen) return;
    this.abort.abort();
    this.abort = new AbortController();
    const { signal } = this.abort;
    this.pending = false;
    this.rows = [];
    this.edit = undefined;
    if (!refreshing) this.changed(true);
    const page: Page = {
      signal,
      refreshing,
      show: (title, rows, options) => {
        if (signal.aborted) return;
        const edit = options && "hint" in options ? options : undefined;
        this.rows = rows.slice(0, 64);
        this.edit = edit;
        this.send({
          kind: "page", rev: ++this.rev, title: plain(title, 48), back: this.stack.length > 1,
          ...(options && "quick" in options && { quick:true }),
          ...(refreshing && { keepPage: true }),
          rows: this.rows.map(({ label, value, detail, pick }) => ({
            label: plain(label) + (value ? "\t" + plain(value, 64) : ""),
            detail: plain(detail, 200), enabled: !!pick,
          })),
          ...(edit && { edit: { hint: plain(edit.hint, 64), max: edit.max, secret: !!edit.secret } }),
        });
      },
      go: next => { if (!signal.aborted) this.push(next); },
      replace: next => {
        if (!signal.aborted) {
          this.stack.pop();
          if (this.screen === next) this.redraw();
          else this.push(next);
        }
      },
      reload: () => { if (!signal.aborted) this.redraw(); },
      back: () => { if (!signal.aborted) this.back(); },
      close: () => { if (!signal.aborted) this.close(); },
    };
    const showError = () => { if (!signal.aborted) void failed(page); };
    try { void Promise.resolve(screen(page)).catch(showError); } catch { showError(); }
  }
}

export function confirm(title: string, detail: string, submit: (page: Page) => Promise<void>): Screen {
  return page => page.show(title, [
    { label: copy.confirm, detail, pick: () => submit(page) },
    { label: copy.cancel, pick: page.back },
  ]);
}

// 限制单个页面消息的大小，屏内翻页由 Win32 按可用高度处理。
export function showGroup<T>(page: Page, title: string, items: readonly T[], row: (item: T) => Row, empty: Row, footer?: Row) {
  const size = 20;
  function render(offset: number) {
    const rows = items.slice(offset, offset + size).map(row);
    if (!rows.length) rows.push(empty);
    if (offset > 0) rows.push({ label: copy.previous, pick: () => render(offset - size) });
    if (offset + size < items.length) rows.push({ label: copy.next, pick: () => render(offset + size) });
    if (footer) rows.push(footer);
    const group = items.length > size ? " · " + (offset + 1) + "–" + Math.min(items.length, offset + size) : "";
    page.show(title + group, rows);
  }
  render(0);
}
