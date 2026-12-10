# Default-configuration coverage: the minimal adopter input must plan cleanly
# and every derived value must land where PLAN.md says it does.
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

# The mock provider returns empty values for data sources; anything that feeds
# plan-time validation or a function argument needs a plausible value.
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

run "defaults_plan" {
  command = plan

  assert {
    condition     = output.service_name == "probe-adapter"
    error_message = "service name must be <name>-adapter"
  }

  assert {
    condition     = output.log_group_name == "/ecs/probe-adapter"
    error_message = "log group must be /ecs/<service_name>"
  }

  assert {
    condition     = output.idempotency_table_name == "probe-test-idempotency"
    error_message = "idempotency table must be named <prefix>-idempotency"
  }

  assert {
    condition     = output.url == "https://probe.example.com"
    error_message = "url must be the adopter's domain"
  }

  assert {
    condition     = length(aws_service_discovery_service.mcp) == 0
    error_message = "no service-placed MCP servers => no discovery services"
  }

  assert {
    condition     = length(aws_service_discovery_private_dns_namespace.this) == 0
    error_message = "no service-placed MCP servers => no DNS namespace"
  }
}

run "idempotency_disabled" {
  command = plan

  variables {
    idempotency = { enabled = false }
  }

  assert {
    condition     = output.idempotency_table_name == null
    error_message = "disabled idempotency must not create the table"
  }
}

run "idempotency_required" {
  command = plan

  variables {
    idempotency = { enabled = true, required = true }
  }

  assert {
    condition     = output.idempotency_table_name == "probe-test-idempotency"
    error_message = "table must exist when enabled"
  }
}

run "s3_logic" {
  command = plan

  variables {
    logic = {
      source     = "s3"
      s3_uri     = "s3://probe-bucket/LOGIC.md"
      s3_version = "v7"
    }
  }

  assert {
    condition     = output.service_name == "probe-adapter"
    error_message = "S3-sourced logic must still plan"
  }
}

run "rolling_deployment" {
  command = plan

  variables {
    deployment = { strategy = "rolling" }
  }

  assert {
    condition     = output.service_name == "probe-adapter"
    error_message = "rolling deployment must plan"
  }
}

run "no_sidecars_no_extras" {
  command = plan

  variables {
    mcp_servers = {}
    scaling     = { min = 1, max = 4 }
  }

  assert {
    condition     = length(aws_service_discovery_service.mcp) == 0
    error_message = "empty mcp_servers => nothing discovered"
  }
}