output "service_name" {
  description = "The ECS service name."
  value       = aws_ecs_service.this.name
}

output "task_role_arn" {
  description = "Task role ARN (the union policy document)."
  value       = aws_iam_role.task.arn
}

output "security_groups" {
  description = "Security groups attached to the service's tasks."
  value       = var.security_group_ids
}
