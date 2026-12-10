# One ECS service per "thing that runs tasks": the adapter (with its MCP
# sidecars in the same task) and any service-placed MCP server.
#
# Deployment: `rolling` uses the ECS circuit breaker; `blue_green` goes through
# CodeDeploy (application + deployment group + service role below).

locals {
  emf_namespace = "AgentBackend" # must match framework::telemetry::DEFAULT_EMF_NAMESPACE

  # Container definitions: the primary, then any sidecars (same task → same
  # network namespace → sidecars reachable on localhost).
  # Fargate governs cpu/memory at the task level; per-container cpu/memory is
  # EC2-only, so the container definitions omit it.
  primary_container = {
    name      = length(var.sidecars) > 0 ? "adapter" : "app"
    image     = var.primary_image
    essential = true
    environment = [
      for name in sort(keys(var.environment)) : { name = name, value = var.environment[name] }
    ]
    secrets = [
      for name in sort(keys(var.secrets)) : { name = name, valueFrom = var.secrets[name] }
    ]
    portMappings = [{
      containerPort = var.primary_port
      hostPort      = var.primary_port
      protocol      = "tcp"
      appProtocol   = "http"
      name          = "http"
    }]
  }

  sidecar_containers = [
    for s in var.sidecars : {
      name      = s.name
      image     = s.image
      essential = true
      environment = [
        for name in sort(keys(s.environment != null ? s.environment : {})) : {
          name = name, value = (s.environment != null ? s.environment : {})[name]
        }
      ]
      secrets = [
        for name in sort(keys(s.secrets != null ? s.secrets : {})) : {
          name = name, valueFrom = (s.secrets != null ? s.secrets : {})[name]
        }
      ]
      portMappings = [{
        containerPort = s.port
        hostPort      = s.port
        protocol      = "tcp"
        appProtocol   = "http"
        name          = "mcp"
      }]
    }
  ]

  container_definitions = concat([local.primary_container], local.sidecar_containers)

  blue_green = var.deployment_strategy == "blue_green"
}

# ---------------------------------------------------------------------------
# Logs
# ---------------------------------------------------------------------------

resource "aws_cloudwatch_log_group" "this" {
  name              = "/ecs/${var.service_name}"
  retention_in_days = var.log_retention_days

  tags = var.tags
}

# ---------------------------------------------------------------------------
# IAM
# ---------------------------------------------------------------------------

data "aws_iam_policy_document" "ecs_assume" {
  statement {
    actions = ["sts:AssumeRole"]

    principals {
      type        = "Service"
      identifiers = ["ecs-tasks.amazonaws.com"]
    }
  }
}

# Execution role: pull the image, write logs, read the task's secrets.
resource "aws_iam_role" "execution" {
  name               = "${var.prefix}-${var.service_name}-exec"
  assume_role_policy = data.aws_iam_policy_document.ecs_assume.json

  tags = var.tags
}

resource "aws_iam_role_policy_attachment" "execution_managed" {
  role       = aws_iam_role.execution.name
  policy_arn = "arn:aws:iam::aws:policy/service-role/AmazonECSTaskExecutionRolePolicy"
}

data "aws_iam_policy_document" "execution_secrets" {
  count = length(var.secrets) > 0 ? 1 : 0

  statement {
    actions   = ["secretsmanager:GetSecretValue"]
    resources = distinct(values(var.secrets))
  }
}

resource "aws_iam_role_policy" "execution_secrets" {
  count  = length(var.secrets) > 0 ? 1 : 0
  name   = "${var.prefix}-${var.service_name}-secrets"
  role   = aws_iam_role.execution.id
  policy = data.aws_iam_policy_document.execution_secrets[0].json
}

# Task role: exactly the union of the supplied policy documents (sidecar
# grants + idempotency table access). Nothing broader.
resource "aws_iam_role" "task" {
  name               = "${var.prefix}-${var.service_name}-task"
  assume_role_policy = data.aws_iam_policy_document.ecs_assume.json

  tags = var.tags
}

resource "aws_iam_role_policy" "task_documents" {
  count = length(var.policy_documents)

  name   = "${var.prefix}-${var.service_name}-doc-${count.index}"
  role   = aws_iam_role.task.id
  policy = var.policy_documents[count.index]
}

# ---------------------------------------------------------------------------
# Task definition + service
# ---------------------------------------------------------------------------

