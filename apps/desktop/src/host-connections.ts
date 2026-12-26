import { invoke } from "@tauri-apps/api/core";
import { watchdogHosts, observationHostLabel, type WatchdogHost, type SessionObservationSource } from "@maneki-pet/core";
import { AssistantClientError, type PairedClient } from "./assistant-client.js";
import { assistantText as t } from "./assistant-text.js";
import { button, el } from "./panel-elements.js";
import { isTauriRuntime } from "./window-drag.js";

interface WatchdogStatus {
  configured: boolean;
  installedEvents: number;
  totalEvents: number;
  legacyPreToolUse: boolean;
  staleManaged?: boolean;
  mode: "command" | "mcp" | "plugin" | null;
  lastDrop: { at: string; reason: keyof typeof t.dropReasons } | null;
}

type Detection = Partial<Record<WatchdogHost, keyof typeof t.hostDetected>>;

function configuredStatus(host: WatchdogHost, state: WatchdogStatus): string {
  if (host === "opencode") return state.configured ? t.pluginReady : t.pluginMissing;
  return [
    t.hookCount(state.configured, state.installedEvents, state.totalEvents),
    state.mode && (state.mode === "mcp" ? t.mcpMode : t.commandMode),
    state.legacyPreToolUse && t.legacyHooks,
    state.staleManaged && t.staleHooks,
  ].filter(Boolean).join(" · ");
}

