import { execFile } from "node:child_process";
import { createHash, createHmac } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { startRuntime } from "@maneki-pet/runtime";
import { expect, it } from "vitest";
import { parseClaudeUsage } from "../src/claude-usage.js";

const cli = fileURLToPath(new URL("../dist/main.js", import.meta.url));
const run = promisify(execFile);
const windows = [
  { durationMinutes: 300, usedPercent: 92.5, resetsAt: 1_800_000_000_000 },
  { durationMinutes: 10_080, usedPercent: 100, resetsAt: null },
];
const status = {
  session_name: "不应上报的标题",
  transcript_path: "private-fixture.jsonl",
  rate_limits: {
    five_hour: { used_percentage: 92.5, resets_at: 1_800_000_000 },
    seven_day: { used_percentage: 100 },
    spend_limit: { used_percentage: 93, resets_at: 1_800_000_000 },
  },
};

function withInput(executable: string, args: string[], input: string, closeInput = true): Promise<{ stdout: string; stderr: string }> {
  return new Promise((resolve, reject) => {
    const child = execFile(executable, args, { timeout: 3500 }, (error, stdout, stderr) => {
      if (error) reject(error);
      else resolve({ stdout, stderr });
    });
    child.stdin?.on("error", () => undefined);
    if (closeInput) child.stdin?.end(input);
    else child.stdin?.write(input);
  });
}

it("仅识别 Claude Code 订阅窗口并将重置时间从秒换算为毫秒", () => {
  expect(parseClaudeUsage(status)).toEqual(windows);
  expect(parseClaudeUsage({ rate_limits: {
    five_hour: { used_percentage: "92" },
    seven_day: { used_percentage: 101 },
  } })).toEqual([]);
  expect(parseClaudeUsage({ rate_limits: { five_hour: { used_percentage: 0, resets_at: 1.5 } } }))
    .toEqual([{ durationMinutes: 300, usedPercent: 0, resetsAt: null }]);
});

it("短进程使用认证连接上报窗口，缺失凭证、字段和无效 stdin 保持静默", async () => {
  const dir = mkdtempSync(join(tmpdir(), "maneki-claude-usage-"));
  const token = "A".repeat(32);
  const instanceId = "rt-abcdefghijkl";
  const clientId = "client-0123456789ab";
  const observed: Array<{ authorization: string | undefined; body: unknown }> = [];
  const server = createServer((req, res) => {
    void (async () => {
      res.setHeader("content-type", "application/json");
      if (req.url === "/v1/health") {
        const address = server.address();
        if (!address || typeof address === "string") throw new Error("missing test server");
        const secret = createHash("sha256").update(token).digest();
        const clientProof = createHmac("sha256", secret)
          .update(JSON.stringify(["maneki-client-proof-v2", clientId, req.headers["x-maneki-challenge"], instanceId, address.port]))
          .digest("hex");
        res.end(JSON.stringify({ status: "ok", protocolVersion: 2, instanceId, clientProof }));
      } else if (req.method === "POST" && req.url === "/v1/usage/claude-code/report") {
        let raw = "";
        for await (const chunk of req) raw += chunk.toString("utf8");
        observed.push({ authorization: req.headers.authorization, body: JSON.parse(raw) });
        res.writeHead(202).end(JSON.stringify({ ok: true }));
      } else res.writeHead(404).end("{}");
    })().catch(() => res.destroy());
  });
  try {
    await new Promise<void>(resolve => server.listen(0, "127.0.0.1", resolve));
    const address = server.address();
    if (!address || typeof address === "string") throw new Error("missing port");
    const port = address.port;
    const file = join(dir, "credential.json");
    writeFileSync(file, JSON.stringify({ instanceId, clientId, token, scopes: ["observe"] }), "utf8");
    const invoke = (input: string, tokenFile = file) =>
      withInput(process.execPath, [cli, "claude-usage", "--token-file", tokenFile, "--port", String(port)], input);
    expect(await invoke(JSON.stringify(status))).toEqual({ stdout: "", stderr: "" });
    expect(await invoke(JSON.stringify(status), join(dir, "missing.json"))).toEqual({ stdout: "", stderr: "" });
    expect(await invoke(JSON.stringify({ rate_limits: null }))).toEqual({ stdout: "", stderr: "" });
    expect(await invoke("{ malformed input")).toEqual({ stdout: "", stderr: "" });
    expect(observed).toEqual([{ authorization: "Bearer " + token, body: { windows } }]);
  } finally {
    await new Promise<void>(resolve => server.close(() => resolve()));
    rmSync(dir, { recursive: true, force: true });
  }
});

