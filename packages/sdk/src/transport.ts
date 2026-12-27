import type { WeatherPlace } from "@maneki-pet/core";
import { createHash, createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { closeSync, constants, fstatSync, openSync, readSync, realpathSync } from "node:fs";
import { Agent, request, type IncomingHttpHeaders, type IncomingMessage } from "node:http";
import type { Socket } from "node:net";
import { basename } from "node:path";

type LocalMethod = "GET" | "POST" | "PUT" | "DELETE";
const citySearch = "/v1/assistant/weather/search";

export class ManekiClientError extends Error {
  constructor(message: string, readonly status?: number) {
    super(message);
    this.name = "ManekiClientError";
  }
}

export interface ManekiClientOptions {
  /** 可选，缺省优先读取凭证文件内的 baseUrl，其次 http://127.0.0.1:18100。 */
  baseUrl?: string;
  /** 受信配对命令生成的客户端凭证 JSON 文件路径。 */
  tokenFile: string;
  /** 默认单次请求超时（毫秒）。 */
  timeoutMs?: number;
}

export interface PairedCredential {
  instanceId: string;
  clientId: string;
  token: string;
  name?: string;
  scopes: string[];
  baseUrl?: string;
}

export function readPairedCredential(path: string): PairedCredential {
  try {
    const file = realpathSync(path);
    if (basename(file).toLowerCase() === "root-token") throw new Error();
    const fd = openSync(file, constants.O_RDONLY | constants.O_NONBLOCK);
    try {
      const info = fstatSync(fd);
      if (!info.isFile() || info.size > 4096) throw new Error();
      const buffer = Buffer.alloc(info.size);
      const size = readSync(fd, buffer, 0, buffer.length, 0);
      if (size !== info.size) throw new Error();
      const value = JSON.parse(buffer.toString("utf8")) as Partial<PairedCredential>;
      if (
        typeof value !== "object" ||
        !value ||
        typeof value.instanceId !== "string" ||
        !/^rt-[A-Za-z0-9_-]{12}$/.test(value.instanceId) ||
        typeof value.clientId !== "string" ||
        !/^client-[0-9a-f]{12}$/.test(value.clientId) ||
        typeof value.token !== "string" ||
        !/^[A-Za-z0-9_-]{32,}$/.test(value.token)
      ) {
        throw new Error();
      }
      const scopes = Array.isArray(value.scopes) ? value.scopes.filter((s): s is string => typeof s === "string") : [];
      return {
        instanceId: value.instanceId,
        clientId: value.clientId,
        token: value.token,
        ...(typeof value.name === "string" ? { name: value.name } : {}),
        scopes,
        ...(typeof value.baseUrl === "string" ? { baseUrl: value.baseUrl } : {}),
      };
    } finally {
      closeSync(fd);
    }
  } catch {
    throw new ManekiClientError("需要可读的已配对 Maneki 客户端凭证文件");
  }
}

async function readJson(response: IncomingMessage, maxBytes: number): Promise<unknown> {
  const chunks: Buffer[] = [];
  let size = 0;
  for await (const chunk of response) {
    size += chunk.length;
    if (size > maxBytes) throw new ManekiClientError("Runtime 响应过大");
    chunks.push(chunk);
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(Buffer.concat(chunks).toString("utf8"));
  } catch {
    throw new ManekiClientError("Runtime 响应格式无效");
  }
  return parsed;
}

function record(value: unknown): Record<string, unknown> {
  if (typeof value === "object" && value !== null && !Array.isArray(value)) {
    return value as Record<string, unknown>;
  }
  throw new ManekiClientError("Runtime 响应格式无效");
}

function cityList(value: unknown): WeatherPlace[] {
  if (!Array.isArray(value) || value.length > 5) throw new ManekiClientError("Runtime 响应格式无效");
  return value.map(row => {
    const { id, name, region, country } = record(row);
    if (typeof id !== "number" || !Number.isSafeInteger(id) || id <= 0 ||
        typeof name !== "string" || typeof region !== "string" || typeof country !== "string" ||
        [name, region, country].some(text => text.length > 64 || /[\p{Cc}\p{Cf}]/u.test(text))) {
      throw new ManekiClientError("Runtime 响应格式无效");
    }
    return { id, name, region, country };
  });
}

function sendOnAgent(
  port: number,
  agent: Agent,
  signal: AbortSignal,
  method: LocalMethod,
  path: string,
  headers: Record<string, string>,
  operation?: { socket: Socket; token: string; payload?: string },
): Promise<{ response: IncomingMessage; socket: Socket }> {
  return new Promise((resolve, reject) => {
    const req = request(
      { hostname: "127.0.0.1", port, method, path, headers, agent, signal },
      (response) => resolve({ response, socket: response.socket }),
    );
    req.once("error", reject);
    req.once("socket", (assigned) => {
      if (operation) {
        if (assigned !== operation.socket || assigned.destroyed) {
          req.destroy(new ManekiClientError("无法在同一连接上验证 Runtime 身份"));
          return;
        }
        req.setHeader("authorization", `Bearer ${operation.token}`);
      }
      req.end(operation?.payload);
    });
  });
}

// 需要向后兼容的上报可在同连接的身份校验完成后再确定可选字段。
type TransportPayload = object | ((headers: Readonly<IncomingHttpHeaders>) => object);
type ExchangeOptions = { signal?: AbortSignal; maxBytes?: number; expectedStatuses?: number[] };

export interface TransportExchange {
  (method: "POST", path: typeof citySearch, payload?: TransportPayload, options?: ExchangeOptions): Promise<WeatherPlace[]>;
  (
    method: LocalMethod,
    path: string,
    payload?: TransportPayload,
    options?: ExchangeOptions,
  ): Promise<Record<string, unknown>>;
  credential(): PairedCredential;
}

/** 统一同 socket 身份校验传输层：校验通过后仅在当前 socket 发送 Bearer Token。 */
export function createTransport(options: ManekiClientOptions): TransportExchange {
  const defaultTimeoutMs = options.timeoutMs ?? 3_000;

  const resolvePort = (cred: PairedCredential): number => {
    const url = options.baseUrl ?? cred.baseUrl ?? "http://127.0.0.1:18100";
    const portText = /^http:\/\/127\.0\.0\.1:([1-9]\d{0,4})\/?$/.exec(url)?.[1];
    if (!portText || Number(portText) > 65535) {
      throw new ManekiClientError("Runtime 地址必须为 http://127.0.0.1:<port>");
    }
    return Number(portText);
  };

  function exchange(method: "POST", path: typeof citySearch, payload?: TransportPayload, opts?: ExchangeOptions): Promise<WeatherPlace[]>;
  function exchange(method: LocalMethod, path: string, payload?: TransportPayload, opts?: ExchangeOptions): Promise<Record<string, unknown>>;
  async function exchange(
    method: LocalMethod,
    path: string,
    payload?: TransportPayload,
    callOptions?: ExchangeOptions,
  ): Promise<Record<string, unknown> | WeatherPlace[]> {
    const cred = readPairedCredential(options.tokenFile);
    const port = resolvePort(cred);
    const signal = callOptions?.signal
      ? AbortSignal.any([callOptions.signal, AbortSignal.timeout(defaultTimeoutMs)])
      : AbortSignal.timeout(defaultTimeoutMs);
    const agent = new Agent({ keepAlive: true, maxSockets: 1, maxFreeSockets: 1 });
    try {
      const challenge = randomBytes(32).toString("base64url");
      const healthRes = await sendOnAgent(port, agent, signal, "GET", "/v1/health", {
        "x-maneki-client-id": cred.clientId,
        "x-maneki-challenge": challenge,
      });
      if (healthRes.response.statusCode !== 200) {
        healthRes.response.destroy();
        throw new ManekiClientError(`Runtime 健康检查失败 (HTTP ${healthRes.response.statusCode})`, healthRes.response.statusCode);
      }
      const health = record(await readJson(healthRes.response, 4096));
      const tokenHash = createHash("sha256").update(cred.token, "utf8").digest("hex");
      const expected = createHmac("sha256", Buffer.from(tokenHash, "hex"))
        .update(JSON.stringify(["maneki-client-proof-v2", cred.clientId, challenge, cred.instanceId, port]))
        .digest("hex");
      const proof = health.clientProof;
      if (
        health.status !== "ok" ||
        health.protocolVersion !== 2 ||
        health.instanceId !== cred.instanceId ||
        typeof proof !== "string" ||
        !/^[0-9a-f]{64}$/.test(proof) ||
        !timingSafeEqual(Buffer.from(proof, "hex"), Buffer.from(expected, "hex"))
      ) {
        throw new ManekiClientError("无法验证 Runtime 身份或客户端凭证已失效");
      }

      const requestBody = typeof payload === "function" ? payload(healthRes.response.headers) : payload;
      const bodyText = requestBody === undefined ? undefined : JSON.stringify(requestBody);
      const headers: Record<string, string> =
        bodyText === undefined
          ? {}
          : { "content-type": "application/json", "content-length": String(Buffer.byteLength(bodyText)) };
      const opRes = await sendOnAgent(port, agent, signal, method, path, headers, {
        socket: healthRes.socket,
        token: cred.token,
        ...(bodyText !== undefined ? { payload: bodyText } : {}),
      });
      const expectedStatuses = callOptions?.expectedStatuses ?? (method === "GET" ? [200] : [200, 202]);
      const body = await readJson(opRes.response, callOptions?.maxBytes ?? 640 * 1024);
      if (!expectedStatuses.includes(opRes.response.statusCode ?? 0)) {
        const { error } = record(body);
        const code = typeof error === "string" ? error : `HTTP ${opRes.response.statusCode}`;
        throw new ManekiClientError(`Runtime 拒绝请求 (${code})`, opRes.response.statusCode);
      }
      return method === "POST" && path === citySearch ? cityList(body) : record(body);
    } catch (error) {
      if (error instanceof ManekiClientError) throw error;
      throw new ManekiClientError(signal.aborted ? "请求 Runtime 超时或已取消" : "无法连接本机 Maneki Runtime");
    } finally {
      agent.destroy();
    }
  }
  return Object.assign(exchange, {credential: () => readPairedCredential(options.tokenFile)});
}
