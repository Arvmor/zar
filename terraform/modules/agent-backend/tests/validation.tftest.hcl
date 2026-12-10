# Every variable validation in the root module must reject its bad input.
# One run per validation: valid file-level base + one bad run-level override;
# expect_failures names the variable whose validation must fire.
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

# The mock provider returns empty/garbage for real data sources; override the
# ones the graph reads on every run so only the intended validation fires.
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

run "bad_name" {
  command         = plan
  expect_failures = [var.name]

  variables {
    name = "Bad_Name"
  }

  assert {
    condition     = var.name == "Bad_Name"
    error_message = "should not evaluate"
  }
}

run "bad_environment" {
  command         = plan
  expect_failures = [var.environment]

  variables {
    environment = "PROD!"
  }

  assert {
    condition     = var.environment == "PROD!"
    error_message = "should not evaluate"
  }
}

run "az_count_out_of_range" {
  command         = plan
  expect_failures = [var.network]

  variables {
    network = { az_count = 1 }
  }

  assert {
    condition     = var.network.az_count == 1
    error_message = "should not evaluate"
  }
}

run "existing_vpc_requires_subnets" {
  command         = plan
  expect_failures = [var.network]

  variables {
    network = {
      create = false
      vpc_id = "vpc-0abc"
    }
  }

  assert {
    condition     = var.network.vpc_id == "vpc-0abc"
    error_message = "should not evaluate"
  }
}

run "domain_name_too_short" {
  command         = plan
  expect_failures = [var.domain]

  variables {
    domain = {
      name            = "ab"
      certificate_arn = "arn:aws:acm:us-east-1:123456789012:certificate/abc"
    }
  }

  assert {
    condition     = var.domain.name == "ab"
    error_message = "should not evaluate"
  }
}

run "missing_certificate" {
  command         = plan
  expect_failures = [var.domain]

  variables {
    domain = {
      name            = "probe.example.com"
      certificate_arn = ""
    }
  }

  assert {
    condition     = var.domain.certificate_arn == ""
    error_message = "should not evaluate"
  }
}

run "rate_limit_too_low" {
  command         = plan
  expect_failures = [var.alb]

  variables {
    alb = { rate_limit_per_5min = 50 }
  }

  assert {
    condition     = var.alb.rate_limit_per_5min == 50
    error_message = "should not evaluate"
  }
}

run "image_not_set" {
  command         = plan
  expect_failures = [var.image]

  variables {
    image = {
      repository = ""
      tag        = ""
    }
  }

  assert {
    condition     = var.image.tag == ""
    error_message = "should not evaluate"
  }
}

run "logic_source_invalid" {
  command         = plan
  expect_failures = [var.logic]

  variables {
    logic = { source = "git" }
  }

  assert {
    condition     = var.logic.source == "git"
    error_message = "should not evaluate"
  }
}

run "logic_s3_requires_uri" {
  command         = plan
  expect_failures = [var.logic]

  variables {
    logic = { source = "s3" }
  }

  assert {
    condition     = var.logic.source == "s3"
    error_message = "should not evaluate"
  }
}

run "llm_model_required" {
  command         = plan
  expect_failures = [var.llm]

  variables {
    llm = {
      model              = ""
      api_key_secret_arn = "arn:aws:secretsmanager:us-east-1:123456789012:secret:openrouter"
    }
  }

  assert {
    condition     = var.llm.model == ""
    error_message = "should not evaluate"
  }
}

run "llm_key_required" {
  command         = plan
  expect_failures = [var.llm]

  variables {
    llm = {
      model = "anthropic/claude-opus-5.5"
    }
  }

  assert {
    condition     = var.llm.model == "anthropic/claude-opus-5.5"
    error_message = "should not evaluate"
  }
}

run "jev_mode_invalid" {
  command         = plan
  expect_failures = [var.jev]

  variables {
    jev = { mode = "aggressive" }
  }

  assert {
    condition     = var.jev.mode == "aggressive"
    error_message = "should not evaluate"
  }
}

run "jev_model_mode_requires_model" {
  command         = plan
  expect_failures = [var.jev]

  variables {
    jev = { mode = "model" }
  }

  assert {
    condition     = var.jev.mode == "model"
    error_message = "should not evaluate"
  }
}

run "jev_fail_mode_invalid" {
  command         = plan
  expect_failures = [var.jev]

  variables {
    jev = { fail_mode = "yolo" }
  }

  assert {
    condition     = var.jev.fail_mode == "yolo"
    error_message = "should not evaluate"
  }
}

run "budgets_must_be_positive" {
  command         = plan
  expect_failures = [var.budgets]

  variables {
    budgets = { max_steps = 0 }
  }

  assert {
    condition     = var.budgets.max_steps == 0
    error_message = "should not evaluate"
  }
}

run "run_deadline_capped" {
  command         = plan
  expect_failures = [var.budgets]

  variables {
    budgets = { run_deadline_s = 3601 }
  }

  assert {
    condition     = var.budgets.run_deadline_s == 3601
    error_message = "should not evaluate"
  }
}

run "scaling_min_le_max" {
  command         = plan
  expect_failures = [var.scaling]

  variables {
    scaling = { min = 10, max = 2 }
  }

  assert {
    condition     = var.scaling.min == 10
    error_message = "should not evaluate"
  }
}

run "deployment_strategy_invalid" {
  command         = plan
  expect_failures = [var.deployment]

  variables {
    deployment = { strategy = "magic" }
  }

  assert {
    condition     = var.deployment.strategy == "magic"
    error_message = "should not evaluate"
  }
}

run "mcp_port_collision" {
  command         = plan
  expect_failures = [var.mcp_servers]

  variables {
    mcp_servers = {
      a = {
        image = "repo/a:1"
        port  = 9001
      }
      b = {
        image = "repo/b:1"
        port  = 9001
      }
    }
  }

  assert {
    condition     = var.mcp_servers.a.port == 9001
    error_message = "should not evaluate"
  }
}

run "mcp_placement_invalid" {
  command         = plan
  expect_failures = [var.mcp_servers]

  variables {
    mcp_servers = {
      a = {
        image     = "repo/a:1"
        port      = 9001
        placement = "everywhere"
      }
    }
  }

  assert {
    condition     = var.mcp_servers.a.port == 9001
    error_message = "should not evaluate"
  }
}