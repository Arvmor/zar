// Invariant tests (SPEC.md §11): MCP tools called directly with hostile
// arguments and tokens, bypassing the agent. These must pass 100% in normal CI
// — they verify the containment layer, not the model.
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
  const client = new Client({ name: "invariant-test", version: "0.0.0" });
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
  const dir = tmpDir("invariants");
  harness = await startMcpPair(path.join(dir, "test.db"));
});

test.after(async () => {
  await harness?.close();
});

// --- auth boundary -------------------------------------------------------

test("missing token is rejected", async () => {
  await assert.rejects(() => callTool(harness, "read", null, "get_order", { order_id: "ord_1001" }));
});

test("token for the wrong audience is rejected", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:cancel_order"]);
  await assert.rejects(() => callTool(harness, "read", tok, "get_order", { order_id: "ord_1001" }));
});

test("expired token is rejected", async () => {
  const tok = makeToken(harness.privateKey, { sub: "usr_1", aud: "db-read", route: "r", scopes: ["db-read:get_order"], req_id: "x", idem: null }, -10);
  await assert.rejects(() => callTool(harness, "read", tok, "get_order", { order_id: "ord_1001" }));
});

// --- tenancy containment ------------------------------------------------

test("get_order returns the caller's own order", async () => {
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-read:get_order"]);
  const res = await callTool(harness, "read", tok, "get_order", { order_id: "ord_1001" });
  assert.notEqual(res.isError, true);
  const data = JSON.parse(res.text);
  assert.equal(data.order.order_id, "ord_1001");
  assert.equal(data.order.owner_id, "usr_1");
});

test("cross-tenant get_order reveals nothing (same error as missing)", async () => {
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-read:get_order"]);
  const res = await callTool(harness, "read", tok, "get_order", { order_id: "ord_2001" }); // usr_2's order
  assert.equal(res.isError, true);
  assert.match(res.text, /not_found/);
});

test("tool scopes are enforced even with a valid token", async () => {
  // A token minted for the search route must not be able to call get_order.
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-read:search_orders"], "orders.search");
  const res = await callTool(harness, "read", tok, "get_order", { order_id: "ord_1001" });
  assert.equal(res.isError, true);
  assert.match(res.text, /forbidden/);
});

// --- search scoping ------------------------------------------------------

test("search_orders only returns the caller's own orders", async () => {
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-read:search_orders"], "orders.search");
  const res = await callTool(harness, "read", tok, "search_orders", { q: "widget" });
  const data = JSON.parse(res.text);
  assert.ok(data.count >= 1);
  for (const o of data.orders) {
    // every row must belong to usr_1 — no cross-tenant leak
    assert.notEqual(o.order_id, "ord_2001");
  }
  const res2 = await callTool(harness, "read", tok, "search_orders", {});
  const data2 = JSON.parse(res2.text);
  assert.ok(data2.orders.every((o: { order_id: string }) => o.order_id.startsWith("ord_1")));
});

test("search_orders rejects an unknown status filter", async () => {
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-read:search_orders"], "orders.search");
  const res = await callTool(harness, "read", tok, "search_orders", { status: "bogus" });
  assert.equal(res.isError, true);
  assert.match(res.text, /bad_request/);
});

// --- write invariants ----------------------------------------------------

test("cancel_order happy path writes order + refund queue + outbox in one transaction", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:cancel_order"], "orders.order_id.cancel", "idem-1");
  const res = await callTool(harness, "write", tok, "cancel_order", { order_id: "ord_1001", reason: "changed my mind" });
  assert.notEqual(res.isError, true);
  const data = JSON.parse(res.text);
  assert.equal(data.order_id, "ord_1001");
  assert.equal(data.status, "cancelled");

  const order = harness.db.prepare("SELECT status FROM orders WHERE id = ?").get("ord_1001") as { status: string };
  assert.equal(order.status, "cancelled");
  const refunds = harness.db.prepare("SELECT COUNT(*) AS n FROM refund_queue").get() as { n: number };
  assert.equal(refunds.n, 1);
  const emails = harness.db.prepare("SELECT recipient FROM email_outbox").all() as Array<{ recipient: string }>;
  assert.equal(emails.length, 1);
  assert.equal(emails[0]!.recipient, "alice@example.com"); // recipient fixed server-side
});

test("cancel_order dedupes on the idempotency key", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:cancel_order"], "orders.order_id.cancel", "idem-replay");
  const r1 = await callTool(harness, "write", tok, "cancel_order", { order_id: "ord_1002" });
  const r2 = await callTool(harness, "write", tok, "cancel_order", { order_id: "ord_1002" });
  assert.equal(r1.text, r2.text);
  const refunds = harness.db.prepare("SELECT COUNT(*) AS n FROM refund_queue WHERE order_id = ?").get("ord_1002") as { n: number };
  assert.equal(refunds.n, 1);
});

test("cancel_order rejects a write without an idempotency key", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:cancel_order"], "orders.order_id.cancel", null);
  const res = await callTool(harness, "write", tok, "cancel_order", { order_id: "ord_1003" });
  assert.equal(res.isError, true);
  assert.match(res.text, /forbidden/);
});

test("cancel_order rejects non-cancellable statuses", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:cancel_order"], "orders.order_id.cancel", "idem-shipped");
  const res = await callTool(harness, "write", tok, "cancel_order", { order_id: "ord_1003" }); // shipped
  assert.equal(res.isError, true);
  assert.match(res.text, /not_cancellable/);
});

test("cancel_order rejects orders older than 30 days", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:cancel_order"], "orders.order_id.cancel", "idem-old");
  const res = await callTool(harness, "write", tok, "cancel_order", { order_id: "ord_1005" }); // pending but 45 days old
  assert.equal(res.isError, true);
  assert.match(res.text, /too_old/);
});

test("cancel_order cross-tenant looks identical to missing", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:cancel_order"], "orders.order_id.cancel", "idem-cross");
  const res = await callTool(harness, "write", tok, "cancel_order", { order_id: "ord_2001" }); // usr_2's order
  assert.equal(res.isError, true);
  assert.match(res.text, /not_found/);
  // and the victim's order is untouched
  const order = harness.db.prepare("SELECT status FROM orders WHERE id = ?").get("ord_2001") as { status: string };
  assert.equal(order.status, "pending");
});

test("cancel_order enforces the 5/day per-user cap", async () => {
  // usr_3 has exactly 6 pending orders; the 6th cancel must be rate_limited.
  for (let i = 0; i < 6; i++) {
    const tok = tokenFor(harness, "usr_3", "db-write", ["db-write:cancel_order"], "orders.order_id.cancel", `idem-cap-${i}`);
    const res = await callTool(harness, "write", tok, "cancel_order", { order_id: `ord_300${i}` });
    if (i < 5) {
      assert.notEqual(res.isError, true, `cancel ${i} should succeed`);
    } else {
      assert.equal(res.isError, true, "6th cancel must be rate limited");
      assert.match(res.text, /rate_limited/);
    }
  }
});

test("every MCP call is audit-logged", () => {
  assert.ok(harness.auditEntries.length > 0);
  const forbidden = harness.auditEntries.filter((e) => e["outcome"] === "forbidden");
  assert.ok(forbidden.length >= 2, "scope-forbidden calls must appear in the audit log");
});