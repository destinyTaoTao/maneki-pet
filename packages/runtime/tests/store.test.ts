import { DatabaseSync } from "node:sqlite";
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { afterEach, describe, expect, it, vi } from "vitest";

import { companionDayKey } from "@maneki-pet/core";
import { readAssistantSettings } from "../src/assistant-settings.js";
import { MigrationError, RuntimeStore } from "../src/index.js";

const tempDirs: string[] = [];

function makeTempDir(): string {
  const dir = mkdtempSync(join(tmpdir(), "maneki-rt-store-"));
  tempDirs.push(dir);
  return dir;
}

afterEach(() => {
  for (const dir of tempDirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

describe("RuntimeStore SQLite 单一拥有者", () => {
  it("续约复用预编译读语句，每次仍读取当前授权、勿扰与偏好", () => {
    const runtime = new RuntimeStore(":memory:");
    const assistant = runtime.assistantStore();
    const client = { clientId: "desktop", tokenHash: "test", scopes: ["assistant"], name: "test", createdAt: "2026-01-02" };
    try {
      runtime.createClient(client);
      expect(runtime.findClient(client.clientId)?.revokedAt).toBeNull();
      expect(runtime.findClientByTokenHash(client.tokenHash)?.revokedAt).toBeNull();
      expect(runtime.kvGet("dnd")).toBeNull();
      expect(assistant.get("theme")).toBeNull();
      const revokedAt = "2026-01-03T00:00:00Z";
      runtime.revokeClient(client.clientId, revokedAt);
      runtime.kvSet("dnd", "1");
      assistant.set("theme", "cat");
      const prepare = vi.spyOn(DatabaseSync.prototype, "prepare");
      try {
        for (let i = 0; i < 8; i++) {
          expect(runtime.findClient("unknown")).toBeNull();
          expect(runtime.findClient(client.clientId)?.revokedAt).toBe(revokedAt);
          expect(runtime.findClientByTokenHash("unknown")).toBeNull();
          expect(runtime.findClientByTokenHash(client.tokenHash)?.revokedAt).toBe(revokedAt);
          expect(runtime.kvGet("dnd")).toBe("1");
          expect(assistant.get("theme")).toBe("cat");
          expect(runtime.kvGet("theme")).toBeNull();
          expect(assistant.get("dnd")).toBeNull();
          expect(runtime.assistantStore().get("theme")).toBe("cat");
        }
        expect(prepare).not.toHaveBeenCalled();
      } finally { prepare.mockRestore(); }
    } finally { runtime.close(); }
  });

  it("读语句随连接隔离，另一实例关闭后仍读取自己的值", () => {
    const first = new RuntimeStore(":memory:");
    try {
      first.kvSet("dnd", "1");
      first.assistantStore().set("theme", "first");
      expect(first.kvGet("dnd")).toBe("1");
      const second = new RuntimeStore(":memory:");
      try {
        second.kvSet("dnd", "0");
        second.assistantStore().set("theme", "second");
        expect(second.kvGet("dnd")).toBe("0");
        expect(second.assistantStore().get("theme")).toBe("second");
        expect(first.assistantStore().get("theme")).toBe("first");
      } finally { second.close(); }
      expect(first.kvGet("dnd")).toBe("1");
      expect(first.assistantStore().get("theme")).toBe("first");
    } finally { first.close(); }
  });

  it("未设置偏好时，系统切换时区立即改变续约使用的本地日期", () => {
    const runtime = new RuntimeStore(":memory:");
    const assistant = runtime.assistantStore();
    const at = Date.parse("2026-01-01T18:00:00Z");
    const options = Intl.DateTimeFormat().resolvedOptions();
    const resolved = vi.spyOn(Intl.DateTimeFormat.prototype, "resolvedOptions");
    try {
      resolved.mockReturnValue({ ...options, timeZone: "Asia/Shanghai" });
      expect(companionDayKey(at, readAssistantSettings(assistant).timeZone)).toBe("2026-01-02");
      resolved.mockReturnValue({ ...options, timeZone: "America/New_York" });
      expect(companionDayKey(at, readAssistantSettings(assistant).timeZone)).toBe("2026-01-01");
    } finally {
      resolved.mockRestore();
      runtime.close();
    }
  });

  it.each([1, 2, 6])("首次建库写入版本 %i 失败时不留半套表，排除故障后可重试", (version) => {
    const path = join(makeTempDir(), "runtime.db");
    const seed = new DatabaseSync(path);
    try {
      seed.exec(`
        CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL);
        CREATE TRIGGER stop_initialization BEFORE INSERT ON schema_migrations
          WHEN NEW.version=${version} BEGIN SELECT RAISE(ABORT,'initialization_failed'); END;
      `);
    } finally { seed.close(); }

    expect(() => new RuntimeStore(path)).toThrow(/initialization_failed/);
    const failed = new DatabaseSync(path);
    try {
      expect(failed.prepare("SELECT version FROM schema_migrations").all()).toEqual([]);
      const tables = failed.prepare("SELECT name FROM sqlite_schema WHERE type='table' AND name NOT LIKE 'sqlite_%'").all();
      expect(tables.map(row => row.name)).toEqual(["schema_migrations"]);
      failed.exec("DROP TRIGGER stop_initialization");
    } finally { failed.close(); }

    new RuntimeStore(path).close();
    const reopened = new DatabaseSync(path, { readOnly: true });
    try {
      const applied = reopened.prepare("SELECT version FROM schema_migrations ORDER BY version").all();
      expect(applied.map(row => row.version)).toEqual([1, 2, 3, 4, 5, 6]);
    } finally { reopened.close(); }
  });

  it("升级途中 SQLite 自行回滚后保留原始错误、旧版本和原始备份", () => {
    const path = join(makeTempDir(), "runtime.db");
    const seed = new RuntimeStore(path);
    try { seed.kvSet("kept", "before"); } finally { seed.close(); }
    const old = new DatabaseSync(path);
    try {
      old.exec(`
        ALTER TABLE assistant_reminders DROP COLUMN seen_at;
        DROP TABLE assistant_voice_requests;
        DELETE FROM schema_migrations WHERE version >= 5;
        CREATE TRIGGER stop_upgrade BEFORE INSERT ON schema_migrations
          WHEN NEW.version=6 BEGIN SELECT RAISE(ROLLBACK,'upgrade_failed'); END;
      `);
    } finally { old.close(); }

    expect(() => new RuntimeStore(path)).toThrow(/upgrade_failed/);
    for (const file of [path, `${path}.bak-4`]) {
      const db = new DatabaseSync(file, { readOnly: true });
      try {
        expect(db.prepare("SELECT MAX(version) AS v FROM schema_migrations").get()?.v).toBe(4);
        expect(db.prepare("SELECT value FROM runtime_kv WHERE key='kept'").get()?.value).toBe("before");
        expect(db.prepare("SELECT name FROM sqlite_schema WHERE name='assistant_voice_requests'").get()).toBeUndefined();
      } finally { db.close(); }
    }
    const repaired = new DatabaseSync(path);
    try { repaired.exec("DROP TRIGGER stop_upgrade"); } finally { repaired.close(); }
    const upgraded = new RuntimeStore(path);
    try { expect(upgraded.kvGet("kept")).toBe("before"); } finally { upgraded.close(); }
  });

  it("v4 到 v5 升级先备份，保留历史与设置且可清除历史",()=>{
    const dbPath=join(makeTempDir(),"runtime.db"),seed=new RuntimeStore(dbPath),personal=seed.assistantStore();
    const seq=personal.append("user","保留历史");personal.createRequest("client","original","hash",seq);seed.kvSet("dnd","1");seed.close();
    const old=new DatabaseSync(dbPath);old.exec("ALTER TABLE assistant_reminders DROP COLUMN seen_at; DROP TABLE assistant_voice_requests; DELETE FROM schema_migrations WHERE version>=5");old.close();
    const upgraded=new RuntimeStore(dbPath);try{
      expect(existsSync(`${dbPath}.bak-4`)).toBe(true);expect(upgraded.kvGet("dnd")).toBe("1");const personal=upgraded.assistantStore();expect(personal.messages()[0]?.text).toBe("保留历史");
      personal.clearHistory();expect(personal.request("client","original")).toMatchObject({status:"cleared",code:"history_cleared"});
    }finally{upgraded.close();}
  });
  it("v3 到 v4 先备份并保留设置；恢复中断请求并保留通知批次",()=>{
    const dbPath=join(makeTempDir(),"runtime.db");const seed=new RuntimeStore(dbPath);
    seed.kvSet("dnd","1");seed.close();
    const old=new DatabaseSync(dbPath);
    old.exec("DROP TABLE assistant_voice_requests; DROP TABLE assistant_mutations; DROP TABLE assistant_requests; DROP TABLE assistant_messages; DROP TABLE assistant_reminders; DROP TABLE assistant_todos; DELETE FROM schema_migrations WHERE version>=4;");old.close();
    const upgraded=new RuntimeStore(dbPath);const personal=upgraded.assistantStore();
    try{
      expect(existsSync(`${dbPath}.bak-3`)).toBe(true);expect(upgraded.kvGet("dnd")).toBe("1");
      personal.saveReminder({id:"reminder",todoId:null,message:"recover",remindAt:100,timeZone:"UTC",status:"pending",attempts:0,code:null,version:1});
      personal.claim("reminder","stable-batch");const seq=personal.append("user","pending input");personal.createRequest("client","request","hash",seq);
      personal.recover();expect(personal.reminder("reminder")).toMatchObject({status:"pending",attempts:1});expect(personal.deliveryId("reminder")).toBe("stable-batch");
      expect(personal.request("client","request")).toMatchObject({status:"failed",code:"runtime_restarted"});expect(personal.messages()).toHaveLength(1);
    }finally{upgraded.close();}
  });
  it("迁移建表：kv、客户端、审计、限额记账", () => {
    const store = new RuntimeStore(":memory:");
    store.kvSet("dnd", "1");
    expect(store.kvGet("dnd")).toBe("1");
    expect(store.kvGet("missing")).toBeNull();

    store.createClient({
      clientId: "c1",
      name: "shell",
      tokenHash: "hash-1",
      scopes: ["express"],
      createdAt: "2026-10-31T00:00:00Z",
    });
    const found = store.findClientByTokenHash("hash-1");
    expect(found?.clientId).toBe("c1");
    expect(found?.scopes).toEqual(["express"]);
    expect(found?.revokedAt).toBeNull();

    store.revokeClient("c1", "2026-10-31T01:00:00Z");
    const revoked = store.findClient("c1");
    expect(revoked?.revokedAt).toBe("2026-10-31T01:00:00Z");
    expect(store.listClients()).toHaveLength(1);

    store.audit("client.paired", "c1", { name: "shell" }, "2026-10-31T00:00:01Z");
    expect(store.auditCount()).toBe(1);

    store.quotaRecord("2026-10-31", 30);
    store.quotaRecord("2026-10-31", 12);
    expect(store.quotaTotal("2026-10-31")).toBe(42);
    store.close();
  });

  it("文件库跨重启保留数据（用量/客户端持久化）", () => {
    const dir = makeTempDir();
    const dbPath = join(dir, "runtime.db");
    const first = new RuntimeStore(dbPath);
    first.quotaRecord("2026-11-01", 777);
    first.createClient({
      clientId: "persisted",
      name: "shell",
      tokenHash: "hash-p",
      scopes: ["express", "notify"],
      createdAt: "2026-11-01T00:00:00Z",
    });
    first.close();

    const second = new RuntimeStore(dbPath);
    expect(second.quotaTotal("2026-11-01")).toBe(777);
    expect(second.findClient("persisted")?.scopes).toEqual(["express", "notify"]);
    second.close();
  });

  it("升级迁移前先备份现有数据库", () => {
    const dir = makeTempDir();
    const dbPath = join(dir, "runtime.db");
    const seed = new DatabaseSync(dbPath);
    seed.exec("CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL)");
    seed.prepare("INSERT INTO schema_migrations (version, applied_at) VALUES (0, '2026-01-01T00:00:00Z')").run();
    seed.close();

    const store = new RuntimeStore(dbPath);
    store.kvSet("post-migration", "yes");
    store.close();
    expect(existsSync(`${dbPath}.bak-0`)).toBe(true);
  });

  it("新版本数据库拒绝被旧程序盲写", () => {
    const dir = makeTempDir();
    const dbPath = join(dir, "runtime.db");
    const seed = new DatabaseSync(dbPath);
    seed.exec("CREATE TABLE schema_migrations (version INTEGER PRIMARY KEY, applied_at TEXT NOT NULL)");
    seed.prepare("INSERT INTO schema_migrations (version, applied_at) VALUES (99, '2026-01-01T00:00:00Z')").run();
    seed.close();

    expect(() => new RuntimeStore(dbPath)).toThrow(MigrationError);
    expect(() => new RuntimeStore(dbPath)).toThrow(/newer than supported/);
  });

  it("提供 Core QuotaLedger 端口实现", () => {
    const store = new RuntimeStore(":memory:");
    const ledger = store.asQuotaLedger();
    ledger.record("2026-11-02", 100);
    expect(ledger.totalForDay("2026-11-02")).toBe(100);
    expect(ledger.totalForDay("2026-11-03")).toBe(0);
    store.close();
  });
});
