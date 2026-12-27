// 与 Tauri 共享用量规则。桌面预览只得到展示所需字段，不传凭证、客户列表和异常正文。
import { apiUsageProviders, localUsageProviders, usageProviderLabel } from "@maneki-pet/core";
import { assistantText as t } from "../src/assistant-text.ts";
import { needsRefresh, quotaWindows, reporterState, staleAfterMs, usageSummary } from "../src/usage-model.ts";

function plain(value) {
  return typeof value === "string"
    ? value.replace(/[\p{Cc}\p{Cf}\u2028\u2029]/gu, " ").trim().slice(0, 96) : "";
}

function empty(provider, hint) {
  return { provider, name: usageProviderLabel[provider], hint, plan: "", windows: [] };
}

export function usageRow(provider, view, now) {
  const snapshot = view.snapshot;
  const row = { ...empty(provider, t.briefNone), plan: plain(view.plan) };
  if (!snapshot?.windows?.length) {
    if (view.status === "unavailable") {
      row.hint = view.reason === "auth_required" ? t.briefAuthRequired :
        view.reason === "not_installed" ? t.briefNotInstalled : t.briefFailed;
    }
    return row;
  }
  if (!Number.isSafeInteger(snapshot.observedAt) || snapshot.windows.length > 64) {
    return empty(provider, t.briefFailed);
  }
  const { available } = quotaWindows(view, now, provider);
  row.freshUntil = view.status === "ready" && snapshot.observedAt <= now
    ? snapshot.observedAt + staleAfterMs : 0;
  row.windows = available.map(item => {
    const summary = usageSummary(view, now, item, provider);
    return {
      period: plain(summary.period), note: plain(summary.note), value: plain(summary.value),
      reset: plain(summary.reset), when: plain(summary.when), resetsAt: item.resetsAt,
      // 按原始比例选最紧张的一项，显示才舍入。未设目标的余额不能参与比较。
      ...(summary.remainingPercent !== undefined && { remaining: 100 - item.usedPercent }),
    };
  });
  return row;
}

export async function readMenu(exchange, force, deliver, signal, only) {
  const emit = row => { if (!signal?.aborted) deliver(row); };
  let local = Promise.resolve();
  const read = (path, method = "GET") => {
    const timeout = method === "POST" && path === "/v1/usage/antigravity/refresh" ? 15_000 : 10_000;
    signal?.throwIfAborted();
    const deadline = AbortSignal.timeout(timeout);
    return exchange(method, path, undefined, {
      maxBytes: 256 * 1024, signal: signal ? AbortSignal.any([deadline, signal]) : deadline,
    });
  };
  async function load(provider) {
    const path = "/v1/usage/" + provider;
    let cached;
    try {
      let view = await read(path);
      if (provider !== "claude-code" && (force || needsRefresh(view))) {
        if (view.snapshot?.windows?.length) {
          cached = view;
          emit(usageRow(provider, cached, Date.now()));
        }
        const refresh = () => read(path + "/refresh", "POST");
        if (localUsageProviders.includes(provider)) {
          // 读取缓存和普通 API 不排队，只串行启动本机 CLI，失败后继续下一项。
          const next = local.then(refresh);
          local = next.then(() => {}, () => {});
          view = await next;
        } else {
          view = await refresh();
        }
      }
      const row = usageRow(provider, view, Date.now());
      if (provider === "claude-code" && view.status === "idle" && !row.windows.length) {
        const { clients } = await read("/v1/clients");
        row.hint = t.briefReporter[reporterState(clients)];
      }
      emit(row);
    } catch {
      emit(cached ? usageRow(provider, { ...cached, status: "unavailable" }, Date.now())
        : empty(provider, t.briefFailed));
    }
  }
  const optional = async () => {
    const { providers } = await read("/v1/usage/providers");
    const configured = apiUsageProviders.filter(id => (!only || id === only) &&
      providers.some(p => p.provider === id && p.configured === true));
    await Promise.all(configured.map(load));
  };
  const queries = localUsageProviders.filter(id => !only || id === only).map(load);
  if (!only || apiUsageProviders.includes(only)) {
    queries.push(optional().catch(() => emit({ warning: t.briefSourcesFailed })));
  }
  await Promise.all(queries);
}
