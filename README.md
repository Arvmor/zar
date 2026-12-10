# agent-backend

A framework for running an HTTP backend whose logic is a `LOGIC.md` file: every
request on every path and method goes to an LLM agent, which runs that logic
with your MCP tools and returns an HTTP response.

The framework contains no business logic. Adopters supply `LOGIC.md`, their MCP
servers and Terraform variables; the adapter and the infrastructure stay
generic and are upgraded by version number.

**Build status:** this repo is being built phase by phase from [PLAN.md](PLAN.md).
Phases 0–8 track that document; see its "Done when" checks per phase.

## Layout

| Path | What it is |
| --- | --- |
| `crates/framework` | lib: all runtime logic (envelope, JEV gate, agent runner, response mapper) |
| `crates/adapter` | bin: the runtime, wires framework modules; the only container facing the ALB |
| `crates/agentctl` | bin: adopter CLI (init, dev, eval, validate) |
| `terraform/modules/agent-backend` | the deployment module adopters call |
| `templates/project` | starter adopter project |
| `examples/items-api` | working example: items CRUD `LOGIC.md` |
| `examples/twitter-api` | Twitter-style backend on Neon Postgres via Neon's remote MCP (plain SQL, no custom MCP server) |
| `examples/mcp-servers/sample-items` | example MCP server (standalone Cargo project) |
| `dev/` | local dev stack: docker-compose + mock-llm |
| `docs/` | architecture + adopter docs |

## Local dev

Requires Docker and a Rust toolchain (pinned by `rust-toolchain.toml`).

```sh
make dev        # build + start adapter, sample-items, mock-llm, dynamodb-local
curl localhost:8080/__health
```

- adapter: `:8080`
- sample-items MCP server: `:9001/mcp`
- mock LLM (OpenAI-compatible, YAML-scripted): `:8081`
- DynamoDB Local: `:8000`

## Development

```sh
make test       # cargo test --workspace
make lint       # fmt check + clippy -D warnings + cargo deny
make fmt        # auto-format
```

All crates set `#![forbid(unsafe_code)]`; clippy denies `unwrap_used` outside
tests. Third-party crates beyond the stack table in PLAN.md need a reason in
the commit.