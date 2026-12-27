import { expect, it, vi } from "vitest";
import { NativeMenu } from "../src/native/menu.ts";
import { quotaScreens } from "../src/native/quota.ts";
import { readMenu } from "../native/usage.mjs";

function open() {
  const messages = [];
  const menu = new NativeMenu(item => messages.push(item), () => {});
  const storage = new Map();
  const api = {
    storage: { getItem:k=>storage.get(k) ?? null, setItem:(k,v)=>storage.set(k,v) },
    canReadAssistant: async () => true,
    pair: vi.fn(async () => {}),
    exchange: vi.fn(async (method, path) => {
      if (path === "/v1/usage/providers") return { providers: [] };
      if (path === "/v1/clients") return { clients: [] };
      if (path === "/v1/usage/claude-code") return { status:"idle", snapshot:null };
      if (path.includes("antigravity")) return { status:"unavailable", reason:"not_installed", snapshot:null };
      return { status:"ready", plan:"Pro", snapshot: { observedAt:Date.now(), windows:[
        { durationMinutes:300, usedPercent:41, resetsAt:null },
        { durationMinutes:10080, usedPercent:88, resetsAt:null },
        { durationMinutes:43200, usedPercent:18, resetsAt:null },
      ] } };
    }),
    readMenu, system:vi.fn(),
  };
  const alerts = () => ({isEnabled:()=>false});
  const { usage, providers, single } = quotaScreens(api, alerts);
  const view = () => messages.at(-1);
  const pick = (text, input) => menu.choose(view().rev, view().rows.findIndex(row=>row.label.includes(text)),input);
  return { api, view, pick, menu, usage, providers, messages, single };
}

it.each(["claude-code","codex"])("单独打开并刷新 %s 的提醒不会读取其他来源", async provider => {
  const { menu, view, pick, api, single } = open();
  menu.open(single(provider));
  const ready = () => vi.waitFor(()=>expect(view()?.rows.some(row=>row.label==="刷新额度")).toBe(true));
  await ready();
  await pick("刷新额度");
  await ready();
  const base = "/v1/usage/"+provider;
  const calls = api.exchange.mock.calls.map(([method,path])=>method+" "+path);
  const cycle = ["GET "+base, ...(provider==="claude-code"?["GET /v1/clients"]:[])];
  expect(calls).toEqual([...cycle,...cycle,...(provider==="codex"?["POST "+base+"/refresh"]:[])]);
  menu.close();
});

it.each(["usage","providers"])("%s 必须经过明确的首次配对操作才可读数", async key => {
  const fixture = open();
  const {menu,view,pick,api} = fixture;
  api.canReadAssistant = async () => api.pair.mock.calls.length > 0;
  menu.open(fixture[key]);
  await vi.waitFor(()=>expect(view().rows[0].label).toContain("配对"));
  expect(api.pair).not.toHaveBeenCalled();
  expect(api.exchange).not.toHaveBeenCalled();
  await pick("配对");
  await vi.waitFor(()=>expect(api.exchange).toHaveBeenCalled());
  expect(api.pair).toHaveBeenCalledTimes(1);
  menu.close();
});

it("原生速览先显示最小剩余，实际点击依次轮换周、月和 5h，未接入不补数字", async () => {
  const {menu,usage,view,pick,api} = open();
  menu.open(usage);
  await vi.waitFor(() => expect(view().rows[0].label).toContain("12%"));
  expect(view().rows[0].label).toMatch(/Codex.*Pro/);
  expect(view().rows[1].label).not.toContain("%");
  expect(view().rows[2].detail).toMatch(/未|安装/);
  const calls = api.exchange.mock.calls.length;
  await pick("Codex");
  expect(view().rows[0].label).toContain("82%");
  await pick("Codex");
  expect(view().rows[0].label).toMatch(/5h.*59%/);
  expect(api.exchange.mock.calls.length).toBe(calls);
  menu.close();
});

it("来源配置凭证只进入显式的 PUT，未保存时退出不写入", async () => {
  const {menu,providers,view,pick,api,messages} = open();
  menu.open(providers);
  await vi.waitFor(() => expect(view().rows.some(r=>r.label.includes("DeepSeek"))).toBe(true));
  await pick("DeepSeek");
  await vi.waitFor(() => expect(view().rows.some(row => row.label.includes("密钥"))).toBe(true));
  await pick("密钥");
  expect(view().edit.secret).toBe(true);
  expect(api.exchange.mock.calls.filter(([m])=>m==="PUT")).toHaveLength(0);
  await pick("保存", "fixture-secret");
  expect(api.exchange.mock.calls.find(([m])=>m==="PUT").slice(0,3)).toEqual(["PUT","/v1/usage/deepseek/config",{apiKey:"fixture-secret"}]);
  expect(JSON.stringify(messages)).not.toContain("fixture-secret");
  menu.close();
});
