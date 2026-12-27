import { quotaText as copy } from "./text.js";
import {
  isApiUsageProvider, usageProviderLabel,
  type AgentUsageView, type UsageProvider, type UsageProviderConfigSummary,
} from "@maneki-pet/core";
import { openRouterRecovery, type UsageAlerts } from "../usage-alerts.js";
import { loadUsageOrder, moveUsageProvider, saveUsageOrder } from "../usage-order.js";
import { assistantText as t } from "../assistant-text.js";
import type { Brief, Exchange, NativeApi } from "./api.js";
import { confirm, type Page, type Row, type Screen } from "./menu.js";

type AlertFor = (provider: UsageProvider) => Pick<UsageAlerts, "isEnabled" | "setEnabled" | "recover">;

export function quotaScreens(api: NativeApi, alertFor: AlertFor) {
  const order = () => loadUsageOrder(api.storage);
  const authorized = async (page: Page, title: string) => {
    page.show(title, [{label:copy.checking}]);
    const ready = await api.canReadAssistant();
    if (page.signal.aborted) return false;
    if (!ready) page.show(title, [{
      label: copy.pair, detail:copy.pairHint,
      pick: async () => { await api.pair(); page.reload(); },
    }]);
    return ready;
  };
  const exchange: Exchange = async <T>(...args: Parameters<Exchange>): Promise<T> => {
    const result = await api.exchange<T>(...args);
    if (!args[3]?.signal?.aborted && /^\/v1\/usage\/openrouter(?:\/refresh)?$/.test(args[1])) {
      const receipt = openRouterRecovery(result as AgentUsageView);
      if (receipt) alertFor("openrouter").recover(receipt.key, receipt.observedAt);
    }
    return result;
  };
  const overview = (force: boolean, only?: UsageProvider): Screen => async page => {
    if (!await authorized(page, only ? usageProviderLabel[only] : copy.remaining)) return;
    const { signal } = page;
    const latest = new Map<UsageProvider, Brief>();
    const chosen = new Map<UsageProvider, number>();
    let warning = "";
    let refreshing = true;
    let timer: ReturnType<typeof setTimeout> | undefined;
    signal.addEventListener("abort", () => clearTimeout(timer), { once: true });

    function render() {
      if (signal.aborted) return;
      const now = Date.now();
      let next = Infinity;
      const rows: Row[] = [];
      for (const provider of order()) {
        if (only && provider !== only) continue;
        const data = latest.get(provider);
        if (!data && isApiUsageProvider(provider) && !only) continue;
        const label = [usageProviderLabel[provider], data?.plan].filter(Boolean).join(" · ");
        if (!data?.windows.length) {
          rows.push({ label, detail: data?.hint || (refreshing ? copy.reading : copy.unconfigured), pick: () => page.go(settings(provider)) });
          continue;
        }
        const current = data.windows.filter(w => w.resetsAt === null || w.resetsAt > now);
        const visible = current.length ? current : data.windows;
        const old = !current.length || !data.freshUntil || data.freshUntil <= now;
        if (!old) next = Math.min(next, data.freshUntil!);
        for (const item of current) if (item.resetsAt) next = Math.min(next, item.resetsAt);
        const minimum = visible.reduce((a,b) => (a.remaining ?? Infinity) <= (b.remaining ?? Infinity) ? a : b);
        const item = visible.find(w => data.windows.indexOf(w) === chosen.get(provider)) ?? minimum;
        const at = visible.indexOf(item);
        const count = visible.length > 1 ? (at + 1) + "/" + visible.length : "";
        const info = [item.period, item.value].filter(Boolean).join(" ");
        rows.push({
          label, value:(old ? copy.old : "") + info,
          detail: [count, item.note, !current.length ? copy.reset : item.reset].filter(Boolean).join(" · "),
          pick: () => {
            if (!count) return page.go(settings(provider));
            chosen.set(provider, data.windows.indexOf(visible[(at + 1) % visible.length]!));
            render();
          },
        });
      }
      if (warning) rows.push({ label: warning });
      rows.push({ label: refreshing ? copy.refreshing : copy.refresh, detail: copy.rotate,
        ...(!refreshing && { pick: () => page.replace(overview(true, only)) }) });
      rows.push({ label: copy.sources, detail: copy.sourcesHint, pick: () => page.go(providers) });
      page.show(only ? usageProviderLabel[only] : copy.remaining, rows);
      clearTimeout(timer);
      if (Number.isFinite(next)) timer = setTimeout(render, Math.min(2_147_483_647, next - now + 20));
    }

    render();
    if (signal.aborted) return;
    await api.readMenu(exchange, force, row => {
      if ("warning" in row) warning = row.warning;
      else { latest.set(row.provider, row); chosen.delete(row.provider); }
      render();
    }, signal, only);
    refreshing = false;
    render();
  };

  const list = async (signal: AbortSignal) => {
    const response = await api.exchange<{providers: UsageProviderConfigSummary[]}>("GET", "/v1/usage/providers", undefined, {signal});
    return response.providers;
  };
  const providers: Screen = async page => {
    if (!await authorized(page, copy.sources)) return;
    const configs = await list(page.signal);
    page.show(copy.sources, order().map(provider => ({
      label: usageProviderLabel[provider],
      detail: [isApiUsageProvider(provider) ? (configs.some(c => c.provider === provider && c.configured) ? copy.configured : copy.addKey) :
        provider === "claude-code" ? copy.statusLine : copy.cli, alertFor(provider).isEnabled() ? copy.alert : ""].filter(Boolean).join(" · "),
      pick: () => page.go(settings(provider)),
    })));
  };

  const settings = (provider: UsageProvider): Screen => async page => {
    const title = usageProviderLabel[provider];
    const position = order().indexOf(provider);
    const alarm = alertFor(provider);
    const rows: Row[] = [];
    if (isApiUsageProvider(provider)) page.show(title, [{ label: copy.loading }]);
    const config = isApiUsageProvider(provider) ? (await list(page.signal)).find(item => item.provider === provider) : undefined;
    if (!isApiUsageProvider(provider) || config?.configured) {
      rows.push({ label:copy.alert, value:(alarm.isEnabled() ? copy.on : copy.off), detail: copy.threshold, pick: () => {
        alarm.setEnabled(!alarm.isEnabled());
        page.reload();
      } });
    }
    if (isApiUsageProvider(provider)) {
      const path = "/v1/usage/" + provider + "/config";
      const edit = (balance: boolean): Screen => field => {
        const show = (detail: string = balance ? copy.removeTarget : copy.localOnly): void => field.show(balance ? copy.target : copy.inputKey, [
          { label: copy.save, detail, pick: async input => {
            const text = input.trim();
            if (balance && text && !(Number(text) > 0 && Number(text) <= 1_000_000)) return show(t.usageConfigInvalidTarget);
            if (!balance && !/^[\x21-\x7e]{8,512}$/.test(text)) return show(t.usageConfigInvalidKey);
            await api.exchange("PUT", path, balance ? {targetBalance: text ? Number(text) : null} : {apiKey:text});
            field.back();
          } },
        ], { max: balance ? 18 : 512, hint: balance ? copy.inputTarget : copy.pasteKey, secret: !balance });
        show();
      };
      rows.push({ label: config?.configured ? copy.updateKey : copy.addKey, detail: copy.keyHint, pick: () => page.go(edit(false)) });
      if (config?.configured) {
        if (provider === "kimi-code" || provider === "glm") {
          rows.push({ label:copy.region, value:t.usageRegions[config.region ?? "auto"] ?? copy.missing, pick: () => page.go(field => {
            field.show(copy.chooseRegion, (["auto","cn","global"] as const).map(region => ({
              label: t.usageRegions[region] ?? region, pick: async () => {
                await api.exchange("PUT", path, {region});
                field.back();
              },
            })));
          }) });
        }
        if (provider === "deepseek") rows.push({ label:copy.target, value:String(config.targetBalance ?? copy.missing), pick: () => page.go(edit(true)) });
        rows.push({ label: copy.removeKey, pick: () => page.go(confirm(copy.remove + title, copy.removeHint, async field => {
          await api.exchange("DELETE", path);
          alarm.setEnabled(false);
          field.back();
        })) });
      }
    } else if (provider === "claude-code") {
      rows.push({ label: copy.copyCommand, detail: copy.claudeHint, pick: async () => {
        await api.system("claudeUsage");
        page.go(done => done.show(copy.copied, [{label:copy.run, detail:copy.restart,pick:done.back}]));
      } });
    } else {
      rows.push({ label: copy.local + (provider === "codex" ? "Codex" : "agy") + " CLI", detail: copy.login });
    }
    const move = (direction:"up"|"down") => {
      saveUsageOrder(moveUsageProvider(order(), provider, direction), api.storage);
      page.reload();
    };
    if (position > 0) rows.push({ label: copy.up, pick: () => move("up") });
    if (position < order().length - 1) rows.push({ label: copy.down, pick: () => move("down") });
    page.show(title, rows);
  };
  return { usage: overview(false), providers, single: (provider: UsageProvider) => overview(false,provider) };
}
