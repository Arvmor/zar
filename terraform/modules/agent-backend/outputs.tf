output "url" {
  description = "The public base URL of the backend."
  value       = "https://${var.domain.name}"
}

output "alb_dns_name" {
  description = "The ALB's DNS name (before Route 53 aliasing)."
  value       = module.alb.dns_name
}

output "service_name" {
  description = "The adapter ECS service name."
  value       = "${var.name}-adapter"
}

output "cluster_arn" {
  description = "The ECS cluster ARN."
  value       = aws_ecs_cluster.this.arn
}

output "task_role_arn" {
  description = "The adapter task role ARN."
  value       = module.ecs_service.task_role_arn
}

output "log_group_name" {
  description = "The adapter's CloudWatch log group (JSON logs + EMF metrics)."
  value       = "/ecs/${var.name}-adapter"
}

output "idempotency_table_name" {
  description = "The idempotency DynamoDB table name (null when disabled)."
  value       = local.idempotency_table_name
}

output "security_group_id" {
  description = "The task security group."
  value       = module.security.task_security_group_id
}
