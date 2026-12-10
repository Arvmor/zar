output "dns_name" {
  description = "The ALB's DNS name (Route 53 alias target)."
  value       = aws_lb.this.dns_name
}

output "zone_id" {
  description = "The ALB's hosted zone id (Route 53 alias target)."
  value       = aws_lb.this.zone_id
}

output "arn" {
  description = "The ALB ARN."
  value       = aws_lb.this.arn
}

output "arn_suffix" {
  description = "ALB ARN suffix (CloudWatch dimension)."
  value       = aws_lb.this.arn_suffix
}

output "target_group_arn" {
  description = "Target group ARN (ECS service attachment)."
  value       = aws_lb_target_group.this.arn
}

output "target_group_arn_suffix" {
  description = "Target group ARN suffix (CloudWatch dimension)."
  value       = aws_lb_target_group.this.arn_suffix
}

output "https_listener_arn" {
  description = "The 443 listener ARN (blue/green traffic shifting)."
  value       = aws_lb_listener.https.arn
}
