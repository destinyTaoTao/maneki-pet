import {
  CLAUDE_CODE_USAGE_CLIENT,
  isApiUsageProvider,
  openRouterSpendLabel,
  usageProviderLabel,
  type AgentUsageView,
  type AgentUsageWindow,
  type ApiUsageProvider,
  type UsageProvider,
  type UsageProviderConfigSummary,
  type UsageRegion,
} from "@maneki-pet/core";
import type { PairedClient } from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { openRouterRecovery, usageLevel, type UsageNotice } from "./usage-alerts.js";

export const staleAfterMs = 5 * 60_000;

export function needsRefresh(data: AgentUsageView) {
  const now = Date.now();
  const sample = data.snapshot;
  return !sample?.windows.length || data.status !== "ready" || sample.observedAt > now ||
    now >= sample.observedAt + staleAfterMs ||
    sample.windows.some(w => w.resetsAt !== null && sample.observedAt < w.resetsAt && w.resetsAt <= now);
}
const dateTime = new Intl.DateTimeFormat("zh-CN", { dateStyle: "short", timeStyle: "short" });
const percent = new Intl.NumberFormat("zh-CN", { style: "percent", maximumFractionDigits: 1 });

export function windowLabel(minutes: number | null, index?: number): string {
  if (minutes === null) return index === undefined ? t.usageGenericWindow : t.usageWindow(index + 1);
  if (minutes % 1440 === 0) return t.usageDays(minutes / 1440);
  if (minutes % 60 === 0) return t.usageHours(minutes / 60);
  return t.usageMinutes(minutes);
}

export function displayWindowLabel(window: Pick<AgentUsageWindow, "durationMinutes" | "label">, index?: number): string {
  return window.label || windowLabel(window.durationMinutes, index);
}

function formatResetCountdown(resetsAt: number, now: number): string {
  const diffMs = resetsAt - now;
  if (diffMs <= 0) return t.usageResetPassed;
  const totalMinutes = Math.ceil(diffMs / 60_000);
  const exact = dateTime.format(resetsAt);
  if (totalMinutes < 60) return t.usageCountdownMinutes(totalMinutes, exact);
  const hours = Math.floor(totalMinutes / 60);
  const mins = totalMinutes % 60;
  if (hours < 24) return t.usageCountdownHours(hours, mins, exact);
  const days = Math.floor(hours / 24);
  const remHours = hours % 24;
  return t.usageCountdownDays(days, remHours, exact);
}

export function usageAlertText(notices: UsageNotice[]): string {
  const [first] = notices;
  if (notices.length === 1 && first?.windows.length === 1) {
    const window = first.windows[0]!;
    const name = usageProviderLabel[first.provider];
    const label = displayWindowLabel(window);
    const amount = window.valueText ?? percent.format((100 - window.usedPercent) / 100);
    return t.usageAlertMessage(name, label, amount, window.resetsAt === null ? null : dateTime.format(window.resetsAt));
  }
  return notices.map(({ provider, windows }) => t.usageAlertGroup(
    usageProviderLabel[provider],
    windows.map((window, index) => `${displayWindowLabel(window, index)}${window.valueText ? ` ${window.valueText}` : t.usageRemaining(percent.format((100 - window.usedPercent) / 100))}`),
  )).join("。");
}

export interface UsageAlertSettings {
  isEnabled(): boolean;
  setEnabled(enabled: boolean): void;
  recover?(key: string, observedAt: number): void;
}

export interface ApiProviderConfigHandlers {
  getSummary(): UsageProviderConfigSummary | undefined;
  save(patch: { apiKey?: string; region?: UsageRegion; targetBalance?: number | null }): Promise<UsageProviderConfigSummary>;
  remove(): Promise<UsageProviderConfigSummary>;
  onConfigChanged?(summary: UsageProviderConfigSummary): void;
}

export function reporterState(clients: PairedClient[]): "waiting" | "revoked" | "missing" {
  const reporters = clients.filter(client => client.name === CLAUDE_CODE_USAGE_CLIENT && client.scopes.includes("observe"));
  if (reporters.some(client => !client.revokedAt)) return "waiting";
  return reporters.length ? "revoked" : "missing";
}

function reporterHint(clients: PairedClient[]): string {
  return { waiting: t.claudeUsageWaiting, revoked: t.claudeUsageRevoked, missing: t.claudeUsageMissing }[reporterState(clients)];
}

