# Your agent backend

This is the adopter template: **everything you own is `LOGIC.md`, your MCP
server images, and `terraform/terraform.tfvars`.** The agent loop, MCP client,
JEV input gate, response validation, idempotency and observability ship in the
framework image and the Terraform module.

## 1. Write your behavior

Edit `LOGIC.md` — the markdown spec the agent follows for every request
(endpoints, tools, response shape, guardrails). See
[`examples/items-api/LOGIC.md`](../../examples/items-api/LOGIC.md) for a
worked CRUD example.

## 2. Add MCP tools (optional)

Any MCP server works. Publish your image to ECR (or run one of the framework's
examples) and list it under `mcp_servers` in `terraform/terraform.tfvars`.
Untrusted servers belong in `placement = "service"` (own task + role);
trusted ones can run as `sidecar` (default, localhost networking).

## 3. Configure

```bash
cd terraform
cp terraform.tfvars.example terraform.tfvars   # fill in; never put keys here
# point backend.hcl at your own S3 state bucket, then:
terraform init -backend-config=backend.hcl
terraform plan -var-file=terraform.tfvars
```

The LLM API key goes in **Secrets Manager**; tfvars references it by ARN only.

## 4. Deploy

```bash
terraform apply -var-file=terraform.tfvars
```

That creates the VPC (or uses your existing one), ALB + WAF, ECS cluster,
idempotency table, log group, alarms, and your adapter + MCP sidecars. The
`url` output is your backend.

`.github/workflows/deploy.yml` shows the OIDC path: PRs plan + eval against
staging, `main` applies prod (blue/green via CodeDeploy, auto-rollback on a
forced alarm).

## Eval cases

`evals/cases/*.yaml` assert your LOGIC.md contract (status, body subset,
JSON Schema). They exercise the agent's *judgement*, so run them against a
real model (`agent.yaml`: `llm.mock: false`) — the mock LLM replays scripted
demo turns and will fail contract cases by design. CI runs them on every PR
(see `.github/workflows/deploy.yml`).

## Contract reminders

- Requests are envelopes; the agent answers via the `respond` tool — your
  LOGIC.md defines when. Response headers pass through only if allowlisted
  (`ENVELOPE` / response mapping is fixed by the framework).
- Writes need `Idempotency-Key` when `idempotency_required = true`; replays
  return the stored result, conflicting versions return 409.
- Budgets (`max_steps`, `max_tokens`, `run_deadline_s`) are hard limits —
  exceeding them yields the framework's contract error codes, not hangs.