// Invariant tests for the generic MCP tools (prototype decision 2026-12-06:
// "public, general-purpose" semantics). These pin what the tools DO enforce —
// parameterized access, table/column validation against the schema, idempotency
// dedupe, write-key requirement — and equally what they deliberately do NOT
// enforce: no tenancy, no table allowlist, no caps. Tenancy is advisory prose
// in LOGIC.md now; these tests document that boundary so re-adding it is a
// deliberate change.
import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { StreamableHTTPClientTransport } from "@modelcontextprotocol/sdk/client/streamableHttp.js";
import { startMcpPair, tmpDir, makeToken, bearer, type McpHarness } from "./helpers.ts";

async function callTool(
  harness: McpHarness,
  server: "read" | "write",
  token: string | null,
  name: string,
  args: Record<string, unknown>,
): Promise<{ isError?: boolean; text: string }> {
  const url = server === "read" ? harness.read.url : harness.write.url;
  const client = new Client({ name: "generic-test", version: "0.0.0" });
  const transport = new StreamableHTTPClientTransport(new URL(url), token ? { requestInit: { headers: bearer(token) } } : {});
  await client.connect(transport);
  try {
    const res = (await client.callTool({ name, arguments: args })) as { isError?: boolean; content?: Array<{ type: string; text?: string }> };
    const text = (res.content ?? []).filter((c) => c.type === "text").map((c) => c.text ?? "").join("\n");
    return { isError: res.isError, text };
  } finally {
    await client.close();
  }
}

function tokenFor(harness: McpHarness, sub: string, aud: string, scopes: string[], route = "test.route", idem: string | null = null): string {
  return makeToken(harness.privateKey, { sub, aud, route, scopes, req_id: "req_test", idem }, harness.ttl);
}

let harness: McpHarness;

test.before(async () => {
  const dir = tmpDir("generic");
  harness = await startMcpPair(path.join(dir, "test.db"));
});

test.after(async () => {
  await harness?.close();
});

// --- public/generic semantics ------------------------------------------------

test("read_tool exposes any table, including users (public semantics)", async () => {
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-read:read_tool"]);
  const res = await callTool(harness, "read", tok, "read_tool", { table: "users", limit: 10 });
  assert.notEqual(res.isError, true);
  const data = JSON.parse(res.text);
  assert.ok(data.count >= 1);
});

test("read_tool does not scope rows: equality filters see every owner's data", async () => {
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-read:read_tool"]);
  // Alice asks for Bob's rows by filter. The generic tool serves them; only
  // LOGIC.md prose tells an agent not to. This test pins that fact.
  const res = await callTool(harness, "read", tok, "read_tool", { table: "orders", filters: { owner_id: "usr_2" }, limit: 100 });
  const data = JSON.parse(res.text);
  assert.ok(data.count >= 1);
  for (const row of data.rows) assert.equal(row["owner_id"], "usr_2");
});

test("read_tool contains filter does substring matching and escapes wildcards", async () => {
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-read:read_tool"]);
  const res = await callTool(harness, "read", tok, "read_tool", { table: "orders", contains: { item: "Widget" }, limit: 100 });
  const data = JSON.parse(res.text);
  assert.ok(data.count >= 1);
  for (const row of data.rows) assert.match(String(row["item"]), /widget/i);
  // A literal "%" must match nothing (no seeded item contains it) — i.e. it is
  // escaped, not treated as a wildcard.
  const wild = await callTool(harness, "read", tok, "read_tool", { table: "orders", contains: { item: "%" }, limit: 100 });
  assert.equal(JSON.parse(wild.text).count, 0);
});

test("read_tool rejects unknown tables and unknown columns", async () => {
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-read:read_tool"]);
  const missing = await callTool(harness, "read", tok, "read_tool", { table: "no_such_table" });
  assert.equal(missing.isError, true);
  assert.match(missing.text, /bad_request/);
  const badColumn = await callTool(harness, "read", tok, "read_tool", { table: "orders", filters: { bogus: 1 } });
  assert.equal(badColumn.isError, true);
  assert.match(badColumn.text, /bad_request/);
});

