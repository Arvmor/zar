# Adopter-facing knobs. Defaults are the framework's recommended starting
# point; override in terraform.tfvars (copy terraform.tfvars.example).

variable "region" {
  type    = string
  default = "us-east-1"
}

variable "name" {
  description = "Service name; prefixes every resource."
  type        = string
  default     = "items-api"
}

variable "environment" {
  description = "Deployment environment, e.g. staging or prod."
  type        = string
  default     = "staging"
}

variable "domain_name" {
  description = "Public hostname (SNI) for the backend."
  type        = string
}

variable "certificate_arn" {
  description = "ACM certificate ARN covering domain_name."
  type        = string
}

variable "route53_zone_id" {
  description = "Route53 hosted zone id; set to have the module create the alias record."
  type        = string
  default     = null
}

variable "image_repository" {
  description = "ECR/GHCR repository of YOUR adapter image (built from templates/project/Dockerfile)."
  type        = string
}

variable "image_tag" {
  description = "Immutable image tag (git SHA recommended)."
  type        = string
}

variable "llm_model" {
  description = "Primary model slug, e.g. anthropic/claude-opus-5.5."
  type        = string
}

variable "llm_fallback_model" {
  description = "One fallback-model attempt after retry exhaustion."
  type        = string
  default     = null
}

variable "llm_base_url" {
  description = "OpenAI-compatible endpoint."
  type        = string
  default     = "https://openrouter.ai/api/v1"
}

variable "llm_api_key_secret_arn" {
  description = "Secrets Manager ARN holding the LLM API key (never in tfvars)."
  type        = string
}

variable "llm_price_in_per_mtok" {
  type    = number
  default = null
}

variable "llm_price_out_per_mtok" {
  type    = number
  default = null
}

variable "llm_price_cached_per_mtok" {
  type    = number
  default = null
}

variable "jev_mode" {
  description = "stub | model."
  type        = string
  default     = "stub"
}

variable "jev_model" {
  description = "JEV model slug when jev_mode = model."
  type        = string
  default     = null
}

variable "mcp_servers" {
  description = "Map of MCP server deployments (see module README for the object shape)."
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
}

variable "remote_mcp_servers" {
  description = "Vendor-hosted MCP servers: name => { url, auth_secret_arn } (token in Secrets Manager, by ARN only)."
  type = map(object({
    url             = string
    auth_secret_arn = optional(string)
  }))
  default = {}
}

variable "envelope_header_allowlist" {
  description = "Request headers copied into the envelope; null keeps the framework default. Add \"authorization\" when LOGIC.md authenticates callers."
  type        = list(string)
  default     = null
}

variable "logic_source" {
  description = "image | s3."
  type        = string
  default     = "image"
}

variable "logic_s3_uri" {
  type    = string
  default = null
}

variable "logic_s3_version" {
  type    = string
  default = null
}

variable "max_steps" {
  type    = number
  default = 25
}

variable "max_tokens" {
  type    = number
  default = 200000
}

variable "run_deadline_s" {
  type    = number
  default = 300
}

variable "idempotency_enabled" {
  type    = bool
  default = true
}

variable "idempotency_required" {
  type    = bool
  default = false
}

variable "scaling_min" {
  type    = number
  default = 2
}

variable "scaling_max" {
  type    = number
  default = 20
}

variable "target_in_flight" {
  type    = number
  default = 20
}

variable "deployment_strategy" {
  description = "blue_green | rolling."
  type        = string
  default     = "blue_green"
}

variable "network_firewall" {
  description = "Opt-in egress allowlist via AWS Network Firewall (extra cost)."
  type        = bool
  default     = false
}

variable "egress_domains" {
  type    = list(string)
  default = []
}

variable "alb_internal" {
  type    = bool
  default = false
}

variable "waf_enabled" {
  type    = bool
  default = true
}

variable "waf_rate_limit_per_5min" {
  type    = number
  default = 2000
}

variable "network" {
  description = "Network placement object passed through to the module."
  type = object({
    create             = optional(bool, true)
    cidr               = optional(string, "10.0.0.0/16")
    az_count           = optional(number, 2)
    vpc_id             = optional(string)
    private_subnet_ids = optional(list(string))
    public_subnet_ids  = optional(list(string))
  })
  default = {}
}

variable "log_retention_days" {
  type    = number
  default = 30
}

variable "alarm_topic_arn" {
  type    = string
  default = null
}

variable "task_cpu" {
  type    = number
  default = 512
}

variable "task_memory" {
  type    = number
  default = 1024
}

variable "deletion_protection" {
  type    = bool
  default = true
}

variable "tags" {
  type    = map(string)
  default = {}
}