/**
 * 共享本机 Runtime 入口：不打开桌宠窗口即可常驻运行。
 * stdout 仅在管理模式输出 JSON，运行日志一律走 stderr。
 */
export {};

function argValue(flag: string): string | undefined {
  const index = process.argv.indexOf(flag);
  return index >= 0 ? process.argv[index + 1] : undefined;
}

const configDir = argValue("--config-dir");
if (!configDir) {
  process.stderr.write("usage: node cli.js --config-dir <dir> [--port <n>]\n");
  process.exit(2);
}

const portArg = argValue("--port");
const originArg = argValue("--origin-allowlist");
const management = argValue("--assistant-manager");

if (management) {
  try {
    const { manageAssistant, assistantActions } = await import("./assistant-manager.js");
    const action = assistantActions.find((item) => item === management);
    if (!action) throw new Error("invalid action");
    process.stdout.write(
      JSON.stringify(await manageAssistant(configDir, Number(portArg), process.argv[1]!, action, argValue("--client") ?? "web")),
    );
  } catch (error) {
    const { DesktopCredentialError } = await import("./admin-session.js");
    process.stdout.write(JSON.stringify({ error: error instanceof DesktopCredentialError ? error.code : "invalid_config" }));
    process.exitCode = 1;
  }
} else if (
  process.argv.includes("--desktop-credential") ||
  process.argv.includes("--assistant-credential") ||
  process.argv.includes("--assistant-credential-existing")
) {
  try {
    const { desktopCredential, clientCredential } = await import("./desktop-credential.js");
    const credential = process.argv.includes("--desktop-credential")
      ? await desktopCredential(configDir, Number(portArg))
      : await clientCredential(
          configDir,
          Number(portArg),
          "assistant-client",
          "desktop-assistant",
          "desktop,assistant,settings,express,briefing",
          process.argv.includes("--assistant-credential"),
        );
    process.stdout.write(JSON.stringify({ token: credential.token }));
  } catch (error) {
    const { DesktopCredentialError } = await import("./desktop-credential.js");
    process.stdout.write(JSON.stringify({ error: error instanceof DesktopCredentialError ? error.code : "invalid_config" }));
    process.exitCode = 1;
  }
} else {
  const log = (line: string): void => {
    process.stderr.write(`${new Date().toISOString()} ${line}\n`);
  };
  try {
    await runServer(configDir, log);
  } catch (error) {
    let reason = "runtime startup failed";
    if (error instanceof Error) {
      if (["LockBusyError", "ConfigError", "MigrationError"].includes(error.name)) reason = error.name;
      if (error.message.startsWith("instance lock native binding unavailable")) reason = "instance lock native binding unavailable";
    }
    log(reason);
    process.exitCode = 1;
  }
}

async function runServer(configDir: string, log: (line: string) => void): Promise<void> {
  // 配对和管理子进程只需连接现有服务，不加载 SQLite、调度器和整套 HTTP 实现。
  const { startRuntime } = await import("./runtime.js");
  const runtime = await startRuntime({
    configDir,
    port: portArg ? Number(portArg) : 18100,
    originAllowlist: originArg
      ? originArg
          .split(",")
          .map((origin) => origin.trim())
          .filter((origin) => origin.length > 0)
      : [],
    log,
    onShutdownError: () => {
      process.exitCode = 1;
    },
  });

  let stopping = false;
  const shutdown = (signal: string): void => {
    if (stopping) return;
    stopping = true;
    log(`received ${signal}, stopping`);
    void runtime.stop().then(
      () => process.exit(process.exitCode ?? 0),
      () => process.exit(1),
    );
  };

  process.on("SIGTERM", () => shutdown("SIGTERM"));
  process.on("SIGINT", () => shutdown("SIGINT"));
}
