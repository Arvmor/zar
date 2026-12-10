# Configuration

The adapter's configuration is its public contract: every env var below maps
to a typed Terraform variable (Phase 6). Renaming or removing one is a
breaking (major) change.

All vars are read at startup; any problem is reported (one message per
problem) and the adapter exits non-zero.

## LLM

| Var | Default | Meaning |
| --- | --- | --- |
| `LLM_BASE_URL` | `https://openrouter.ai/api/v1` | OpenAI-compatible chat-completions base URL. |
| `LLM_API_KEY` | — (required) | Bearer token for the provider. Never commit it. |
| `LLM_MODEL` | — (required) | Model slug, e.g. `anthropic/claude-opus-5.5`. |
| `LLM_FALLBACK_MODEL` | — | After the retry policy is exhausted, one attempt with this model. Only used for retryable failures (429/5xx/timeout). |
| `LLM_TOOL_CHOICE` | `auto` | `auto` works for every model. `required` is stricter, but models with mandatory extended thinking (the Claude 5 family via Anthropic) reject forced tool choice — leave those on `auto`. |
| `LLM_PRICE_IN` / `LLM_PRICE_OUT` / `LLM_PRICE_CACHED` | — | USD per million tokens, for cost metrics (Phase 5). |

Retry policy (fixed, not env): at most 4 attempts on 429/5xx/timeout,
exponential backoff with jitter (250ms base, 10s cap), `Retry-After`
honoured up to 120s.

Prompt caching: for `anthropic/`-prefixed slugs the system message carries a
`cache_control: ephemeral` block; cache hits show up in
`usage.prompt_tokens_details.cached_tokens`.

## JEV gate

| Var | Default | Meaning |
| --- | --- | --- |
| `JEV_MODE` | `stub` | `stub` (allow-all or rule file) or `model` (a small fast model). |
| `JEV_MODEL` | — | Required when `JEV_MODE=model`. Same provider client as the agent. |
| `JEV_TIMEOUT_MS` | `2000` | Gate timeout; timeout is a fail-closed 503. |
| `JEV_PROMPT_PATH` | built-in | Override the default JEV prompt (describe your API here). |
| `JEV_RULES_PATH` | — | Stub mode: one path regex per line, optional `\t` status (default 404), `#` comments. |

Fail mode is fixed in v1: closed (503 `jev_unavailable`).

## Agent budgets

| Var | Default | Meaning |
| --- | --- | --- |
| `MAX_STEPS` | `25` | Max provider calls per run → 500 `agent_budget_exceeded`. |
| `MAX_TOKENS` | `200000` | Max total tokens per run → 500 `agent_budget_exceeded`. |
| `RUN_DEADLINE_S` | `300` | Whole-run deadline → 504 `agent_deadline_exceeded`. |
| `MCP_TOOL_TIMEOUT_S` | `30` | Per-tool-call timeout; the timeout becomes the tool result. |
| `MAX_BODY_BYTES` | `1048576` | Request body limit → 413 `payload_too_large`. |
| `MAX_TOOL_RESULT_BYTES` | `65536` | Tool results are truncated (with a marker) past this. |

## Logic

| Var | Default | Meaning |
| --- | --- | --- |
| `LOGIC_SOURCE` | `image` | `image` (file) or `s3` (Phase 6). |
| `LOGIC_PATH` | `/app/logic/LOGIC.md` | The adopter's logic file. |
| `LOGIC_S3_URI` / `LOGIC_S3_VERSION` | — | Phase 6. |
| `LOGIC_VERSION` | — | Embedded in logs and metrics (Phase 5). |

## Idempotency (Phase 4)

| Var | Default | Meaning |
| --- | --- | --- |
| `IDEMPOTENCY_TABLE` | — | DynamoDB table; unset = in-memory fake (dev). |
| `IDEMPOTENCY_TTL_H` | `24` | Retention of stored results. |
| `IDEMPOTENCY_REQUIRED` | `false` | `true`/`1` rejects write-shaped requests without a key (400). |

## Headers

| Var | Default | Meaning |
| --- | --- | --- |
| `ENVELOPE_HEADER_ALLOWLIST` | `content-type,accept,user-agent,idempotency-key` | Headers copied into the envelope (lower-cased; hop-by-hop always dropped). |
| `RESPONSE_HEADER_ALLOWLIST` | `content-type,location,cache-control,etag,retry-after` | Headers allowed out of `respond`; others are dropped and logged. |
| `LOG_REDACT_HEADERS` | `authorization,cookie` | Redacted in logs. |

## MCP

| Var | Default | Meaning |
| --- | --- | --- |
| `MCP_SERVERS` | — | Comma-separated `name=url` pairs; names match `^[a-z][a-z0-9_]{0,30}$` (Phase 3 connects them). URLs may be remote (`https://…`); a URL may not contain `,`. |
| `MCP_AUTH_<NAME>` | — | Bearer token for server `<name>` (upper-cased, e.g. `MCP_AUTH_NEON`), sent as `Authorization: Bearer …` on every MCP request. A token whose name matches no `MCP_SERVERS` entry is a startup error. Inject from a secret store; never commit it. |

## Server

| Var | Default | Meaning |
| --- | --- | --- |
| `PORT` | `8080` | Listen port. |