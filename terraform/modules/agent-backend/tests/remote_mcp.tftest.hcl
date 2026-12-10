# Remote MCP coverage: a vendor-hosted MCP server joins MCP_SERVERS by URL,
# its bearer token is injected from Secrets Manager as MCP_AUTH_<NAME>, and
# its host lands on the egress allowlist.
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
  remote_mcp_servers = {
    neon = {
      url             = "https://mcp.neon.tech/mcp?projectId=p-1&category=querying&roleName=app"
      auth_secret_arn = "arn:aws:secretsmanager:us-east-1:123456789012:secret:neon"
    }
  }
  headers = {
    envelope_allowlist = ["content-type", "accept", "authorization", "idempotency-key"]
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

run "remote_server_is_wired_by_url_and_secret" {
  command = plan

  assert {
    condition     = local.mcp_servers_env == "neon=https://mcp.neon.tech/mcp?projectId=p-1&category=querying&roleName=app"
    error_message = "remote servers join MCP_SERVERS with their URL unchanged"
  }

  assert {
    condition     = local.adapter_secrets["MCP_AUTH_NEON"] == "arn:aws:secretsmanager:us-east-1:123456789012:secret:neon"
    error_message = "the bearer token must come from Secrets Manager as MCP_AUTH_<NAME>"
  }

  assert {
    condition     = contains(local.remote_mcp_hosts, "mcp.neon.tech") && length(local.remote_mcp_hosts) == 1
    error_message = "the remote MCP host must be an egress target"
  }

  assert {
    condition     = local.adapter_environment["ENVELOPE_HEADER_ALLOWLIST"] == "content-type,accept,authorization,idempotency-key"
    error_message = "headers.envelope_allowlist must reach the adapter env"
  }

  assert {
    condition     = length(aws_service_discovery_service.mcp) == 0
    error_message = "remote servers run nowhere in this stack"
  }
}

run "egress_host_drops_port_and_userinfo" {
  command = plan

  variables {
    remote_mcp_servers = {
      neon  = { url = "https://mcp.neon.tech:443/mcp?projectId=p-1" }
      other = { url = "https://user@mcp.example.com/mcp" }
    }
  }

  assert {
    condition     = contains(local.remote_mcp_hosts, "mcp.neon.tech") && contains(local.remote_mcp_hosts, "mcp.example.com") && length(local.remote_mcp_hosts) == 2
    error_message = "the firewall matches SNI, so egress entries must be bare hostnames"
  }
}

run "remote_server_rejects_plain_http" {
  command         = plan
  expect_failures = [var.remote_mcp_servers]

  variables {
    remote_mcp_servers = {
      neon = { url = "http://mcp.neon.tech/mcp" }
    }
  }

  assert {
    condition     = var.remote_mcp_servers.neon.url != ""
    error_message = "should not evaluate"
  }
}

run "remote_server_name_may_not_shadow_a_sidecar" {
  command         = plan
  expect_failures = [var.remote_mcp_servers]

  variables {
    mcp_servers = {
      neon = { image = "repo/x:1", port = 9001 }
    }
    remote_mcp_servers = {
      neon = { url = "https://mcp.neon.tech/mcp" }
    }
  }

  assert {
    condition     = var.remote_mcp_servers.neon.url != ""
    error_message = "should not evaluate"
  }
}
