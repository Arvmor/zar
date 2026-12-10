# Security controls and what opting out costs

PLAN.md Phase 8: every control below is **on by default** in the Terraform
module and the framework images. An adopter can only weaken one through an
explicit variable — and this page says what that weakening costs.

## Supply chain

| Control | Default | Opt-out | Cost of opting out |
| --- | --- | --- | --- |
| `Cargo.lock` committed; Renovate update PRs | on | — | Unpinned dependency tree: builds are not reproducible and advisory patches do not flow. |
| `cargo deny check` in CI (advisories, licenses, bans, sources) | on | removing the CI step | RustSec advisories and disallowed licenses ship silently. |
| Base images pinned by digest (`Dockerfile`, `Dockerfile.release`, sample-items) | on | editing the `FROM` to a tag | A registry-side swap of the tag changes what you run; no tamper evidence. |
| SBOM per released image (`docker/build-push-action` `sbom: true` + cosign attach) | on (release workflow) | — | No bill of materials for vulnerability triage. |
| cosign keyless signing + provenance (`mode=max`) | on (release workflow) | — | Images are unsigned: adopters cannot verify origin. |
| Amazon Inspector enhanced scanning on ECR | account-level | not managed by this module | No continuous rescan of pushed images as new CVEs appear. Enable per registry: `aws inspector2 ...` / console → ECR scanning settings. |
| Third-party MCP servers pinned by digest; untrusted ones `placement = "service"` | adopter's choice | sidecar placement | A sidecar shares the task's network namespace and task role with the adapter; a compromised sidecar can reach anything the adapter can. Service placement gives it its own task, role and (with placement) its own security posture. |

## Container runtime (task definition)

Applied by `modules/ecs-service` to **every** container (adapter + sidecars +
service-placed MCP servers):

- `user = "65532:65532"` (non-root; `security.run_as_user`)
- `readonlyRootFilesystem = true` (`security.readonly_root_filesystem`)
- all Linux capabilities dropped (`security.drop_capabilities`)
- `privileged = false`, always
- secrets only via the task definition's `secrets` block (valueFrom →
  Secrets Manager ARNs) — never plain env values, never image layers

**Cost of opting out:** setting `run_as_user = null` or
`readonly_root_filesystem = false` lets a compromised container write to its
own filesystem and (on EC2 launch) keep capabilities. A container that must
write (scratch files, caches) should use a tmpfs/ephemeral volume rather than
weakening the rootfs.

## Network and edge

- **WAF** on the ALB (`alb.waf_enabled`, default true): rate limit
  (`alb.rate_limit_per_5min`, default 2000/IP) + AWS managed common rule
  set. Turning it off removes L7 filtering and per-IP throttling at the edge.
- **Egress allowlist** (opt-in `security.network_firewall`, default false —
  it costs hourly): Network Firewall stateful engine drops everything except
  the Suricata allow rules built from `security.egress_domains` (+ the LLM
  host, always appended by the root module). With it off, task egress is open
  at the SG level. **Known limitation:** provider 6.x exposes no firewall
  endpoint ids, so the private route-table association is adopter-managed
  (see the NOTE in `modules/security/main.tf`).
- Tasks accept traffic only from the ALB (task SG ingress); task-to-task is
  open within the task SG (service-placed MCP servers).

## IAM

- Task role = union of sidecars' `iam_policy_json` + idempotency-table access.
  Nothing broader. Verify with the IAM policy simulator before prod.
- Service-placed MCP servers (`mcp_servers.<name>.placement = "service"`) run
  as their own ECS service with their own task role built only from their
  `iam_policy_json` — the recommended placement for any server you do not
  fully trust.

## Detection

- **GuardDuty** (`security.guardduty`, default false): a detector is
  account+region level, so the module creates one only when asked; when on it
  enables the ECS Fargate runtime-monitoring feature (provider 6.x names it
  `RUNTIME_MONITORING`). Default stays off to avoid clashing with an existing
  detector in the adopter's account — enable it, or import yours.
- CloudTrail: account-level, assumed on in the adopter's account (not managed
  by this module).
- Alarms: created either way (Phase 5); notifications go to
  `observability.alarm_topic_arn` when set.

## Client authentication

Deferred in v1 (locked decision): the adapter has no auth; requests are
trusted to arrive through the ALB/WAF. Auth is an adopter concern — enforce it
in LOGIC.md or an MCP tool. The module interface leaves room to add an auth
layer later without contract changes.