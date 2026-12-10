# agent-backend

Terraform module — part of the agent-backend framework (see terraform/modules/agent-backend for the root module).

<!-- BEGIN_TF_DOCS -->
## Requirements

| Name | Version |
| ---- | ------- |
| <a name="requirement_terraform"></a> [terraform](#requirement\_terraform) | >= 1.10.0 |
| <a name="requirement_aws"></a> [aws](#requirement\_aws) | >= 5.0 |

## Providers

| Name | Version |
| ---- | ------- |
| <a name="provider_aws"></a> [aws](#provider\_aws) | 6.75.0 |

## Modules

| Name | Source | Version |
| ---- | ------ | ------- |
| <a name="module_alb"></a> [alb](#module\_alb) | ./modules/alb | n/a |
| <a name="module_data"></a> [data](#module\_data) | ./modules/data | n/a |
| <a name="module_ecs_service"></a> [ecs\_service](#module\_ecs\_service) | ./modules/ecs-service | n/a |
| <a name="module_mcp_service"></a> [mcp\_service](#module\_mcp\_service) | ./modules/ecs-service | n/a |
| <a name="module_network"></a> [network](#module\_network) | ./modules/network | n/a |
| <a name="module_observability"></a> [observability](#module\_observability) | ./modules/observability | n/a |
| <a name="module_security"></a> [security](#module\_security) | ./modules/security | n/a |

## Resources

| Name | Type |
| ---- | ---- |
| [aws_ecs_cluster.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ecs_cluster) | resource |
| [aws_route53_record.alias](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/route53_record) | resource |
| [aws_service_discovery_private_dns_namespace.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/service_discovery_private_dns_namespace) | resource |
| [aws_service_discovery_service.mcp](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/service_discovery_service) | resource |
| [aws_iam_policy_document.idempotency_access](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_policy_document) | data source |

## Inputs

| Name | Description | Type | Default | Required |
| ---- | ----------- | ---- | ------- | :------: |
| <a name="input_alb"></a> [alb](#input\_alb) | Application load balancer. The idle timeout is derived from `budgets.run_deadline_s` (+60 s), not set directly. | <pre>object({<br/>    internal            = optional(bool, false)<br/>    waf_enabled         = optional(bool, true)<br/>    rate_limit_per_5min = optional(number, 2000)<br/>  })</pre> | `{}` | no |
| <a name="input_budgets"></a> [budgets](#input\_budgets) | Agent budgets; defaults match PLAN.md §Contracts (MAX\_STEPS=25, MAX\_TOKENS=200000, RUN\_DEADLINE\_S=300, MCP\_TOOL\_TIMEOUT\_S=30, MAX\_BODY\_BYTES=1MiB, MAX\_TOOL\_RESULT\_BYTES=64KiB). | <pre>object({<br/>    max_steps             = optional(number, 25)<br/>    max_tokens            = optional(number, 200000)<br/>    run_deadline_s        = optional(number, 300)<br/>    tool_timeout_s        = optional(number, 30)<br/>    max_body_bytes        = optional(number, 1048576)<br/>    max_tool_result_bytes = optional(number, 65536)<br/>  })</pre> | `{}` | no |
| <a name="input_deletion_protection"></a> [deletion\_protection](#input\_deletion\_protection) | Native deletion protection for stateful resources (ALB). Keep `true` in prod. | `bool` | `true` | no |
| <a name="input_deployment"></a> [deployment](#input\_deployment) | `strategy` = "blue\_green" (CodeDeploy, default) or "rolling" (dev); `bake_minutes` is the blue/green bake window. | <pre>object({<br/>    strategy     = optional(string, "blue_green")<br/>    bake_minutes = optional(number, 10)<br/>  })</pre> | `{}` | no |
| <a name="input_domain"></a> [domain](#input\_domain) | Public hostname: `name` (SNI), `certificate_arn` (ACM), optional `route53_zone_id` (module creates the alias record). | <pre>object({<br/>    name            = string<br/>    certificate_arn = string<br/>    route53_zone_id = optional(string)<br/>  })</pre> | n/a | yes |
| <a name="input_environment"></a> [environment](#input\_environment) | Deployment environment, e.g. `prod` or `staging`. | `string` | n/a | yes |
| <a name="input_headers"></a> [headers](#input\_headers) | Header allowlists (framework ENVELOPE\_HEADER\_ALLOWLIST / RESPONSE\_HEADER\_ALLOWLIST). null keeps the framework defaults. Add `authorization` to `envelope_allowlist` when LOGIC.md authenticates callers. | <pre>object({<br/>    envelope_allowlist = optional(list(string))<br/>    response_allowlist = optional(list(string))<br/>  })</pre> | `{}` | no |
| <a name="input_idempotency"></a> [idempotency](#input\_idempotency) | Idempotency keys for writes: `enabled` creates the DynamoDB table, `ttl_hours` entry TTL, `required` rejects write requests without an `Idempotency-Key`. | <pre>object({<br/>    enabled   = optional(bool, true)<br/>    ttl_hours = optional(number, 24)<br/>    required  = optional(bool, false)<br/>  })</pre> | `{}` | no |
| <a name="input_image"></a> [image](#input\_image) | The adopter's adapter image: `repository` and immutable `tag` (git SHA). Built `FROM` the framework image. | <pre>object({<br/>    repository = string<br/>    tag        = string<br/>  })</pre> | n/a | yes |
| <a name="input_jev"></a> [jev](#input\_jev) | JEV input-validation gate: `mode` = "stub" (default) or "model"; model mode requires `model`; optional `prompt`/`rules` paths inside the image, `timeout_ms`, `fail_mode`. | <pre>object({<br/>    mode       = optional(string, "stub")<br/>    model      = optional(string)<br/>    prompt     = optional(string)<br/>    rules      = optional(string)<br/>    timeout_ms = optional(number, 2000)<br/>    fail_mode  = optional(string, "closed")<br/>  })</pre> | `{}` | no |
| <a name="input_llm"></a> [llm](#input\_llm) | LLM provider: `model` (slug, required), optional `fallback_model`, `api_key_secret_arn` (Secrets Manager, required), `base_url` (default OpenRouter), `prices` (USD per million tokens: in/out/cached). | <pre>object({<br/>    base_url           = optional(string, "https://openrouter.ai/api/v1")<br/>    model              = optional(string)<br/>    fallback_model     = optional(string)<br/>    api_key_secret_arn = optional(string)<br/>    prices = optional(object({<br/>      in     = optional(number)<br/>      out    = optional(number)<br/>      cached = optional(number)<br/>    }))<br/>  })</pre> | `{}` | no |
| <a name="input_logic"></a> [logic](#input\_logic) | Where `LOGIC.md` comes from: `{ source = "image" }` (default) or `{ source = "s3", s3_uri, s3_version }`. | <pre>object({<br/>    source     = optional(string, "image")<br/>    s3_uri     = optional(string)<br/>    s3_version = optional(string)<br/>  })</pre> | `{}` | no |
| <a name="input_mcp_servers"></a> [mcp\_servers](#input\_mcp\_servers) | MCP servers. Each entry: `image`, `port`, optional `cpu`, `memory`, `env`, `secrets`, `iam_policy_json`, `placement` ("sidecar" default, or "service" for its own ECS service + role). | <pre>map(object({<br/>    image           = string<br/>    port            = number<br/>    cpu             = optional(number)<br/>    memory          = optional(number)<br/>    env             = optional(map(string))<br/>    secrets         = optional(map(string))<br/>    iam_policy_json = optional(string)<br/>    placement       = optional(string, "sidecar")<br/>  }))</pre> | `{}` | no |
| <a name="input_name"></a> [name](#input\_name) | Service name. Prefixes every resource (`<name>-<environment>`). | `string` | n/a | yes |
| <a name="input_network"></a> [network](#input\_network) | Network placement. Default creates a VPC (`cidr`, `az_count` private+public<br/>subnets, NAT egress). With `create = false` supply `vpc_id`,<br/>`private_subnet_ids` and `public_subnet_ids` (the ALB goes public). | <pre>object({<br/>    create             = optional(bool, true)<br/>    cidr               = optional(string, "10.0.0.0/16")<br/>    az_count           = optional(number, 2)<br/>    vpc_id             = optional(string)<br/>    private_subnet_ids = optional(list(string))<br/>    public_subnet_ids  = optional(list(string))<br/>  })</pre> | `{}` | no |
| <a name="input_observability"></a> [observability](#input\_observability) | `log_retention_days` for log groups; `alarm_topic_arn` receives alarm notifications (alarms are created either way). | <pre>object({<br/>    log_retention_days = optional(number, 30)<br/>    alarm_topic_arn    = optional(string)<br/>  })</pre> | `{}` | no |
| <a name="input_remote_mcp_servers"></a> [remote\_mcp\_servers](#input\_remote\_mcp\_servers) | MCP servers hosted elsewhere (e.g. a database vendor's official MCP). Each entry: `url` (https, no commas; repeat query params instead) and optional `auth_secret_arn`, a Secrets Manager secret holding the bearer token sent as `Authorization: Bearer` (MCP\_AUTH\_<NAME>). The URL host is added to the egress allowlist. | <pre>map(object({<br/>    url             = string<br/>    auth_secret_arn = optional(string)<br/>  }))</pre> | `{}` | no |
| <a name="input_scaling"></a> [scaling](#input\_scaling) | Target tracking on the `in_flight` EMF metric. | <pre>object({<br/>    min              = optional(number, 2)<br/>    max              = optional(number, 20)<br/>    target_in_flight = optional(number, 20)<br/>  })</pre> | `{}` | no |
| <a name="input_security"></a> [security](#input\_security) | `network_firewall` = opt-in egress allowlist (costs extra); `egress_domains` always gets the LLM host appended. Task-hardening keys (Phase 8) are on by default; weakening them is an explicit adopter choice. | <pre>object({<br/>    network_firewall = optional(bool, false)<br/>    egress_domains   = optional(list(string), [])<br/>    # Phase 8 task-definition hardening (additive keys, secure defaults):<br/>    run_as_user              = optional(string, "65532:65532")<br/>    readonly_root_filesystem = optional(bool, true)<br/>    drop_capabilities        = optional(bool, true)<br/>    # GuardDuty detector is account-level; opt-in so stacks never clash with<br/>    # an existing detector in the adopter's account.<br/>    guardduty = optional(bool, false)<br/>  })</pre> | `{}` | no |
| <a name="input_tags"></a> [tags](#input\_tags) | Tags added to every taggable resource. | `map(string)` | `{}` | no |
| <a name="input_task"></a> [task](#input\_task) | Adapter task size (Fargate). Sidecars default to 256 cpu / 512 MiB unless overridden per server. | <pre>object({<br/>    cpu    = optional(number, 512)<br/>    memory = optional(number, 1024)<br/>  })</pre> | `{}` | no |

## Outputs

| Name | Description |
| ---- | ----------- |
| <a name="output_alb_dns_name"></a> [alb\_dns\_name](#output\_alb\_dns\_name) | The ALB's DNS name (before Route 53 aliasing). |
| <a name="output_cluster_arn"></a> [cluster\_arn](#output\_cluster\_arn) | The ECS cluster ARN. |
| <a name="output_idempotency_table_name"></a> [idempotency\_table\_name](#output\_idempotency\_table\_name) | The idempotency DynamoDB table name (null when disabled). |
| <a name="output_log_group_name"></a> [log\_group\_name](#output\_log\_group\_name) | The adapter's CloudWatch log group (JSON logs + EMF metrics). |
| <a name="output_security_group_id"></a> [security\_group\_id](#output\_security\_group\_id) | The task security group. |
| <a name="output_service_name"></a> [service\_name](#output\_service\_name) | The adapter ECS service name. |
| <a name="output_task_role_arn"></a> [task\_role\_arn](#output\_task\_role\_arn) | The adapter task role ARN. |
| <a name="output_url"></a> [url](#output\_url) | The public base URL of the backend. |
<!-- END_TF_DOCS -->
