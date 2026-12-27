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
    page.show(title, [{label:"检查本机配对…"}]);
    const ready = await api.canReadAssistant();
    if (page.signal.aborted) return false;
    if (!ready) page.show(title, [{
      label: "配对本机助手", detail:"配对后读取用量，保留 Agent 原有授权",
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
    if (!await authorized(page, only ? usageProviderLabel[only] : "剩余额度")) return;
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
          rows.push({ label, detail: data?.hint || (refreshing ? "正在读取…" : "未配置"), pick: () => page.go(settings(provider)) });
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
          label: label + "   " + (old ? "上次 " : "") + info,
          detail: [count, item.note, !current.length ? "已重置，刷新查看" : item.reset].filter(Boolean).join(" · "),
          pick: () => {
            if (!count) return page.go(settings(provider));
            chosen.set(provider, data.windows.indexOf(visible[(at + 1) % visible.length]!));
            render();
          },
        });
      }
      if (warning) rows.push({ label: warning });
      rows.push({ label: refreshing ? "刷新中…" : "刷新额度", detail: "点击多周期读数切换窗口",
        ...(!refreshing && { pick: () => page.replace(overview(true, only)) }) });
      rows.push({ label: "来源与提醒", detail: "排列顺序、接入与告急提醒", pick: () => page.go(providers) });
      page.show(only ? usageProviderLabel[only] : "剩余额度", rows);
      clearTimeout(timer);
      if (Number.isFinite(next)) timer = setTimeout(render, Math.min(2_147_483_647, next - now + 20));
    }

    render();
    if (signal.aborted) return;
    await api.readMenu(exchange, force, row => {
      if ("warning" in row) warning = row.warning;
      else { latest.set(row.provider, row); chosen.delete(row.provider); }
      render();
    }, signal);
    refreshing = false;
    render();
  };

  const list = async (signal: AbortSignal) => {
    const response = await api.exchange<{providers: UsageProviderConfigSummary[]}>("GET", "/v1/usage/providers", undefined, {signal});
    return response.providers;
  };
  const providers: Screen = async page => {
    if (!await authorized(page, "来源与提醒")) return;
    const configs = await list(page.signal);
    page.show("来源与提醒", order().map(provider => ({
      label: usageProviderLabel[provider],
      detail: [isApiUsageProvider(provider) ? (configs.some(c => c.provider === provider && c.configured) ? "已配置" : "添加密钥") :
        provider === "claude-code" ? "终端状态栏" : "本机 CLI", alertFor(provider).isEnabled() ? "告急时提醒" : ""].filter(Boolean).join(" · "),
      pick: () => page.go(settings(provider)),
    })));
  };

  const settings = (provider: UsageProvider): Screen => async page => {
    const title = usageProviderLabel[provider];
    const position = order().indexOf(provider);
    const alarm = alertFor(provider);
    const rows: Row[] = [];
    if (isApiUsageProvider(provider)) page.show(title, [{ label: "读取配置…" }]);
    const config = isApiUsageProvider(provider) ? (await list(page.signal)).find(item => item.provider === provider) : undefined;
    if (!isApiUsageProvider(provider) || config?.configured) {
      rows.push({ label: "告急时提醒   " + (alarm.isEnabled() ? "开" : "关"), detail: "剩余不超过 10% 时提醒", pick: () => {
        alarm.setEnabled(!alarm.isEnabled());
        page.reload();
      } });
    }
    if (isApiUsageProvider(provider)) {
      const path = "/v1/usage/" + provider + "/config";
      const edit = (balance: boolean): Screen => field => {
        const show = (detail = balance ? "留空取消目标" : "仅在这台电脑保存"): void => field.show(balance ? "目标余额" : "输入 API 密钥", [
          { label: "保存", detail, pick: async input => {
            const text = input.trim();
            if (balance && text && !(Number(text) > 0 && Number(text) <= 1_000_000)) return show(t.usageConfigInvalidTarget);
            if (!balance && !/^[\x21-\x7e]{8,512}$/.test(text)) return show(t.usageConfigInvalidKey);
            await api.exchange("PUT", path, balance ? {targetBalance: text ? Number(text) : null} : {apiKey:text});
            field.back();
          } },
        ], { max: balance ? 18 : 512, hint: balance ? "请输入目标余额" : "粘贴 API 密钥", secret: !balance });
        show();
      };
      rows.push({ label: config?.configured ? "更新密钥" : "添加密钥", detail: "仅用于查询官方额度", pick: () => page.go(edit(false)) });
      if (config?.configured) {
        if (provider === "kimi-code" || provider === "glm") {
          rows.push({ label: "区域   " + t.usageRegions[config.region ?? "auto"], pick: () => page.go(field => {
            field.show("查询区域", (["auto","cn","global"] as const).map(region => ({
              label: t.usageRegions[region] ?? region, pick: async () => {
                await api.exchange("PUT", path, {region});
                field.back();
              },
            })));
          }) });
        }
        if (provider === "deepseek") rows.push({ label: "目标余额   " + (config.targetBalance ?? "未设置"), pick: () => page.go(edit(true)) });
        rows.push({ label: "移除密钥", pick: () => page.go(confirm("移除 " + title, "从本机删除配置，并关闭告急提醒", async field => {
          await api.exchange("DELETE", path);
          alarm.setEnabled(false);
          field.back();
        })) });
      }
    } else if (provider === "claude-code") {
      rows.push({ label: "复制接入命令", detail: "只从 Claude 终端状态栏接收用量", pick: async () => {
        await api.system("claudeUsage");
        page.go(done => done.show("命令已复制", [{label:"请在终端确认执行", detail:"重新启动 Claude Code 后等待上报",pick:done.back}]));
      } });
    } else {
      rows.push({ label: "本机 " + (provider === "codex" ? "Codex" : "agy") + " CLI", detail: "在终端登录后回到用量页刷新" });
    }
    const move = (direction:"up"|"down") => {
      saveUsageOrder(moveUsageProvider(order(), provider, direction), api.storage);
      page.reload();
    };
    if (position > 0) rows.push({ label: "上移一位", pick: () => move("up") });
    if (position < order().length - 1) rows.push({ label: "下移一位", pick: () => move("down") });
    page.show(title, rows);
  };
  return { usage: overview(false), providers, single: (provider: UsageProvider) => overview(false,provider) };
}
