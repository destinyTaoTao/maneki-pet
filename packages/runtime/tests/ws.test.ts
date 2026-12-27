import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { request } from "node:http";
import { connect as connectTcp } from "node:net";

import { afterEach, describe, expect, it } from "vitest";

import type { StartedRuntime } from "../src/index.js";
import { startFetchCompatibleRuntime } from "./fetch-compatible-runtime.js";

const runtimes: StartedRuntime[] = [];
const tempDirs: string[] = [];

async function makeRuntime(originAllowlist: string[] = []): Promise<{ runtime: StartedRuntime; clientToken: string; clientId: string }> {
  const dir = mkdtempSync(join(tmpdir(), "maneki-rt-ws-"));
  tempDirs.push(dir);
  const runtime = await startFetchCompatibleRuntime({ configDir: dir, originAllowlist, log: () => undefined, wsAuthTimeoutMs: 400 });
  runtimes.push(runtime);
  const pairResponse = await fetch(`http://127.0.0.1:${runtime.port}/v1/pair`, {
    method: "POST",
    headers: { authorization: `Bearer ${runtime.rootToken}`, "content-type": "application/json" },
    body: JSON.stringify({ name: "shell", scopes: "express" }),
  });
  const pair = (await pairResponse.json()) as { token: string; clientId: string };
  return { runtime, clientToken: pair.token, clientId: pair.clientId };
}

async function issueTicket(base: string, token: string): Promise<string> {
  const response = await fetch(`${base}/v1/ws-ticket`, {
    method: "POST",
    headers: { authorization: `Bearer ${token}` },
  });
  const body = (await response.json()) as { ticket: string };
  return body.ticket;
}

interface ClientEvents {
  messages: Array<Record<string, unknown>>;
  closeCode: number | null;
  closed: Promise<number>;
}

function connect(url: string, firstMessage?: string): ClientEvents {
  const ws = new WebSocket(url);
  const messages: Array<Record<string, unknown>> = [];
  let closeCode: number | null = null;
  let resolveClosed: (code: number) => void = () => undefined;
  const closed = new Promise<number>((resolve) => {
    resolveClosed = resolve;
  });
  ws.addEventListener("open", () => {
    if (firstMessage !== undefined) {
      ws.send(firstMessage);
    }
  });
  ws.addEventListener("message", (event) => {
    messages.push(JSON.parse(event.data as string) as Record<string, unknown>);
  });
  ws.addEventListener("close", (event) => {
    closeCode = event.code;
    resolveClosed(event.code);
  });
  return { messages, closeCode, closed, socket: ws } as ClientEvents & { socket: WebSocket };
}

function socketOf(client: ClientEvents): WebSocket {
  return (client as ClientEvents & { socket: WebSocket }).socket;
}

