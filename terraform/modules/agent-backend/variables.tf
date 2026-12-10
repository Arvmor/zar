# ---------------------------------------------------------------------------
# Identity
# ---------------------------------------------------------------------------

variable "name" {
  description = "Service name. Prefixes every resource (`<name>-<environment>`)."
  type        = string

  validation {
    condition     = can(regex("^[a-z][a-z0-9-]{1,30}$", var.name))
    error_message = "name must match ^[a-z][a-z0-9-]{1,30}$ (lowercase alphanumerics and dashes)."
  }
}

variable "environment" {
  description = "Deployment environment, e.g. `prod` or `staging`."
  type        = string

  validation {
    condition     = can(regex("^[a-z][a-z0-9-]{0,20}$", var.environment))
    error_message = "environment must match ^[a-z][a-z0-9-]{0,20}$."
  }
}

variable "tags" {
  description = "Tags added to every taggable resource."
  type        = map(string)
  default     = {}
}

variable "deletion_protection" {
  description = "Native deletion protection for stateful resources (ALB). Keep `true` in prod."
  type        = bool
  default     = true
}

# ---------------------------------------------------------------------------
# Network
# ---------------------------------------------------------------------------

variable "network" {
  description = <<-EOT
    Network placement. Default creates a VPC (`cidr`, `az_count` private+public
    subnets, NAT egress). With `create = false` supply `vpc_id`,
    `private_subnet_ids` and `public_subnet_ids` (the ALB goes public).
  EOT
  type = object({
    create             = optional(bool, true)
    cidr               = optional(string, "10.0.0.0/16")
    az_count           = optional(number, 2)
    vpc_id             = optional(string)
    private_subnet_ids = optional(list(string))
    public_subnet_ids  = optional(list(string))
  })
  default = {}

  validation {
    condition     = var.network.az_count >= 2 && var.network.az_count <= 3
    error_message = "network.az_count must be 2 or 3."
  }

  validation {
    condition = (
      !var.network.create
      ? (
        var.network.vpc_id != null
        && (var.network.private_subnet_ids == null ? 0 : length(var.network.private_subnet_ids)) >= 2
        && (var.network.public_subnet_ids == null ? 0 : length(var.network.public_subnet_ids)) >= 2
      ) :
      true
    )
    error_message = "network.create = false requires vpc_id and at least 2 private and 2 public subnet ids."
  }
}

# ---------------------------------------------------------------------------
# Edge
# ---------------------------------------------------------------------------

variable "domain" {
  description = "Public hostname: `name` (SNI), `certificate_arn` (ACM), optional `route53_zone_id` (module creates the alias record)."
  type = object({
    name            = string
    certificate_arn = string
    route53_zone_id = optional(string)
  })

  validation {
    condition     = length(var.domain.name) > 3
    error_message = "domain.name must be set."
  }

  validation {
    condition     = length(var.domain.certificate_arn) > 7
    error_message = "domain.certificate_arn must be set."
  }
}

variable "alb" {
  description = "Application load balancer. The idle timeout is derived from `budgets.run_deadline_s` (+60 s), not set directly."
  type = object({
    internal            = optional(bool, false)
    waf_enabled         = optional(bool, true)
    rate_limit_per_5min = optional(number, 2000)
  })
  default = {}

  validation {
    condition     = var.alb.rate_limit_per_5min >= 100
    error_message = "alb.rate_limit_per_5min must be >= 100."
  }
}

# ---------------------------------------------------------------------------
# Workload
# ---------------------------------------------------------------------------

variable "image" {
  description = "The adopter's adapter image: `repository` and immutable `tag` (git SHA). Built `FROM` the framework image."
  type = object({
    repository = string
    tag        = string
  })

  validation {
    condition     = length(var.image.repository) > 3 && length(var.image.tag) > 0
    error_message = "image.repository and image.tag must be set."
  }
}

variable "logic" {
  description = "Where `LOGIC.md` comes from: `{ source = \"image\" }` (default) or `{ source = \"s3\", s3_uri, s3_version }`."
  type = object({
    source     = optional(string, "image")
    s3_uri     = optional(string)
    s3_version = optional(string)
  })
  default = {}

  validation {
    condition     = contains(["image", "s3"], var.logic.source)
    error_message = "logic.source must be \"image\" or \"s3\"."
  }

  validation {
    condition     = var.logic.source != "s3" || var.logic.s3_uri != null
    error_message = "logic.s3_uri is required when logic.source = \"s3\"."
  }
}