/** 宿主探测、托管配置检查和用户主动写入彼此独立。 */
export function createHostConnections(
  setNotice: (message: string) => void,
  perform: (action: () => Promise<void>) => Promise<void>,
  refreshSettings: () => Promise<void>,
  isVisible: () => boolean,
) {
  let disposed = false;
  const integrations = el("section");
  integrations.hidden = !isTauriRuntime();
  const onboarding = <T>(command: string, args: Record<string, string>): Promise<T> =>
    invoke<T>(command, args).catch((error: unknown) => {
      throw new AssistantClientError(typeof error === "string" && Object.hasOwn(t.errors, error) ? error : "runtime_unavailable");
    });
  // 浏览器原生详情组负责键盘操作与互斥展开。列表只展示概要，不会因展开而写配置。
  function hostItem(name: string, state: HTMLElement) {
    const card = el("details");
    card.setAttribute("name", "pet-hosts");
    card.className = "host-connection";
    const summary = el("summary");
    summary.className = "host-summary";
    summary.append(el("strong", name), state);
    card.append(summary);
    card.addEventListener("toggle", () => {
      if (card.open && isVisible()) card.scrollIntoView({ block: "start" });
    });
    return card;
  }
  const watchdogs = watchdogHosts.map((host) => {
    const name = observationHostLabel[host];
    const brief = el("span", t.hostChecking);
    const card = hostItem(name, brief);
    const status = el("p", t.checkingHosts);
    const diagnostic = el("small");
    const installLabel = t.setupHost(name);
    const setup = button(t.installAction, () => runOnboarding(async () => {
      await onboarding("setup_watchdog", { host });
      return t.hostSetupDone[host];
    }, host));
    setup.setAttribute("aria-label", installLabel);
    const remove = button(t.removeAction, () => runOnboarding(async () => {
      await onboarding("uninstall_watchdog", { host });
      return host === "opencode" ? t.pluginRemoved : t.hooksRemoved;
    }, host));
    remove.setAttribute("aria-label", host === "opencode" ? t.removePlugin : t.removeHooks(name));
    remove.hidden = true;
    setup.disabled = true;
    const info = el("div");
    const hint = el("span");
    hint.className = "host-detection";
    const proof = el("small");
    proof.className = "host-proof";
    const help = el("small", t.hostHints[host]);
    info.append(hint, status, proof, help, diagnostic);
    const controls = el("div");
    controls.append(setup, remove);
    card.append(info, controls);
    return {
      host, name, card, brief, hint, status, proof, help, diagnostic, setup, remove, installLabel, checking: false, readable: false, revision: 0,
      managed: false, configured: false, authorization: "unknown" as keyof typeof t.watchAuthorization,
      authorized: new Set<string>(), reports: [] as Pick<SessionObservationSource, "clientId" | "connected">[],
    };
  });
  // 配置、客户端授权和收到会话是三份独立证据。只保留本机白名单上报客户端的 ID。
  type Row = typeof watchdogs[number];
  function summaryStatus(row: Row, state: keyof typeof t.watchReport): string {
    if (row.authorization === "revoked") return t.watchAuthorization.revoked;
    if (state === "connected" || state === "offline" || state === "pending") return t.watchReport[state];
    if (state !== "none" || row.managed) return t.hostNeedsReview;
    if (row.readable) return t.notConfigured;
    return row.checking ? t.hostChecking : t.hostCheckFailed;
  }
  function showProof(row: Row): void {
    const live = row.reports.filter(report => report.connected);
    const owned = row.reports.filter(report => row.authorized.has(report.clientId));
    const confirmed = owned.some(report => report.connected);
    const authorization = row.authorization;
    const state = confirmed ? "connected" : owned.length ? "offline" : live.length ?
      (authorization === "unknown" ? "unverified" : "other") : row.configured && authorization === "allowed" ? "pending" : "none";
    const useful = row.managed || row.reports.length > 0 || authorization === "allowed" || authorization === "revoked";
    row.proof.textContent = useful ? t.watchAuthorization[authorization] + " · " + t.watchReport[state] : "";
    row.proof.dataset.state = confirmed ? "connected" : authorization;
    row.brief.dataset.state = state;
    row.brief.textContent = summaryStatus(row, state);
    row.help.textContent = authorization === "revoked" ? t.reauthorize(row.host) :
      row.configured && authorization === "allowed" && !confirmed ? t.hostSetupDone[row.host] : t.hostHints[row.host];
  }
  function updateClients(clients?: PairedClient[]): void {
    for (const row of watchdogs) {
      const group = clients?.filter(client => client.name === row.host + "-watchdog" &&
        client.scopes.length === 1 && client.scopes[0] === "observe");
      row.authorized.clear();
      for (const client of group ?? []) if (!client.revokedAt) row.authorized.add(client.clientId);
      row.authorization = !group ? "unknown" : row.authorized.size ? "allowed" : group.length ? "revoked" : "none";
      showProof(row);
    }
  }
  let detectionRevision = 0;
  let checks = Promise.resolve();
  // 离开连接页只放弃尚未启动的只读检查和过期结果，不中断用户已提交的配置变更。
  const canCheck = () => !disposed && !integrations.hidden && isVisible();
  async function refreshWatchdogs(changedHost?: WatchdogHost): Promise<void> {
    if (!canCheck()) return;
    const detection = ++detectionRevision;
    // 识别命令和配置文件只用于提示，不能阻塞配置检查或决定是否允许接入。
    void invoke<Detection>("detect_watchdog_hosts").catch(() => undefined).then(hints => {
      if (detection !== detectionRevision || !canCheck()) return;
      for (const row of watchdogs) {
        const value = hints?.[row.host];
        const hint = value === "command" || value === "settings" ? value : "unknown";
        row.hint.textContent = t.hostDetected[hint];
        row.hint.dataset.detection = hint;
      }
    });
    // 每次检查会启动一个短命 CLI。预先标记所有待查行，限制并行数，忽略已过期的响应。
    const pending = watchdogs.filter(row => !changedHost || changedHost === row.host).map(row => {
      const revision = ++row.revision;
      row.checking = true;
      row.readable = row.managed = row.configured = false;
      row.setup.disabled = row.remove.disabled = true;
      row.status.textContent = t.checkingHosts;
      showProof(row);
      row.diagnostic.textContent = "";
      return { row, revision };
    });
    const check = async ({ row, revision }: typeof pending[number]) => {
      if (row.revision !== revision || !canCheck()) return;
      try {
        const state = await onboarding<WatchdogStatus>("watchdog_status", { host: row.host });
        if (revision !== row.revision || !canCheck()) return;
        const managed = state.installedEvents > 0 || state.legacyPreToolUse || state.staleManaged;
        row.managed = Boolean(managed);
        row.configured = state.configured && !state.staleManaged && !state.legacyPreToolUse;
        row.status.textContent = managed ? configuredStatus(row.host, state) : t.notConfigured;
        if (state.lastDrop) {
          row.diagnostic.textContent = `${t.lastHookDrop} ${new Date(state.lastDrop.at).toLocaleString("zh-CN")} · ${t.dropReasons[state.lastDrop.reason]}`;
        }
        row.setup.textContent = managed ? t.updateAction : t.installAction;
        row.setup.setAttribute("aria-label", managed ? t.updateHooks(row.name) : row.installLabel);
        row.remove.hidden = !managed;
        row.readable = true;
      } catch (error) {
        if (revision !== row.revision || !canCheck()) return;
        row.status.textContent = (error instanceof AssistantClientError && t.errors[error.code]) || t.errors.watchdog_status_failed!;
        row.remove.hidden = true;
      }
      row.checking = false;
      showProof(row);
      row.setup.disabled = row.remove.disabled = onboardingPending || !row.readable;
    };
    const worker = async () => {
      for (let item = pending.shift(); item; item = pending.shift()) await check(item);
    };
    // 连续点「重新读取」也共享同一并行上限，上一轮尚未启动的旧任务按 revision 跳过。
    const run = async () => { await Promise.all([worker(), worker()]); };
    checks = checks.then(run, run);
    await checks;
  }
  const botLabel = el("label", t.botName);
  const botName = el("input");
  botName.type = "text";
  botName.value = "orca-bot";
  botName.maxLength = 48;
  botName.spellcheck = false;
  botName.autocomplete = "off";
  botLabel.append(botName);
  const copyBot = button(t.copyBotConfig, () => runOnboarding(async () => {
    const name = botName.value.trim();
    if (!/^[a-z0-9][a-z0-9_-]{0,47}$/.test(name)) throw new AssistantClientError("bot_name_invalid");
    const config = await onboarding<string>("bot_mcp_config", { name });
    try {
      await navigator.clipboard.writeText(config);
    } catch {
      throw new AssistantClientError("bot_copy_failed");
    }
    return t.botConfigCopied;
  }));
  const integrationControls = [botName, copyBot, ...watchdogs.flatMap(({ setup, remove }) => [setup, remove])];
  let onboardingPending = false;
  function runOnboarding(action: () => Promise<string>, host?: WatchdogHost): void {
    if (onboardingPending) return;
    onboardingPending = true;
    for (const control of integrationControls) control.disabled = true;
    void perform(async () => {
      setNotice(t.integrationPending);
      try {
        const message = await action();
        if (!disposed && isVisible()) setNotice(message);
      } finally {
        if (!disposed) await Promise.all([
          host && refreshWatchdogs(host),
          refreshSettings().catch(() => undefined),
        ]);
      }
    }).finally(() => {
      onboardingPending = false;
      for (const control of integrationControls) control.disabled = false;
      for (const row of watchdogs) row.setup.disabled = row.remove.disabled = !row.readable;
    });
  }
  // dsh 通过插件主动连接。只按收到的快照显示状态，不读取用户 profile 或代为授权。
  const dshStatus = el("span", t.dshStatus.unknown);
  const dsh = hostItem(observationHostLabel.dsh, dshStatus);
  const dshSteps = el("div");
  dshSteps.className = "dsh-guide";
  dshSteps.id = "dsh-guide";
  dshSteps.hidden = true;
  const dshCheck = el("p", t.dshCheck);
  const dshPair = el("p", t.dshHelp);
  const dshConnect = el("p", t.dshConnect);
  dshSteps.append(dshCheck, dshPair, dshConnect);
  const guide = button(t.dshGuide, () => {
    dshSteps.hidden = !dshSteps.hidden;
    guide.setAttribute("aria-expanded", String(!dshSteps.hidden));
  });
  guide.setAttribute("aria-label", t.dshGuideLabel);
  guide.setAttribute("aria-controls", dshSteps.id);
  guide.setAttribute("aria-expanded", "false");
  dsh.append(el("small", t.dshHint), guide, dshSteps);
  function updateSources(sources: SessionObservationSource[]): void {
    for (const row of watchdogs) {
      row.reports = sources.filter(source => source.host === row.host ||
        (!source.host && source.sessions.some(session => session.host === row.host)))
        .map(({ clientId, connected }) => ({ clientId, connected }));
      showProof(row);
    }
    const reports = sources.filter(source => source.host === "dsh" ||
      (!source.host && source.sessions.some(row => (row.host ?? "dsh") === "dsh")));
    const connected = reports.some(report => report.connected);
    const state = connected ? "connected" : reports.length ? "offline" : "unknown";
    dshStatus.dataset.state = state;
    dshStatus.textContent = t.dshStatus[state];
    dshCheck.textContent = connected ? t.dshReceived : t.dshCheck;
    dshPair.hidden = connected;
    dshConnect.hidden = connected;
  }

  const manualHosts = el("details");
  manualHosts.append(el("summary", t.moreHosts), el("p", t.zcodeHelp), el("p", t.otherHelp));
  const bot = el("details");
  bot.append(el("summary", t.botHelp), el("p", t.botHint), botLabel, copyBot);
  const recovery = el("details");
  recovery.append(el("summary", t.rollbackTitle), el("p", t.rollbackHelp), el("p", t.revokeHelp));
  const integrationHeading = el("h2", t.integrations);
  const rows = watchdogs.flatMap(({ card, host }) => host === "codex" ? [card, dsh] : [card]);
  for (const group of [manualHosts, bot, recovery]) group.setAttribute("name", "pet-hosts");
  integrations.append(integrationHeading, el("p", t.integrationHint), ...rows, manualHosts, bot, recovery);

  function collapse() {
    for (const group of [...rows, manualHosts, bot, recovery]) group.open = false;
    dshSteps.hidden = true;
    guide.setAttribute("aria-expanded", "false");
  }

  return {
    root: integrations,
    heading: integrationHeading,
    refresh: refreshWatchdogs,
    updateSources, updateClients, collapse,
    resetView(): void {
      for (const row of watchdogs) {
        row.authorized.clear();
        row.authorization = "unknown";
        row.readable = row.checking = row.managed = row.configured = false;
        row.diagnostic.textContent = "";
        row.status.textContent = t.checkingHosts;
        row.hint.textContent = "";
      }
      collapse();
      updateSources([]);
    },
    dispose(): void { disposed = true; },
  };
}
