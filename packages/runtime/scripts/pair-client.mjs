#!/usr/bin/env node
/**
 * 统一本机客户端配对与撤销脚本（替代旧版 8 个分散脚本）。
 * 用法：
 *   node pair-client.mjs <configDir> <port> <name> --preset <watchdog|bot|full>
 *   node pair-client.mjs <configDir> <port> <name> --scopes observe,express,briefing,remind
 *   node pair-client.mjs <configDir> <port> <name> --revoke
 */
import { isAbsolute, join } from "node:path";
import { CLIENT_NAME_PATTERN, CLIENT_PRESETS, EXTERNAL_SCOPES } from "../dist/auth.js";
import { DesktopCredentialError, clientCredential, revokeNamedClient } from "../dist/desktop-credential.js";

const usage = [
  "用法：",
  "  node pair-client.mjs <absolute-runtime-dir> <port> <client-name> --preset <watchdog|bot|full>",
  "  node pair-client.mjs <absolute-runtime-dir> <port> <client-name> --scopes <observe,express,briefing,remind>",
  "  node pair-client.mjs <absolute-runtime-dir> <port> <client-name> --revoke",
].join("\n") + "\n";

const args = process.argv.slice(2);
if (args.length === 0 || args.includes("--help")) {
  process.stdout.write(usage);
  process.exit(0);
}

const [configDir, portText, name, flag, value] = args;
if (
  !configDir ||
  !isAbsolute(configDir) ||
  !/^[1-9]\d{0,4}$/.test(portText ?? "") ||
  Number(portText) > 65535 ||
  !CLIENT_NAME_PATTERN.test(name ?? "")
) {
  process.stderr.write(usage);
  process.exit(2);
}

const port = Number(portText);

try {
  if (flag === "--revoke" && args.length === 4) {
    const res = await revokeNamedClient(configDir, port, name);
    process.stdout.write(`已撤销客户端 ${res.name}（${res.revoked}）。\n`);
  } else {
    let scopes;
    if (flag === "--preset" && value && Object.hasOwn(CLIENT_PRESETS, value)) {
      scopes = [...CLIENT_PRESETS[value]];
    } else if (flag === "--scopes" && value) {
      scopes = [...new Set(value.split(",").map((s) => s.trim()).filter(Boolean))];
      if (!scopes.length || scopes.some((s) => !EXTERNAL_SCOPES.includes(s))) {
        process.stderr.write(usage);
        process.exit(2);
      }
    } else {
      process.stderr.write(usage);
      process.exit(2);
    }
    const fileId = `clients/${name}`;
    await clientCredential(configDir, port, fileId, name, scopes.join(","), true);
    process.stdout.write(join(configDir, `${fileId}.json`) + "\n");
  }
} catch (error) {
  const code = error instanceof DesktopCredentialError ? error.code : "pair_failed";
  process.stderr.write(`配对/撤销操作失败（${code}）\n`);
  process.exit(1);
}