variable "llm" {
  description = "LLM provider: `model` (slug, required), optional `fallback_model`, `api_key_secret_arn` (Secrets Manager, required), `base_url` (default OpenRouter), `prices` (USD per million tokens: in/out/cached)."
  type = object({
    base_url           = optional(string, "https://openrouter.ai/api/v1")
    model              = optional(string)
    fallback_model     = optional(string)
    api_key_secret_arn = optional(string)
    prices = optional(object({
      in     = optional(number)
      out    = optional(number)
      cached = optional(number)
    }))
  })
  default = {}

  validation {
    condition     = (var.llm.model == null ? 0 : length(var.llm.model)) > 0
    error_message = "llm.model must be set (e.g. anthropic/claude-opus-5.5)."
  }

  validation {
    condition     = (var.llm.api_key_secret_arn == null ? 0 : length(var.llm.api_key_secret_arn)) > 7
    error_message = "llm.api_key_secret_arn must be set (never put the key in tfvars)."
  }
}

variable "jev" {
  description = "JEV input-validation gate: `mode` = \"stub\" (default) or \"model\"; model mode requires `model`; optional `prompt`/`rules` paths inside the image, `timeout_ms`, `fail_mode`."
  type = object({
    mode       = optional(string, "stub")
    model      = optional(string)
    prompt     = optional(string)
    rules      = optional(string)
    timeout_ms = optional(number, 2000)
    fail_mode  = optional(string, "closed")
  })
  default = {}

  validation {
    condition     = contains(["stub", "model"], var.jev.mode)
    error_message = "jev.mode must be \"stub\" or \"model\"."
  }

  validation {
    condition     = var.jev.mode != "model" || (var.jev.model == null ? 0 : length(var.jev.model)) > 0
    error_message = "jev.model is required when jev.mode = \"model\"."
  }

  validation {
    condition     = contains(["closed", "open"], var.jev.fail_mode)
    error_message = "jev.fail_mode must be \"closed\" or \"open\"."
  }
}

variable "mcp_servers" {
  description = "MCP servers. Each entry: `image`, `port`, optional `cpu`, `memory`, `env`, `secrets`, `iam_policy_json`, `placement` (\"sidecar\" default, or \"service\" for its own ECS service + role)."
  type = map(object({
    image           = string
    port            = number
    cpu             = optional(number)
    memory          = optional(number)
    env             = optional(map(string))
    secrets         = optional(map(string))
    iam_policy_json = optional(string)
    placement       = optional(string, "sidecar")
  }))
  default = {}

  validation {
    condition = alltrue([
      for name in keys(var.mcp_servers) : can(regex("^[a-z][a-z0-9_]{0,30}$", name))
    ])
    error_message = "every mcp_servers key must match ^[a-z][a-z0-9_]{0,30}$."
  }

  validation {
    condition = length(distinct([
      for name, s in var.mcp_servers : s.port
    ])) == length(var.mcp_servers)
    error_message = "mcp_servers ports must be unique."
  }

  validation {
    condition = alltrue([
      for name, s in var.mcp_servers : s.port > 1024 && s.port != 8080 && s.port < 65536
    ])
    error_message = "every mcp_servers port must be > 1024 and != 8080 (the adapter's port)."
  }

  validation {
    condition = alltrue([
      for name, s in var.mcp_servers : contains(["sidecar", "service"], s.placement)
    ])
    error_message = "mcp_servers placement must be \"sidecar\" or \"service\"."
  }
}

variable "remote_mcp_servers" {
  description = "MCP servers hosted elsewhere (e.g. a database vendor's official MCP). Each entry: `url` (https, no commas; repeat query params instead) and optional `auth_secret_arn`, a Secrets Manager secret holding the bearer token sent as `Authorization: Bearer` (MCP_AUTH_<NAME>). The URL host is added to the egress allowlist."
  type = map(object({
    url             = string
    auth_secret_arn = optional(string)
  }))
  default = {}

  validation {
    condition = alltrue([
      for name in keys(var.remote_mcp_servers) : can(regex("^[a-z][a-z0-9_]{0,30}$", name))
    ])
    error_message = "every remote_mcp_servers key must match ^[a-z][a-z0-9_]{0,30}$."
  }

  validation {
    condition = alltrue([
      for name, s in var.remote_mcp_servers : can(regex("^https://[^/,]+", s.url)) && !strcontains(s.url, ",")
    ])
    error_message = "every remote_mcp_servers url must be https:// and contain no commas."
  }

  validation {
    condition     = length(setintersection(keys(var.remote_mcp_servers), keys(var.mcp_servers))) == 0
    error_message = "a name may appear in mcp_servers or remote_mcp_servers, not both."
  }
}

