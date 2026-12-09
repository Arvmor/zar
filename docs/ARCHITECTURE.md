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