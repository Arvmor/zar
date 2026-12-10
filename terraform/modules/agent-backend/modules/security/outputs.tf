output "web_acl_arn" {
  description = "WAFv2 web ACL ARN (null when disabled)."
  value       = var.waf_enabled ? aws_wafv2_web_acl.this[0].arn : null
}

output "alb_security_group_id" {
  description = "Security group for the ALB."
  value       = aws_security_group.alb.id
}

output "task_security_group_id" {
  description = "Security group for the adapter task (and service-placed MCP servers)."
  value       = aws_security_group.task.id
}

output "firewall_policy_arn" {
  description = "Network Firewall policy ARN (null when disabled)."
  value       = var.network_firewall ? aws_networkfirewall_firewall_policy.this[0].arn : null
}