variable "headers" {
  description = "Header allowlists (framework ENVELOPE_HEADER_ALLOWLIST / RESPONSE_HEADER_ALLOWLIST). null keeps the framework defaults. Add `authorization` to `envelope_allowlist` when LOGIC.md authenticates callers."
  type = object({
    envelope_allowlist = optional(list(string))
    response_allowlist = optional(list(string))
  })
  default = {}
}

variable "budgets" {
  description = "Agent budgets; defaults match PLAN.md §Contracts (MAX_STEPS=25, MAX_TOKENS=200000, RUN_DEADLINE_S=300, MCP_TOOL_TIMEOUT_S=30, MAX_BODY_BYTES=1MiB, MAX_TOOL_RESULT_BYTES=64KiB)."
  type = object({
    max_steps             = optional(number, 25)
    max_tokens            = optional(number, 200000)
    run_deadline_s        = optional(number, 300)
    tool_timeout_s        = optional(number, 30)
    max_body_bytes        = optional(number, 1048576)
    max_tool_result_bytes = optional(number, 65536)
  })
  default = {}

  validation {
    condition = alltrue([
      for k, v in {
        max_steps             = var.budgets.max_steps
        max_tokens            = var.budgets.max_tokens
        run_deadline_s        = var.budgets.run_deadline_s
        tool_timeout_s        = var.budgets.tool_timeout_s
        max_body_bytes        = var.budgets.max_body_bytes
        max_tool_result_bytes = var.budgets.max_tool_result_bytes
      } : v > 0
    ])
    error_message = "every budgets value must be positive."
  }

  validation {
    condition     = var.budgets.run_deadline_s <= 3600
    error_message = "budgets.run_deadline_s must be <= 3600."
  }
}

variable "idempotency" {
  description = "Idempotency keys for writes: `enabled` creates the DynamoDB table, `ttl_hours` entry TTL, `required` rejects write requests without an `Idempotency-Key`."
  type = object({
    enabled   = optional(bool, true)
    ttl_hours = optional(number, 24)
    required  = optional(bool, false)
  })
  default = {}
}

variable "task" {
  description = "Adapter task size (Fargate). Sidecars default to 256 cpu / 512 MiB unless overridden per server."
  type = object({
    cpu    = optional(number, 512)
    memory = optional(number, 1024)
  })
  default = {}
}

variable "scaling" {
  description = "Target tracking on the `in_flight` EMF metric."
  type = object({
    min              = optional(number, 2)
    max              = optional(number, 20)
    target_in_flight = optional(number, 20)
  })
  default = {}

  validation {
    condition     = var.scaling.min >= 1 && var.scaling.max >= var.scaling.min
    error_message = "scaling requires 1 <= min <= max."
  }
}

variable "security" {
  description = "`network_firewall` = opt-in egress allowlist (costs extra); `egress_domains` always gets the LLM host appended. Task-hardening keys (Phase 8) are on by default; weakening them is an explicit adopter choice."
  type = object({
    network_firewall = optional(bool, false)
    egress_domains   = optional(list(string), [])
    # Phase 8 task-definition hardening (additive keys, secure defaults):
    run_as_user              = optional(string, "65532:65532")
    readonly_root_filesystem = optional(bool, true)
    drop_capabilities        = optional(bool, true)
    # GuardDuty detector is account-level; opt-in so stacks never clash with
    # an existing detector in the adopter's account.
    guardduty = optional(bool, false)
  })
  default = {}

  validation {
    # Ternary, not `==null ||`: Terraform's boolean operators do not
    # short-circuit, so a null run_as_user would raise inside length().
    condition     = var.security.run_as_user == null ? true : length(trimspace(var.security.run_as_user)) > 0
    error_message = "security.run_as_user must be null or a non-empty string."
  }
}

variable "observability" {
  description = "`log_retention_days` for log groups; `alarm_topic_arn` receives alarm notifications (alarms are created either way)."
  type = object({
    log_retention_days = optional(number, 30)
    alarm_topic_arn    = optional(string)
  })
  default = {}
}

variable "deployment" {
  description = "`strategy` = \"blue_green\" (CodeDeploy, default) or \"rolling\" (dev); `bake_minutes` is the blue/green bake window."
  type = object({
    strategy     = optional(string, "blue_green")
    bake_minutes = optional(number, 10)
  })
  default = {}

  validation {
    condition     = contains(["blue_green", "rolling"], var.deployment.strategy)
    error_message = "deployment.strategy must be \"blue_green\" or \"rolling\"."
  }
}
