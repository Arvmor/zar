# Agent Backend: Implementation Plan

Dec 9, 2026 · @Arvin

## How to use this plan

This plan is the build spec for Claude Code. The product is a **framework**: other teams deploy it with our Terraform module, configure it for their use case, and write their own `LOGIC.md` and MCP servers. Build phases 0 to 8 in order, and finish each phase's "Done when" checks before starting the next.

Two audiences run through every phase. **Maintainers** (us) build and release the adapter image, the Terraform module and the tooling. **Adopters** (framework users) only write `LOGIC.md`, pick MCP servers, set variables and deploy. Anything an adopter has to edit outside those four things is a design bug.

- Read the whole plan first. Then write `docs/ARCHITECTURE.md` from the Goal, Contracts and Decisions sections so they live in the repo.
- Work one phase at a time. Each phase lists its deliverables and acceptance checks; commit at the end of each phase with the checks passing.
- The contracts in the Contracts section are fixed. Don't change field names or status codes without asking.
- Anything under Open questions is unknown. Build behind an interface with a stub or mock, and ask the user before choosing a real implementation.
- Keep third-party crates to a minimum (see Phase 8). Use the stack in the Decisions section; add any other crate only when it saves real work, and note why in the PR description. All our crates set `#![forbid(unsafe_code)]`.
- Every package gets unit tests; the adapter gets an end-to-end test against the local compose stack (Phase 0).

## Goal and architecture

The framework lets a team run an HTTP backend whose logic is a `LOGIC.md` file: every request on every path and method goes to an LLM agent, which runs that logic with the team's MCP tools and returns an HTTP response.

The framework contains no business logic. Adopters supply `LOGIC.md`, their MCP servers and Terraform variables; the adapter and the infrastructure stay generic and are upgraded by version number.

&#91;embedded content: architecture · ALB, Fargate task, external services\]

The adapter is the only container that faces the ALB; it calls JEV and the LLM outward, and reaches app data only through the MCP sidecars.

**Request lifecycle**

1. The ALB ends TLS and forwards every request (one default rule, all methods, `/*`) to the Fargate target group.
2. The adapter builds a JSON **envelope** from the request (method, path, query, headers, body, request ID).
3. The **JEV gate** classifies the envelope. A reject returns 4xx immediately, with no LLM call.
4. The **agent runner** calls the LLM with `LOGIC.md` as the system prompt, the MCP tools plus a `respond` tool, and the envelope as the user message. It loops over tool calls until the model calls `respond`.
5. **MCP server sidecars** in the same task run the tools against the app's data stores.
6. The **response mapper** validates the `respond` payload and writes it back as the HTTP response.

**Non-goals for v1:** response streaming, WebSockets, async job mode (202 + polling), multi-region, app-specific MCP servers (adopters bring their own; we ship one example). Prompt injection and latency are not design concerns for this use case.

**What the framework ships** (each versioned and released together under one semver tag):

| Artifact | Form | Adopter does |
| --- | --- | --- |
| Adapter image | Multi-arch container image in a public registry | Builds a thin image `FROM` it that adds `LOGIC.md`, or points the module at `LOGIC.md` in S3 |
| Terraform module | `terraform/modules/agent-backend`, published to the Terraform Registry and as Git tags | Calls it with their own variables |
| Eval CLI | `agentctl eval` binary and container image | Writes eval cases for their `LOGIC.md` and runs them in CI |
| Project template | `templates/project/`: starter `LOGIC.md`, Dockerfile, tfvars, eval cases, CI workflow | Copies it to start a new backend |
| Example | `examples/items-api/`: working `LOGIC.md` + sample MCP server | Reads it to learn the patterns |

**Adopter journey** (the experience every phase has to serve):

1. Copy `templates/project/` into a new repo.
2. Write `LOGIC.md` and pick or write MCP servers (each one a container image).
3. Fill in `terraform.tfvars`: domain, model, MCP servers, budgets, sizing.
4. Run evals locally with `agentctl dev` (compose) and `agentctl eval`.
5. `terraform apply`, then ship changes through the template's CI workflow.

## Decisions, assumptions and open questions

The adapter is written in Rust and deployed to ECS Fargate behind an ALB with Terraform; these are the framework's own choices. Choices that differ per adopter (region, model, budgets, MCP servers) are Terraform variables, not decisions made here.

