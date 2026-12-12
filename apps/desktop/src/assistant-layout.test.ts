import { describe, expect, it, vi } from "vitest";
import { createLayoutController, type AssistantLayout } from "./assistant-layout.js";

describe("桌宠窗口切换", () => {
  it("从守夜直接打开连接时跳过中间的常用设置尺寸", async () => {
    const resize = vi.fn(async (_layout: AssistantLayout) => {});
    const controller = createLayoutController(resize, vi.fn());
    controller.request("panel");
    await Promise.resolve();
    controller.request("compact");
    controller.request("panel");
    await Promise.resolve();
    expect(resize.mock.calls).toEqual([["panel"]]);
  });

  it("等待正在进行的原生操作，跳过过期视图，最终收起", async () => {
    let finish!: () => void;
    const resize = vi.fn((_layout: AssistantLayout) => new Promise<void>(resolve => { finish = resolve; }));
    const controller = createLayoutController(resize, vi.fn());
    controller.request("compact");
    await Promise.resolve();
    controller.request("panel");
    controller.request("closed");
    expect(resize).toHaveBeenCalledOnce();
    finish();
    await Promise.resolve();
    expect(resize.mock.calls).toEqual([["compact"], ["closed"]]);
    finish();
  });

  it("失败后允许重新提交，销毁后不再触发窗口操作", async () => {
    const failed = vi.fn();
    const resize = vi.fn(async (_layout: AssistantLayout) => {}).mockRejectedValueOnce(new Error("native"));
    const controller = createLayoutController(resize, failed);
    controller.request("compact");
    await Promise.resolve();
    await Promise.resolve();
    expect(failed).toHaveBeenCalledWith("compact");
    controller.request("compact");
    await Promise.resolve();
    controller.request("closed");
    controller.dispose();
    await Promise.resolve();
    expect(resize.mock.calls).toEqual([["compact"], ["compact"]]);
  });
});
