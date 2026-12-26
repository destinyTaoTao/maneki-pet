import { existsSync, mkdirSync, readFileSync, renameSync, unlinkSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { DesktopCredentialError, openAdminSession } from "./admin-session.js";
import { InstanceLock } from "./lifecycle.js";

export { DesktopCredentialError } from "./admin-session.js";

export interface SavedClientCredential {
  instanceId: string;
  clientId: string;
  name: string;
  scopes: string[];
  token: string;
  baseUrl: string;
}

/** 仅供 native 管理入口；固定回环地址，不启动 Runtime 或打开数据库。 */
export async function desktopCredential(configDir: string, port: number): Promise<{ token: string }> {
  return clientCredential(configDir, port, "desktop-client", "desktop-shell", "express,notify,settings", true);
}

export async function clientCredential(
  configDir: string,
  port: number,
  fileId: string,
  name: string,
  scopes: string,
  allowPair: boolean,
  options?: { uniqueName?: boolean },
): Promise<SavedClientCredential> {
  const session = await openAdminSession(configDir, port);
  const lock = new InstanceLock(join(configDir, `${fileId.replaceAll("/", "-")}.lock`));
  try {
    lock.acquire();
  } catch {
    throw new DesktopCredentialError("pairing_busy");
  }
  const path = join(configDir, `${fileId}.json`);
  const pending = `${path}.pending`;
  const baseUrl = `http://127.0.0.1:${port}`;
  try {
    mkdirSync(dirname(path), { recursive: true });
    if (existsSync(path)) {
      let saved: unknown;
      try {
        saved = JSON.parse(readFileSync(path, "utf8"));
      } catch {
        throw new DesktopCredentialError("invalid_config");
      }
      const record = saved as Partial<SavedClientCredential>;
      if (
        typeof record !== "object" ||
        record === null ||
        record.instanceId !== session.instanceId ||
        typeof record.token !== "string" ||
        typeof record.clientId !== "string" ||
        !/^client-[0-9a-f]{12}$/.test(record.clientId)
      ) {
        throw new DesktopCredentialError("invalid_config");
      }
      const probe = await session.request("/v1/identity", undefined, record.token);
      if (probe.status !== 200 || probe.body.clientId !== record.clientId) {
        throw new DesktopCredentialError("credential_rejected");
      }
      const verifiedScopes = Array.isArray(probe.body.scopes)
        ? (probe.body.scopes as string[])
        : scopes.split(",").map((s) => s.trim()).filter(Boolean);
      return {
        instanceId: session.instanceId,
        clientId: record.clientId,
        name: typeof probe.body.name === "string" ? probe.body.name : name,
        scopes: verifiedScopes,
        token: record.token,
        baseUrl,
      };
    }
    if (!allowPair) throw new DesktopCredentialError("pairing_required");
    const pair = await session.request("/v1/pair", { name, scopes, ...(options?.uniqueName ? { uniqueName: true } : {}) });
    if (pair.status === 409 && pair.body.error === "client_name_conflict") {
      throw new DesktopCredentialError("client_name_conflict");
    }
    if (pair.status !== 200 || typeof pair.body?.token !== "string" || typeof pair.body?.clientId !== "string") {
      throw new DesktopCredentialError("pairing_failed");
    }
    const savedCredential: SavedClientCredential = {
      instanceId: session.instanceId,
      clientId: pair.body.clientId,
      name,
      scopes: Array.isArray(pair.body.scopes) ? (pair.body.scopes as string[]) : scopes.split(",").map((s) => s.trim()).filter(Boolean),
      token: pair.body.token,
      baseUrl,
    };
    writeFileSync(pending, JSON.stringify(savedCredential, null, 2), { mode: 0o600 });
    renameSync(pending, path);
    return savedCredential;
  } finally {
    try {
      // Windows 下中文目录里的单个文件用 unlink，绝不递归删除同名目录。
      if (existsSync(pending)) unlinkSync(pending);
    } catch {
      throw new DesktopCredentialError("invalid_config");
    } finally {
      lock.release();
    }
  }
}

export async function revokeNamedClient(configDir: string, port: number, nameOrId: string): Promise<{ revoked: string; name: string }> {
  const session = await openAdminSession(configDir, port);
  const body = /^client-[0-9a-f]{12}$/.test(nameOrId) ? { clientId: nameOrId } : { name: nameOrId };
  const reply = await session.request("/v1/clients/revoke", body);
  if (reply.status !== 200 || typeof reply.body.revoked !== "string") {
    throw new DesktopCredentialError("revoke_failed");
  }
  return {
    revoked: reply.body.revoked,
    name: typeof reply.body.name === "string" ? reply.body.name : nameOrId,
  };
}