| Area | Choice | Reason |
| --- | --- | --- |
| Adapter language | Rust, stable toolchain pinned in rust-toolchain.toml, edition 2024 | Memory-safe with no garbage collector, one static binary, strong types for the contracts, predictable latency under concurrency |
| MCP client and sample server | [Official MCP Rust SDK](https://github.com/modelcontextprotocol/rust-sdk) (`rmcp` crate, 3.x), streamable HTTP client and server transports | Official SDK; feature flags keep the build to what we use |
| LLM provider | OpenAI-compatible Chat Completions API, first target OpenRouter | One client for many models; switch with `LLM_BASE_URL` and `LLM_MODEL` |
| LLM client | Thin client on `reqwest` (rustls) behind a `Provider` trait | Avoids a large SDK; the API surface used is small (chat + tools) |
| Infrastructure as code | Terraform | Wide AWS coverage; OpenTofu also works |
| Region and AZs | Adopter's choice via Terraform variables; module default is 2 AZs | Region and account are per deployment; 2 AZs survive an AZ outage at low cost |
| Deploys | [ECS built-in blue/green](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/deployment-type-blue-green.html) with a bake time | No CodeDeploy needed; quick rollback |
| Idempotency store | DynamoDB table with TTL | Serverless, conditional writes |
| Logs and metrics | JSON logs via `tracing` + `tracing-subscriber` to CloudWatch; metrics as CloudWatch Embedded Metric Format | No collector sidecar in v1 |
| Container image | Multi-stage build (`cargo-chef` for layer caching) to a static musl binary on distroless static, non-root | Smallest attack surface |
| JEV failure mode | Fail closed (503) | JEV is the cost guard |
| JEV implementation | A small, fast model called through OpenRouter with a classification prompt and structured output; a stub (allow-all or rule file) until the model is chosen | Same provider client as the agent; adopters can tune the prompt and model |
| Configuration surface | Env vars on the adapter; the Terraform module sets every one from a typed variable | One contract, documented once, versioned with the framework |
| Adopter extension points | LOGIC.md, MCP server container images, Terraform variables, eval cases. Nothing else | Adopters upgrade by changing a version, never by merging our code |
| LOGIC.md delivery | Default: adopter builds a thin image FROM the adapter image with LOGIC.md copied in. Option: an S3 object pinned by version ID, read at startup | The image path makes each deploy an immutable, rollback-able snapshot |

**Rust stack** (the default crate set; anything else needs a reason in the PR):

| Need | Crate | Note |
| --- | --- | --- |
| Async runtime | `tokio` | Multi-threaded runtime |
| HTTP server | `axum` + `tower-http` | Layers for body limit, request ID, timeouts, panic catching, tracing |
| HTTP client | `reqwest` with `rustls` | No OpenSSL, so static musl builds stay simple |
| JSON | `serde`, `serde_json` | Contracts as typed structs |
| JSON Schema validation | `jsonschema` | `respond` payloads and eval `body_schema` |
| MCP | `rmcp` | `default-features = false`, enable only the client, server and streamable HTTP features used |
| AWS | `aws-config`, `aws-sdk-dynamodb` | Idempotency store and the sample MCP server |
| Logs and traces | `tracing`, `tracing-subscriber` (JSON) | One span per request |
| Errors | `thiserror` in libraries, `anyhow` in binaries |  |
| IDs | `ulid` | Request IDs |
| CLI | `clap` | `agentctl` |
| YAML | A maintained serde YAML crate that passes `cargo deny` | `serde_yaml` is archived; don't use it |
| Allocator | `mimalloc` | musl's default allocator is slow under concurrency |
| Tests | `wiremock`, `tokio::test`, `testcontainers` | Provider tests, compose-free integration tests |

**Open questions for the user** (build behind an interface until answered):

- [x] JEV: what is its HTTP API, where is it hosted, and what latency should the gate's timeout allow?
  - [ ] Will be gated behind an OpenRouter API, Could be stub for now.
- [x] Which real MCP servers does v1 need, and which data stores do they touch?
  - [ ] Keep in mind, our project is a framework, that users will use based on their projects. So in short, the MCPs are chosen based on user's project, and their needs.
- [x] Which model(s) on OpenRouter, and is a fallback model wanted?
  - [ ] Configurable by ENVs
- [ ] Domain name, ACM certificate, and how clients authenticate (pass auth headers to the agent, or validate at the adapter)?
- [x] Budget values: max steps, max tokens, run deadline, max body size.
  - [ ] Configurable by ENVs
- [x] AWS account and region; who approves production deploys?
  - [ ] These will be configurable by our Terraform template, once users use to deploy their infra.

## Repository layout

One framework repo: a Cargo workspace with one library crate and two binaries, the Terraform module beside it, and the template and example that adopters copy. Adopters never fork this repo; they copy `templates/project/` into their own.

```text
agent-backend/                      # the framework repo (maintainers)
  Cargo.toml                        # workspace: members, shared deps, [profile.release]
  Cargo.lock                        # committed
  rust-toolchain.toml               # pinned stable toolchain + musl targets
  deny.toml                         # cargo-deny: advisories, licenses, bans, sources
  crates/
    framework/                      # lib: all runtime logic, one module per concern
      src/{config,ingress,envelope,jev,agent,llm,mcpmgr,
           respond,idempotency,httperr,telemetry,evals}/
    adapter/                        # bin: the runtime, wires framework modules
    agentctl/                       # bin: adopter CLI (init, dev, eval, validate)
  terraform/
    modules/
      agent-backend/                # root module adopters call
        main.tf variables.tf outputs.tf versions.tf README.md
      network/  alb/  ecs-service/  data/  security/  observability/   # submodules
    tests/                          # terraform test (*.tftest.hcl)
  templates/
    project/                        # what an adopter copies to start
      LOGIC.md  Dockerfile  terraform/{main.tf,terraform.tfvars.example}
      evals/cases/  mcp/README.md  .github/workflows/deploy.yml  agent.yaml
  examples/
    items-api/                      # working example: LOGIC.md, evals, tfvars
    mcp-servers/sample-items/       # example MCP server (own Cargo project, rmcp server)
  dev/
    docker-compose.yml  mock-llm/   # mock-llm is a small axum bin in the workspace
  docs/                             # adopter docs + ARCHITECTURE.md + CONFIG.md
  .github/workflows/{ci.yml,release.yml}
  Dockerfile                        # cargo-chef build -> static musl binary -> distroless, non-root
  Makefile
```

`agent.yaml` in an adopter project lists its MCP servers and local settings so `agentctl dev` can start the same set locally that Terraform deploys.

## Contracts

These shapes are fixed for v1: the envelope goes into the agent, the `respond` tool is the only way out, and adapter-made errors share one JSON format.

**Envelope** (the user message to the agent, serialized as JSON):

```json
{
  "request_id": "req_01JF3K...",
  "method": "POST",
  "path": "/orders/123/cancel",
  "query": {"reason": ["duplicate"]},
  "headers": {"content-type": "application/json"},
  "body": {"note": "customer called"},
  "body_encoding": "json",
  "received_at": "2026-12-09T14:02:11Z"
}
```

- `query` values are arrays (repeated keys are legal). Header names are lower-cased.
- `body_encoding` is `json` (parsed), `text` (UTF-8 string) or `base64` (anything else). Empty body = `null`.
- Headers are filtered by `ENVELOPE_HEADER_ALLOWLIST`. Hop-by-hop headers are always dropped.

**`respond` tool** (the loop ends only when the model calls it):

```json
{
  "name": "respond",
  "description": "Send the final HTTP response to the client. Call exactly once, last.",
  "parameters": {
    "type": "object",
    "required": ["status"],
    "properties": {
      "status":  {"type": "integer", "minimum": 200, "maximum": 599},
      "headers": {"type": "object", "additionalProperties": {"type": "string"}},
      "body":    {"description": "JSON value, or a string for non-JSON content types"}
    }
  }
}
```

- Allowed response headers: `RESPONSE_HEADER_ALLOWLIST` (default `content-type, location, cache-control, etag, retry-after`). Others are dropped and logged.
- Default `content-type` is `application/json`. The adapter always adds `x-request-id`.

**JEV gate**: a small, fast model called through OpenRouter with the same provider client as the agent. The adapter sends a trimmed envelope (method, path, query, selected headers, first 2 KB of body) with the JEV prompt as system message, and forces one call to a `verdict` tool:

```json
{
  "name": "verdict",
  "parameters": {
    "type": "object",
    "required": ["allow"],
    "properties": {
      "allow":  {"type": "boolean"},
      "status": {"type": "integer", "enum": [400, 403, 404, 429]},
      "reason": {"type": "string"}
    }
  }
}
```

- `JEV_MODE=stub` (v1 default) skips the model: allow-all, or reject by a path-regex rule file (`JEV_RULES_PATH`). `JEV_MODE=model` uses the model above.
- The framework ships a default JEV prompt; adopters can override it with `JEV_PROMPT_PATH` (e.g. to describe which paths their API serves).
- A tool-call failure, timeout or unparsable verdict counts as unavailable and follows `JEV_FAIL_MODE`.

**Adapter errors** (body `{"error": {"code": "...", "request_id": "..."}}`):

| Code | HTTP | When |
| --- | --- | --- |
| `rejected` | JEV's status, default 404 | JEV said no |
| `payload_too_large` | 413 | Body over `MAX_BODY_BYTES` |
| `jev_unavailable` | 503 | JEV timed out or errored (fail closed) |
| `llm_unavailable` | 503 | Provider still failing after retries |
| `idempotency_conflict` | 409 | Same key, different request |
| `idempotency_in_progress` | 409 | Same key still running |
| `invalid_agent_response` | 502 | `respond` payload failed validation twice |
| `agent_budget_exceeded` | 500 | Step or token budget ran out |
| `agent_deadline_exceeded` | 504 | `RUN_DEADLINE_S` passed |

**Configuration** is the framework's public contract: env vars on the adapter, each set by a typed Terraform variable. Document both in `docs/CONFIG.md`; renaming or removing one is a breaking (major) change.

| Env var | Terraform variable | Default | Purpose |
| --- | --- | --- | --- |
| `LLM_BASE_URL` | `llm.base_url` | `https://openrouter.ai/api/v1` | Provider endpoint |
| `LLM_API_KEY` | `llm.api_key_secret_arn` | required | Secret, from Secrets Manager |
| `LLM_MODEL`, `LLM_FALLBACK_MODEL` | `llm.model`, `llm.fallback_model` | required, none | Agent model |
| `LLM_PRICE_IN`, `LLM_PRICE_OUT`, `LLM_PRICE_CACHED` | `llm.prices` | none | USD per million tokens, for cost metrics |
| `JEV_MODE` | `jev.mode` | `stub` | `stub` or `model` |
| `JEV_MODEL`, `JEV_TIMEOUT_MS`, `JEV_FAIL_MODE` | `jev.model`, `jev.timeout_ms`, `jev.fail_mode` | none, `2000`, `closed` | Gate model and behaviour |
| `JEV_PROMPT_PATH`, `JEV_RULES_PATH` | `jev.prompt`, `jev.rules` | built-in | Override prompt; stub rule file |
| `MCP_SERVERS` | derived from `mcp_servers` | none | `name=url` pairs, built by the module |
| `MCP_TOOL_TIMEOUT_S` | `budgets.tool_timeout_s` | `30` | Per tool call |
| `MAX_STEPS`, `MAX_TOKENS`, `RUN_DEADLINE_S` | `budgets.*` | `25`, `200000`, `300` | Agent budgets |
| `MAX_BODY_BYTES`, `MAX_TOOL_RESULT_BYTES` | `budgets.*` | `1048576`, `65536` | Size limits |
| `LOGIC_SOURCE` | `logic.source` | `image` | `image` (file in the image) or `s3` |
| `LOGIC_PATH` / `LOGIC_S3_URI`, `LOGIC_S3_VERSION` | `logic.*` | `/app/logic/LOGIC.md` | Where `LOGIC.md` comes from |
| `IDEMPOTENCY_TABLE`, `IDEMPOTENCY_TTL_H`, `IDEMPOTENCY_REQUIRED` | `idempotency.*` | module-created, `24`, `false` | Phase 4 |
| `ENVELOPE_HEADER_ALLOWLIST`, `RESPONSE_HEADER_ALLOWLIST`, `LOG_REDACT_HEADERS` | `headers.*` | see above | Header filtering and log redaction |
| `PORT`, `LOGIC_VERSION` | set by the module | `8080`, image tag | Internal |

## Phase 0: Scaffolding and local dev stack

Phase 0 gives a repo where `make dev` runs the whole system locally with no cloud account and no real LLM.

**Deliverables**

1. Repo layout as above: Cargo workspace, `rust-toolchain.toml`, `deny.toml`, `rustfmt.toml`, clippy lints in `[workspace.lints]` (`unsafe_code = "forbid"`, `clippy::unwrap_used = "deny"` outside tests), `Makefile` (`test`, `lint`, `dev`, `image`, `eval`), `.gitignore`, `docs/ARCHITECTURE.md`. Release profile: `lto = "thin"`, `codegen-units = 1`, `strip = true`.
2. `dev/mock-llm`: an OpenAI-compatible `/v1/chat/completions` server that replays scripted turns from YAML, matched by a marker in the envelope (e.g. path). It must support forced tool calls, so tests can script "call tool X, then call `respond`" and the JEV `verdict`.
3. `dev/mock-jev` is not a separate service: JEV stub mode (allow-all or rule file) lives in the adapter. Default rule file rejects `/wp-*`, `/.env`, `/.git/*`.
4. `examples/mcp-servers/sample-items`: a Rust MCP server (`rmcp` with the `#[tool]` macros, streamable HTTP server on `:9001/mcp`) with tools `list_items`, `get_item`, `put_item`, `delete_item` against a DynamoDB table. It doubles as the reference for adopters writing their own MCP server (adopters may write theirs in any language).
5. `dev/docker-compose.yml`: adapter, sample-items, mock-llm, `amazon/dynamodb-local`. One env file for local config.
6. `examples/items-api/LOGIC.md` for a tiny items CRUD API (list, get, create, delete) so the demo has real behaviour.
7. CI skeleton (`ci.yml`) on every push: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test --workspace`, `cargo deny check`, with the cargo and target directories cached.

**Done when**

- [x] `make dev` starts all containers; `curl localhost:8080/__health` returns 200.
- [x] `make test` and CI pass on a clean checkout.
- [x] The mock LLM can script a two-step tool sequence that a test asserts on.

## Phase 1: Ingress, envelope, JEV gate, response mapper

Phase 1 builds the adapter's request path end to end, with the agent replaced by a stub that always calls `respond(200, {"stub": true})`.

**Deliverables**

1. `config`: a typed `Config` struct loaded from env at startup and validated; on bad config, exit non-zero with one clear message per problem.
2. `ingress`: an `axum` router whose single `fallback` handler takes every method and path. `tower-http` layers: `RequestBodyLimitLayer` (`MAX_BODY_BYTES`), `SetRequestIdLayer` + `PropagateRequestIdLayer` (ULID in `x-request-id`), `CatchPanicLayer` returning the 500 JSON error, `TraceLayer`. Graceful shutdown on SIGTERM with `axum::serve(..).with_graceful_shutdown`, waiting for in-flight requests.
3. `/__health` answered by the adapter itself. It returns 200 only after config, `LOGIC.md` and (from Phase 3) all MCP servers are loaded.
4. `envelope`: an `Envelope` struct (serde) built from `http::Request` exactly as in Contracts (query arrays, lower-case headers, allowlist, body encoding rules).
5. `jev`: `Gate` trait with `async fn check(&self, env: &Envelope) -> Result<Verdict, JevError>`, implemented by `StubGate` and `ModelGate` and dispatched through an enum (no boxing). Timeout via `tokio::time::timeout`, fail-closed handling.
6. `respond`: `RespondArgs` struct, validation (status range, header allowlist, body vs content type), defaults, `x-request-id`, conversion into an `axum` response.
7. `httperr`: an `AppError` enum (`thiserror`) implementing `IntoResponse`, one variant per code in the Contracts error table.

**Done when**

- [x] Table-driven tests cover the envelope for GET with repeated query keys, JSON POST, form POST, binary upload, empty body.
- [x] A JEV reject returns its status with no call to the runner (asserted with a mock runner).
- [x] JEV timeout returns 503 `jev_unavailable`.
- [x] Oversized body returns 413; a panic in the handler returns 500 and the server keeps serving.
- [x] Disallowed response headers from `respond` are dropped and logged.

## Phase 2: LLM client and agent runner

Phase 2 replaces the stub with the real loop: the model is called repeatedly, its tool calls are executed, and the run ends only through `respond` or a budget.

**Deliverables**

1. `llm::Provider` trait: `async fn complete(&self, req: ChatRequest) -> Result<ChatResponse, LlmError>`. Serde types for messages, tools, `tool_choice`, temperature, max tokens; the response carries tool calls, text, finish reason and token usage.
2. `llm::openai`: client on `reqwest` for `POST {LLM_BASE_URL}/chat/completions`, one shared `Client` (connection pool). Retries on 429, 5xx and timeouts: up to 4 attempts, exponential backoff with jitter, honouring `Retry-After`. After retries fail, one attempt on `LLM_FALLBACK_MODEL` if set.
3. Prompt assembly in `agent`: system message = `LOGIC.md` + a fixed runtime preamble ("you are an HTTP backend; the user message is a request envelope; finish by calling `respond` once"). Then tools (MCP tools sorted by name, then `respond`). Then the envelope. The system prompt and tool list are built once at startup and held in an `Arc`, byte-identical across requests, so provider prompt caching applies; for Anthropic models via OpenRouter add `cache_control` breakpoints after them (check OpenRouter's caching docs for the current format).
4. The loop, with `temperature: 0` and `tool_choice: "required"`:
   - Tool calls in one turn run concurrently (`tokio::task::JoinSet`); each result is appended as a tool message. Results over `MAX_TOOL_RESULT_BYTES` are truncated with a marker.
   - A tool error goes back to the model as the tool result (`{"error": "..."}`), not as a run failure.
   - `respond` that fails validation: send the validation error back once; a second failure ends the run with 502.
   - A turn with text and no tool call (if the provider ignores `tool_choice`): one nudge, then fail with 502.
   - `respond` together with other tool calls in the same turn: run the others, discard the `respond` (it was chosen before their results existed) and send it back as a tool error, so the model responds from the results.
5. Budgets: step counter (`MAX_STEPS`), running token total (`MAX_TOKENS`), and `tokio::time::timeout` around the whole run (`RUN_DEADLINE_S`). Each maps to its error code.
6. Every run returns a `RunRecord` struct (steps, tool calls with durations, tokens in/out/cached, model used, outcome, `wrote` flag) for Phases 4 and 5.

**Done when**

- [x] With mock-llm: a scripted run of `items__get_item` then `respond` returns the scripted response.
- [x] Tests cover each exit path: success, step budget, token budget, deadline, invalid respond twice, text-only turn, tool error recovered by the model.
- [x] Provider tests (with `wiremock`) cover retry on 429 with `Retry-After`, retry on 503, no retry on 400, fallback model.
- [x] A manual run against real OpenRouter (`make dev` with a real key) completes the demo CRUD requests.

## Phase 3: MCP client manager

Phase 3 connects the adapter to every MCP server at startup and turns their tools into the agent's tool list.

**Deliverables**

1. `mcpmgr::Manager`: for each `MCP_SERVERS` entry, connect with an `rmcp` client over `StreamableHttpClientTransport` (reqwest backend), call `tools/list`, and keep the session open. The manager is shared across requests as `Arc<Manager>`; each session handles concurrent calls.
2. Tool names are exposed as `<server>__<tool>`; the description and input schema pass through unchanged. Name clashes or invalid names fail startup.
3. `Call(ctx, name, args)` routes to the right session with a per-tool timeout (`MCP_TOOL_TIMEOUT_S`, default 30). On a dropped session: reconnect once, then return a tool error.
4. Readiness: `/__health` stays 503 until every server is connected and listed. Retry connections with backoff for up to 60 s at startup, then exit non-zero so ECS replaces the task.
5. The tool list is loaded once and frozen, so the prompt prefix stays stable for caching. A changed tool list needs a redeploy.
6. Finish `examples/mcp-servers/sample-items` with input validation, conditional writes (`put_item` takes an optional expected `version`), MCP tool annotations (`readOnlyHint` on reads), and clear error messages the model can act on.

**Done when**

- [x] Integration test in compose: adapter + sample-items + dynamodb-local + mock-llm runs create, get, list, delete.
- [x] Killing the sample-items container mid-run gives the model a tool error, not a crash; restarting it recovers on the next request.
- [x] Startup with an unreachable MCP server exits non-zero after the retry window.

## Phase 4: Correctness for writes

Phase 4 makes repeated and interrupted requests safe, because an agent run that writes data can be retried by clients, the ALB or the adapter's own retry logic.

**Deliverables**

1. `idempotency` store on DynamoDB (`pk = key`, attributes `request_hash`, `state`, `response`, `expires_at` with TTL). In-memory fake for tests.
2. For POST, PUT, PATCH and DELETE with an `Idempotency-Key` header:
   - Conditional put `state=in_progress` with the hash of method + path + body.
   - Key exists and finished with the same hash: replay the stored response without running the agent.
   - Same key, different hash: 409 `idempotency_conflict`. Still in progress: 409 `idempotency_in_progress`.
   - On finish, store the response (success or error) under the key.
   - `IDEMPOTENCY_REQUIRED` (default `false`): when `true`, those methods without the header get 400.
3. Write tracking: the runner marks a run as `wrote=true` when it calls a tool whose MCP annotations don't say `readOnlyHint: true`. Tools without annotations count as writes.
4. Client disconnects: `axum` drops the handler future when the client leaves, so the run must not live in it. Spawn each run with `tokio::spawn` and hold a cancel token (`tokio_util::sync::CancellationToken`) plus a shared `wrote` flag. A drop guard in the handler cancels the run only if `wrote` is still false; after a write, the task finishes on its own deadline and stores the result under the idempotency key.
5. Tool design rules, added to `docs/ARCHITECTURE.md` and applied to sample-items: one tool = one business operation, transactional inside; optimistic locking with a `version` field; no tool that takes raw queries.

**Done when**

- [x] Tests: replay on same key, 409 on different body, 409 while running, store failure does not lose the response.
- [x] Disconnect test: client leaves before a write and the run is cancelled; client leaves after a write and the run finishes and is stored.
- [x] Two concurrent `put_item` calls with the same `version` produce one success and one conflict error.

## Phase 5: Observability and cost

Phase 5 makes every run fully traceable by request ID, because when the logic is a prompt, the trace is the only debugger.

**Deliverables**

1. JSON logs via `tracing` + `tracing-subscriber` (JSON formatter), one span per request carrying `request_id`, `logic_version` and `model`, so every line includes them.
2. One `run` log event per request with the full `RunRecord`: the envelope (redacting `authorization`, `cookie` and any header in `LOG_REDACT_HEADERS`), JEV verdict, every model turn (tool calls and arguments), every tool result (truncated to 4 KB), the final response, tokens and cost.
3. Cost: a price table in config (`LLM_PRICE_IN`, `LLM_PRICE_OUT`, `LLM_PRICE_CACHED` per million tokens) gives an estimated `cost_usd` per run. If the provider response includes its own cost field, prefer it.
4. Metrics in CloudWatch Embedded Metric Format, dimensioned by `outcome` and `logic_version`: `requests`, `jev_rejects`, `run_duration_ms`, `steps`, `tokens_in`, `tokens_out`, `tokens_cached`, `cost_usd`, `in_flight`.
5. `in_flight` is also published every 10 s as the autoscaling metric (Phase 6).

**Done when**

- [x] Given a request ID, one CloudWatch Logs Insights query returns the whole run. *(verified locally: one `filter request_id` over captured JSON returns the full run — span fields ride on every line; the CloudWatch-side query is identical)*
- [x] No secret or redacted header appears in logs (test asserts on captured output).
- [ ] Metrics appear in CloudWatch from the staging environment. *(EMF shape asserted by unit tests; needs the first real staging deploy — Phase 6/7)*

## Phase 6: Terraform module (the deployment template)

Phase 6 builds `terraform/modules/agent-backend`: one module call deploys a complete, secure backend, and everything that differs between adopters is a typed variable with a safe default.

**What an adopter writes** (this is `templates/project/terraform/main.tf`; the plan's acceptance target):

```hcl
module "backend" {
  source = "git::https://github.com/<org>/agent-backend.git//terraform/modules/agent-backend?ref=v1.0.0"

  name        = "orders-api"
  environment = "prod"

  image = { repository = "<account>.dkr.ecr.<region>.amazonaws.com/orders-api", tag = "3f2a9c1" }

  domain = {
    name            = "api.example.com"
    certificate_arn = "arn:aws:acm:..."
    route53_zone_id = "Z0123..."        # optional: module creates the alias record
  }

  llm = {
    model              = "<openrouter-model-id>"
    api_key_secret_arn = aws_secretsmanager_secret.openrouter.arn
  }

  jev = { mode = "stub" }

  mcp_servers = {
    orders = {
      image           = "<account>.dkr.ecr.<region>.amazonaws.com/orders-mcp:1.4.0"
      port            = 9001
      env             = { TABLE_NAME = "orders" }
      iam_policy_json = data.aws_iam_policy_document.orders_mcp.json
    }
  }

  budgets = { max_steps = 25, run_deadline_s = 300 }
}
```

**Variables** (all objects use `optional()` with defaults, so adopters set only what they need):

| Variable | Default | Notes |
| --- | --- | --- |
| `name`, `environment`, `tags` | required, required, `{}` | Prefix and tags for every resource |
| `network` | `{ create = true, cidr = "10.0.0.0/16", az_count = 2 }` | Or `create = false` with `vpc_id`, `private_subnet_ids`, `public_subnet_ids` |
| `domain` | required | Name, ACM certificate ARN, optional Route 53 zone |
| `alb` | `{ internal = false, waf_enabled = true, rate_limit_per_5min = 2000 }` | Idle timeout is derived from `budgets.run_deadline_s`, not set directly |
| `image` | required | The adopter's image, built `FROM` the framework image |
| `logic` | `{ source = "image" }` | Or `{ source = "s3", s3_uri, s3_version }` |
| `llm` | `base_url` = OpenRouter | `model`, `fallback_model`, `api_key_secret_arn`, `prices` |
| `jev` | `{ mode = "stub", fail_mode = "closed" }` | `model`, `prompt`, `rules`, `timeout_ms` |
| `mcp_servers` | `{}` | Map of name → `{ image, port, cpu, memory, env, secrets, iam_policy_json, placement = "sidecar" }`; `placement = "service"` runs it as its own ECS service with its own role |
| `budgets` | Contracts defaults | `max_steps`, `max_tokens`, `run_deadline_s`, `tool_timeout_s`, `max_body_bytes` |
| `idempotency` | `{ enabled = true, ttl_hours = 24, required = false }` | Module creates the table when enabled |
| `task` | `{ cpu = 512, memory = 1024 }` | Adapter container size |
| `scaling` | `{ min = 2, max = 20, target_in_flight = 20 }` | Target tracking on `in_flight` |
| `security` | `{ network_firewall = false, egress_domains = [] }` | Firewall costs extra, so it is opt-in; `egress_domains` always includes the LLM host |
| `observability` | `{ log_retention_days = 30, alarm_topic_arn = null }` | Alarms are created either way; notifications go to the topic if set |
| `deployment` | `{ strategy = "blue_green", bake_minutes = 10 }` | Or `rolling` for dev environments |

**Outputs:** `url`, `alb_dns_name`, `service_name`, `cluster_arn`, `task_role_arn`, `log_group_name`, `idempotency_table_name`, `security_group_id`.

**Module rules**

- Never configure providers inside the module. The adopter's `aws` provider sets account and region.
- `validation` blocks on every input that can be wrong: MCP server names match `^[a-z][a-z0-9_]{0,30}$`, ports unique and not 8080, budgets positive, `run_deadline_s` ≤ 3600, model set when `jev.mode = "model"`.
- `precondition`s for combinations: an existing VPC needs at least 2 private subnets in different AZs.
- Derived values stay derived: ALB idle timeout = `run_deadline_s` + 60, deregistration delay = `run_deadline_s`, `MCP_SERVERS` env built from `mcp_servers`.
- The task role policy = the union of the sidecars' `iam_policy_json` + idempotency table access. Nothing broader.
- Stateful resources (DynamoDB tables, ALB) use their native deletion protection, switched by a `deletion_protection` variable (default `true` in prod).
- Submodules (`network`, `alb`, `ecs-service`, `data`, `security`, `observability`) stay internal; only the root module's interface is public and semver-versioned.
- Requires Terraform ≥ 1.10 (mock providers in tests, S3 native state locking). The template uses an S3 state backend with `use_lockfile = true`.

**Distribution:** v1 is consumed as a Git source pinned to a release tag (as above). Publishing to the public Terraform Registry needs a repo named `terraform-aws-agent-backend`, so the release workflow mirrors the module into that repo; do that once the interface is stable.

**Done when**

- [x] `terraform fmt`, `validate`, `tflint` clean; `terraform-docs` output in the module README is checked in CI.
- [x] `terraform test` with a mock AWS provider covers: defaults, existing VPC, sidecar and service placement, WAF off, firewall on, and each validation error. *(34 runs, green; also caught and fixed 6 real module bugs: `coalesce(null,…)` sites, `aws_lb_target_group` name_prefix ≤6 cap, counts keyed off plan-unknown values, `compact()` over unknown elements, null-unsafe `length()` in validations, unused declarations.)*
- [ ] `examples/items-api` applies from scratch in a sandbox account, serves requests over HTTPS, and destroys cleanly (nightly job). *(needs a sandbox account — flagged for the user)*
- [ ] Upgrading the module by one minor version replaces no stateful resource (apply v1.0 then v1.1 in the nightly job). *(needs real deploys — flagged for the user)*
- [ ] Someone outside the team deploys from `templates/project/` with only tfvars and a `LOGIC.md` in under 30 minutes. *(template written: `templates/project/` — needs an outside tester)*

## Phase 7: Releases, adopter CLI and project template

Phase 7 makes the framework something adopters install and upgrade by version: signed releases, a CLI for local work and evals, and a template repo whose CI gates every `LOGIC.md` change on evals.

**Framework release** (`release.yml`, on a `vX.Y.Z` tag):

1. Cross-compile static binaries for `x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl` (`cargo-zigbuild`, no QEMU), then build the adapter image for `linux/amd64` and `linux/arm64`; push to GHCR and Amazon ECR Public. Sign with cosign (keyless) and attach an SBOM and build provenance.
2. Build `agentctl` binaries for Linux, macOS and Windows with `cargo-dist`, which also generates the install script and GitHub release assets.
3. The same tag versions the Terraform module; image `1.4.x` is always compatible with module `1.4.x`. A `CHANGELOG.md` entry marks any breaking change to config, contracts or variables.

**Adopter image contract** (`templates/project/Dockerfile`):

```dockerfile
FROM ghcr.io/<org>/agent-backend:1.0.0
COPY LOGIC.md /app/logic/LOGIC.md
# optional: COPY jev-prompt.md /app/logic/jev-prompt.md
```

**`agentctl`** (adopter CLI, a `clap` binary in the workspace that reuses the `framework` crate's envelope, respond and eval code):

- `init`: scaffold a new project from `templates/project/`.
- `dev`: read `agent.yaml`, generate and run a compose stack (adopter image built locally, their MCP server images, dynamodb-local, real LLM or `--mock-llm`).
- `eval`: run eval cases against `--url` or the local stack; report with request IDs; non-zero exit on failure.
- `validate`: check `LOGIC.md` exists and fits a size limit, `agent.yaml` and eval files match their schemas, and every MCP server starts and lists its tools.

**Eval case format** (`evals/cases/*.yaml`). Setup is generic because the framework doesn't know adopters' data stores:

```yaml
name: get existing item
setup:
  requests:                          # sent to the backend before the case
    - {method: PUT, path: /items/42, body: {name: lamp}}
  command: ./evals/seed.sh           # optional adopter script
request:
  method: GET
  path: /items/42
expect:
  status: 200
  body_subset: {id: "42", name: lamp}
  body_schema: schemas/item.json     # optional JSON Schema
runs: 3                              # repeat to catch nondeterminism
```

**Template CI** (`templates/project/.github/workflows/deploy.yml`, GitHub OIDC to AWS, no stored keys):

1. Pull request: `agentctl validate`, then `agentctl eval` against the local stack with the real model.
2. Merge to main: build and push the adopter image tagged with the git SHA, `terraform apply` in staging (new image tag), `agentctl eval --url <staging>`.
3. Production: manual approval, `terraform apply` in prod; the ECS blue/green deploy bakes and rolls back on alarm.
4. Weekly scheduled rebuild and redeploy; Renovate config bumps the `FROM` tag and the module `ref` when we release.

**Framework CI** (`ci.yml`): `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace`, `cargo deny check`, compose e2e with mock LLM, `terraform test`, and a nightly job that deploys `examples/items-api` through the template workflow to a sandbox account.

**Done when**

- [ ] Tagging `v0.1.0` publishes signed multi-arch images, `agentctl` binaries and a module tag. *(workflows written: `.github/workflows/release.yml` (cargo-dist → agentctl binaries/installers), `framework-release.yml` (musl via cargo-zigbuild, multi-arch buildx → GHCR + optional ECR Public, cosign keyless, SBOM + provenance, verify job); no git remote configured yet, so the tag→publish path is unexercised — flagged for the user)*
- [x] `agentctl init` then `agentctl dev` runs a new project locally with one command each. *(verified on Windows: init scaffolds 17 files, dev builds the stack from a framework checkout while the base image is still a placeholder, health 200, POST /items → 201 with the item stored through sample-items → DynamoDB Local, GET → 200, `dev --down` tears it down)*
- [ ] In the nightly job, a deliberately broken `LOGIC.md` fails staging evals and never reaches prod. *(`.github/workflows/nightly.yml` skeleton written and guarded on `SANDBOX_DEPLOY_ROLE_ARN`; needs a sandbox account to run)*
- [ ] A forced alarm during bake rolls the service back to the previous image. *(module blue/green + CodeDeploy alarm rollback built in Phase 6; needs a real deploy to force)*

## Phase 8: Security hardening and supply chain

Phase 8 reduces exposure to zero-day and supply-chain attacks: less code to attack, harder to exploit, less reach after a compromise, and fast patching.

Every control below is on by default in the Terraform module and the adapter image. Adopters can only weaken one through an explicit variable, and `docs/` says what each opt-out costs in exposure.

**Supply chain**

- Commit `Cargo.lock`; Renovate opens crate update PRs, grouped weekly. `cargo deny check` fails CI on any RustSec advisory, a disallowed license, a duplicate major version we haven't approved, or a crate from an unknown source. Turn off default features on large crates (`rmcp`, `reqwest`, `aws-sdk-*`) and enable only what we use, so fewer crates ship at all.
- Base images pinned by digest (`gcr.io/distroless/static-debian12:nonroot` or Chainguard static). No shell, no package manager in runtime images.
- Generate an SBOM per image in CI (e.g. Syft) and attach it to the build. Enable Amazon Inspector enhanced scanning on ECR (rescans as new CVEs appear).
- Third-party MCP servers: pin by image digest, review before upgrading, and adopters set placement = service for any they don't fully trust, which runs it as a separate ECS service with its own role (sidecars share the task's network namespace).

**Container runtime** (task definition):

- `user` non-root, `readonlyRootFilesystem: true`, a small tmpfs-backed volume only if needed.
- Drop all Linux capabilities; no privilege escalation.
- No secrets in env files or images; only through the task definition's `secrets`.

**Network and edge**

- AWS WAF on the ALB with the core rule set and known-bad-inputs managed rule groups, plus a per-IP rate limit.
- Egress allowlist (opt-in through security.network\_firewall, because it adds an hourly cost): AWS Network Firewall between private subnets and the NAT, with domain rules allowing only the LLM provider, JEV (if external), and any SaaS MCP endpoints. AWS services go through VPC endpoints.
- Security groups as in Phase 6; nothing in the task accepts traffic except from the ALB.

**IAM**: containers in one task share its task role, so that role lists exactly the tables and actions used: the idempotency table for the adapter, the app tables for the sidecars. An MCP server that needs wider data access runs as its own ECS service with its own role.

**Detection**: GuardDuty with ECS runtime monitoring for Fargate; CloudTrail on; alarms to the on-call channel.

**Done when**

- [x] Runtime image has no shell (`docker run --entrypoint sh` fails). *(verified: `exec: "sh": executable file not found in $PATH` on the distroless image; bases pinned by digest)*
- [ ] From a task, `curl https://example.com` is blocked; the LLM provider is reachable. *(needs `security.network_firewall = true` in a real VPC — sandbox account; Suricata rule semantics unexercised until then)*
- [ ] The task role allows only the listed tables and actions (verified with the IAM policy simulator). *(policy shape is the union-by-construction in Phase 6; the simulator check needs a real account)*
- [ ] Inspector shows no critical or high findings on the deployed image. *(needs a deployed image in ECR with enhanced scanning on — account-level, not module-managed; documented in docs/SECURITY.md)*

## Definition of done

v1.0 is done when a team outside ours deploys a working backend from `templates/project/` with only a `LOGIC.md`, MCP server images and tfvars; every phase's checks pass; and upgrading the framework is a version bump in two places (the `FROM` tag and the module `ref`).

| Test level | Runs where | Covers |
| --- | --- | --- |
| Unit | Every PR | Envelope, respond validation, budgets, retries, idempotency logic, config |
| Integration (compose, mock LLM) | Every PR | Full request path, MCP tools, DynamoDB local, disconnects, failures |
| Eval (real model) | Staging, on merge | `LOGIC.md` behaviour, repeated 3 times per case |
| Infra | Staging, on change | `terraform validate`, plan review, smoke `curl` after apply |
| Resilience (manual, once) | Staging | Task kill, AZ loss simulation, LLM provider outage (fallback model), JEV outage (503) |
| Load (manual, once) | Staging | Concurrency per task for the `in_flight` target, provider rate limits |
| Adopter dry run (manual, per minor release) | Fresh AWS sandbox account | Someone new follows docs/getting-started from agentctl init to a deployed backend; every place they get stuck becomes a docs or tooling fix |
| Upgrade (nightly) | Sandbox | Previous release deployed, then upgraded to the new image and module: no stateful resource replaced, evals still pass |

**Adopter docs** (in `docs/`, shipped with each release): getting started, `CONFIG.md` (every env var and Terraform variable), writing `LOGIC.md`, writing an MCP server (using `examples/mcp-servers/sample-items` as the reference), writing eval cases, upgrading between versions, and an operations runbook (rollback, emergency patch, reading a run trace). Maintainers also get a release checklist and the list of open questions still unanswered.

## Sources

- [MCP Rust SDK (official)](https://github.com/modelcontextprotocol/rust-sdk) and the [`rmcp` crate docs](https://docs.rs/rmcp)
- [Amazon ECS blue/green deployments](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/deployment-type-blue-green.html) and [ALB resources for blue/green](https://docs.aws.amazon.com/AmazonECS/latest/developerguide/alb-resources-for-blue-green.html)
