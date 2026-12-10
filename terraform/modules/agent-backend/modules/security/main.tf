# ---------------------------------------------------------------------------
# Security groups
# ---------------------------------------------------------------------------

data "aws_vpc" "this" {
  id = var.vpc_id
}

# The ALB: public 443/80 in, task port out.
resource "aws_security_group" "alb" {
  name_prefix = "${var.name}-alb-"
  description = "ALB for ${var.name}"
  vpc_id      = var.vpc_id

  ingress {
    description = "HTTPS"
    from_port   = 443
    to_port     = 443
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  }

  ingress {
    description = "HTTP (redirects to HTTPS)"
    from_port   = 80
    to_port     = 80
    protocol    = "tcp"
    cidr_blocks = ["0.0.0.0/0"]
  }

  egress {
    description = "To the adapter task"
    from_port   = 8080
    to_port     = 8080
    protocol    = "tcp"
    cidr_blocks = [data.aws_vpc.this.cidr_block]
  }

  tags = merge(var.tags, { Name = "${var.name}-alb" })

  lifecycle {
    create_before_destroy = true
  }
}

# The task: only the ALB reaches 8080; tasks talk to each other (adapter ↔
# service-placed MCP servers) freely inside the group, and egress is open at
# the SG level — the optional network firewall is the egress control point.
resource "aws_security_group" "task" {
  name_prefix = "${var.name}-task-"
  description = "Agent-backend tasks for ${var.name}"
  vpc_id      = var.vpc_id

  ingress {
    description     = "Adapter port from the ALB"
    from_port       = 8080
    to_port         = 8080
    protocol        = "tcp"
    security_groups = [aws_security_group.alb.id]
  }

  ingress {
    description = "Task-to-task (service-placed MCP servers)"
    from_port   = 0
    to_port     = 0
    protocol    = "tcp"
    self        = true
  }

  egress {
    description = "Open; the network firewall (when on) is the egress allowlist"
    from_port   = 0
    to_port     = 0
    protocol    = "-1"
    cidr_blocks = ["0.0.0.0/0"]
  }

  tags = merge(var.tags, { Name = "${var.name}-task" })

  lifecycle {
    create_before_destroy = true
  }
}

# ---------------------------------------------------------------------------
# WAFv2 (optional, default on)
# ---------------------------------------------------------------------------

resource "aws_wafv2_web_acl" "this" {
  count = var.waf_enabled ? 1 : 0

  name  = var.name
  scope = "REGIONAL"

  default_action {
    allow {}
  }

  rule {
    name     = "rate-limit"
    priority = 1

    action {
      block {}
    }

    statement {
      rate_based_statement {
        limit              = var.rate_limit_per_5min
        aggregate_key_type = "IP"
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "${var.name}-rate-limit"
      sampled_requests_enabled   = true
    }
  }

  rule {
    name     = "aws-managed-common"
    priority = 2

    override_action {
      none {}
    }

    statement {
      managed_rule_group_statement {
        name        = "AWSManagedRulesCommonRuleSet"
        vendor_name = "AWS"
      }
    }

    visibility_config {
      cloudwatch_metrics_enabled = true
      metric_name                = "${var.name}-managed-common"
      sampled_requests_enabled   = true
    }
  }

  visibility_config {
    cloudwatch_metrics_enabled = true
    metric_name                = "${var.name}-web-acl"
    sampled_requests_enabled   = true
  }

  tags = var.tags
}

# ---------------------------------------------------------------------------
# Network Firewall (opt-in egress allowlist)
# ---------------------------------------------------------------------------

# NOTE: the Suricata rule text below uses the `tls.sni` keyword (TLS SNI
# matching). NF rule *semantics* are only exercised by a real apply — verify
# in a sandbox account before relying on this in prod. The stateful engine
# drops all traffic by default; the allow rules list the egress domains.
locals {
  firewall_rules = join("\n", [
    for i, domain in var.egress_domains : format(
      "pass tls $HOME_NET any -> $EXTERNAL_NET any (msg:\"allow %s\"; tls.sni; content:\".%s\"; endswith; nocase; sid:10000%02d; rev:1;)",
      domain,
      domain,
      i + 1,
    )
  ])
}

resource "aws_networkfirewall_rule_group" "egress" {
  count = var.network_firewall && length(var.egress_domains) > 0 ? 1 : 0

  name     = "${var.name}-egress"
  type     = "STATEFUL"
  capacity = 1048576
  tags     = var.tags

  rule_group {
    rules_source {
      rules_string = local.firewall_rules
    }
  }
}

resource "aws_networkfirewall_firewall_policy" "this" {
  count = var.network_firewall ? 1 : 0

  name        = var.name
  description = "egress allowlist for ${var.name}"
  tags        = var.tags

  firewall_policy {
    # Stateless passes everything to the stateful engine; the stateful engine
    # drops everything except the allow rules.
    stateless_default_actions          = ["aws:pass"]
    stateless_fragment_default_actions = ["aws:drop"]
    stateful_default_actions           = ["aws:drop_strict"]

    dynamic "stateful_rule_group_reference" {
      for_each = length(var.egress_domains) > 0 ? [1] : []
      content {
        priority     = 1
        resource_arn = aws_networkfirewall_rule_group.egress[0].arn
      }
    }
  }
}

resource "aws_networkfirewall_firewall" "this" {
  count = var.network_firewall ? 1 : 0

  name                = var.name
  vpc_id              = var.vpc_id
  delete_protection   = false
  firewall_policy_arn = aws_networkfirewall_firewall_policy.this[0].arn
  tags                = var.tags

  subnet_mapping {
    subnet_id = var.subnet_ids[0]
  }
  subnet_mapping {
    subnet_id = var.subnet_ids[1]
  }
}

# NOTE — routing through the firewall: aws provider 6.x does not export the
# firewall's endpoint ids, so the private route tables cannot be re-pointed at
# it from this module. With `network_firewall = true` the adopter associates
# the firewall's route tables once (console: VPC → Network Firewall → route
# table associations; or CLI against the endpoint ids the firewall creates in
# the private subnets). Tracked for the module's next minor version.

# ---------------------------------------------------------------------------
# GuardDuty (opt-in; PLAN Phase 8 detection)
# ---------------------------------------------------------------------------
# A detector is account+region level: creating one where GuardDuty is already
# enabled fails, so this is opt-in via security.guardduty. When on, the ECS
# Fargate runtime-monitoring feature is enabled for the detector (the source
# of task-level findings: malicious host, privilege escalation, container
# escape, Trojan, etc.).

resource "aws_guardduty_detector" "this" {
  count = var.guardduty ? 1 : 0

  enable = true

  tags = var.tags
}

resource "aws_guardduty_detector_feature" "ecs_fargate" {
  count = var.guardduty ? 1 : 0

  detector_id = aws_guardduty_detector.this[0].id
  # Provider 6.x names the ECS Fargate runtime-monitoring feature
  # "RUNTIME_MONITORING" (the AWS console calls it ECS runtime monitoring).
  name   = "RUNTIME_MONITORING"
  status = "ENABLED"
}
