import { observationHostLabel, watchdogHosts, type WatchdogHost } from "@maneki-pet/core";
import { assistantText as t } from "../assistant-text.js";
import type { PairedClient } from "../assistant-client.js";
import type { NativeApi } from "./api.js";
import { confirm, type Row, type Screen } from "./menu.js";

type Detection = Partial<Record<WatchdogHost, keyof typeof t.hostDetected>>;
type Status = {
  installedEvents: number; totalEvents: number; configured: boolean; legacyPreToolUse?: boolean; staleManaged?: boolean;
  lastDrop?: {at: string; reason: keyof typeof t.dropReasons};
};

export function connectionsScreen(api: NativeApi): Screen {
  const clients = async (signal: AbortSignal) => {
    await api.pair();
    const response = await api.exchange<{ clients: PairedClient[] }>("GET", "/v1/clients", undefined, { signal });
    return response.clients.filter(c=>c.scopes.length > 0 && c.scopes.every(scope =>
      ["observe","express","briefing","remind"].includes(scope)));
  };
  const paired: Screen = async page => {
    page.show("已授权客户端", [{label:"正在读取…"}]);
    const items = (await clients(page.signal)).filter(client => !client.revokedAt);
    function render(offset: number) {
      const rows: Row[] = items.slice(offset,offset+20).map(c => ({
        label: c.name, detail: c.scopes.join(" · ") + "  " + c.clientId.slice(-6),
        pick: () => page.go(confirm("撤销 " + c.name, "该客户端会断开，需要重新配对", async dialog => {
          await api.exchange("POST","/v1/clients/revoke",{clientId:c.clientId});
          dialog.back();
        })),
      }));
      if (!rows.length) rows.push({label:"尚未授权外部客户端"});
      if (offset) rows.push({label:"上一组",pick:()=>render(offset-20)});
      if (offset+20 < items.length) rows.push({label:"下一组",pick:()=>render(offset+20)});
      page.show("已授权客户端",rows);
    }
    render(0);
  };
  const bot: Screen = page => {
    const render = (detail:string):void => page.show("为 Bot 配对", [
      { label:"生成并复制 MCP 配置", detail, pick: async input => {
        const name = input.trim();
        if (!/^[a-z0-9][a-z0-9_-]{0,47}$/.test(name)) return render("使用小写字母、数字、短横线和下划线");
        await api.system("mcp",{ name });
        page.replace(done => done.show("已复制配置",[{label:"请粘贴到对应的 Bot",detail:"妥善保管本机配对信息",pick:done.back}]));
      } },
    ], {hint:"输入独立的 Bot 名称", max:48});
    render(t.botHint);
  };

  const hostScreen = (host: WatchdogHost): Screen => async page => {
    const title = observationHostLabel[host];
    page.show(title,[{label:"检查本机配置…"}]);
    const [state, entries] = await Promise.all([
      api.system<Status>("status",{host}).catch(()=>null),
      clients(page.signal).catch(()=>null),
    ]);
    const group = entries?.filter(c=>c.name === host+"-watchdog" && c.scopes.length === 1 && c.scopes[0] === "observe");
    const authorization = group?.some(c=>!c.revokedAt) ? "allowed" : group?.length ? "revoked" : entries ? "none":"unknown";
    const managed = state && (state.installedEvents > 0 || state.legacyPreToolUse || state.staleManaged);
    const ready = state?.configured && !state.legacyPreToolUse && !state.staleManaged;
    const rows: Row[] = [{
      label: (state ? t.hookCount(Boolean(ready),state.installedEvents,state.totalEvents) : "无法核实配置") + " · " + t.watchAuthorization[authorization],
      detail: authorization === "revoked" ? t.reauthorize(host) : ready ? t.hostSetupDone[host] : t.hostHints[host],
    }];
    if (state?.lastDrop) rows.push({label:t.lastHookDrop,detail:t.dropReasons[state.lastDrop.reason] ?? "请检查宿主配置"});
    const change = (op: "setup"|"uninstall", label: string, detail: string): Row => ({
      label, pick: () => page.go(confirm(label, detail, async dialog => {
        await api.system(op,{host});
        dialog.back();
      })),
    });
    if (api.trial) rows.push({label:"试用实例不更改宿主配置"});
    else if (state) {
      rows.push(change("setup", (managed ? "更新 " : "接入 ")+title, "备份宿主配置并登记只读进度上报"));
      if (managed) rows.push(change("uninstall","移除接入","只清理小招登记的配置，保留授权"));
    }
    rows.push({label:"重新检查",pick:page.reload});
    page.show(title,rows);
  };
  return async page => {
    page.show("连接 Agent", [{label:"检查本机命令与配置…"}]);
    const detected = await api.system<Detection>("detect").catch(():Detection=>({}));
    const rows: Row[] = watchdogHosts.map(host => ({
      label:observationHostLabel[host], detail:t.hostDetected[detected[host] ?? "unknown"],
      pick:() => page.go(hostScreen(host)),
    }));
    rows.push({ label:"dsh", detail:t.dshHint, pick:()=>page.go(next=>next.show("dsh",[
      {label:t.dshHelp,detail:t.dshCheck},{label:t.dshConnect,detail:t.dshHint},
    ])) }, {label:t.moreHosts, pick:()=>page.go(next=>next.show("ZCode",[
      {label:"通过脚本发送进度",detail:t.zcodeHelp},
      {label:"复制说明",pick:async()=>{await api.system("copy",{text:t.zcodeHelp});next.back();}},
    ]))});
    if (!api.trial) rows.push({label:"Bot · MCP",detail:"生成本机配对配置",pick:()=>page.go(bot)});
    rows.push({label:"已授权客户端",detail:"查看和撤销外部授权",pick:()=>page.go(paired)});
    page.show("连接 Agent",rows);
  };
}
