// SQLite access. Two roles, like the spec's separate DB roles (SPEC.md §7.3):
// the read server opens the database read-only, so it structurally cannot write.
import { DatabaseSync } from "node:sqlite";
import fs from "node:fs";
import path from "node:path";

const SCHEMA = `
CREATE TABLE IF NOT EXISTS users (
  id TEXT PRIMARY KEY,
  email TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS orders (
  id TEXT PRIMARY KEY,
  owner_id TEXT NOT NULL,
  status TEXT NOT NULL,
  item TEXT NOT NULL,
  amount_cents INTEGER NOT NULL,
  created_at TEXT NOT NULL,
  cancelled_at TEXT
);
CREATE INDEX IF NOT EXISTS idx_orders_owner ON orders(owner_id);
CREATE TABLE IF NOT EXISTS idempotency_keys (
  k TEXT PRIMARY KEY,
  response TEXT NOT NULL,
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS refund_queue (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  order_id TEXT NOT NULL,
  owner_id TEXT NOT NULL,
  amount_cents INTEGER NOT NULL,
  status TEXT NOT NULL DEFAULT 'pending_review',
  created_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS email_outbox (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  template TEXT NOT NULL,
  recipient TEXT NOT NULL,
  payload TEXT NOT NULL,
  status TEXT NOT NULL DEFAULT 'queued',
  created_at TEXT NOT NULL
);
`;

export const ORDER_STATUSES = [
  "pending",
  "paid_not_shipped",
  "shipped",
  "delivered",
  "cancelled",
] as const;

export function openDb(dbPath: string, opts: { readOnly?: boolean } = {}): DatabaseSync {
  if (!opts.readOnly) {
    fs.mkdirSync(path.dirname(dbPath), { recursive: true });
  }
  const db = new DatabaseSync(dbPath, { readOnly: opts.readOnly });
  if (!opts.readOnly) {
    db.exec("PRAGMA journal_mode = WAL");
    db.exec("PRAGMA foreign_keys = ON");
    db.exec(SCHEMA);
  }
  return db;
}

export interface OrderRow {
  id: string;
  owner_id: string;
  status: string;
  item: string;
  amount_cents: number;
  created_at: string;
  cancelled_at: string | null;
}