afterEach(async () => {
  for (const runtime of runtimes.splice(0)) {
    await runtime.stop();
  }
  for (const dir of tempDirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

describe("WS 一次性票据鉴权", () => {
  it("个人提醒仅发给 assistant 权限，表达事件也不会混入个人专用通道", async () => {
    const { runtime, clientToken } = await makeRuntime();
    const base = `http://127.0.0.1:${runtime.port}`;
    const pair = await fetch(`${base}/v1/pair`, {
      method: "POST",
      headers: { authorization: `Bearer ${runtime.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify({ name: "personal", scopes: "assistant" }),
    });
    expect(pair.status).toBe(200);
    const personalToken = (await pair.json() as { token: string }).token;
    const open = async (token: string) => {
      const ticket = await issueTicket(base, token);
      return connect(`ws://127.0.0.1:${runtime.port}/v1/events`, JSON.stringify({ type: "auth", ticket }));
    };
    const [observer, personal] = await Promise.all([open(clientToken), open(personalToken)]);
    try {
      await expect.poll(() => [observer, personal].every(client => client.messages.some(m => m.type === "ready"))).toBe(true);
      runtime.feed.publish("assistant.reminder", { body: "private reminder" });
      runtime.feed.publish("expression.say", { text: "public expression" });
      const received = (client: ClientEvents, kind: string) =>
        client.messages.some(m => (m.event as { kind?: string })?.kind === kind);
      await expect.poll(() => received(personal, "assistant.reminder") && received(observer, "expression.say")).toBe(true);
      expect(received(observer, "assistant.reminder")).toBe(false);
      expect(received(personal, "expression.say")).toBe(false);
      expect(JSON.stringify(observer.messages)).not.toContain("private reminder");
      expect(JSON.stringify(personal.messages)).not.toContain("public expression");
    } finally {
      socketOf(observer).close();
      socketOf(personal).close();
    }
    // 包含首次建库、两次配对及两条真实 WS 连接。握手和事件轮询仍各自受原有超时限制。
  }, 15_000);
  it("等待和撤回使用相同桌面权限，已发出的等待在勿扰期间也能撤回", async () => {
    const { runtime, clientToken, clientId } = await makeRuntime();
    const base = `http://127.0.0.1:${runtime.port}`;
    const url = `ws://127.0.0.1:${runtime.port}/v1/events`;
    const post = (path: string, body: object) => fetch(base + path, {
      method: "POST", headers: { authorization: `Bearer ${runtime.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    const pair = await post("/v1/pair", { name: "legacy-shell", scopes: "express,notify,settings" });
    expect(pair.status).toBe(200);
    const shell = (await pair.json() as { token: string }).token;
    const clients = await Promise.all([runtime.rootToken, shell, clientToken].map(async (token) =>
      connect(url, JSON.stringify({ type: "auth", ticket: await issueTicket(base, token) }))));
    try {
      await expect.poll(() => clients.every(client => client.messages.some(m => m.type === "ready"))).toBe(true);
      runtime.observations.reportEvent(clientId, { host: "codex", sessionId: "local", projectName: "demo", phase: "waiting_input" });
      const selectionId = runtime.observations.snapshot()[0]?.sessions[0]?.selectionId;
      expect(selectionId).toBeTruthy();
      expect((await post("/v1/dnd", { enabled: true })).status).toBe(200);
      runtime.observations.acknowledge({ clientId, sourceId: "hook-codex", host: "codex", sessionId: "local", sequence: 1,
        selectionId });
      runtime.feed.publish("expression.say", { text: "end" });
      const kinds = (client: ClientEvents) => client.messages.map(m => (m.event as { kind?: string })?.kind);
      await expect.poll(() => clients.every(c => kinds(c).includes("expression.say"))).toBe(true);
      expect(clients.map(c => kinds(c).filter(kind => kind?.startsWith("observations.")))).toEqual([
        ["observations.waiting", "observations.waiting_cleared"],
        ["observations.waiting", "observations.waiting_cleared"], [],
      ]);
      for (const client of clients.slice(0, 2)) {
        const notice = client.messages.find(m => (m.event as { kind?: string })?.kind === "observations.waiting");
        const cleared = client.messages.find(m => (m.event as { kind?: string })?.kind === "observations.waiting_cleared");
        const identity = { clientId, sourceId: "hook-codex", host: "codex", sessionId: "local" };
        expect(notice?.event).toMatchObject({ payload: { ...identity, selectionId } });
        expect(cleared?.event).toMatchObject({ payload: identity });
      }
    } finally {
      for (const client of clients) socketOf(client).close();
    }
    // 加上建库、配对、三张票据和勿扰写入的时间。握手和两次事件轮询仍使用原截止时间。
  }, 15_000);

  it("先发布回到空闲再发布完成标记，等待、勿扰和冷却期不庆祝，外部消息不能伪造标记", async () => {
    const { runtime, clientId } = await makeRuntime();
    const post = (path: string, body: object) => fetch(`http://127.0.0.1:${runtime.port}${path}`, {
      method: "POST", headers: { authorization: `Bearer ${runtime.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify(body),
    });
    const events: Record<string, unknown>[] = [];
    const stop = runtime.feed.subscribe(({ kind, payload }) => {
      if (kind === "expression.state" || kind === "expression.say") events.push(payload);
    });
    const report = (sessionId: string, phase: string) => runtime.observations.reportEvent(clientId, {
      host: "codex", projectName: "demo", sessionId, phase,
    });
    report("a", "waiting_input");
    report("b", "completed");
    expect(events).toEqual([{ state: "waiting_input" }]);
    expect((await post("/v1/dnd", { enabled: true })).status).toBe(200);
    report("a", "completed");
    expect(events).toEqual([{ state: "waiting_input" }, { state: "idle" }]);
    expect((await post("/v1/dnd", { enabled: false })).status).toBe(200);
    events.length = 0;
    report("c", "working");
    report("c", "completed");
    report("d", "completed");
    expect(events).toEqual([
      { state: "working" }, { state: "idle" },
      { text: "Codex 这轮完成啦。", ttlMs: 4000, reason: "session_completed" },
    ]);
    expect((await post("/v1/expressions/say", { text: "Codex 这轮完成啦。", reason: "session_completed" })).status).toBe(400);
    expect((await post("/v1/expressions/say", { text: "Codex 这轮完成啦。" })).status).toBe(202);
    expect(events).toHaveLength(4);
    expect(events.at(-1)).not.toHaveProperty("reason");
    stop();
  });

  it("dsh 同批结果优先反馈失败，丢弃正文，初始快照、重复心跳和冷却中的完成不再打扰", async () => {
    const { runtime, clientId } = await makeRuntime();
    const notices: Record<string, unknown>[] = [];
    const stop = runtime.feed.subscribe(({ kind, payload }) => {
      if (kind === "expression.say") notices.push(payload);
    });
    const sourceId = "00000000-0000-4000-8000-000000000123";
    const report = (reportSequence: number, phases: string[]) => runtime.observations.report(clientId, {
      sourceId, connected: true, truncated: false, profileId: "desktop", reportSequence,
      sessions: phases.map((phase, index) => ({
        sessionId: "session-" + index, phase, sequence: reportSequence,
        projectName: "private-project", observedAt: Date.now(),
      })),
    });
    report(1, ["working", "working", "working", "failed", "thinking"]);
    expect(notices).toEqual([]);
    report(2, ["completed", "failed", "failed", "failed", "thinking"]);
    report(3, ["completed", "failed", "failed", "failed", "thinking"]);
    report(4, ["completed", "failed", "failed", "failed", "completed"]);
    expect(notices).toEqual([{ text: "dsh 有 2 个会话出错了。", ttlMs: 4000, reason: "session_failed" }]);
    stop();
  });

  it("票据精确绑定签发 Origin，即使两个来源都在白名单也不能互换", async () => {
    const origin = "http://tauri.localhost";
    const otherOrigin = "http://localhost:5173";
    const { runtime, clientToken } = await makeRuntime([origin, otherOrigin]);
    for (const [issuedOrigin, connectedOrigin, expectedOpcode] of [[origin, otherOrigin, 8], [origin, undefined, 8], [undefined, origin, 8], [origin, origin, 1]] as const) {
      const response = await fetch(`http://127.0.0.1:${runtime.port}/v1/ws-ticket`, {
        method: "POST", headers: { authorization: `Bearer ${clientToken}`, ...(issuedOrigin ? { origin: issuedOrigin } : {}) },
      });
      const { ticket } = await response.json() as { ticket: string };
      const socket = connectTcp(runtime.port, "127.0.0.1");
      socket.on("error", () => undefined);
      try {
        await new Promise<void>((resolve) => socket.once("connect", resolve));
        socket.write(`GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1:${runtime.port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n${connectedOrigin ? `Origin: ${connectedOrigin}\r\n` : ""}\r\n`);
        await new Promise<void>((resolve) => socket.once("data", () => resolve()));
        const auth = Buffer.from(JSON.stringify({ type: "auth", ticket }));
        const reply = new Promise<Buffer>((resolve) => socket.once("data", resolve));
        socket.write(Buffer.concat([Buffer.from([0x81, 0x80 | auth.length]), Buffer.alloc(4), auth]));
        expect((await reply)[0]! & 15).toBe(expectedOpcode);
      } finally { socket.destroy(); }
    }
  });
  it("撤销同时关闭该客户端连接并作废未用票据，另一客户端继续收到状态", async () => {
    const { runtime, clientToken, clientId } = await makeRuntime();
    const base = `http://127.0.0.1:${runtime.port}`;
    const secondPair = await fetch(`${base}/v1/pair`, {
      method: "POST", headers: { authorization: `Bearer ${runtime.rootToken}`, "content-type": "application/json" },
      body: JSON.stringify({ name: "other", scopes: "express" }),
    });
    const other = await secondPair.json() as { token: string };
    const unused = await issueTicket(base, clientToken);
    const first = connect(`ws://127.0.0.1:${runtime.port}/v1/events`, JSON.stringify({ type: "auth", ticket: await issueTicket(base, clientToken) }));
    const second = connect(`ws://127.0.0.1:${runtime.port}/v1/events`, JSON.stringify({ type: "auth", ticket: await issueTicket(base, other.token) }));
    await Promise.all([clientWaitReady(first), clientWaitReady(second)]);
    expect((await fetch(`${base}/v1/clients/${clientId}/revoke`, { method: "POST", headers: { authorization: `Bearer ${runtime.rootToken}` } })).status).toBe(200);
    runtime.feed.publish("revocation.test", {});
    expect(await Promise.race([first.closed, delay(2000)])).toBe(4001);
    expect(first.messages.some((m) => (m.event as { kind?: string })?.kind === "revocation.test")).toBe(false);
    const replay = connect(`ws://127.0.0.1:${runtime.port}/v1/events`, JSON.stringify({ type: "auth", ticket: unused }));
    expect(await Promise.race([replay.closed, delay(2000)])).toBe(4001);
    await expect.poll(() => second.messages.some((m) => (m.event as { kind?: string })?.kind === "revocation.test")).toBe(true);
    expect((await fetch(`${base}/v1/expressions/state`, { headers: { authorization: `Bearer ${clientToken}` } })).status).toBe(401);
    socketOf(second).close();
  });
  it("发送缓冲超限时断开慢客户端，服务保持健康", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-rt-ws-slow-"));
    tempDirs.push(dir);
    const logs: string[] = [];
    const runtime = await startFetchCompatibleRuntime({ configDir: dir, log: (line) => logs.push(line) });
    runtimes.push(runtime);
    const base = `http://127.0.0.1:${runtime.port}`;
    const pairResponse = await fetch(`${base}/v1/pair`, { method: "POST", headers: { authorization: `Bearer ${runtime.rootToken}`, "content-type": "application/json" }, body: JSON.stringify({ name: "slow", scopes: "express" }) });
    const { token } = await pairResponse.json() as { token: string };
    const ticket = await issueTicket(base, token);
    const socket = connectTcp(runtime.port, "127.0.0.1");
    socket.on("error", () => undefined);
    try {
      await new Promise<void>((resolve) => socket.once("connect", resolve));
      socket.write(`GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1:${runtime.port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n`);
      await new Promise<void>((resolve) => socket.once("data", () => resolve()));
      const auth = Buffer.from(JSON.stringify({ type: "auth", ticket }));
      socket.write(Buffer.concat([Buffer.from([0x81, 0x80 | auth.length]), Buffer.alloc(4), auth]));
      await new Promise<void>((resolve) => socket.once("data", () => resolve()));
      socket.pause();
      for (let i = 0; i < 500; i++) runtime.feed.publish("load", { value: "x".repeat(16384) });
      expect(logs).toContain("ws send buffer limit reached");
      expect((await fetch(`${base}/v1/health`)).status).toBe(200);
    } finally { socket.destroy(); }
  });
  it("畸形帧和随后洪泛只关闭当前连接", async () => {
    const { runtime } = await makeRuntime();
    const socket = connectTcp(runtime.port, "127.0.0.1");
    socket.on("error", () => undefined);
    try {
      await new Promise<void>((resolve) => socket.once("connect", resolve));
      socket.write(`GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1:${runtime.port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n`);
      await new Promise<void>((resolve) => socket.once("data", () => resolve()));
      const closed = new Promise<void>((resolve) => socket.once("close", () => resolve()));
      socket.write(Buffer.concat([Buffer.from([0x81, 0]), Buffer.alloc(256 * 1024)]));
      await Promise.race([closed, new Promise<void>((_, reject) => setTimeout(() => reject(new Error("socket not closed")), 2000))]);
      expect((await fetch(`http://127.0.0.1:${runtime.port}/v1/health`)).status).toBe(200);
    } finally { socket.destroy(); }
  });
  it("单次写入合并多个合法大帧时连接仍可接收广播", async () => {
    const { runtime, clientToken } = await makeRuntime();
    const ticket = await issueTicket(`http://127.0.0.1:${runtime.port}`, clientToken);
    const socket = connectTcp(runtime.port, "127.0.0.1");
    let received = Buffer.alloc(0);
    socket.on("data", (chunk: Buffer) => { received = Buffer.concat([received, chunk]); });
    const waitFor = async (predicate: () => boolean): Promise<void> => {
      const deadline = Date.now() + 2000;
      while (!predicate() && Date.now() < deadline) await new Promise((resolve) => setTimeout(resolve, 10));
      expect(predicate()).toBe(true);
    };
    const frame = (text: string): Buffer => {
      const payload = Buffer.from(text);
      const header = payload.length < 126 ? Buffer.from([0x81, 0x80 | payload.length]) : Buffer.from([0x81, 0xfe, payload.length >> 8, payload.length & 255]);
      return Buffer.concat([header, Buffer.alloc(4), payload]);
    };
    try {
      await new Promise<void>((resolve) => socket.once("connect", resolve));
      socket.write(`GET /v1/events HTTP/1.1\r\nHost: 127.0.0.1:${runtime.port}\r\nConnection: Upgrade\r\nUpgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\r\n`);
      await waitFor(() => received.includes(Buffer.from("101 Switching Protocols")));
      socket.write(frame(JSON.stringify({ type: "auth", ticket })));
      await waitFor(() => received.includes(Buffer.from('"ready"')));
      socket.write(Buffer.concat([frame("a".repeat(60000)), frame("b".repeat(10000))]));
      await new Promise((resolve) => setTimeout(resolve, 100));
      runtime.feed.publish("coalesced.test", {});
      await waitFor(() => received.includes(Buffer.from("coalesced.test")));
    } finally { socket.destroy(); }
  });
  it("拒绝错误 Host 和 Origin 的升级请求", async () => {
    const { runtime } = await makeRuntime();
    for (const headers of [{ host: "evil.example" }, { origin: "https://evil.example" }]) {
      const status = await new Promise<number>((resolve, reject) => {
        const req = request({ host: "127.0.0.1", port: runtime.port, path: "/v1/events", headers: { connection: "Upgrade", upgrade: "websocket", "sec-websocket-version": "13", "sec-websocket-key": "dGhlIHNhbXBsZSBub25jZQ==", ...headers } });
        req.on("response", (res) => { res.resume(); resolve(res.statusCode ?? 0); });
        req.on("upgrade", (_res, socket) => { socket.destroy(); resolve(101); });
        req.on("error", reject);
        req.end();
      });
      expect(status).toBe(403);
    }
  });

  it("拒绝超额首帧且服务保持健康", async () => {
    const { runtime } = await makeRuntime();
    const client = connect(`ws://127.0.0.1:${runtime.port}/v1/events`, "x".repeat(65537));
    expect(await Promise.race([client.closed, delay(2000)])).not.toBe(-1);
    expect((await fetch(`http://127.0.0.1:${runtime.port}/v1/health`)).status).toBe(200);
  });

  it("非对象及损坏的认证消息只关闭当前连接", async () => {
    const { runtime } = await makeRuntime();
    for (const message of ["null", "[]", "42", '"text"', "{"]) {
      const client = connect(`ws://127.0.0.1:${runtime.port}/v1/events`, message);
      expect(await Promise.race([client.closed, delay(2000)])).toBe(4001);
    }
    expect((await fetch(`http://127.0.0.1:${runtime.port}/v1/health`)).status).toBe(200);
  });

  it("未认证连接计入连接上限，释放后可再次连接", async () => {
    const dir = mkdtempSync(join(tmpdir(), "maneki-rt-ws-limit-"));
    tempDirs.push(dir);
    const runtime = await startFetchCompatibleRuntime({ configDir: dir, log: () => undefined, wsAuthTimeoutMs: 10000 });
    runtimes.push(runtime);
    const clients: WebSocket[] = [];
    try {
      for (let i = 0; i < 64; i++) {
        const ws = new WebSocket(`ws://127.0.0.1:${runtime.port}/v1/events`);
        clients.push(ws);
        await new Promise<void>((resolve, reject) => { ws.onopen = () => resolve(); ws.onerror = () => reject(new Error("connection rejected early")); });
      }
      const status = await new Promise<number>((resolve, reject) => {
        const req = request({ host: "127.0.0.1", port: runtime.port, path: "/v1/events", headers: { connection: "Upgrade", upgrade: "websocket", "sec-websocket-version": "13", "sec-websocket-key": "dGhlIHNhbXBsZSBub25jZQ==" } });
        req.on("response", (res) => { res.resume(); resolve(res.statusCode ?? 0); });
        req.on("upgrade", (_res, socket) => { socket.destroy(); resolve(101); });
        req.on("error", reject);
        req.end();
      });
      expect(status).toBe(503);
      const first = clients[0]!;
      await new Promise<void>((resolve) => { first.onclose = () => resolve(); first.close(); });
      const replacement = new WebSocket(`ws://127.0.0.1:${runtime.port}/v1/events`);
      clients.push(replacement);
      await new Promise<void>((resolve, reject) => { replacement.onopen = () => resolve(); replacement.onerror = () => reject(new Error("replacement rejected")); });
    } finally {
      for (const client of clients) client.close();
    }
  }, 20000);
  it("有效票据认证后收到 ready，并收到订阅的事件广播", async () => {
    const { runtime, clientToken } = await makeRuntime();
    const base = `http://127.0.0.1:${runtime.port}`;
    const ticket = await issueTicket(base, clientToken);
    const client = connect(`ws://127.0.0.1:${runtime.port}/v1/events`, JSON.stringify({ type: "auth", ticket }));
    await expect(
      Promise.race([
        new Promise<void>((resolve, reject) => {
          const timer = setInterval(() => {
            if (client.messages.some((message) => message.type === "ready")) {
              clearInterval(timer);
              resolve();
            }
          }, 20);
          setTimeout(() => reject(new Error("no ready message")), 2_000);
        }),
      ]),
    ).resolves.toBeUndefined();

    runtime.feed.publish("test.broadcast", { hello: 1 });
    await expect(
      new Promise<void>((resolve, reject) => {
        const timer = setInterval(() => {
          const event = client.messages.find((message) => message.type === "event") as
            | { event?: { kind?: string } }
            | undefined;
          if (event?.event?.kind === "test.broadcast") {
            clearInterval(timer);
            resolve();
          }
        }, 20);
        setTimeout(() => reject(new Error("no broadcast received")), 2_000);
      }),
    ).resolves.toBeUndefined();
    socketOf(client).close();
  });

  it("同一票据重放被拒绝关闭（4001）", async () => {
    const { runtime, clientToken } = await makeRuntime();
    const base = `http://127.0.0.1:${runtime.port}`;
    const ticket = await issueTicket(base, clientToken);

    const first = connect(`ws://127.0.0.1:${runtime.port}/v1/events`, JSON.stringify({ type: "auth", ticket }));
    await clientWaitReady(first);
    const second = connect(`ws://127.0.0.1:${runtime.port}/v1/events`, JSON.stringify({ type: "auth", ticket }));
    const code = await Promise.race([second.closed, delay(2_000).then(() => -1)]);
    expect(code).toBe(4001);
    socketOf(first).close();
  });

  it("超时未认证被关闭（4001）", async () => {
    const { runtime } = await makeRuntime();
    const client = connect(`ws://127.0.0.1:${runtime.port}/v1/events`);
    const code = await Promise.race([client.closed, delay(2_000).then(() => -1)]);
    expect(code).toBe(4001);
  });

  it("无效票据认证被拒绝（4001）", async () => {
    const { runtime } = await makeRuntime();
    const client = connect(`ws://127.0.0.1:${runtime.port}/v1/events`, JSON.stringify({ type: "auth", ticket: "bogus" }));
    const code = await Promise.race([client.closed, delay(2_000).then(() => -1)]);
    expect(code).toBe(4001);
  });
});

function delay(ms: number): Promise<number> {
  return new Promise((resolve) => setTimeout(() => resolve(-1), ms));
}

function clientWaitReady(client: ClientEvents): Promise<void> {
  return new Promise((resolve, reject) => {
    const timer = setInterval(() => {
      if (client.messages.some((message) => message.type === "ready")) {
        clearInterval(timer);
        resolve();
      }
    }, 20);
    setTimeout(() => {
      clearInterval(timer);
      reject(new Error("no ready message"));
    }, 2_000);
  });
}

it("same assistant credential has distinct server connections and private events reach only their target", async()=>{
 const {runtime}=await makeRuntime();const base=`http://127.0.0.1:${runtime.port}`;
 const pair=await fetch(base+"/v1/pair",{method:"POST",headers:{authorization:`Bearer ${runtime.rootToken}`,"content-type":"application/json"},body:JSON.stringify({name:"companion",scopes:"assistant"})});
 const identity=await pair.json() as {token:string;clientId:string};
 const open=async()=>connect(base.replace("http","ws")+"/v1/events",JSON.stringify({type:"auth",ticket:await issueTicket(base,identity.token)}));
 const a=await open(),b=await open();await expect.poll(()=>[a,b].every(c=>c.messages.some(m=>m.type==="ready"))).toBe(true);
 const readyA=a.messages.find(m=>m.type==="ready")!,readyB=b.messages.find(m=>m.type==="ready")!;
 expect(readyA.connectionId).toEqual(expect.any(String));expect(readyA.connectionId).not.toBe(readyB.connectionId);
 runtime.feed.publish("assistant.companion",{text:"targeted"},{clientId:identity.clientId,connectionId:String(readyA.connectionId)});
 runtime.feed.publish("assistant.changed",{revision:1});
 await expect.poll(()=>[a,b].every(c=>c.messages.some(m=>(m.event as {kind?:string})?.kind==="assistant.changed"))).toBe(true);
 expect(a.messages.filter(m=>(m.event as {kind?:string})?.kind==="assistant.companion")).toHaveLength(1);
 expect(b.messages.filter(m=>(m.event as {kind?:string})?.kind==="assistant.companion")).toHaveLength(0);
 expect(JSON.stringify(a.messages)).not.toContain(identity.clientId);
 socketOf(a).close();socketOf(b).close();
});
