import { copyFileSync } from "node:fs";
import { createRequire } from "node:module";
import type { DatabaseSync, StatementSync } from "node:sqlite";
import type { QuotaLedger } from "@maneki-pet/core";
import { AssistantStore, ASSISTANT_SCHEMA } from "./assistant-store.js";

export interface ClientRecord {
  clientId: string;
  name: string;
  tokenHash: string;
  scopes: string[];
  createdAt: string;
  revokedAt: string | null;
}

export class MigrationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "MigrationError";
  }
}

const KNOWN_SCHEMA_VERSION = 6;
const SELECT_CLIENT = "SELECT client_id, name, token_hash, scopes, created_at, revoked_at FROM clients";

/**
 * Runtime 单一 SQLite 拥有者：保持 v6 数据库兼容，迁移先备份，失败停止写入。
 */
export class RuntimeStore {
  private readonly db: DatabaseSync;
  // 只复用本连接的预编译语句。每次绑定参数后重新查询，撤销和勿扰立即可见。
  private readValue?: StatementSync;
  private readClientById?: StatementSync;
  private readClientByHash?: StatementSync;

  constructor(readonly dbPath: string) {
    // ESM 合包会提升静态内置模块导入，只有实际打开数据库的服务进程才需要 SQLite。
    const { DatabaseSync } = createRequire(import.meta.url)("node:sqlite") as typeof import("node:sqlite");
    this.db = new DatabaseSync(dbPath);
    this.db.exec("PRAGMA foreign_keys=ON");
    try {
      this.migrate();
    } catch (error) {
      // 关闭连接时 SQLite 会撤回尚未提交的事务。若引擎已自行回滚，保留原始失败原因。
      this.db.close();
      throw error;
    }
  }

  private migrate(): void {
    try {
      this.db.exec("CREATE TABLE IF NOT EXISTS schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL)");
      const row = this.db.prepare("SELECT MAX(version) AS v FROM schema_migrations").get() as { v: number | null } | undefined;
      const current = row?.v ?? 0;
      if (current > KNOWN_SCHEMA_VERSION) {
        throw new MigrationError(
          `database schema version ${current} is newer than supported ${KNOWN_SCHEMA_VERSION}; refusing to write`,
        );
      }
      if (current === KNOWN_SCHEMA_VERSION) {
        return;
      }
      if (this.dbPath !== ":memory:") {
        copyFileSync(this.dbPath, `${this.dbPath}.bak-${current}`);
      }
      // 整次初始化只提交一次，防止建表成功但版本记录失败后无法重试。
      this.db.exec("BEGIN IMMEDIATE");
      const record = this.db.prepare("INSERT INTO schema_migrations (version, applied_at) VALUES (?, ?)");
      if (current < 1) {
        this.db.exec(`
          CREATE TABLE clients (
            client_id TEXT PRIMARY KEY,
            name TEXT NOT NULL,
            token_hash TEXT NOT NULL UNIQUE,
            scopes TEXT NOT NULL,
            created_at TEXT NOT NULL,
            revoked_at TEXT
          );
          CREATE TABLE audit_events (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            occurred_at TEXT NOT NULL,
            kind TEXT NOT NULL,
            subject TEXT NOT NULL,
            detail TEXT NOT NULL
          );
          CREATE TABLE quota_usage (
            day_key TEXT PRIMARY KEY,
            tokens INTEGER NOT NULL
          );
          CREATE TABLE runtime_kv (
            key TEXT PRIMARY KEY,
            value TEXT NOT NULL
          );
        `);
        record.run(1, new Date().toISOString());
      }
      if (current < 2) {
        this.db.exec(`
          CREATE TABLE broker_tasks (
            broker_request_id TEXT PRIMARY KEY,
            client_request_id TEXT NOT NULL,
            prompt TEXT NOT NULL,
            workdir TEXT NOT NULL,
            status TEXT NOT NULL,
            session_id TEXT NOT NULL,
            created_at TEXT NOT NULL,
            updated_at TEXT NOT NULL
          );
        `);
        record.run(2, new Date().toISOString());
      }
      if (current < 3) {
        this.db.exec("ALTER TABLE broker_tasks ADD COLUMN client_id TEXT");
        record.run(3, new Date().toISOString());
      }
      if (current < 4) {
        this.db.exec(ASSISTANT_SCHEMA);
        record.run(4, new Date().toISOString());
      }
      if (current < 5) {
        this.db.exec("CREATE TABLE assistant_voice_requests(client_id TEXT NOT NULL,request_id TEXT NOT NULL,hash TEXT NOT NULL,epoch INTEGER NOT NULL,status TEXT NOT NULL,code TEXT,PRIMARY KEY(client_id,request_id))");
        record.run(5, new Date().toISOString());
      }
      if (current < 6) {
        this.db.exec("ALTER TABLE assistant_reminders ADD COLUMN seen_at INTEGER");
        record.run(6, new Date().toISOString());
      }
      this.db.exec("COMMIT");
    } catch (error) {
      if (error instanceof MigrationError) {
        throw error;
      }
      throw new MigrationError(`sqlite migration failed: ${describe(error)}`);
    }
  }

