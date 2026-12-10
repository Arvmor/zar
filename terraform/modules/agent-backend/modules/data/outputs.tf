# Outputs of the idempotency data module.

output "table_name" {
  description = "Idempotency table name (IDEMPOTENCY_TABLE for the adapter)."
  value       = aws_dynamodb_table.idempotency.name
}

output "table_arn" {
  description = "Idempotency table ARN (task-role grant)."
  value       = aws_dynamodb_table.idempotency.arn
}
