# Changelog

The framework's user-facing changes. Contracts fixed by PLAN.md §Contracts
(envelope, `respond`, JEV verdict, error table, env vars) never change
silently: a breaking change to config, contracts or module variables gets an
entry here and a major-version bump.

## [0.1.0] — unreleased

First release. The framework is consumed three ways:

- **Terraform module** `terraform/modules/agent-backend`, pinned by git tag
  (`?ref=v0.1.0` in the module source).
- **Adapter image** `ghcr.io/arvmor/zar:v0.1.0` (linux/amd64 +
  arm64, cosign-signed, SBOM attached). Adopters build `FROM` it and `COPY`
  their `LOGIC.md` (see `templates/project/Dockerfile`).
- **`agentctl`** binaries (Linux/macOS/Windows) via the cargo-dist release:
  `init`, `dev`, `eval`, `validate`.

### What v0.1.0 gives an adopter

- One module call deploys a complete backend: network (or existing VPC), ALB
  + WAF, ECS Fargate (blue/green via CodeDeploy or rolling), idempotency
  table, observability (JSON logs, EMF metrics, alarms), optional Network
  Firewall egress allowlist.
- The agent runtime: envelope ingress, LLM client (any OpenAI-compatible
  endpoint; OpenRouter by default), MCP tool routing (sidecar or
  service-placed servers), JEV input gate (stub or model), write
  idempotency, budgets, structured run logs, cost telemetry.
- `templates/project/`: the copy-and-fill-in project template with OIDC
  deploy workflow and Renovate config.

### Phase 8 hardening (on by default)

- Task definitions: non-root user (`security.run_as_user` = `65532:65532`),
  read-only root filesystem, all capabilities dropped, `privileged = false`.
  Weakening any of these is an explicit adopter choice (costs documented in
  `docs/SECURITY.md`).
- Base images pinned by digest (`gcr.io/distroless/static-debian12@sha256:
  afa5c872…`); Renovate keeps the pin current.
- Optional GuardDuty detector with ECS Fargate runtime monitoring
  (`security.guardduty`, opt-in: a detector is account-level).
- Additive `security` variable keys: `run_as_user`,
  `readonly_root_filesystem`, `drop_capabilities`, `guardduty` — all
  optional with secure defaults; existing adopter configs are unaffected.

### Remote MCP servers (additive)

- `MCP_AUTH_<NAME>` env var: a bearer token sent as `Authorization: Bearer`
  to that MCP server, so vendor-hosted servers (e.g. Neon's remote MCP) can
  be used directly in `MCP_SERVERS`.
- `agent.yaml`: `mcp_servers.<name>.url` (remote server, nothing run
  locally), `mcp_servers.<name>.auth_env` (env var holding its token; compose
  interpolates it, never written to disk), and `adapter_env` (extra adapter
  config vars). `port` is now optional for `url` servers.
- Terraform: `remote_mcp_servers` (`url` + `auth_secret_arn` from Secrets
  Manager; the host joins the egress allowlist) and `headers`
  (`envelope_allowlist` / `response_allowlist`). Both are optional; existing
  configs are unaffected.
- `examples/twitter-api`: signup/signin, tweets, follows, profiles and a
  home timeline over plain SQL on Neon Postgres, with no custom MCP server,
  plus an X-style browser frontend (`web/`) wired to those routes.
- Fix: `agentctl eval` sends each evaluated request once per run and judges
  that response. It used to send it twice, applying writes twice.

### Agent loop fixes

- Echoed tool calls now carry `"type": "function"`. It was dropped, so the
  second LLM call of any run with a tool call failed on Anthropic models via
  OpenRouter (503 `llm_unavailable`).
- A `respond` sent in the same turn as other tool calls is discarded and
  returned to the model as a tool error; the other calls still run. It was
  accepted as-is, so a model could pick the status before seeing the result
  (seen with smaller models). The runtime preamble now says so.

### Known deviations from PLAN.md (additive, flagged)

- Additive error codes beyond the contract table: `idempotency_key_required`
  (400), `idempotency_unavailable` (503).
- `LLM_TOOL_CHOICE` env var controls forced tool calling (contract lists
  `tool_choice: "required"` in the loop; the env var defaults to required).
- EMF metrics namespace `AgentBackend` + `OutcomeClass` dimension (alarm
  ergonomics; additive to the metric set).
- AWS Network Firewall route-table association is adopter-managed when
  `security.network_firewall = true` (provider 6.75 exposes no
  `endpoint_ids` on the firewall resource).

[0.1.0]: https://github.com/Arvmor/zar/releases/tag/v0.1.0