resource "aws_ecs_task_definition" "this" {
  family                   = var.service_name
  requires_compatibilities = ["FARGATE"]
  network_mode             = "awsvpc"
  cpu                      = var.primary_cpu
  memory                   = var.primary_memory
  execution_role_arn       = aws_iam_role.execution.arn
  task_role_arn            = aws_iam_role.task.arn

  runtime_platform {
    operating_system_family = "LINUX"
    cpu_architecture        = "X86_64"
  }

  # Phase 8 hardening is applied to every container (primary + sidecars):
  # non-root user, read-only rootfs, all capabilities dropped, no privilege
  # escalation, privileged explicitly false. Secrets arrive only via the
  # task definition's `secrets` block (valueFrom → Secrets Manager), never
  # as plain env values.
  container_definitions = jsonencode([
    for c in local.container_definitions : merge(c, {
      user                   = var.run_as_user
      readonlyRootFilesystem = var.readonly_root_filesystem
      privileged             = false
      linuxParameters = {
        capabilities = {
          drop = var.drop_capabilities ? ["ALL"] : []
        }
      }
      logConfiguration = {
        logDriver = "awslogs"
        options = {
          "awslogs-group"         = aws_cloudwatch_log_group.this.name
          "awslogs-stream-prefix" = "ecs"
        }
      }
    })
  ])

  tags = var.tags
}

# The blue target group CodeDeploy shifts traffic through (blue/green only).
resource "aws_lb_target_group" "blue" {
  # Count keys off the deployment strategy alone: `var.target_group_arn` is
  # unknown at plan time (a computed TG ARN), and count must be known.
  count = local.blue_green ? 1 : 0

  # Explicit name, not name_prefix: aws provider 6.x validates name_prefix
  # <= 6 chars on this resource, and CodeDeploy references the TG by name.
  name        = substr("${var.service_name}-blue", 0, 32)
  port        = var.primary_port
  protocol    = "HTTP"
  vpc_id      = var.vpc_id
  target_type = "ip"

  deregistration_delay = var.deregistration_delay

  health_check {
    enabled             = true
    path                = "/__health"
    protocol            = "HTTP"
    matcher             = "200"
    interval            = 15
    timeout             = 10
    healthy_threshold   = 2
    unhealthy_threshold = 3
  }

  tags = merge(var.tags, { Role = "blue" })

  # No create_before_destroy: the name is explicit and AWS requires TG names
  # to be unique per region, so a replacement must destroy first. TG replacement
  # is rare (only on health-check/port changes); CodeDeploy owns day-2 shifts.
}

resource "aws_ecs_service" "this" {
  name            = var.service_name
  cluster         = var.cluster_arn
  task_definition = aws_ecs_task_definition.this.arn
  desired_count   = var.desired_count

  launch_type = "FARGATE"

  network_configuration {
    subnets          = var.subnet_ids
    security_groups  = var.security_group_ids
    assign_public_ip = false
  }

  dynamic "load_balancer" {
    for_each = var.target_group_arn != null ? [1] : []
    content {
      target_group_arn = var.target_group_arn
      container_name   = local.primary_container.name
      container_port   = var.primary_port
    }
  }

  # ECS rolls the service forward; the circuit breaker rolls it back on a
  # failed deployment. Blue/green delegates to CodeDeploy below (the ECS
  # circuit breaker does not apply to the CODE_DEPLOY controller).
  deployment_controller {
    type = local.blue_green ? "CODE_DEPLOY" : "ECS"
  }

  dynamic "deployment_circuit_breaker" {
    for_each = local.blue_green ? [] : [1]
    content {
      enable   = true
      rollback = true
    }
  }

  deployment_maximum_percent         = 200
  deployment_minimum_healthy_percent = 100

  # Service-placed MCP servers register into the private DNS namespace.
  dynamic "service_registries" {
    for_each = var.service_registry_arn != null ? [1] : []
    content {
      registry_arn   = var.service_registry_arn
      container_name = local.primary_container.name
      container_port = var.primary_port
      port           = var.primary_port
    }
  }

  propagate_tags = "SERVICE"

  tags = merge(var.tags, { Service = var.service_name })

  lifecycle {
    ignore_changes = [desired_count] # the auto-scaler owns it after launch
  }
}

# ---------------------------------------------------------------------------
# Blue/green via CodeDeploy
# ---------------------------------------------------------------------------

resource "aws_codedeploy_app" "this" {
  count = local.blue_green ? 1 : 0

  name             = var.service_name
  compute_platform = "ECS"
}

data "aws_iam_policy_document" "codedeploy_assume" {
  count = local.blue_green ? 1 : 0

  statement {
    actions = ["sts:AssumeRole"]

    principals {
      type        = "Service"
      identifiers = ["codedeploy.amazonaws.com"]
    }
  }
}

resource "aws_iam_role" "codedeploy" {
  count = local.blue_green ? 1 : 0

  name               = "${var.prefix}-${var.service_name}-codedeploy"
  assume_role_policy = data.aws_iam_policy_document.codedeploy_assume[0].json

  tags = var.tags
}

