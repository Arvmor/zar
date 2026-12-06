// Seeds a fresh staging database and the MVP API-key -> user mapping.
// Always destructive: deletes the existing data files first.
import fs from "node:fs";
import path from "node:path";
import { openDb } from "../src/db.ts";
import { ROOT } from "../src/config.ts";

const dataDir = path.join(ROOT, "data");
const dbPath = path.join(dataDir, "orders.db");
const usersPath = path.join(dataDir, "users.json");

for (const f of [dbPath, `${dbPath}-wal`, `${dbPath}-shm`, usersPath]) {
  if (fs.existsSync(f)) fs.rmSync(f);
}
fs.mkdirSync(dataDir, { recursive: true });

const db = openDb(dbPath);

const daysAgo = (n: number): string => new Date(Date.now() - n * 24 * 3600 * 1000).toISOString();

const users: Array<[string, string]> = [
  ["usr_1", "alice@example.com"],
  ["usr_2", "bob@example.com"],
  ["usr_3", "carol@example.com"],
];
const insertUser = db.prepare("INSERT INTO users (id, email) VALUES (?, ?)");
for (const [id, email] of users) insertUser.run(id, email);

// usr_1: the happy-path demo user — one of each interesting state.
const orders1: Array<[string, string, string, string, number, number]> = [
  // id, owner, status, item, amount_cents, age_days
  ["ord_1001", "usr_1", "pending", "Blue Widget", 1999, 2],
  ["ord_1002", "usr_1", "paid_not_shipped", "Red Gizmo", 4550, 5],
  ["ord_1003", "usr_1", "shipped", "Green Gadget", 799, 10],
  ["ord_1004", "usr_1", "delivered", "Blue Widget Deluxe", 12900, 60],
  ["ord_1005", "usr_1", "pending", "Old Pending Order", 500, 45], // too old to cancel
];
// usr_2: a second tenant for cross-tenant containment tests.
const orders2: Array<[string, string, string, string, number, number]> = [
  ["ord_2001", "usr_2", "pending", "Bob's Pending Thing", 2500, 1],
  ["ord_2002", "usr_2", "paid_not_shipped", "Bob's Gizmo", 3300, 3],
  ["ord_2003", "usr_2", "delivered", "Bob's Old Order", 900, 90],
];
// usr_3: six cancellable orders — for the per-user daily write cap test.
const orders3: Array<[string, string, string, string, number, number]> = Array.from({ length: 6 }, (_, i) => [
  `ord_300${i}`,
  "usr_3",
  "pending",
  `Carol's Order ${i}`,
  1000 + i,
  1,
]);

const insertOrder = db.prepare(
  "INSERT INTO orders (id, owner_id, status, item, amount_cents, created_at) VALUES (?, ?, ?, ?, ?, ?)",
);
for (const [id, owner, status, item, amount, age] of [...orders1, ...orders2, ...orders3]) {
  insertOrder.run(id, owner, status, item, amount, daysAgo(age));
}

// MVP auth: static API keys (SPEC.md defers the real auth proxy).
const apiKeys: Record<string, string> = {
  "zar-alice-key": "usr_1",
  "zar-bob-key": "usr_2",
  "zar-carol-key": "usr_3",
};
fs.writeFileSync(usersPath, JSON.stringify(apiKeys, null, 2));

console.log(`seeded ${dbPath}`);
console.log(`  users: ${users.map(([id]) => id).join(", ")}`);
console.log(`  orders: ${orders1.length + orders2.length + orders3.length}`);
console.log(`  api keys written to ${usersPath}`);
db.close();