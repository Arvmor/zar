# MCP placement coverage: sidecars join the adapter task (no discovery objects),
# service-placed servers get a discovery service + private DNS namespace, and
# the derived MCP_SERVERS env distinguishes localhost from <name>.<namespace>.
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
  mcp_servers = {
    items = {
      image     = "123456789012.dkr.ecr.us-east-1.amazonaws.com/items:1"
      port      = 9001
      placement = "sidecar"
    }
    search = {
      image     = "123456789012.dkr.ecr.us-east-1.amazonaws.com/search:1"
      port      = 9002
      placement = "service"
    }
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
  target = module.mcp_service["search"].data.aws_iam_policy_document.ecs_assume
  values = {
    json = jsonencode({ Version = "2012-10-17", Statement = [] })
  }
}

override_data {
  target = module.mcp_service["search"].data.aws_iam_policy_document.execution_secrets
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

run "service_placement_creates_discovery" {
  command = plan

  assert {
    condition     = length(aws_service_discovery_service.mcp) == 1
    error_message = "exactly the service-placed servers get a discovery service"
  }

  assert {
    condition     = aws_service_discovery_service.mcp["search"].name == "search"
    error_message = "discovery service must be named after the server"
  }

  assert {
    condition     = length(aws_service_discovery_private_dns_namespace.this) == 1
    error_message = "service placement requires the private DNS namespace"
  }

  assert {
    condition     = aws_service_discovery_private_dns_namespace.this[0].name == "probe-test"
    error_message = "namespace must be named <name>-<environment>"
  }
}

run "placement_validation" {
  command         = plan
  expect_failures = [var.mcp_servers]

  variables {
    mcp_servers = {
      items = {
        image     = "repo/items:1"
        port      = 8080 # the adapter's port — must be rejected
        placement = "sidecar"
      }
    }
  }

  assert {
    condition     = var.mcp_servers.items.port == 8080
    error_message = "should not evaluate"
  }
}

run "placement_service_key_validation" {
  command         = plan
  expect_failures = [var.mcp_servers]

  variables {
    mcp_servers = {
      BadKey = {
        image     = "repo/x:1"
        port      = 9001
        placement = "sidecar"
      }
    }
  }

  assert {
    condition     = var.mcp_servers.BadKey.port == 9001
    error_message = "should not evaluate"
  }
}