// Windows 会顺序启动多次安装 CLI 和 Git Bash。单进程有独立上限，整组按多命令集成测试计时。
it("接入保留已有状态栏，显式合并后仍显示原输出，卸载还原原命令", async () => {
  const dir = mkdtempSync(join(tmpdir(), "maneki claude config-"));
  const profile = join(dir, "claude");
  mkdirSync(profile);
  const file = join(profile, "settings.json");
  const original = { statusLine: { type: "command", command: "cat", padding: 3 }, extra: { keep: true } };
  const originalText = JSON.stringify(original);
  writeFileSync(file, originalText, "utf8");
  const runtime = await startRuntime({ configDir: join(dir, "runtime"), port: 0 });
  const bash = process.platform === "win32" && process.env.ProgramFiles
    ? join(process.env.ProgramFiles, "Git", "bin", "bash.exe") : "/bin/bash";
  const env = { ...process.env, CLAUDE_CONFIG_DIR: profile, MANEKI_CONFIG_DIR: join(dir, "runtime"),
    MANEKI_RUNTIME_PORT: String(runtime.port),
    ...(process.platform === "win32" && existsSync(bash) ? { CLAUDE_CODE_GIT_BASH_PATH: bash } : {}),
  };
  const setup = (...args: string[]) => run(process.execPath, [cli, "setup-claude-usage", ...args], { env, timeout: 5_000, windowsHide: true });
  try {
    await expect(setup()).rejects.toThrow("已保留现有 Claude Code 状态栏");
    expect(readFileSync(file, "utf8")).toBe(originalText);
    const printed = (await setup("--print-command")).stdout.trim();
    expect(printed).toMatch(/claude-usage|powershell\.exe/);
    expect(readFileSync(file, "utf8")).toBe(originalText);
    if (existsSync(bash) && process.platform === "win32") {
      await setup("--wrap");
      const installed = readFileSync(file, "utf8");
      const config = JSON.parse(installed);
      expect(config.statusLine.padding).toBe(3);
      expect(config.extra).toEqual(original.extra);
      expect(config.statusLine.command).toContain("tee -p");
      expect(config.statusLine.command).toContain("--port " + runtime.port);
      expect(await withInput(bash, ["-c", config.statusLine.command], JSON.stringify(status)))
        .toEqual({ stdout: JSON.stringify(status), stderr: "" });
      await setup();
      expect(readFileSync(file, "utf8")).toBe(installed);
      expect(readdirSync(profile).filter(name => name.endsWith(".bak"))).toHaveLength(1);
      await setup("--uninstall");
      expect(JSON.parse(readFileSync(file, "utf8"))).toEqual(original);
    }
    await setup("--uninstall");
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual(original);
    writeFileSync(file, JSON.stringify({ extra: original.extra }), "utf8");
    await setup();
    expect(JSON.parse(readFileSync(file, "utf8")).statusLine.command).toContain("# Maneki Claude Code usage v1");
    await setup("--uninstall");
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual({ extra: original.extra });
  } finally {
    await runtime.stop();
    rmSync(dir, { recursive: true, force: true });
  }
}, 15_000);

it.skipIf(process.platform !== "win32")("PowerShell 状态栏直接传递 UTF-8 输入且不等待宿主结束输入", async () => {
  const dir = mkdtempSync(join(tmpdir(), "maneki powershell usage-"));
  const runtime = await startRuntime({ configDir: join(dir, "runtime"), port: 0 });
  const profile = join(dir, "claude");
  const file = join(profile, "settings.json");
  const env = {
    ...process.env,
    CLAUDE_CONFIG_DIR: profile,
    CLAUDE_CODE_GIT_BASH_PATH: join(dir, "missing-bash.exe"),
    MANEKI_CONFIG_DIR: join(dir, "runtime"),
    MANEKI_RUNTIME_PORT: String(runtime.port),
  };
  const setup = (...args: string[]) => run(process.execPath, [cli, "setup-claude-usage", ...args], { env, timeout: 5_000, windowsHide: true });
  try {
    await setup();
    const settings = JSON.parse(readFileSync(file, "utf8"));
    const match = /^# Maneki Claude Code usage v1\npowershell\.exe -NoProfile -NonInteractive -EncodedCommand (\S+)$/
      .exec(settings.statusLine.command);
    expect(match).not.toBeNull();
    const args = ["-NoProfile", "-NonInteractive", "-EncodedCommand", match![1]!];
    expect(await withInput("powershell.exe", args, JSON.stringify(status))).toEqual({ stdout: "", stderr: "" });
    const response = await fetch(`http://127.0.0.1:${runtime.port}/v1/usage/claude-code`, {
      headers: { authorization: "Bearer " + runtime.rootToken },
    });
    expect(response.status).toBe(200);
    expect(await response.json()).toMatchObject({ status: "ready", snapshot: { windows } });
    expect(await withInput("powershell.exe", args, '{"rate_limits":', false)).toEqual({ stdout: "", stderr: "" });
    await setup("--uninstall");
    expect(JSON.parse(readFileSync(file, "utf8"))).toEqual({});
  } finally {
    await runtime.stop();
    rmSync(dir, { recursive: true, force: true });
  }
}, 10_000);
