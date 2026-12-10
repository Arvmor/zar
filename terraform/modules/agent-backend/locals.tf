# Derived values stay derived (PLAN.md §Phase 6 module rules): nothing here is
# a variable, everything is computed from the adopter's inputs.

locals {
  prefix    = "${var.name}-${var.environment}"
  name_tags = merge({ Project = var.name, Environment = var.environment }, var.tags)

  # The idempotency table lives in the `data` submodule; null when disabled.
  idempotency_table_name = var.idempotency.enabled ? module.data[0].table_name : null

  # The LLM host is always an egress target, even with no firewall configured.
  llm_host = regex("^https?://([^/]+)", var.llm.base_url)[0]

  # Derived edge timings: the ALB must outlive the agent's own deadline.
  alb_idle_timeout     = var.budgets.run_deadline_s + 60
  deregistration_delay = var.budgets.run_deadline_s

  # MCP_SERVERS env: comma-separated `name=url` (framework config contract).
  # Sidecars share the task network namespace (localhost); service-placed
  # servers are reached through the private DNS namespace below.
  discovery_namespace = length([
    for name, s in var.mcp_servers : name if s.placement == "service"
  ]) > 0 ? aws_service_discovery_private_dns_namespace.this[0].name : null

  mcp_server_urls = merge(
    {
      for name, s in var.mcp_servers : name => format(
        "http://%s:%d/mcp",
        s.placement == "service" && local.discovery_namespace != null
        ? "${name}.${local.discovery_namespace}"
        : "localhost",
        s.port,
      )
    },
    { for name, s in var.remote_mcp_servers : name => s.url },
  )

  # Remote MCP hosts are egress targets alongside the LLM host. The firewall
  # matches on TLS SNI, so keep the bare hostname: no userinfo, no port.
  remote_mcp_hosts = distinct([
    for name, s in var.remote_mcp_servers : regex("^https://(?:[^@/?#]*@)?([^:/?#]+)", s.url)[0]
  ])
  mcp_servers_env = join(",", [
    for name in sort(keys(local.mcp_server_urls)) : "${name}=${local.mcp_server_urls[name]}"
  ])

  # The version dimension on logs and metrics: the S3 logic version when the
  # logic is external, else the image tag (immutable per deploy).
  logic_version = var.logic.source == "s3" && var.logic.s3_version != null ? var.logic.s3_version : var.image.tag

  # Adapter container environment — exactly the framework's env-var contract
  # (crates/framework/src/config.rs); no extra names.
  adapter_environment = merge(
    {
      PORT                  = "8080"
      LLM_BASE_URL          = var.llm.base_url
      LLM_MODEL             = var.llm.model
      LLM_FALLBACK_MODEL    = var.llm.fallback_model != null ? var.llm.fallback_model : ""
      LLM_TOOL_CHOICE       = "required"
      MCP_SERVERS           = local.mcp_servers_env
      MCP_TOOL_TIMEOUT_S    = tostring(var.budgets.tool_timeout_s)
      LOGIC_SOURCE          = var.logic.source
      LOGIC_PATH            = "/app/logic/LOGIC.md"
      LOGIC_S3_URI          = var.logic.s3_uri != null ? var.logic.s3_uri : ""
      LOGIC_S3_VERSION      = var.logic.s3_version != null ? var.logic.s3_version : ""
      LOGIC_VERSION         = local.logic_version
      LOG_REDACT_HEADERS    = "authorization,cookie"
      JEV_MODE              = var.jev.mode
      JEV_MODEL             = var.jev.model != null ? var.jev.model : ""
      JEV_PROMPT_PATH       = var.jev.prompt != null ? var.jev.prompt : ""
      JEV_RULES_PATH        = var.jev.rules != null ? var.jev.rules : ""
      JEV_TIMEOUT_MS        = tostring(var.jev.timeout_ms)
      MAX_STEPS             = tostring(var.budgets.max_steps)
      MAX_TOKENS            = tostring(var.budgets.max_tokens)
      MAX_BODY_BYTES        = tostring(var.budgets.max_body_bytes)
      MAX_TOOL_RESULT_BYTES = tostring(var.budgets.max_tool_result_bytes)
      RUN_DEADLINE_S        = tostring(var.budgets.run_deadline_s)
      IDEMPOTENCY_TABLE     = (local.idempotency_table_name != null ? local.idempotency_table_name : "")
      IDEMPOTENCY_REQUIRED  = var.idempotency.required ? "true" : "false"
      IDEMPOTENCY_TTL_H     = tostring(var.idempotency.ttl_hours)
      LLM_PRICE_IN          = var.llm.prices == null || var.llm.prices.in == null ? "" : tostring(var.llm.prices.in)
      LLM_PRICE_OUT         = var.llm.prices == null || var.llm.prices.out == null ? "" : tostring(var.llm.prices.out)
      LLM_PRICE_CACHED      = var.llm.prices == null || var.llm.prices.cached == null ? "" : tostring(var.llm.prices.cached)
      # Empty = the framework default allowlist.
      ENVELOPE_HEADER_ALLOWLIST = var.headers.envelope_allowlist == null ? "" : join(",", var.headers.envelope_allowlist)
      RESPONSE_HEADER_ALLOWLIST = var.headers.response_allowlist == null ? "" : join(",", var.headers.response_allowlist)
    },
  )

  # The LLM API key and remote MCP tokens are secrets: resolved from Secrets
  # Manager at task start.
  adapter_secrets = merge(
    {
      LLM_API_KEY = var.llm.api_key_secret_arn
    },
    {
      for name, s in var.remote_mcp_servers : "MCP_AUTH_${upper(name)}" => s.auth_secret_arn
      if s.auth_secret_arn != null
    },
  )

  # Task role = the union of the sidecars' policies + idempotency table access.
  # Nothing broader (PLAN.md §Phase 6).
  #
  # No compact() here on purpose: the idempotency policy renders the table ARN,
  # which is unknown at plan time, and compact() over an unknown element makes
  # the whole list unknown — that would break every `count = length(...)`
  # downstream (and real plans). The list length stays known; only elements
  # resolve at apply.
  task_role_policy_documents = concat(
    [
      for name, s in var.mcp_servers : s.iam_policy_json
      if s.iam_policy_json != null && s.iam_policy_json != ""
    ],
    var.idempotency.enabled ? [data.aws_iam_policy_document.idempotency_access[0].json] : [],
  )

  sidecar_containers = [
    for name, s in var.mcp_servers : {
      name   = name
      image  = s.image
      port   = s.port
      cpu    = s.cpu != null ? s.cpu : 256
      memory = s.memory != null ? s.memory : 512
      environment = merge(
        s.env != null ? s.env : {},
        {
          # Sidecars get the same idempotency knobs so adopter MCP servers can
          # key their writes consistently; they read TABLE_NAME etc. from env.
          IDEMPOTENCY_TABLE    = (local.idempotency_table_name != null ? local.idempotency_table_name : "")
          IDEMPOTENCY_TTL_H    = tostring(var.idempotency.ttl_hours)
          IDEMPOTENCY_REQUIRED = var.idempotency.required ? "true" : "false"
        },
      )
      secrets = s.secrets != null ? s.secrets : {}
    }
  ]
}
