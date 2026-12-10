# Existing-VPC coverage: network.create = false must plan without creating a
# VPC, and the subnet-AZ precondition must fire on a single-AZ layout.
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
  network = {
    create             = false
    vpc_id             = "vpc-0abc"
    private_subnet_ids = ["subnet-a1", "subnet-b1"]
    public_subnet_ids  = ["subnet-a2", "subnet-b2"]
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
  target = module.network.data.aws_subnet.private["subnet-a1"]
  values = {
    availability_zone = "us-east-1a"
  }
}

override_data {
  target = module.network.data.aws_subnet.private["subnet-b1"]
  values = {
    availability_zone = "us-east-1b"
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

run "existing_vpc_plans" {
  command = plan

  assert {
    condition     = output.service_name == "probe-adapter"
    error_message = "existing VPC must plan"
  }
}

run "single_az_private_subnets_rejected" {
  command         = plan
  expect_failures = [var.network]

  variables {
    network = {
      create             = false
      vpc_id             = "vpc-0abc"
      private_subnet_ids = ["subnet-a1"]
      public_subnet_ids  = ["subnet-a2"]
    }
  }

  assert {
    condition     = var.network.vpc_id == "vpc-0abc"
    error_message = "should not evaluate"
  }
}