  assistantStore(): AssistantStore {
    return new AssistantStore(this.db, key => this.kvGet(key));
  }

  kvGet(key: string): string | null {
    this.readValue ??= this.db.prepare("SELECT value FROM runtime_kv WHERE key = ?");
    const row = this.readValue.get(key) as { value: string } | undefined;
    return row?.value ?? null;
  }

  kvSet(key: string, value: string): void {
    this.db
      .prepare("INSERT INTO runtime_kv (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value")
      .run(key, value);
  }

  // ---- clients ----

  createClient(client: Omit<ClientRecord, "revokedAt">): void {
    this.db
      .prepare("INSERT INTO clients (client_id, name, token_hash, scopes, created_at, revoked_at) VALUES (?, ?, ?, ?, ?, NULL)")
      .run(client.clientId, client.name, client.tokenHash, JSON.stringify(client.scopes), client.createdAt);
  }

  findClientByTokenHash(tokenHash: string): ClientRecord | null {
    this.readClientByHash ??= this.db.prepare(`${SELECT_CLIENT} WHERE token_hash = ?`);
    return readClient(this.readClientByHash, tokenHash);
  }

  findClient(clientId: string): ClientRecord | null {
    this.readClientById ??= this.db.prepare(`${SELECT_CLIENT} WHERE client_id = ?`);
    return readClient(this.readClientById, clientId);
  }

  findActiveClientByName(name: string): ClientRecord | null {
    const query = this.db.prepare(`${SELECT_CLIENT} WHERE name = ? AND revoked_at IS NULL ORDER BY created_at DESC LIMIT 1`);
    return readClient(query, name);
  }

  findLatestClientByName(name: string): ClientRecord | null {
    const query = this.db.prepare(`${SELECT_CLIENT} WHERE name = ? ORDER BY created_at DESC LIMIT 1`);
    return readClient(query, name);
  }

  revokeClient(clientId: string, revokedAt: string): void {
    this.db.prepare("UPDATE clients SET revoked_at = ? WHERE client_id = ?").run(revokedAt, clientId);
  }

  listClients(): ClientRecord[] {
    const rows = this.db
      .prepare(`${SELECT_CLIENT} ORDER BY created_at`)
      .all() as Array<Record<string, string | null>>;
    return rows.map(toClient);
  }

  // ---- audit ----

  audit(kind: string, subject: string, detail: unknown, occurredAt: string): void {
    this.db
      .prepare("INSERT INTO audit_events (occurred_at, kind, subject, detail) VALUES (?, ?, ?, ?)")
      .run(occurredAt, kind, subject, JSON.stringify(detail ?? null));
  }

  auditCount(): number {
    const row = this.db.prepare("SELECT COUNT(*) AS c FROM audit_events").get() as { c: number };
    return row.c;
  }

  // ---- quota ledger ----

  quotaTotal(dayKey: string): number {
    const row = this.db.prepare("SELECT tokens FROM quota_usage WHERE day_key = ?").get(dayKey) as
      | { tokens: number }
      | undefined;
    return row?.tokens ?? 0;
  }

  quotaRecord(dayKey: string, tokens: number): void {
    this.db
      .prepare(
        "INSERT INTO quota_usage (day_key, tokens) VALUES (?, ?) ON CONFLICT(day_key) DO UPDATE SET tokens = tokens + excluded.tokens",
      )
      .run(dayKey, tokens);
  }

  asQuotaLedger(): QuotaLedger {
    return {
      totalForDay: (dayKey: string) => this.quotaTotal(dayKey),
      record: (dayKey: string, tokens: number) => this.quotaRecord(dayKey, tokens),
    };
  }

  close(): void {
    this.db.close();
  }
}

function readClient(query: StatementSync, value: string): ClientRecord | null {
  const row = query.get(value) as Record<string, string | null> | undefined;
  return row ? toClient(row) : null;
}

function toClient(row: Record<string, string | null>): ClientRecord {
  return {
    clientId: row.client_id as string,
    name: row.name as string,
    tokenHash: row.token_hash as string,
    scopes: JSON.parse(row.scopes as string) as string[],
    createdAt: row.created_at as string,
    revokedAt: row.revoked_at ?? null,
  };
}

function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
