import { homedir } from "node:os";
import { isAbsolute, join } from "node:path";
import { parseArgs } from "node:util";
import {
  CLIENT_NAME_PATTERN,
  CLIENT_PRESETS,
  DesktopCredentialError,
  EXTERNAL_SCOPES,
  clientCredential,
  revokeNamedClient,
  type ClientPreset,
  type ExternalScope,
} from "@maneki-pet/runtime/client-management";
import { cliInvocation } from "./invocation.js";

export function defaultConfigDir(): string {
  if (process.env.MANEKI_CONFIG_DIR) return process.env.MANEKI_CONFIG_DIR;
  if (process.platform === "win32" && process.env.APPDATA) {
    return join(process.env.APPDATA, "com.manekipet.desktop", "runtime");
  }
  return join(homedir(), ".maneki-pet", "runtime");
}

export function defaultPort(): number {
  const fromEnv = process.env.MANEKI_RUNTIME_PORT;
  if (fromEnv && /^[1-9]\d{0,4}$/.test(fromEnv) && Number(fromEnv) <= 65535) return Number(fromEnv);
  return 18100;
}

export async function runPairCommand(argv: string[]): Promise<void> {
  const { values, positionals } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: {
      preset: { type: "string" },
      scopes: { type: "string" },
      "config-dir": { type: "string" },
      port: { type: "string" },
      "mcp-config": { type: "boolean" },
      "unique-name": { type: "boolean" },
    },
  });
  const name = positionals[0];
  const configDir = values["config-dir"] ?? defaultConfigDir();
  const port = values.port ? Number(values.port) : defaultPort();
  if (!name || !CLIENT_NAME_PATTERN.test(name) || !isAbsolute(configDir) || !Number.isInteger(port) || port < 1 || port > 65535) {
    process.stderr.write(
      "用法：maneki pair <name> [--preset watchdog|bot|full | --scopes observe,express,briefing,remind] [--config-dir <dir>] [--port <n>] [--mcp-config] [--unique-name]\n",
    );
    process.exitCode = 2;
    return;
  }

  let scopes: string[];
  if (values.scopes) {
    scopes = [...new Set(values.scopes.split(",").map((s) => s.trim()).filter(Boolean))];
    if (!scopes.length || scopes.some((s) => !EXTERNAL_SCOPES.includes(s as ExternalScope))) {
      process.stderr.write(`无效 scope，可选：${EXTERNAL_SCOPES.join(",")}\n`);
      process.exitCode = 2;
      return;
    }
  } else {
    const preset = (values.preset ?? "bot") as ClientPreset;
    if (!Object.hasOwn(CLIENT_PRESETS, preset)) {
      process.stderr.write(`无效 preset，可选：${Object.keys(CLIENT_PRESETS).join("|")}\n`);
      process.exitCode = 2;
      return;
    }
    scopes = [...CLIENT_PRESETS[preset]];
  }

  try {
    const fileId = `clients/${name}`;
    const saved = await clientCredential(configDir, port, fileId, name, scopes.join(","), true,
      values["unique-name"] ? { uniqueName: true } : undefined);
    const tokenFile = join(configDir, `${fileId}.json`);
    if (values["mcp-config"]) {
      if (saved.scopes.length !== scopes.length || !scopes.every((scope) => saved.scopes.includes(scope))) {
        process.stderr.write("已有同名凭证的权限与本次请求不符，请为此宿主使用独立名称\n");
        process.exitCode = 1;
        return;
      }
      const { command, entryPoint } = cliInvocation();
      process.stdout.write(`${JSON.stringify({ command, args: [entryPoint, "mcp"], env: { MANEKI_TOKEN_FILE: tokenFile } }, null, 2)}\n`);
      return;
    }
    process.stdout.write(`${JSON.stringify({ clientId: saved.clientId, name: saved.name, scopes: saved.scopes, tokenFile, baseUrl: saved.baseUrl }, null, 2)}\n`);
  } catch (error) {
    const code = error instanceof DesktopCredentialError ? error.code : "pairing_failed";
    process.stderr.write(`配对失败（${code}）\n`);
    process.exitCode = 1;
  }
}

export async function runRevokeCommand(argv: string[]): Promise<void> {
  const { values, positionals } = parseArgs({
    args: argv,
    allowPositionals: true,
    options: {
      "config-dir": { type: "string" },
      port: { type: "string" },
    },
  });
  const target = positionals[0];
  const configDir = values["config-dir"] ?? defaultConfigDir();
  const port = values.port ? Number(values.port) : defaultPort();
  if (!target || !isAbsolute(configDir) || !Number.isInteger(port) || port < 1 || port > 65535) {
    process.stderr.write("用法：maneki revoke <name|clientId> [--config-dir <dir>] [--port <n>]\n");
    process.exitCode = 2;
    return;
  }
  try {
    const res = await revokeNamedClient(configDir, port, target);
    process.stdout.write(`${JSON.stringify(res)}\n`);
  } catch (error) {
    const code = error instanceof DesktopCredentialError ? error.code : "revoke_failed";
    process.stderr.write(`撤销失败（${code}）\n`);
    process.exitCode = 1;
  }
}
