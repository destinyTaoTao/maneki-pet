import { randomUUID } from "node:crypto";
import { lstatSync, renameSync } from "node:fs";
import { homedir } from "node:os";
import { basename, isAbsolute, join } from "node:path";
import { isObservationProjectName, isObservationProjectParent } from "@maneki-pet/core";
import { clientCredential } from "@maneki-pet/runtime/client-management";
import { createManekiClient, readPairedCredential } from "@maneki-pet/sdk";
import { readBoundedStdin } from "./bounded-stdin.js";
import { defaultConfigDir } from "./client.js";
import { HOOK_TIMEOUT_MS, reportHookSession } from "./hooks.js";
import { cliInvocation } from "./invocation.js";
import { isManagedOpenCodePlugin, openCodePlugin } from "./opencode-plugin.js";
import { defaultPort } from "./pair.js";
import { readSetupFile, writeSetupFile } from "./setup-config.js";

const name = "opencode-watchdog";
const fileId = "clients/" + name;
const summaries = {
  thinking: "开始处理请求", working: "正在处理请求",
  completed: "本轮已完成", failed: "本轮任务失败", cancelled: "本轮已中断",
};

/** 插件内部入口，源数据不能指定地址、身份、摘要或其他宿主。 */
export async function runOpenCodeEvent(rest: string[]): Promise<void> {
  const deadline = setTimeout(() => process.exit(0), HOOK_TIMEOUT_MS);
  try {
    const [tokenFile, port] = rest;
    if (rest.length !== 2 || !tokenFile || !isAbsolute(tokenFile) || basename(tokenFile) !== name + ".json" ||
        !port || !/^[1-9]\d{0,4}$/.test(port) || Number(port) > 65535) return;
    const body = await readBoundedStdin(2048);
    if (!body) return;
    const { sessionId, projectName, projectParent, phase, observedAt } = JSON.parse(body);
    if (typeof sessionId !== "string" || !/^ses[A-Za-z0-9_.:-]{1,157}$/.test(sessionId) ||
        typeof projectName !== "string" || !isObservationProjectName(projectName) ||
        (projectParent !== undefined && (typeof projectParent !== "string" || !isObservationProjectParent(projectParent))) ||
        typeof phase !== "string" || !Object.hasOwn(summaries, phase) ||
        !Number.isSafeInteger(observedAt) || observedAt <= 0 || observedAt > Date.now()) return;
    const credential = readPairedCredential(tokenFile);
    if (credential.name !== name || credential.scopes.length !== 1 || credential.scopes[0] !== "observe") return;
    const client = createManekiClient({ tokenFile, baseUrl: "http://127.0.0.1:" + port, timeoutMs: HOOK_TIMEOUT_MS });
    const state = phase as keyof typeof summaries;
    await reportHookSession(client, {
      host: "opencode", sessionId, projectName, ...(projectParent && { projectParent }),
      phase: state, observedAt, summary: summaries[state],
    }, undefined);
  } catch {
    // 输入有误、宿主已退出或 Runtime 不在线时，插件不产生输出。
  } finally {
    clearTimeout(deadline);
  }
}

function pluginPath(): string {
  const root = process.env.OPENCODE_CONFIG_DIR ?? join(process.env.XDG_CONFIG_HOME || join(homedir(), ".config"), "opencode");
  if (!isAbsolute(root)) throw new Error("OpenCode 配置目录必须是绝对路径");
  return join(root, "plugins", "maneki-watchdog.js");
}

function managedFile(path: string): Buffer | undefined {
  const info = lstatSync(path, { throwIfNoEntry: false });
  if (!info) return undefined;
  if (info.isFile() && info.size <= 64 * 1024) {
    const content = readSetupFile(path);
    if (content && isManagedOpenCodePlugin(content)) return content;
  }
  throw new Error("OpenCode 同名插件不属于小招或已被修改，请先核对文件。");
}

export async function runOpenCodeSetup(values: {
  check?: boolean | undefined; json?: boolean | undefined; uninstall?: boolean | undefined;
}): Promise<void> {
  const path = pluginPath();
  const original = managedFile(path);
  const configDir = defaultConfigDir();
  if (!isAbsolute(configDir)) throw new Error("Runtime 配置目录必须使用绝对路径");
  const port = defaultPort();
  const next = openCodePlugin(process.execPath, cliInvocation().entryPoint, join(configDir, fileId + ".json"), port);
  if (values.check) {
    const configured = original?.toString("utf8") === next;
    const stale = !!original && !configured;
    if (values.json) {
      process.stdout.write(JSON.stringify({
        configured, installedEvents: configured ? 1 : 0, totalEvents: 1,
        legacyPreToolUse: false, mode: original ? "plugin" : null, lastDrop: null,
        ...(stale ? { staleManaged: true } : {}),
      }) + "\n");
    } else {
      process.stdout.write(configured ? "OpenCode 2 插件已配置。\n" :
        stale ? "OpenCode 2 插件路径或端口已变，请重新执行 setup opencode。\n" : "OpenCode 2 插件尚未配置。\n");
      if (!configured) process.exitCode = 1;
    }
    return;
  }
  if (values.uninstall) {
    if (!original) {
      process.stdout.write("当前没有小招管理的 OpenCode 2 插件。\n");
      return;
    }
    const backup = path + ".maneki-" + randomUUID() + ".bak";
    if (!managedFile(path)?.equals(original)) throw new Error("插件已被其他程序更新，请重新执行");
    renameSync(path, backup);
    process.stdout.write("OpenCode 2 插件已移除。备份：" + backup + "\n");
    return;
  }
  const credential = await clientCredential(configDir, port, fileId, name, "observe", true);
  if (credential.name !== name || credential.scopes.length !== 1 || credential.scopes[0] !== "observe") {
    throw new Error("已有 OpenCode 凭证的身份或授权与守夜预设不符");
  }
  const backup = writeSetupFile(path, original, next);
  if (backup) process.stdout.write("备份：" + backup + "\n");
  process.stdout.write("已配置 OpenCode 2 插件。若未自动加载，请重启 OpenCode 服务。\n");
}
