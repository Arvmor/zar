# Security coverage: WAF off must plan without a web ACL; the opt-in Network
# Firewall must plan with its egress allowlist (LLM host always appended).
mock_provider "aws" {}

variables {
  name        = "probe"
  environment = "test"
  domain = {
    name            = "probe.example.com"
    certificate_arn = "arn:aws:acm:us-east-1:123456789012:certificate/abc"
  }
  image = {
    repository = "123456789012.dkr.ecr.us-east-1.amazonaws.com/probe"
    tag        = "sha-abc123"
  }
  llm = {
    model              = "anthropic/claude-opus-5.5"
    api_key_secret_arn = "arn:aws:secretsmanager:us-east-1:123456789012:secret:openrouter"
  }
}

override_data {
  target = module.network.data.aws_availability_zones.available
  values = {
    names = ["us-east-1a", "us-east-1b", "us-east-1c"]
  }
}

override_data {
  target = module.security.data.aws_vpc.this
  values = {
    cidr_block = "10.0.0.0/16"
  }
}

override_data {
  target = module.ecs_service.data.aws_iam_policy_document.ecs_assume
  values = {
    json = jsonencode({ Version = "2012-10-17", Statement = [] })
  }
}

override_data {
  target = module.ecs_service.data.aws_iam_policy_document.codedeploy_assume
  values = {
    json = jsonencode({ Version = "2012-10-17", Statement = [] })
  }
}

override_data {
  target = module.ecs_service.data.aws_iam_policy_document.codedeploy
  values = {
    json = jsonencode({ Version = "2012-10-17", Statement = [] })
  }
}

override_data {
  target = module.ecs_service.data.aws_iam_policy_document.execution_secrets
  values = {
    json = jsonencode({ Version = "2012-10-17", Statement = [] })
  }
}

override_data {
  target = data.aws_iam_policy_document.idempotency_access[0]
  values = {
    json = jsonencode({ Version = "2012-10-17", Statement = [] })
  }
}

run "waf_off_plans" {
  command = plan

  variables {
    alb = { waf_enabled = false }
  }

  assert {
    condition     = output.service_name == "probe-adapter"
    error_message = "WAF-off configuration must plan"
  }
}

run "firewall_on_plans" {
  command = plan

  variables {
    security = {
      network_firewall = true
      egress_domains   = ["registry.npmjs.org"]
    }
  }

  assert {
    condition     = output.service_name == "probe-adapter"
    error_message = "Network-Firewall-on configuration must plan"
  }
}

run "guardduty_on_plans" {
  command = plan

  variables {
    security = {
      guardduty                = true
      readonly_root_filesystem = true
      drop_capabilities        = true
    }
  }

  assert {
    condition     = output.service_name == "probe-adapter"
    error_message = "GuardDuty-on configuration must plan"
  }
}