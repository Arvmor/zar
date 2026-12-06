import test from "node:test";
import assert from "node:assert/strict";
import { generateSigningKey, signToken, verifyToken, TokenError } from "../src/tokens.ts";
import { loadManifest, matchRoute } from "../src/manifest.ts";
import path from "node:path";
import { ROOT } from "../src/config.ts";

test("token sign/verify roundtrip preserves claims", () => {
  const { privateKey, publicKey } = generateSigningKey();
  const token = signToken(
    privateKey,
    { sub: "usr_1", aud: "db-read", route: "orders.order_id", scopes: ["db-read:read_tool"], req_id: "req_1", idem: null },
    60,
  );
  const claims = verifyToken(publicKey, token);
  assert.equal(claims.sub, "usr_1");
  assert.equal(claims.aud, "db-read");
  assert.deepEqual(claims.scopes, ["db-read:read_tool"]);
  assert.equal(claims.idem, null);
  assert.ok(claims.exp - claims.iat === 60);
});

test("tampered token is rejected", () => {
  const { privateKey, publicKey } = generateSigningKey();
  const token = signToken(privateKey, { sub: "usr_1", aud: "db-read", route: "r", scopes: [], req_id: "x", idem: null }, 60);
  const parts = token.split(".");
  // flip a character in the payload
  const payload = parts[1]!;
  const tampered = `${parts[0]}.${payload.slice(0, -1)}${payload.endsWith("A") ? "B" : "A"}.${parts[2]}`;
  assert.throws(() => verifyToken(publicKey, tampered), TokenError);
});

test("expired token is rejected", () => {
  const { privateKey, publicKey } = generateSigningKey();
  const token = signToken(privateKey, { sub: "usr_1", aud: "db-read", route: "r", scopes: [], req_id: "x", idem: null }, -10);
  assert.throws(() => verifyToken(publicKey, token), /expired/);
});

test("token signed by a different key is rejected", () => {
  const a = generateSigningKey();
  const b = generateSigningKey();
  const token = signToken(a.privateKey, { sub: "usr_1", aud: "db-read", route: "r", scopes: [], req_id: "x", idem: null }, 60);
  assert.throws(() => verifyToken(b.publicKey, token), TokenError);
});

test("manifest parses LOGIC.md and routes match", () => {
  const routes = loadManifest(path.join(ROOT, "LOGIC.md"));
  assert.equal(routes.length, 4);
  const ids = routes.map((r) => r.id).sort();
  assert.deepEqual(ids, ["orders", "orders.order_id", "orders.order_id.cancel", "orders.search"]);

  const create = routes.find((r) => r.pathTemplate === "/orders")!;
  assert.equal(create.method, "POST");
  assert.equal(create.idempotent, true);
  assert.deepEqual(create.statuses.sort(), [201, 400]);
  assert.deepEqual(create.toolsets, { "db-write": ["write_tool"] });

  const search = routes.find((r) => r.pathTemplate === "/orders/search")!;
  assert.deepEqual(search.toolsets, { "db-read": ["read_tool"] });
  assert.deepEqual(search.statuses, [200, 400]);
  assert.equal(search.idempotent, false);

  const cancel = routes.find((r) => r.pathTemplate === "/orders/{order_id}/cancel")!;
  assert.equal(cancel.idempotent, true);
  assert.deepEqual(cancel.statuses.sort(), [200, 404, 409]);
  assert.deepEqual(cancel.toolsets["db-read"], ["read_tool"]);
  assert.deepEqual(cancel.toolsets["db-write"], ["write_tool"]);
  const schema200 = cancel.schemas[200]!;
  const statusField = schema200.find((f) => f.name === "status")!;
  assert.equal(statusField.type, "literal");
  assert.equal(statusField.literal, "cancelled");

  const hit = matchRoute(routes, "GET", "/orders/ord_1001");
  assert.ok(hit);
  assert.equal(hit!.route.pathTemplate, "/orders/{order_id}");
  assert.deepEqual(hit!.params, { order_id: "ord_1001" });

  const cancelHit = matchRoute(routes, "POST", "/orders/ord_1001/cancel");
  assert.ok(cancelHit);
  assert.deepEqual(cancelHit!.params, { order_id: "ord_1001" });

  assert.equal(matchRoute(routes, "GET", "/orders/ord_1001/cancel"), null); // method mismatch
  assert.equal(matchRoute(routes, "DELETE", "/orders/ord_1001"), null);
});