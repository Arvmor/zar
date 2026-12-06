# zar — agent-as-backend prototype

A working MVP of the architecture in [SPEC.md](./SPEC.md): HTTP requests pass
through deterministic glue, an LLM agent (the only non-deterministic step) runs
the route logic, and narrow MCP servers enforce containment. Reads **and**
writes are in scope for this prototype.

## Layout

| Piece | File | SPEC.md § |
|---|---|---|
| Behavior source of truth | `LOGIC.md` (route header blocks + prose) | §4 |
| Route manifest parser (glue never interprets prose) | `src/manifest.ts` | §4 |
| Glue HTTP edge: auth, body cap, rate limit, routing, envelopes, validation, traces | `src/glue/server.ts` | §3, §5 |
| Agent tool loop (manual loop; client-side for the MVP) | `src/glue/agent.ts` | §3 step 6, §8.4 |
| LLM provider abstraction (real: Anthropic SDK; mock: tests) | `src/glue/llm.ts` | §13 |
| Per-request Ed25519 MCP tokens | `src/tokens.ts` | §6.3 |
| MCP servers (`db-read` read-only DB role, `db-write`; generic `read_tool`/`write_tool`) | `src/mcp/server.ts`, `src/mcp/tools.ts` | §6, §7.4 |
| Response validation against route schemas | `src/validate.ts` | §5.2 |
| Seed script | `scripts/seed.ts` | — |
| Invariant tests (MCP layer, hostile args, no agent) | `test/invariants.test.ts` | §11 |
| Golden tests (full stack, scripted LLM) | `test/golden.test.ts` | §11 |

## Run it

```bash
npm install
npm run seed        # fresh staging DB + API keys in data/users.json
npm test            # invariants + golden suites (no API key needed)
npm start           # glue on :3000, MCP servers on :3101/:3102
```

Then, with an Anthropic credential available (`ant auth login` or
`ANTHROPIC_API_KEY`):

```bash
curl -H "Authorization: Bearer zar-alice-key" "http://127.0.0.1:3000/orders/search?q=widget"
curl -X POST -H "Authorization: Bearer zar-alice-key" -H "Idempotency-Key: $(uuidgen)" \
     -H "Content-Type: application/json" -d '{"reason":"changed my mind"}' \
     "http://127.0.0.1:3000/orders/ord_1001/cancel"
```

Model pin: `claude-opus-5-5` (override with `ZAR_MODEL`). Every request costs
real money in live mode — that's the experiment.

## What this MVP deliberately does differently from the spec (and why)

- **The tool loop runs client-side in the glue**, not as a provider-hosted MCP
  connector. The spec's server-side connector requires the MCP servers to be
  public HTTPS; the loop is isolated behind `LlmClient` + `runRoute()` so
  swapping is a glue-local change (SPEC.md §13 already prescribes this
  abstraction).
- **Auth is static API keys** (`data/users.json`). The identity the agent sees
  (`user_id` in the envelope) still comes only from the auth layer — the
  property that matters for containment testing.
- **Single process, three ports.** The read/write DB role split is real at the
  connection level (`db-read` opens SQLite read-only) but not at the process
  level yet.
- **MCP tokens are per-request Ed25519 JWTs** with `sub/aud/route/scopes/req_id/idem/exp≤60s`
  exactly as specified; the signing key is ephemeral per process start (a real
  deployment needs a KMS + rotation, SPEC.md §7.2).
- **Two-layer default-deny is implemented**: glue allowlist (layer 1) and
  MCP-side token scope checks (layer 2). The invariant tests prove layer 2
  holds even when layer 1 is bypassed.
- **Public, generic MCP tools only (prototype decision 2026-12-06)**: the
  bespoke per-route tools (`get_order`, `search_orders`, `cancel_order`) were
  retired; the only tools are the generic `read_tool` / `write_tool`, modelled
  on a public SQLite MCP: **any table is addressable, there is no tenancy
  scoping, no table allowlist and no rate caps.** New routes are served by the
  generic tools with no new MCP code (`POST /orders` was added that way). This
  deliberately deviates from the SPEC §6.1 hard rule ("no generic tools") and
  from §7.4 — and it means the SPEC's kill criterion ("any cross-tenant read
  that token scoping can't structurally prevent") is now *by design*: row
  visibility is enforced only by LOGIC.md prose, which is advisory. What the
  generic layer still enforces deterministically: parameterized access with
  table/column names validated against the schema (no raw-SQL path),
  Idempotency-Key requirement + dedupe on `(sub, route, idem, op)`, schema
  constraints (NOT NULL/UNIQUE/FK), and server-generated UUID `id` /
  `created_at` on inserts. What is prose-only now: tenancy, state machines,
  the 30-day cancel rule, per-user caps, and the refund-queue / email-outbox
  side effects the retired `cancel_order` performed (the tables still exist and
  are reachable via the generic tools, but nothing writes them automatically).
  `test/generic-tools.test.ts` pins both the enforced set and the
  deliberately-unenforced semantics.

## TODO

- [ ] **Result caching for read routes** — cache `(route_id, user_id, params, body-hash) → response` in SQLite with a short TTL (e.g. 30s), or invalidate on write to that user's rows. Collapses load-testing and golden-suite N-run latency to near-zero after the first call; makes the SPEC §10 cost table honest for reads. Opt-in as a route `mode: cached`.
- [ ] **Per-route LOGIC.md slices** — split `LOGIC.md` into per-route files (SPEC open question #4). Shrinks the system prompt from ~8k to ~1k tokens on simple routes (~3× cost reduction per the SPEC §10 formula); only agent routes pay.
- [ ] **Model tiering per route** — add a `model:` field to route header blocks; Haiku for fuzzy-but-simple routes (e.g. `search`), Opus only where proven necessary. Extends the existing snapshot pin to be per-route.

## Deferred (per prototype decision 2026-12-05)

Public HTTPS exposure / egress IP allowlisting, real auth (OIDC), KMS key
management, payments + email MCP servers, the adversarial suite against a real
model, replay/shadow testing, and the golden-suite N=20 runs (the harness here
runs scripted sequences; bump the loop count once a real key is wired).