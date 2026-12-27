import { connectionsText as copy } from "./text.js";
import { observationHostLabel, watchdogHosts, type WatchdogHost } from "@maneki-pet/core";
import { assistantText as t } from "../assistant-text.js";
import type { PairedClient } from "../assistant-client.js";
import type { NativeApi } from "./api.js";
import { confirm, showGroup, type Row, type Screen } from "./menu.js";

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
    page.show(copy.paired, [{label:copy.reading}]);
    const items = (await clients(page.signal)).filter(client => !client.revokedAt);
    showGroup(page, copy.paired, items, c => ({
      label: c.name, detail: c.scopes.join(" · ") + "  " + c.clientId.slice(-6),
      pick: () => page.go(confirm(copy.revoke + c.name, copy.revokeHint, async dialog => {
        await api.exchange("POST","/v1/clients/revoke",{clientId:c.clientId});
        dialog.back();
      })),
    }), {label:copy.none});
  };
  const bot: Screen = page => {
    const render = (detail:string):void => page.show(copy.bot, [
      { label:copy.copyMcp, detail, pick: async input => {
        const name = input.trim();
        if (!/^[a-z0-9][a-z0-9_-]{0,47}$/.test(name)) return render(copy.nameRules);
        await api.system("mcp",{ name });
        page.replace(done => done.show(copy.copied,[{label:copy.paste,detail:copy.secure,pick:done.back}]));
      } },
    ], {hint:copy.name, max:48});
    render(t.botHint);
  };

  const hostScreen = (host: WatchdogHost): Screen => async page => {
    const title = observationHostLabel[host];
    page.show(title,[{label:copy.checking}]);
    const [state, entries] = await Promise.all([
      api.system<Status>("status",{host}).catch(()=>null),
      clients(page.signal).catch(()=>null),
    ]);
    const group = entries?.filter(c=>c.name === host+"-watchdog" && c.scopes.length === 1 && c.scopes[0] === "observe");
    const authorization = group?.some(c=>!c.revokedAt) ? "allowed" : group?.length ? "revoked" : entries ? "none":"unknown";
    const managed = state && (state.installedEvents > 0 || state.legacyPreToolUse || state.staleManaged);
    const ready = state?.configured && !state.legacyPreToolUse && !state.staleManaged;
    const rows: Row[] = [{
      label: (state ? t.hookCount(Boolean(ready),state.installedEvents,state.totalEvents) : copy.unknown) + " · " + t.watchAuthorization[authorization],
      detail: authorization === "revoked" ? t.reauthorize(host) : ready ? t.hostSetupDone[host] : t.hostHints[host],
    }];
    if (state?.lastDrop) rows.push({label:t.lastHookDrop,detail:t.dropReasons[state.lastDrop.reason] ?? copy.checkHost});
    const change = (op: "setup"|"uninstall", label: string, detail: string): Row => ({
      label, pick: () => page.go(confirm(label, detail, async dialog => {
        await api.system(op,{host});
        dialog.back();
      })),
    });
    if (api.trial) rows.push({label:copy.trial});
    else if (state) {
      rows.push(change("setup", (managed ? copy.update : copy.setup)+title, copy.setupHint));
      if (managed) rows.push(change("uninstall",copy.remove,copy.removeHint));
    }
    rows.push({label:copy.refresh,pick:page.reload});
    page.show(title,rows);
  };
  return async page => {
    page.show(copy.connect, [{label:copy.detecting}]);
    const detected = await api.system<Detection>("detect").catch(():Detection=>({}));
    const rows: Row[] = watchdogHosts.map(host => ({
      label:observationHostLabel[host], detail:t.hostDetected[detected[host] ?? "unknown"],
      pick:() => page.go(hostScreen(host)),
    }));
    rows.push({ label:"dsh", detail:t.dshHint, pick:()=>page.go(next=>next.show("dsh",[
      {label:t.dshHelp,detail:t.dshCheck},{label:t.dshConnect,detail:t.dshHint},
    ])) }, {label:t.moreHosts, pick:()=>page.go(next=>next.show("ZCode",[
      {label:copy.script,detail:t.zcodeHelp},
      {label:copy.copyHelp,pick:async()=>{await api.system("copy",{text:t.zcodeHelp});next.back();}},
    ]))});
    if (!api.trial) rows.push({label:"Bot · MCP",detail:copy.pair,pick:()=>page.go(bot)});
    rows.push({label:copy.paired,detail:copy.clients,pick:()=>page.go(paired)});
    page.show(copy.connect,rows);
  };
}
