# ---------------------------------------------------------------------------
# Network
# ---------------------------------------------------------------------------

module "network" {
  source = "./modules/network"

  name               = local.prefix
  create             = var.network.create
  cidr               = var.network.cidr
  az_count           = var.network.az_count
  vpc_id             = var.network.vpc_id
  private_subnet_ids = var.network.private_subnet_ids
  public_subnet_ids  = var.network.public_subnet_ids
  tags               = local.name_tags
}

# ---------------------------------------------------------------------------
# Data: the idempotency table (module creates it when enabled)
# ---------------------------------------------------------------------------

module "data" {
  source = "./modules/data"
  count  = var.idempotency.enabled ? 1 : 0
  prefix = local.prefix
  tags   = local.name_tags
}

# Task-role access to the idempotency table: the only framework-wide grant.
data "aws_iam_policy_document" "idempotency_access" {
  count = var.idempotency.enabled ? 1 : 0

  statement {
    sid       = "IdempotencyTable"
    actions   = ["dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:DeleteItem", "dynamodb:ConditionCheckItem"]
    resources = [module.data[0].table_arn]
  }
}

# ---------------------------------------------------------------------------
# Security: WAF, task/ALB security groups, optional network firewall
# ---------------------------------------------------------------------------

module "security" {
  source = "./modules/security"

  name                = local.prefix
  vpc_id              = module.network.vpc_id
  subnet_ids          = module.network.private_subnet_ids
  waf_enabled         = var.alb.waf_enabled
  rate_limit_per_5min = var.alb.rate_limit_per_5min
  network_firewall    = var.security.network_firewall
  egress_domains      = distinct(concat(var.security.egress_domains, [local.llm_host], local.remote_mcp_hosts))
  guardduty           = var.security.guardduty
  tags                = local.name_tags
}

# ---------------------------------------------------------------------------
# Edge: ALB + listener + WAF association + Route 53 alias
# ---------------------------------------------------------------------------

module "alb" {
  source = "./modules/alb"

  name                 = local.prefix
  vpc_id               = module.network.vpc_id
  subnet_ids           = module.network.public_subnet_ids
  internal             = var.alb.internal
  certificate_arn      = var.domain.certificate_arn
  idle_timeout         = local.alb_idle_timeout
  deregistration_delay = local.deregistration_delay
  deletion_protection  = var.deletion_protection
  waf_enabled          = var.alb.waf_enabled
  waf_web_acl_arn      = var.alb.waf_enabled ? module.security.web_acl_arn : null
  security_group_id    = module.security.alb_security_group_id
  tags                 = local.name_tags
}

resource "aws_route53_record" "alias" {
  count   = var.domain.route53_zone_id != null ? 1 : 0
  zone_id = var.domain.route53_zone_id
  name    = var.domain.name
  type    = "A"

  alias {
    name                   = module.alb.dns_name
    zone_id                = module.alb.zone_id
    evaluate_target_health = true
  }
}

# ---------------------------------------------------------------------------
# Compute: ECS cluster + service discovery + the adapter service
# ---------------------------------------------------------------------------

resource "aws_ecs_cluster" "this" {
  name = local.prefix
  tags = local.name_tags
}

# Private DNS for service-placed MCP servers (the adapter resolves
# `<name>.<namespace>` to them; sidecars use localhost).
resource "aws_service_discovery_private_dns_namespace" "this" {
  count       = length([for name, s in var.mcp_servers : name if s.placement == "service"]) > 0 ? 1 : 0
  name        = local.prefix
  description = "agent-backend MCP service placement"
  vpc         = module.network.vpc_id
  tags        = local.name_tags
}

resource "aws_service_discovery_service" "mcp" {
  for_each = { for name, s in var.mcp_servers : name => s if s.placement == "service" }

  name         = each.key
  namespace_id = aws_service_discovery_private_dns_namespace.this[0].id

  dns_config {
    # The provider schema requires namespace_id here as well as at the
    # resource level (aws provider 6.x).
    namespace_id = aws_service_discovery_private_dns_namespace.this[0].id
    dns_records {
      ttl  = 10
      type = "A"
    }
    routing_policy = "WEIGHTED"
  }

  tags = local.name_tags
}

