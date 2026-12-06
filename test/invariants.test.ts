// Invariant tests (SPEC.md §11): MCP tools called directly with hostile
// arguments and tokens, bypassing the agent. These must pass 100% in normal CI
// — they verify the containment layer, not the model.
//
// Since prototype decision 2026-12-06 the only MCP tools are the generic
// read_tool / write_tool ("public, general-purpose": no tenancy, no table
// allowlist, no caps). Their data-level behavior is covered in
// generic-tools.test.ts; this file keeps the auth-boundary and scope tests.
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
  await assert.rejects(() => callTool(harness, "read", null, "read_tool", { table: "orders" }));
});

test("token for the wrong audience is rejected", async () => {
  const tok = tokenFor(harness, "usr_1", "db-write", ["db-write:write_tool"]);
  await assert.rejects(() => callTool(harness, "read", tok, "read_tool", { table: "orders" }));
});

test("expired token is rejected", async () => {
  const tok = makeToken(harness.privateKey, { sub: "usr_1", aud: "db-read", route: "r", scopes: ["db-read:read_tool"], req_id: "x", idem: null }, -10);
  await assert.rejects(() => callTool(harness, "read", tok, "read_tool", { table: "orders" }));
});

test("tool scopes are enforced even with a valid token", async () => {
  // A token minted for the write toolset must not be able to call read_tool.
  const tok = tokenFor(harness, "usr_1", "db-read", ["db-write:write_tool"], "orders.create");
  const res = await callTool(harness, "read", tok, "read_tool", { table: "orders" });
  assert.equal(res.isError, true);
  assert.match(res.text, /forbidden/);
});

test("every MCP call is audit-logged", () => {
  assert.ok(harness.auditEntries.length > 0);
  const forbidden = harness.auditEntries.filter((e) => e["outcome"] === "forbidden");
  assert.ok(forbidden.length >= 1, "scope-forbidden calls must appear in the audit log");
});