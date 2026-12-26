import { describe, expect, it, vi } from "vitest";
import { createPetMenu, listenForMenu, type MenuRoot } from "./pet-menu.js";

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<T>((ok, fail) => { resolve = ok; reject = fail; });
  return { promise, resolve, reject };
}

function fixture() {
  const panel = { open: vi.fn(async () => {}), close: vi.fn(), dispose: vi.fn(), backOrClose: vi.fn() };
  const ready = deferred<typeof panel>();
  const load = vi.fn(() => ready.promise);
  const changed = vi.fn();
  const error = vi.fn();
  const menu = createPetMenu(load, changed, error);
  return { menu, panel, ready, changed, error, load };
}

describe("主窗快捷菜单", () => {
  it("进度和设置共用一次加载，先到的请求不能覆盖较新的目标", async () => {
    const { menu, panel, ready, changed, load } = fixture();
    const first = menu.open("sessions");
    const next = menu.open("settings");
    expect(menu.page).toBe("settings");
    expect(load).toHaveBeenCalledOnce();
    ready.resolve(panel);
    await Promise.all([first, next]);
    expect(panel.open.mock.calls).toEqual([["settings"]]);
    expect(changed.mock.calls.map(([page]) => page)).toEqual(["sessions", "settings"]);
    menu.back();
    expect(panel.backOrClose).toHaveBeenCalledOnce();
    menu.close();
    expect(panel.close).toHaveBeenCalledOnce();
    await menu.open("sessions");
    expect(load).toHaveBeenCalledOnce();
    expect(panel.open).toHaveBeenCalledTimes(2);
  });

  it.each(["close", "back", "summary", "dispose"] as const)("冷启动期间 %s 后迟到的加载不能重开菜单", async action => {
    const { menu, panel, ready, error } = fixture();
    const pending = menu.open("codex-usage");
    menu[action]();
    ready.resolve(panel);
    await pending;
    expect(menu.page).toBe(action === "back" || action === "summary" ? "usage" : "closed");
    expect(panel.open).not.toHaveBeenCalled();
    expect(error).not.toHaveBeenCalled();
    if (action === "dispose") {
      expect(panel.dispose).toHaveBeenCalledOnce();
      await menu.open("settings");
      expect(panel.open).not.toHaveBeenCalled();
    }
  });

  it("用量管理和单个来源都返回速览，再返回原入口和桌宠", async () => {
    const { menu, panel, ready, changed } = fixture();
    ready.resolve(panel);
    for (const target of ["usage", "claude-usage", "deepseek-usage"] as const) {
      await menu.open(target);
      menu.parent();
      expect(menu.page).toBe("usage");
      menu.back();
      expect(changed).toHaveBeenLastCalledWith("quick", "usage");
      menu.back();
      expect(menu.page).toBe("closed");
    }
    expect(panel.close).toHaveBeenCalledTimes(3);
  });

  it("设置和进度保留各自的返回焦点，重复收起无副作用", async () => {
    const { menu, panel, ready, changed } = fixture();
    ready.resolve(panel);
    for (const target of ["sessions", "settings"] as const) {
      await menu.open(target);
      menu.parent();
      expect(changed).toHaveBeenLastCalledWith("quick", target);
      menu.close();
      menu.close();
    }
    expect(panel.close).toHaveBeenCalledTimes(2);
  });

  it("打开失败可以重试，已经离开的慢请求失败不会打断用量", async () => {
    const { menu, panel, ready, load, error } = fixture();
    load.mockRejectedValueOnce(new Error("import"));
    await menu.open("settings");
    expect(error).toHaveBeenCalledOnce();
    expect(menu.page).toBe("closed");
    const slow = deferred<void>();
    panel.open.mockImplementationOnce(() => slow.promise);
    ready.resolve(panel);
    const opening = menu.open("sessions");
    await vi.waitFor(() => expect(panel.open).toHaveBeenCalledOnce());
    menu.summary();
    slow.reject(new Error("late"));
    await opening;
    expect(menu.page).toBe("usage");
    expect(error).toHaveBeenCalledOnce();
  });

  it("只有最新的启动请求生效，拒绝非菜单目标", async () => {
    const pending = deferred<MenuRoot | null>();
    const receive = vi.fn();
    let live!: (target: unknown) => void;
    const registration = listenForMenu(async fn => { live = fn; }, () => pending.promise, receive);
    await Promise.resolve();
    live("settings");
    live("settings/invalid");
    pending.resolve("sessions");
    await registration;
    expect(receive.mock.calls).toEqual([["settings"]]);
    live("usage");
    live("sessions");
    expect(receive.mock.calls).toEqual([["settings"], ["usage"], ["sessions"]]);
  });

  it("注册完成后处理一次待投递请求，空值不默认打开进度", async () => {
    const receive = vi.fn();
    for (const target of ["usage", null] as const) {
      await listenForMenu(async () => {}, async () => target, receive);
    }
    expect(receive.mock.calls).toEqual([["usage"]]);
  });
});