module "ecs_service" {
  source = "./modules/ecs-service"

  service_name         = "${var.name}-adapter"
  prefix               = local.prefix
  cluster_arn          = aws_ecs_cluster.this.arn
  vpc_id               = module.network.vpc_id
  subnet_ids           = module.network.private_subnet_ids
  security_group_ids   = [module.security.task_security_group_id]
  target_group_arn     = module.alb.target_group_arn
  listener_arn         = module.alb.https_listener_arn
  deregistration_delay = local.deregistration_delay

  primary_image    = "${var.image.repository}:${var.image.tag}"
  primary_port     = 8080
  primary_cpu      = var.task.cpu
  primary_memory   = var.task.memory
  environment      = local.adapter_environment
  secrets          = local.adapter_secrets
  sidecars         = local.sidecar_containers
  policy_documents = local.task_role_policy_documents

  log_retention_days  = var.observability.log_retention_days
  deployment_strategy = var.deployment.strategy

  run_as_user              = var.security.run_as_user
  readonly_root_filesystem = var.security.readonly_root_filesystem
  drop_capabilities        = var.security.drop_capabilities

  desired_count    = var.scaling.min
  min_count        = var.scaling.min
  max_count        = var.scaling.max
  in_flight_target = var.scaling.target_in_flight
  logic_version    = local.logic_version
  tags             = local.name_tags
}

# Service-placed MCP servers: one ECS service each, own task role from their
# `iam_policy_json`, no ALB attachment.
module "mcp_service" {
  source   = "./modules/ecs-service"
  for_each = { for name, s in var.mcp_servers : name => s if s.placement == "service" }

  service_name = "${var.name}-${each.key}"
  prefix       = local.prefix
  cluster_arn  = aws_ecs_cluster.this.arn
  vpc_id       = module.network.vpc_id
  subnet_ids   = module.network.private_subnet_ids

  security_group_ids   = [module.security.task_security_group_id]
  target_group_arn     = null
  deregistration_delay = 30

  primary_image  = each.value.image
  primary_port   = each.value.port
  primary_cpu    = each.value.cpu != null ? each.value.cpu : 256
  primary_memory = each.value.memory != null ? each.value.memory : 512
  environment = merge(each.value.env != null ? each.value.env : {}, {
    IDEMPOTENCY_TABLE    = local.idempotency_table_name != null ? local.idempotency_table_name : ""
    IDEMPOTENCY_TTL_H    = tostring(var.idempotency.ttl_hours)
    IDEMPOTENCY_REQUIRED = var.idempotency.required ? "true" : "false"
  })
  secrets          = each.value.secrets != null ? each.value.secrets : {}
  sidecars         = []
  policy_documents = each.value.iam_policy_json != null ? [each.value.iam_policy_json] : []

  log_retention_days = var.observability.log_retention_days

  # Same hardening as the adapter task — especially for untrusted MCP servers
  # (PLAN Phase 8: least privilege via service placement + hardened task def).
  run_as_user              = var.security.run_as_user
  readonly_root_filesystem = var.security.readonly_root_filesystem
  drop_capabilities        = var.security.drop_capabilities

  service_registry_arn = aws_service_discovery_service.mcp[each.key].arn

  # MCP servers roll like any other workload; no CodeDeploy blue/green.
  deployment_strategy = "rolling"

  desired_count    = 1
  min_count        = 1
  max_count        = 3
  in_flight_target = null
  tags             = local.name_tags
}

# ---------------------------------------------------------------------------
# Observability: alarms on the EMF/log metrics, optional SNS subscription
# ---------------------------------------------------------------------------

module "observability" {
  source = "./modules/observability"

  prefix                  = local.prefix
  alb_arn_suffix          = module.alb.arn_suffix
  target_group_arn_suffix = module.alb.target_group_arn_suffix
  logic_version           = local.logic_version
  alarm_topic_arn         = var.observability.alarm_topic_arn
  tags                    = local.name_tags
}
