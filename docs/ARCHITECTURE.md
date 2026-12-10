# Architecture

The agent-backend framework lets a team run an HTTP backend whose logic is a
`LOGIC.md` file: every request on every path and method goes to an LLM agent,
which runs that logic with the team's MCP tools and returns an HTTP response.

The framework contains no business logic. Adopters supply `LOGIC.md`, their MCP
servers and Terraform variables; the adapter and the infrastructure stay
generic and are upgraded by version number.

## Shape

```text
client ──HTTPS──▶ ALB ──▶ adapter task (Fargate)
                            │  envelope → JEV gate → agent runner → response mapper
                            │        │
                            │        ▼
                            │  MCP server sidecars (same task) ──▶ app data stores
                            ▼
                         LLM provider (OpenAI-compatible, e.g. OpenRouter)
```

The adapter is the only container that faces the ALB; it calls the LLM outward
and reaches app data only through the MCP sidecars.

## Request lifecycle

1. The ALB ends TLS and forwards every request (one default rule, all methods,
   `/*`) to the Fargate target group.
2. The adapter builds a JSON **envelope** from the request (method, path,
   query, headers, body, request ID).
3. The **JEV gate** classifies the envelope. A reject returns 4xx immediately,
   with no LLM call.
4. The **agent runner** calls the LLM with `LOGIC.md` as the system prompt, the
   MCP tools plus a `respond` tool, and the envelope as the user message. It
   loops over tool calls until the model calls `respond`.
5. **MCP server sidecars** in the same task run the tools against the app's
   data stores.
6. The **response mapper** validates the `respond` payload and writes it back
   as the HTTP response.

Non-goals for v1: response streaming, WebSockets, async job mode, multi-region.
Prompt injection and latency are not design concerns for this use case.

## Write correctness (Phase 4)

Agents are non-deterministic and clients retry, so writes need three guards:

1. **Idempotency keys.** For POST/PUT/PATCH/DELETE carrying an
   `Idempotency-Key` header, the ingress handler claims the key before the
   agent runs (`idempotency.rs`): claim → run → store the finished wire
   response. A retry with the same key *and* the same request hash replays the
   stored response without running the agent; a different body under the same
   key gets 409 `idempotency_conflict`; a key still running gets 409
   `idempotency_in_progress`. The request identity behind a key is SHA-256 of
   `method + path + body`. Two stores implement `IdempotencyStore`:
   `DynamoStore` (production, conditional put + TTL) and `MemoryStore` (dev /
   tests; unset `IDEMPOTENCY_TABLE`).
2. **Write tracking.** A tool call whose MCP `Tool.annotations.readOnlyHint`
   is not `true` counts as a write (no annotation = write). Once a run invokes
   a write tool, the run's shared `wrote` flag flips before the call is made.
3. **Client-disconnect safety.** Each run executes in a `tokio::spawn`ed task
   with a `CancellationToken`; the handler holds a drop guard. When axum drops
   the handler because the client left, the guard cancels the run *only while
   nothing has been written* — the claim is released so a retry starts fresh.
   After a write, the run finishes on its own deadline and stores its response,
   so a retry replays it instead of double-applying.

Failure policy: a *claim* failure fails closed (503 — a write whose key cannot
be claimed must not run); a *finish* failure is logged, never fatal (the client
must not lose its response because the store did).

**Additive error codes** (beyond the PLAN.md contract table, flagged for
review): `idempotency_key_required` (400, `IDEMPOTENCY_REQUIRED=true` and no
key) and `idempotency_unavailable` (503, fail-closed on store failure).

## MCP tool design rules

These rules keep agent-driven writes safe; `examples/mcp-servers/sample-items`
is the reference implementation:

- **One tool = one business operation.** A tool does one thing transactionally
  (create, update-with-check, delete). Never expose raw query or generic
  CRUD-passthrough tools: the agent composes business operations, not SQL.
- **Optimistic locking on mutable resources.** Every mutable resource carries
  a `version`; update tools take `expected_version` and fail with an actionable
  message (including the current version) when it does not match. The framework
  does not serialise agents against each other — the resource does.
- **Validate at the tool boundary.** Trim, length-check and reject empty inputs
  inside the MCP server, so a bad argument fails as a tool error result the
  agent can see and correct, not as corrupted data.
- **Annotate read-only tools** (`readOnlyHint = true`). The framework uses the
  annotation to decide what counts as a write for disconnect safety; an
  unannotated tool is treated as a write (conservative).

**Vendor SQL MCP servers** (e.g. Neon's remote MCP, via `MCP_SERVERS` +
`MCP_AUTH_<NAME>`) are a deliberate exception to "no raw query tools": no
custom server to build, at the price of the agent writing SQL. If you take it,
move the guarantees above into the database: scope the connection to one
project and the querying tools, pin a role with only the DML it needs, put
validation in constraints, keep each operation to one atomic statement, and
carry `version` columns for optimistic locking. `examples/twitter-api` is the
reference.

## Observability (Phase 5)

When the logic is a prompt, the trace is the only debugger, so every run is
fully reconstructable from its request ID:

- **JSON logs.** The adapter installs `tracing-subscriber` with the JSON
  formatter. A per-request span carries `request_id`, `logic_version` and
  `model`; the formatter emits span fields on every line, so one Logs Insights
  query — `filter request_id = "…"` — returns the whole run.
- **One `run` event per request** (target `agent_backend::run`): the envelope
  summary with redacted headers, the JEV verdict (the runner only ever sees
  `allow`; a reject short-circuits in ingress under the same request ID), every
  tool call with its arguments and result (4 KB each), tokens, cost, the final
  response status/body, and the outcome.
- **Redaction.** `LOG_REDACT_HEADERS` (default `authorization,cookie`) header
  values are replaced with `***` before anything is logged; a test asserts no
  secret value appears in captured output.
- **Cost.** `LLM_PRICE_IN/OUT/CACHED` (USD per million tokens) give an
  estimated `cost_usd`; a provider-supplied cost field wins when present.
- **EMF metrics.** Every request emits an Embedded Metric Format document
  dimensioned by `Outcome` and `LogicVersion`: `requests`, `run_duration_ms`,
  `jev_rejects`, `run_duration_ms`/`steps`/`tokens_*`/`cost_usd` per run, and
  `in_flight` republished every 10 s (the autoscaling metric). The CloudWatch
  agent turns these into metrics in production.

## Contracts

These shapes are fixed; changing one is a breaking (major) change. The
authoritative definitions live in `PLAN.md` §Contracts: the envelope, the
`respond` tool, the JEV `verdict` tool, the adapter error table, and the
configuration (env var) surface.

## Repository layout

| Path | What it is |
| --- | --- |
| `crates/framework` | lib: all runtime logic, one module per concern |
| `crates/adapter` | bin: the runtime, wires framework modules |
| `crates/agentctl` | bin: adopter CLI (init, dev, eval, validate) |
| `terraform/modules/agent-backend` | the module adopters call |
| `templates/project` | starter adopter project |
| `examples/items-api` | working example LOGIC.md + evals |
| `examples/mcp-servers/sample-items` | example MCP server (standalone Cargo project) |
| `dev/` | docker-compose local stack + mock-llm |
| `docs/` | adopter docs |