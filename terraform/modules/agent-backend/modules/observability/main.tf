# Alarms on the edge and on the framework's EMF metrics. The `in_flight`
# scaling alarms live with the ECS service (they drive its auto-scaler); this
# module owns the edge alarms and the optional SNS notification.

locals {
  actions = var.alarm_topic_arn != null ? [var.alarm_topic_arn] : []
}

# Target 5xx rate: the adopter's LOGIC.md or the agent failed.
resource "aws_cloudwatch_metric_alarm" "target_5xx" {
  alarm_name          = "${var.prefix}-target-5xx"
  comparison_operator = "GreaterThanThreshold"
  evaluation_periods  = 2
  metric_name         = "HTTPCode_Target_5XX_Count"
  namespace           = "AWS/ApplicationELB"
  period              = 60
  statistic           = "Sum"
  threshold           = 100
  alarm_description   = "more than 100 target 5xx per minute"

  dimensions = {
    LoadBalancer = var.alb_arn_suffix
  }

  alarm_actions = local.actions
  tags          = var.tags
}

# Latency: agent runs are slow when the model or the budgets are misconfigured.
resource "aws_cloudwatch_metric_alarm" "target_response_time" {
  alarm_name          = "${var.prefix}-target-response-time"
  comparison_operator = "GreaterThanThreshold"
  evaluation_periods  = 5
  metric_name         = "TargetResponseTime"
  namespace           = "AWS/ApplicationELB"
  period              = 60
  statistic           = "Average"
  threshold           = 10
  alarm_description   = "average target response time above 10 s"

  dimensions = {
    TargetGroup = var.target_group_arn_suffix
  }

  alarm_actions = local.actions
  tags          = var.tags
}

# Unhealthy targets: the adapter failed its /__health gate (config, LOGIC.md
# or MCP sessions).
resource "aws_cloudwatch_metric_alarm" "unhealthy_hosts" {
  alarm_name          = "${var.prefix}-unhealthy-hosts"
  comparison_operator = "GreaterThanThreshold"
  evaluation_periods  = 2
  metric_name         = "UnHealthyHostCount"
  namespace           = "AWS/ApplicationELB"
  period              = 60
  statistic           = "Maximum"
  threshold           = 0
  alarm_description   = "the target group has unhealthy targets"

  dimensions = {
    LoadBalancer = var.alb_arn_suffix
    TargetGroup  = var.target_group_arn_suffix
  }

  alarm_actions = local.actions
  tags          = var.tags
}

# Run failures: the framework's own EMF metrics (namespace AgentBackend,
# published from the adapter's stdout via its log group). The runner tags
# every run with a low-cardinality `OutcomeClass` dimension ("responded" /
# "failed") — plain metric alarms cannot wildcard dimension values, so the
# alarm filters on that, not on the per-code `Outcome`.
resource "aws_cloudwatch_metric_alarm" "run_failures" {
  alarm_name          = "${var.prefix}-run-failures"
  comparison_operator = "GreaterThanThreshold"
  evaluation_periods  = 2
  metric_name         = "requests"
  namespace           = "AgentBackend"
  period              = 300
  statistic           = "Sum"
  threshold           = 0
  alarm_description   = "agent runs ended on a contract error"

  dimensions = {
    OutcomeClass = "failed"
    LogicVersion = var.logic_version != null ? var.logic_version : "none"
  }

  alarm_actions = local.actions
  tags          = var.tags
}
