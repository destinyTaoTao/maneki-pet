import { it, expect, vi } from "vitest";
import { NativeMenu } from "../src/native/menu.ts";

it("原生按钮只执行当前可见页的动作，关闭后拒绝迟到页面和重复提交", async () => {
  const out = [];
  const menu = new NativeMenu(value => out.push(value), () => {});
  let release;
  let slow;
  const submitted = vi.fn();
  const detail = page => {
    slow = page;
    page.show("修改密钥", [{ label: "保存", pick: async input => {
      submitted(input);
      await new Promise(resolve => { release = resolve; });
      page.show("保存完成", []);
    } }], { hint: "请输入密钥", max: 30, secret: true });
  };
  const home = page => page.show("用量", [{ label: "密钥", pick: () => page.go(detail) }]);
  menu.open(home);
  const first = out.at(-1);
  await menu.choose(first.rev, 0);
  const second = out.at(-1);
  expect(second.title).toBe("修改密钥");
  expect(second.back).toBe(true);
  await menu.choose(first.rev, 0, "old");
  await menu.choose(second.rev, 0, "x\ny");
  expect(submitted).not.toHaveBeenCalled();
  const task = menu.choose(second.rev, 0, "fixture-value");
  await menu.choose(second.rev, 0, "duplicate");
  expect(submitted.mock.calls).toEqual([["fixture-value"]]);
  menu.back();
  expect(slow.signal.aborted).toBe(true);
  release();
  await task;
  expect(out.at(-1).title).toBe("用量");
  menu.close();
  slow.go(home);
  expect(out.at(-1)).toEqual({kind:"close"});
  expect(JSON.stringify(out)).not.toContain("fixture-value");
});

it("不允许未定义动作，显示文本清除控制字符，页面失败不泄露异常内容", async () => {
  const out = [];
  const menu = new NativeMenu(value => out.push(value), () => {});
  menu.open(page => page.show("测试", [
    {label:"A\u202eB\nC", detail:"\u0000", pick:() => {throw Error("内含凭据");}},
    {label:"只读"},
  ]));
  const page = out.at(-1);
  expect(page.rows[0].label).toBe("A B C");
  expect(page.rows[1].enabled).toBe(false);
  await menu.choose(page.rev, 1);
  await menu.choose(page.rev, -1);
  await menu.choose(page.rev, 0);
  expect(out.at(-1).title).toBe("操作未完成");
  expect(JSON.stringify(out)).not.toContain("内含凭据");
});
