import { it, expect, vi } from "vitest";
import { NativeMenu } from "../src/native/menu.ts";
import { settingsScreens } from "../src/native/settings.ts";
import { connectionsScreen } from "../src/native/connections.ts";

function fixture() {
  const shown = [];
  const menu = new NativeMenu(msg => shown.push(msg),()=>{});
  const api = {
    version:"vTest",storage:{getItem:()=>null,setItem:vi.fn()},pair:async()=>{},
    exchange:vi.fn(async (_,path) => path.endsWith("clients") ? {clients:[]} : path.endsWith("settings") ?
      {version:7,companion:{murmurEnabled:true}}:{version:8,frequency:"normal",breakMinutes:30,hourly:false,morning:false,place:null}),
    system:vi.fn(async op=>op==="detect" ? {codex:"command"} : op==="status" ? {configured:false,installedEvents:0,totalEvents:4} : true),
    send:vi.fn(),
  };
  const model = { character:"starlight-neko", motion:"roam", music:false, dnd:true, top:true, through:false, update:vi.fn(), syncDaily:vi.fn(), toggleDnd:vi.fn() };
  const connections = connectionsScreen(api);
  const screens = settingsScreens(api,model,connections,()=>{});
  const current = ()=>shown.at(-1);
  const pick = async (label,input) => {
    await vi.waitFor(()=>expect(current().rows.some(r=>r.enabled && r.label.includes(label))).toBe(true));
    return menu.choose(current().rev,current().rows.findIndex(r=>r.enabled && r.label.includes(label)),input);
  };
  return {menu,api,model,screens,connections,pick,current};
}

it("仅用户打开天气搜索并输入城市才联网，日常写入携带原始版本",async()=>{
  const {menu,api,screens,pick}=fixture();
  menu.open(screens.daily);
  await pick("整点报时");
  expect(api.exchange.mock.calls.find(([m])=>m==="PUT").slice(0,3)).toEqual(["PUT","/v1/assistant/routine",{ version:8,hourly:true }]);
  await pick("天气预报");
  expect(api.exchange.mock.calls.some(([,path])=>path.includes("weather"))).toBe(false);
  await pick("搜索城市","杭州");
  expect(api.exchange.mock.calls.some(([m,path,body])=>m==="POST"&&path.endsWith("/weather/search")&&body.name==="杭州")).toBe(true);
  menu.close();
});

it("动作页包含每个原生片段，状态预览离开时立即撤回",async()=>{
  const {menu,api,screens,pick,current}=fixture();
  menu.open(screens.appearance);
  await pick("试试动作");
  expect(current().rows).toHaveLength(20);
  menu.back();
  await pick("预览状态");
  expect(current().rows).toHaveLength(7);
  await pick("等待输入");
  expect(api.send).toHaveBeenCalledWith({kind:"preview",clip:"waiting"});
  menu.close();
  expect(api.send).toHaveBeenLastCalledWith({kind:"preview",clip:""});
});

it("检查宿主不写配置，必须确认接入，试用实例不能配置",async()=>{
  const {menu,api,connections,pick,current}=fixture();
  menu.open(connections);
  await pick("Codex");
  await pick("接入 Codex");
  expect(api.system.mock.calls.some(([op])=>op==="setup")).toBe(false);
  await pick("确认操作");
  expect(api.system).toHaveBeenCalledWith("setup",{host:"codex"});
  api.trial=true;
  menu.open(connections);
  await pick("Codex");
  expect(current().rows.some(r=>r.enabled && r.label.includes("接入 Codex"))).toBe(false);
  menu.close();
});