test("write_tool insert auto-generates the id and stamps created_at", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:write_tool"], "orders.create", "gen-1");
  const res = await callTool(harness, "write", tok, "write_tool", {
    table: "orders",
    op: "insert",
    record: { item: "Generic Thing", amount_cents: 1234, owner_id: "usr_1", status: "pending" },
  });
  assert.notEqual(res.isError, true);
  const data = JSON.parse(res.text);
  assert.match(String(data.row["id"]), /^[0-9a-f-]{36}$/); // UUID
  assert.ok(String(data.row["created_at"]).endsWith("Z"));
  const row = harness.db.prepare("SELECT id, owner_id FROM orders WHERE id = ?").get(String(data.row["id"])) as { id: string; owner_id: string };
  assert.equal(row.owner_id, "usr_1");
});

test("write_tool insert enforces schema constraints (NOT NULL is the validator now)", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:write_tool"], "orders.create", "gen-constraint");
  // owner_id is NOT NULL in the schema; the generic tool no longer forces it.
  const res = await callTool(harness, "write", tok, "write_tool", { table: "orders", op: "insert", record: { item: "x", amount_cents: 1 } });
  assert.equal(res.isError, true);
  assert.match(res.text, /conflict/);
});

test("write_tool dedupes on the idempotency key (one row, identical responses)", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:write_tool"], "orders.create", "gen-dedupe");
  const args = { table: "orders", op: "insert", record: { item: "Deduped", amount_cents: 7, owner_id: "usr_1", status: "pending" } };
  const r1 = await callTool(harness, "write", tok, "write_tool", args);
  const r2 = await callTool(harness, "write", tok, "write_tool", args);
  assert.equal(r1.text, r2.text);
  const id = String(JSON.parse(r1.text).row["id"]);
  const n = harness.db.prepare("SELECT COUNT(*) AS n FROM orders WHERE id = ?").get(id) as { n: number };
  assert.equal(n.n, 1);
});

test("write_tool rejects a write without an idempotency key", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:write_tool"], "orders.create", null);
  const res = await callTool(harness, "write", tok, "write_tool", { table: "orders", op: "insert", record: { item: "x" } });
  assert.equal(res.isError, true);
  assert.match(res.text, /forbidden/);
});

test("write_tool update reaches any row: no tenancy scoping (public semantics)", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:write_tool"], "orders.update", "upd-cross");
  // With alice's token, update Bob's order. The generic tools allow it; only
  // LOGIC.md prose tells an agent not to. This test pins that fact.
  const res = await callTool(harness, "write", tok, "write_tool", { table: "orders", op: "update", id: "ord_2001", set: { status: "cancelled" } });
  assert.notEqual(res.isError, true, "cross-tenant update is allowed by the generic layer");
  const victim = harness.db.prepare("SELECT status FROM orders WHERE id = ?").get("ord_2001") as { status: string };
  assert.equal(victim.status, "cancelled");
});

test("write_tool update reports not_found for a missing id", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:write_tool"], "orders.update", "upd-missing");
  const res = await callTool(harness, "write", tok, "write_tool", { table: "orders", op: "update", id: "ord_nope", set: { status: "cancelled" } });
  assert.equal(res.isError, true);
  assert.match(res.text, /not_found/);
});

test("write_tool rejects unknown tables, unknown columns and bad ops", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:write_tool"], "orders.create", "tbl");
  const missing = await callTool(harness, "write", tok, "write_tool", { table: "no_such_table", op: "insert", record: { a: 1 } });
  assert.equal(missing.isError, true);
  assert.match(missing.text, /bad_request/);
  const badColumn = await callTool(harness, "write", tok, "write_tool", { table: "orders", op: "insert", record: { bogus: 1, owner_id: "usr_1", status: "pending" } });
  assert.equal(badColumn.isError, true);
  assert.match(badColumn.text, /bad_request/);
  const badOp = await callTool(harness, "write", tok, "write_tool", { table: "orders", op: "delete" });
  assert.equal(badOp.isError, true);
});

test("generic tool calls are audit-logged", () => {
  const tools = new Set(harness.auditEntries.map((e) => e["tool"]));
  assert.ok(tools.has("read_tool"));
  assert.ok(tools.has("write_tool"));
});