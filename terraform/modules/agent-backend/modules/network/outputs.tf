output "vpc_id" {
  description = "The VPC id (created or existing)."
  value       = var.create ? aws_vpc.this[0].id : var.vpc_id
}

output "private_subnet_ids" {
  description = "Private subnets (ECS tasks)."
  value       = var.create ? aws_subnet.private[*].id : var.private_subnet_ids
}

output "public_subnet_ids" {
  description = "Public subnets (the ALB)."
  value       = var.create ? aws_subnet.public[*].id : var.public_subnet_ids
}

output "azs" {
  description = "Availability zones in use."
  value       = var.create ? local.azs : distinct([for id in var.private_subnet_ids : data.aws_subnet.private[id].availability_zone])
}

output "private_route_table_ids" {
  description = "Private route table ids (module-created VPC only; null for existing ones — routing stays with the adopter)."
  value       = var.create ? aws_route_table.private[*].id : null
}
