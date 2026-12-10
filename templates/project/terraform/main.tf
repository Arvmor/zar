# Adopter root configuration: one `agent_backend` module call wires up the
# whole backend (VPC, ALB, ECS, observability, security). Everything the
# module needs comes from terraform.tfvars next to this file.
#
# State lives in S3 with native locking (Terraform >= 1.10 `use_lockfile`);
# point `backend.hcl` at your own bucket/key prefix before first `init`.

terraform {
  required_version = ">= 1.10.0"

  backend "s3" {
    # Partial configuration: fill in bucket/key/region in backend.hcl.
    bucket       = "REPLACE-tfstate-bucket"
    key          = "agent-backend/terraform.tfstate"
    region       = "us-east-1"
    encrypt      = true
    use_lockfile = true # native S3 locking, no DynamoDB lock table
  }

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = ">= 5.0"
    }
  }
}

provider "aws" {
  region = var.region

  default_tags {
    tags = {
      Project   = var.name
      ManagedBy = "terraform"
    }
  }
}

module "agent_backend" {
  source = "git::https://github.com/YOUR_ORG/zar.git//terraform/modules/agent-backend?ref=v0.1.0"

  name        = var.name
  environment = var.environment

  domain = {
    name            = var.domain_name
    certificate_arn = var.certificate_arn
    route53_zone_id = var.route53_zone_id # null: the module skips the alias record
  }

  image = {
    repository = var.image_repository
    tag        = var.image_tag
  }

  llm = {
    model              = var.llm_model
    fallback_model     = var.llm_fallback_model
    base_url           = var.llm_base_url
    api_key_secret_arn = var.llm_api_key_secret_arn
    prices = {
      in     = var.llm_price_in_per_mtok
      out    = var.llm_price_out_per_mtok
      cached = var.llm_price_cached_per_mtok
    }
  }

  jev = {
    mode  = var.jev_mode
    model = var.jev_mode == "model" ? var.jev_model : null
  }

  mcp_servers        = var.mcp_servers
  remote_mcp_servers = var.remote_mcp_servers

  headers = {
    envelope_allowlist = var.envelope_header_allowlist
  }

  logic = {
    source     = var.logic_source
    s3_uri     = var.logic_source == "s3" ? var.logic_s3_uri : null
    s3_version = var.logic_s3_version
  }

  budgets = {
    max_steps      = var.max_steps
    max_tokens     = var.max_tokens
    run_deadline_s = var.run_deadline_s
  }

  idempotency = {
    enabled  = var.idempotency_enabled
    required = var.idempotency_required
  }

  scaling = {
    min              = var.scaling_min
    max              = var.scaling_max
    target_in_flight = var.target_in_flight
  }

  deployment = {
    strategy = var.deployment_strategy
  }

  security = {
    network_firewall = var.network_firewall
    egress_domains   = var.egress_domains
  }

  alb = {
    internal            = var.alb_internal
    waf_enabled         = var.waf_enabled
    rate_limit_per_5min = var.waf_rate_limit_per_5min
  }

  network = var.network

  observability = {
    log_retention_days = var.log_retention_days
    alarm_topic_arn    = var.alarm_topic_arn
  }

  task = {
    cpu    = var.task_cpu
    memory = var.task_memory
  }

  deletion_protection = var.deletion_protection
  tags                = var.tags
}

output "url" {
  value = module.agent_backend.url
}