data "aws_iam_policy_document" "codedeploy" {
  count = local.blue_green ? 1 : 0

  statement {
    sid = "EcsUpdate"
    actions = [
      "ecs:DescribeServices",
      "ecs:UpdateService",
      "ecs:DescribeTaskDefinition",
    ]
    resources = ["*"] # service-scoped narrowing needs the account/cluster ARNs at apply time
  }

  statement {
    sid       = "PassRoles"
    actions   = ["iam:PassRole"]
    resources = [aws_iam_role.task.arn, aws_iam_role.execution.arn]
  }

  statement {
    sid = "LBShifting"
    actions = [
      "elasticloadbalancing:Describe*",
      "elasticloadbalancing:ModifyListener",
      "elasticloadbalancing:SetWeights",
      "elasticloadbalancing:ModifyTargetGroupAttributes",
    ]
    resources = ["*"]
  }
}

resource "aws_iam_role_policy" "codedeploy" {
  count = local.blue_green ? 1 : 0

  name   = "${var.prefix}-${var.service_name}-codedeploy"
  role   = aws_iam_role.codedeploy[0].id
  policy = data.aws_iam_policy_document.codedeploy[0].json
}

resource "aws_codedeploy_deployment_group" "this" {
  count = local.blue_green ? 1 : 0

  app_name              = aws_codedeploy_app.this[0].id
  deployment_group_name = "${var.service_name}-group"
  service_role_arn      = aws_iam_role.codedeploy[0].arn

  deployment_style {
    deployment_option = "WITH_TRAFFIC_CONTROL"
    deployment_type   = "BLUE_GREEN"
  }

  ecs_service {
    cluster_name = split("/", var.cluster_arn)[1]
    service_name = var.service_name
  }

  load_balancer_info {
    target_group_pair_info {
      prod_traffic_route {
        listener_arns = compact([var.listener_arn])
      }
      target_group {
        name = split("/", var.target_group_arn)[1]
      }
      test_traffic_route {
        listener_arns = compact([var.listener_arn])
      }
    }
  }

  tags = var.tags
}

# ---------------------------------------------------------------------------
# Scaling on the in_flight EMF metric
# ---------------------------------------------------------------------------

resource "aws_appautoscaling_target" "in_flight" {
  count = var.in_flight_target != null ? 1 : 0

  service_namespace  = "ecs"
  resource_id        = "service/${var.service_name}"
  scalable_dimension = "ecs:service:DesiredCount"
  min_capacity       = var.min_count
  max_capacity       = var.max_count
}

# Maximum-of-1-minute on the gauge ≈ current concurrency.
resource "aws_cloudwatch_metric_alarm" "in_flight_high" {
  count = var.in_flight_target != null ? 1 : 0

  alarm_name          = "${var.service_name}-in-flight-high"
  comparison_operator = "GreaterThanOrEqualToThreshold"
  evaluation_periods  = 2
  metric_name         = "in_flight"
  namespace           = local.emf_namespace
  period              = 60
  statistic           = "Maximum"
  threshold           = var.in_flight_target
  alarm_description   = "in_flight at or above the scaling target"

  dimensions = {
    LogicVersion = var.logic_version != null ? var.logic_version : "none"
  }

  alarm_actions = var.in_flight_target != null ? [aws_appautoscaling_policy.in_flight_up[0].arn] : []
  ok_actions    = var.in_flight_target != null ? [aws_appautoscaling_policy.in_flight_down[0].arn] : []

  tags = var.tags
}

resource "aws_appautoscaling_policy" "in_flight_up" {
  count = var.in_flight_target != null ? 1 : 0

  name               = "${var.service_name}-in-flight-up"
  policy_type        = "StepScaling"
  service_namespace  = aws_appautoscaling_target.in_flight[0].service_namespace
  resource_id        = aws_appautoscaling_target.in_flight[0].resource_id
  scalable_dimension = aws_appautoscaling_target.in_flight[0].scalable_dimension

  step_scaling_policy_configuration {
    adjustment_type         = "PercentChangeInCapacity"
    cooldown                = 60
    metric_aggregation_type = "Maximum"

    step_adjustment {
      metric_interval_lower_bound = 0
      scaling_adjustment          = 50
    }
  }
}

resource "aws_appautoscaling_policy" "in_flight_down" {
  count = var.in_flight_target != null ? 1 : 0

  name               = "${var.service_name}-in-flight-down"
  policy_type        = "StepScaling"
  service_namespace  = aws_appautoscaling_target.in_flight[0].service_namespace
  resource_id        = aws_appautoscaling_target.in_flight[0].resource_id
  scalable_dimension = aws_appautoscaling_target.in_flight[0].scalable_dimension

  step_scaling_policy_configuration {
    adjustment_type         = "PercentChangeInCapacity"
    cooldown                = 300
    metric_aggregation_type = "Maximum"

    step_adjustment {
      metric_interval_upper_bound = 0
      scaling_adjustment          = -25
    }
  }
}
