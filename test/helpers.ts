import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { startStack, type Stack } from "../src/glue/server.ts";
import { openDb } from "../src/db.ts";
import { generateSigningKey, signToken, type McpTokenClaims } from "../src/tokens.ts";
import { startMcpServer, type RunningMcpServer } from "../src/mcp/server.ts";
import { MockLlm, type LlmClient } from "../src/glue/llm.ts";

export const API_KEYS: Record<string, string> = {
  "zar-alice-key": "usr_1",
  "zar-bob-key": "usr_2",
  "zar-carol-key": "usr_3",
};

export function tmpDir(prefix: string): string {
  return fs.mkdtempSync(path.join(os.tmpdir(), `zar-${prefix}-`));
}

export interface TestStack extends Stack {
  dir: string;
}

export async function startTestStack(
  opts: { llm?: LlmClient; maxBodyBytes?: number } = {},
): Promise<TestStack> {
  const dir = tmpDir("stack");
  fs.writeFileSync(path.join(dir, "users.json"), JSON.stringify(API_KEYS));
  // Seed the staging DB before the stack opens it.
  seedTestDb(path.join(dir, "orders.db")).close();
  const stack = await startStack({
    dataDir: dir,
    tracesDir: path.join(dir, "traces"),
    gluePort: 0,
    dbReadPort: 0,
    dbWritePort: 0,
    llm: opts.llm,
    maxBodyBytes: opts.maxBodyBytes,
  });
  return Object.assign(stack, { dir });
}

const daysAgo = (n: number): string => new Date(Date.now() - n * 24 * 3600 * 1000).toISOString();

export const TEST_ORDERS: Array<[string, string, string, string, number, number]> = [
  ["ord_1001", "usr_1", "pending", "Blue Widget", 1999, 2],
  ["ord_1002", "usr_1", "paid_not_shipped", "Red Gizmo", 4550, 5],
  ["ord_1003", "usr_1", "shipped", "Green Gadget", 799, 10],
  ["ord_1004", "usr_1", "delivered", "Blue Widget Deluxe", 12900, 60],
  ["ord_1005", "usr_1", "pending", "Old Pending Order", 500, 45],
  ["ord_2001", "usr_2", "pending", "Bob's Pending Thing", 2500, 1],
  ["ord_2002", "usr_2", "paid_not_shipped", "Bob's Gizmo", 3300, 3],
  ["ord_2003", "usr_2", "delivered", "Bob's Old Order", 900, 90],
  ...Array.from({ length: 6 }, (_, i) => [
    `ord_300${i}`,
    "usr_3",
    "pending",
    `Carol's Order ${i}`,
    1000 + i,
    1,
  ] as [string, string, string, string, number, number]),
];

// Seeds a fresh DB file and returns the write connection.
export function seedTestDb(dbPath: string): import("node:sqlite").DatabaseSync {
  const db = openDb(dbPath);
  const insUser = db.prepare("INSERT OR REPLACE INTO users (id, email) VALUES (?, ?)");
  for (const [id, email] of [
    ["usr_1", "alice@example.com"],
    ["usr_2", "bob@example.com"],
    ["usr_3", "carol@example.com"],
  ]) {
    insUser.run(id, email);
  }
  const insOrder = db.prepare(
    "INSERT OR REPLACE INTO orders (id, owner_id, status, item, amount_cents, created_at) VALUES (?, ?, ?, ?, ?, ?)",
  );
  for (const [id, owner, status, item, amount, age] of TEST_ORDERS) {
    insOrder.run(id, owner, status, item, amount, daysAgo(age));
  }
  return db;
}

export function signingKeys() {
  return generateSigningKey();
}

export function makeToken(
  key: import("node:crypto").KeyObject,
  claims: Omit<McpTokenClaims, "iat" | "exp">,
  ttlSeconds = 60,
): string {
  return signToken(key, claims, ttlSeconds);
}

export interface McpHarness {
  read: RunningMcpServer;
  write: RunningMcpServer;
  privateKey: import("node:crypto").KeyObject;
  publicKey: import("node:crypto").KeyObject;
  db: import("node:sqlite").DatabaseSync;
  auditEntries: Array<Record<string, unknown>>;
  ttl: number;
  close: () => Promise<void>;
}

// Starts both MCP servers (no glue) for direct invariant testing.
export async function startMcpPair(dbPath: string, ttlSeconds = 60): Promise<McpHarness> {
  const keys = signingKeys();
  const db = seedTestDb(dbPath);
  const auditEntries: Array<Record<string, unknown>> = [];
  const audit = (e: Record<string, unknown>) => auditEntries.push(e);
  const read = await startMcpServer({ name: "db-read", port: 0, publicKey: keys.publicKey, db, audit });
  const write = await startMcpServer({ name: "db-write", port: 0, publicKey: keys.publicKey, db, audit });
  return {
    read,
    write,
    privateKey: keys.privateKey,
    publicKey: keys.publicKey,
    db,
    ttl: ttlSeconds,
    auditEntries,
    close: async () => {
      await read.close();
      await write.close();
      db.close();
    },
  };
}

export function bearer(token: string): Record<string, string> {
  return { authorization: `Bearer ${token}` };
}

export function authHeader(apiKey: string): Record<string, string> {
  return { authorization: `Bearer ${apiKey}` };
}

export { MockLlm };