export function hasQuotaRatio(view: AgentUsageView, window: AgentUsageWindow, provider?: UsageProvider) {
  if (provider === "deepseek" || view.balanceTargetConfigured === false) return view.balanceTargetConfigured === true;
  return provider !== "openrouter" || window.label !== openRouterSpendLabel;
}

/** 仅当全部已重置时回看历史。不同币种的余额和不限额消费都没有可比较的剩余比例。 */
export function quotaWindows(view: AgentUsageView, now: number, provider?: UsageProvider) {
  const all = view.snapshot?.windows ?? [];
  const live = all.filter(w => w.resetsAt === null || w.resetsAt > now);
  const available = live.length ? live : all;
  const comparable = available.filter(w => hasQuotaRatio(view, w, provider));
  const tightest = comparable.length ? comparable.reduce((a, b) => a.usedPercent >= b.usedPercent ? a : b) : available[0];
  return { available, tightest };
}

export function createUsageCard(
  provider: UsageProvider,
  read: (refresh: boolean, signal: AbortSignal) => Promise<AgentUsageView>,
  title: HTMLButtonElement,
  alerts?: UsageAlertSettings,
  listClients?: (signal: AbortSignal) => Promise<PairedClient[]>,
  onSetup?: () => void,
  apiConfig?: ApiProviderConfigHandlers,
) {
  const isApi = isApiUsageProvider(provider);
  const root = document.createElement("section");
  root.className = "agent-usage";
  root.dataset.provider = provider;
  const name = usageProviderLabel[provider];
  root.setAttribute("aria-label", name);

  const head = document.createElement("div");
  head.className = "agent-usage-head";
  const ring = document.createElement("div");
  ring.className = "usage-ring";
  ring.setAttribute("aria-hidden", "true");
  const ringValue = document.createElement("span");
  ringValue.className = "usage-ring-value";
  ringValue.textContent = "—";
  ring.append(ringValue);

  const titleGroup = document.createElement("div");
  titleGroup.className = "agent-usage-title-group";
  const badges = document.createElement("div");
  badges.className = "agent-usage-badges";
  titleGroup.append(title, badges);
  head.append(ring, titleGroup);

  const status = document.createElement("p");
  status.className = "agent-usage-status";
  status.setAttribute("role", "status");
  const windows = document.createElement("div");
  windows.className = "agent-usage-windows";
  root.append(head, windows, status);

  const setup = document.createElement("div");
  const details = document.createElement("button");
  const feedback = document.createElement("small");
  setup.hidden = true;
  details.hidden = true;
  if (provider === "claude-code" || provider === "antigravity") {
    details.type = "button";
    details.className = "usage-setup-details";
    details.textContent = t.usageSetupDetails;
    if (onSetup) details.addEventListener("click", onSetup);
    setup.className = "agent-usage-setup";
    const setupCommand = provider === "claude-code" ? ".\\maneki.cmd setup-claude-usage" : "agy login";
    setup.textContent = provider === "claude-code" ? t.claudeUsageSetup : t.antigravityAuthRequired;
    const command = document.createElement("code");
    command.textContent = setupCommand;
    const copy = document.createElement("button");
    copy.type = "button";
    copy.textContent = t.usageCopy;
    feedback.setAttribute("role", "status");
    copy.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(setupCommand);
        feedback.textContent = t.usageCopied;
      } catch {
        feedback.textContent = t.usageCopyFailed;
      }
    });
    setup.append(command, copy, feedback);
    root.append(setup, details);
  }

  // 官方 API 密钥平台的就地配置表单（仅在点击配置或未配置进入明细时展开）。
  let configSection: HTMLFormElement | undefined;
  let configToggle: HTMLButtonElement | undefined;
  let configKeyInput: HTMLInputElement | undefined;
  let configTargetInput: HTMLInputElement | undefined;
  let configRegionButtons: Map<UsageRegion, HTMLButtonElement> | undefined;
  let configSelectedRegion: UsageRegion = "auto";
  let configClearButton: HTMLButtonElement | undefined;
  let configSaveButton: HTMLButtonElement | undefined;
  let configFeedback: HTMLElement | undefined;
  let configOpen: boolean | null = null;
  let savingConfig = false;

  if (isApi && apiConfig) {
    const apiProvider = provider as ApiUsageProvider;
    configToggle = document.createElement("button");
    configToggle.type = "button";
    configToggle.className = "usage-config-toggle";
    configToggle.addEventListener("click", () => {
      if (overview && onSetup) {
        onSetup();
        return;
      }
      const currentlyExpanded = configOpen ?? !Boolean(apiConfig.getSummary()?.configured);
      configOpen = !currentlyExpanded;
      renderConfig();
      if (configOpen) configKeyInput?.focus();
    });

    configSection = document.createElement("form");
    configSection.className = "usage-api-config";
    configSection.autocomplete = "off";
    const hint = document.createElement("small");
    hint.className = "usage-api-hint";
    hint.textContent = t.usageApiHints[apiProvider] ?? "";

    const keyLabel = document.createElement("label");
    keyLabel.textContent = t.usageApiKeyLabel;
    configKeyInput = document.createElement("input");
    configKeyInput.type = "password";
    configKeyInput.autocomplete = "off";
    configKeyInput.spellcheck = false;
    configKeyInput.maxLength = 512;
    keyLabel.append(configKeyInput);
    configSection.append(hint, keyLabel);

    if (apiProvider === "kimi-code" || apiProvider === "glm") {
      const regionWrap = document.createElement("div");
      regionWrap.className = "usage-region-group";
      const regionTitle = document.createElement("small");
      regionTitle.textContent = t.usageRegionLabel;
      const pills = document.createElement("div");
      pills.className = "usage-region-pills";
      pills.setAttribute("role", "group");
      pills.setAttribute("aria-label", t.usageRegionLabel);
      configRegionButtons = new Map();
      for (const region of ["auto", "cn", "global"] as const) {
        const pill = document.createElement("button");
        pill.type = "button";
        pill.textContent = t.usageRegions[region] ?? region;
        pill.setAttribute("aria-pressed", String(region === configSelectedRegion));
        pill.addEventListener("click", () => {
          configSelectedRegion = region;
          renderConfig();
        });
        pills.append(pill);
        configRegionButtons.set(region, pill);
      }
      regionWrap.append(regionTitle, pills);
      configSection.append(regionWrap);
    }

    if (apiProvider === "deepseek") {
      const targetLabel = document.createElement("label");
      targetLabel.textContent = t.usageTargetBalanceLabel;
      configTargetInput = document.createElement("input");
      configTargetInput.type = "number";
      configTargetInput.min = "0";
      configTargetInput.max = "1000000";
      configTargetInput.step = "any";
      configTargetInput.placeholder = "100";
      targetLabel.append(configTargetInput);
      configSection.append(targetLabel);
    }

    const actions = document.createElement("div");
    actions.className = "usage-api-actions";
    configSaveButton = document.createElement("button");
    configSaveButton.type = "submit";
    configSaveButton.textContent = t.usageSaveConfig;
    configClearButton = document.createElement("button");
    configClearButton.type = "button";
    configClearButton.className = "usage-api-clear";
    configClearButton.textContent = t.usageClearConfig;
    configFeedback = document.createElement("small");
    configFeedback.className = "usage-api-feedback";
    configFeedback.setAttribute("role", "status");
    actions.append(configSaveButton, configClearButton);
    configSection.append(actions, configFeedback);

    configClearButton.addEventListener("click", () => {
      if (savingConfig) return;
      savingConfig = true;
      configFeedback!.textContent = "";
      renderConfig();
      void (async () => {
        try {
          const next = await apiConfig.remove();
          invalidateReading();
          apiConfig.onConfigChanged?.(next);
          configKeyInput!.value = "";
          if (configTargetInput) configTargetInput.value = "";
          view = { status: "idle", reason: "not_configured", snapshot: null };
          configFeedback!.textContent = t.usageConfigCleared;
        } catch {
          configFeedback!.textContent = t.usageDeleteFailed;
        } finally {
          savingConfig = false;
          renderConfig();
          render();
        }
      })();
    });

    configSection.addEventListener("submit", (event) => {
      event.preventDefault();
      if (savingConfig) return;
      const summary = apiConfig.getSummary();
      const rawKey = configKeyInput!.value.trim();
      if (!rawKey && !summary?.configured) {
        configFeedback!.textContent = t.usageConfigInvalidKey;
        return;
      }
      if (rawKey && !/^[\x21-\x7e]{8,512}$/.test(rawKey)) {
        configFeedback!.textContent = t.usageConfigInvalidKey;
        return;
      }
      const patch: { apiKey?: string; region?: UsageRegion; targetBalance?: number | null } = {};
      if (rawKey) patch.apiKey = rawKey;
      if (apiProvider === "kimi-code" || apiProvider === "glm") patch.region = configSelectedRegion;
      if (apiProvider === "deepseek" && configTargetInput) {
        const text = configTargetInput.value.trim();
        if (!text) patch.targetBalance = null;
        else {
          const value = Number(text);
          if (!Number.isFinite(value) || value <= 0 || value > 1_000_000) {
            configFeedback!.textContent = t.usageConfigInvalidTarget;
            return;
          }
          patch.targetBalance = value;
        }
      }
      savingConfig = true;
      configFeedback!.textContent = "";
      renderConfig();
      void (async () => {
        try {
          const next = await apiConfig.save(patch);
          invalidateReading();
          apiConfig.onConfigChanged?.(next);
          configKeyInput!.value = "";
          configOpen = false;
          configFeedback!.textContent = t.usageConfigSaved;
          if (visible) void refresh();
        } catch {
          configFeedback!.textContent = t.usageConfigFailed;
        } finally {
          savingConfig = false;
          renderConfig();
          render();
        }
      })();
    });

    root.append(configToggle, configSection);
  }

  if (alerts) {
    const label = document.createElement("label");
    label.className = "agent-usage-alert-option";
    label.textContent = t.usageAlerts;
    const toggle = document.createElement("input");
    toggle.type = "checkbox";
    toggle.setAttribute("role", "switch");
    toggle.setAttribute("aria-label", t.usageProviderAlerts(name));
    toggle.checked = alerts.isEnabled();
    const hintId = `${provider}-usage-alert-hint`;
    toggle.setAttribute("aria-describedby", hintId);
    toggle.addEventListener("change", () => alerts.setEnabled(toggle.checked));
    const hint = document.createElement("small");
    hint.id = hintId;
    hint.className = "agent-usage-alert-hint";
    hint.textContent = provider === "deepseek" ? t.balanceAlertsHint : t.usageAlertsHint;
    label.append(toggle);
    root.append(label, hint);
  }

  let view: AgentUsageView = { status: "idle", snapshot: null };
  let emptyHint: string = t.claudeUsageUnavailable;
  let loading: Promise<void> | undefined;
  let reading: AbortController | undefined;
  let visible = false;
  let overview = false;
  let expiry: ReturnType<typeof setTimeout> | undefined;

  function renderConfig(): void {
    if (!isApi || !apiConfig || !configSection || !configToggle) return;
    const summary = apiConfig.getSummary();
    if (!summary) {
      configSection.hidden = configToggle.hidden = true;
      if (configKeyInput) configKeyInput.value = "";
      return;
    }
    const configured = summary.configured;
    if (!configOpen && summary.region) configSelectedRegion = summary.region;
    if (configTargetInput && !configOpen) {
      configTargetInput.value = summary.targetBalance ? String(summary.targetBalance) : "";
    }
    if (configKeyInput) {
      configKeyInput.placeholder = configured
        ? t.usageApiKeySavedPlaceholder
        : (t.usageApiKeyPlaceholders[provider] ?? t.usageApiKeyLabel);
      configKeyInput.disabled = savingConfig;
    }
    if (configTargetInput) configTargetInput.disabled = savingConfig;
    if (configRegionButtons) {
      for (const [region, pill] of configRegionButtons) {
        pill.setAttribute("aria-pressed", String(region === configSelectedRegion));
        pill.disabled = savingConfig;
      }
    }
    if (configSaveButton) configSaveButton.disabled = savingConfig;
    if (configClearButton) {
      configClearButton.hidden = !configured;
      configClearButton.disabled = savingConfig;
    }
    const expanded = !overview && (configOpen ?? !configured);
    if (!expanded && configKeyInput) configKeyInput.value = "";
    configSection.hidden = !expanded;
    configToggle.hidden = overview && configured;
    configToggle.textContent = overview
      ? t.usageConfigure
      : expanded ? t.usageHideConfig : configured ? t.usageEditConfig : t.usageConfigure;
  }

  function unavailableMessage(): string {
    if (provider === "codex") return t.usageUnavailable;
    if (provider === "claude-code") return view.status === "unavailable" ? t.usageReadFailed : emptyHint;
    if (provider === "antigravity") {
      if (view.reason === "not_installed") return t.antigravityNotInstalled;
      if (view.reason === "auth_required") return t.antigravityAuthRequired;
      return t.antigravityUnavailable;
    }
    if (apiConfig && !apiConfig.getSummary()) return t.briefSourcesFailed;
    if (view.reason === "not_configured" || (!apiConfig?.getSummary()?.configured && !view.snapshot)) {
      return t.usageApiNotConfigured;
    }
    if (view.reason === "invalid_key") return t.usageApiInvalidKey;
    if (view.reason === "rate_limited") return t.usageApiRateLimited;
    return t.usageApiNetworkError;
  }

  function renderRing(data: AgentUsageView["snapshot"], outdated: boolean, now: number): void {
    const top = data ? quotaWindows(view, now, provider).tightest : undefined;
    ring.hidden = !!top && !hasQuotaRatio(view, top, provider);
    if (ring.hidden) return;
    if (!top) {
      ring.dataset.state = "empty";
      ring.style?.setProperty?.("--ring-pct", "0");
      ringValue.textContent = loading ? "…" : "—";
      return;
    }
    const resetPassed = top.resetsAt !== null && top.resetsAt <= now;
    const previous = outdated || resetPassed;
    const remaining = Math.max(0, Math.min(100, 100 - top.usedPercent));
    ring.dataset.state = previous ? "previous" : usageLevel(view, top.usedPercent);
    ring.style?.setProperty?.("--ring-pct", String(Math.round(remaining)));
    ringValue.textContent = top.valueText && top.valueText.length <= 7
      ? top.valueText
      : `${Math.round(remaining)}%`;
  }

  function render(): void {
    clearTimeout(expiry);
    if (!visible) return;
    renderConfig();
    const now = Date.now();
    const data = view.snapshot;

    badges.replaceChildren();
    if (view.plan) {
      const planPill = document.createElement("span");
      planPill.className = "usage-badge usage-badge-plan";
      planPill.textContent = view.plan;
      badges.append(planPill);
    }
    if (view.sourceTag) {
      const tagPill = document.createElement("span");
      tagPill.className = "usage-badge";
      tagPill.textContent = view.sourceTag;
      badges.append(tagPill);
    }

    const needsClaudeSetup = provider === "claude-code" && !loading && !data && view.status === "idle";
    const needsAgyLogin = provider === "antigravity" && !loading && !data && view.reason === "auth_required";
    const needsSetup = needsClaudeSetup || needsAgyLogin;
    setup.hidden = overview || !needsSetup;
    details.hidden = !overview || !needsSetup || !onSetup;

    const staleAt = data ? data.observedAt + staleAfterMs : 0;
    const outdated = view.status !== "ready" || staleAt <= now || (data !== null && data.observedAt > now);
    renderRing(data, outdated, now);

    let nextUpdate = staleAt > now ? staleAt : Infinity;
    windows.replaceChildren();
    for (const [index, window] of (data?.windows ?? []).entries()) {
      const resetPassed = window.resetsAt !== null && window.resetsAt <= now;
      if (window.resetsAt !== null && !resetPassed) {
        const untilMinuteChanges = (window.resetsAt - now) % 60_000 || 60_000;
        nextUpdate = Math.min(nextUpdate, now + untilMinuteChanges);
      }
      const remaining = Math.max(0, Math.min(100, 100 - window.usedPercent));
      const label = displayWindowLabel(window, index);
      const row = document.createElement("article");
      const previous = outdated || resetPassed;
      const ratio = hasQuotaRatio(view, window, provider);
      row.dataset.usage = previous ? "previous" : ratio ? usageLevel(view, window.usedPercent) : "current";
      const heading = document.createElement("strong");
      heading.textContent = label;
      if (previous || row.dataset.usage === "low") {
        const note = document.createElement("span");
        note.textContent = previous ? t.usagePrevious : t.usageLow;
        heading.append(note);
      }
      const amount = document.createElement("p");
      amount.textContent = window.valueText ?? t.usageRemaining(percent.format(remaining / 100));
      const meter = document.createElement("meter");
      meter.max = 100;
      meter.value = remaining;
      meter.setAttribute("aria-label", `${label} ${amount.textContent}`);
      const reset = document.createElement("small");
      if (window.detail && window.resetsAt === null) {
        reset.textContent = window.detail;
      } else {
        const resetText = resetPassed
          ? t.usageResetPassed
          : window.resetsAt === null ? t.usageResetUnknown : formatResetCountdown(window.resetsAt, now);
        reset.textContent = window.detail ? `${window.detail} · ${resetText}` : resetText;
      }
      row.append(heading, amount, ...(ratio ? [meter] : []), reset);
      windows.append(row);
    }

    const loadingText = t.usageLoading(name);
    const unavailableText = unavailableMessage();
    const message = data ? [
      loading ? loadingText : outdated ? t.usageOutdated : "",
      t.usageUpdated(dateTime.format(data.observedAt)),
    ].filter(Boolean).join(" ") : loading ? loadingText : unavailableText;
    if (status.textContent !== message) status.textContent = message;
    if (Number.isFinite(nextUpdate)) expiry = setTimeout(render, Math.min(nextUpdate - now, 2_147_483_647));
  }

  function invalidateReading(): void {
    reading?.abort();
    reading = undefined;
    loading = undefined;
    view = { status: "idle", snapshot: null };
    clearTimeout(expiry);
  }

  function applyReading(next: AgentUsageView): void {
    view = next;
    if (provider !== "openrouter" || !alerts?.recover) return;
    const recovery = openRouterRecovery(view);
    if (recovery) alerts.recover(recovery.key, recovery.observedAt);
  }

  function refresh(force = true): Promise<void> {
    if (loading) return loading;
    reading = new AbortController();
    const { signal } = reading;
    feedback.textContent = "";
    const job = (async () => {
      try {
        if (isApi && apiConfig && !apiConfig.getSummary()?.configured) {
          view = apiConfig.getSummary() ? { status: "idle", reason: "not_configured", snapshot: null } :
            { status: "unavailable", snapshot: null };
          return;
        }
        const cached = await read(false, signal);
        if (signal.aborted) return;
        applyReading(cached);
        if (provider !== "claude-code") {
          render();
          // 进入管理时，刚在速览中读过的来源无需再启动 CLI 或请求服务商。
          if ((isApi && cached.reason === "not_configured") || (!force && !needsRefresh(cached))) return;
          const result = await read(true, signal);
          if (!signal.aborted) applyReading(result);
        } else if (view.status === "idle" && !view.snapshot && listClients) {
          // 只为缺失的 Claude 读数查授权，配对成功不代表状态栏已经上报。
          const hint = await listClients(signal).then(reporterHint).catch(() => t.claudeUsageUnavailable);
          if (!signal.aborted) emptyHint = hint;
        }
      } catch {
        if (!signal.aborted) view = { status: "unavailable", snapshot: view.snapshot };
      }
    })().finally(() => {
      if (signal.aborted) return;
      reading = undefined;
      loading = undefined;
      render();
    });
    loading = job;
    render();
    return job;
  }

  return {
    root,
    show(inOverview = false, forceRefresh = false): Promise<void> {
      overview = inOverview;
      title.hidden = !overview;
      // 从总览进入明细时复用当前读数，避免重复启动本机 CLI。
      if (visible) {
        if (forceRefresh) return refresh();
        render();
        return loading ?? Promise.resolve();
      }
      visible = true;
      root.hidden = false;
      return refresh(forceRefresh || !overview);
    },
    hide(): void {
      visible = false;
      root.hidden = true;
      configOpen = null;
      if (configKeyInput) configKeyInput.value = "";
      if (configFeedback) configFeedback.textContent = "";
      if (configTargetInput) configTargetInput.value = "";
      configSelectedRegion = "auto";
      invalidateReading();
      badges.replaceChildren();
      windows.replaceChildren();
      status.textContent = feedback.textContent = "";
      emptyHint = t.claudeUsageUnavailable;
      renderRing(null, false, Date.now());
    },
    refresh: () => refresh(),
    openConfig(): void {
      if (isApi && visible && !overview) {
        configOpen = true;
        render();
        configKeyInput?.focus();
      }
    },
  };
}
