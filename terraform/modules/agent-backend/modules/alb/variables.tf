variable "name" {
  description = "Resource name prefix."
  type        = string
}

variable "vpc_id" {
  description = "VPC for the ALB."
  type        = string
}

variable "subnet_ids" {
  description = "Public subnets for the ALB."
  type        = list(string)
}

variable "internal" {
  description = "Internal ALB (no internet-facing scheme)."
  type        = bool
  default     = false
}

variable "certificate_arn" {
  description = "ACM certificate ARN for the 443 listener."
  type        = string
}


variable "idle_timeout" {
  description = "Listener idle timeout — derived: run_deadline_s + 60."
  type        = number
}

variable "deregistration_delay" {
  description = "Target deregistration delay — derived: run_deadline_s."
  type        = number
}

variable "deletion_protection" {
  description = "Native ALB deletion protection."
  type        = bool
  default     = true
}

variable "waf_enabled" {
  description = "Whether a WAF web ACL is attached. Counts must key off this known bool, never off the (plan-time unknown) ACL ARN."
  type        = bool
  default     = false
}

variable "waf_web_acl_arn" {
  description = "WAFv2 web ACL to associate (null = no WAF)."
  type        = string
  default     = null
}

variable "security_group_id" {
  description = "Security group for the ALB (created by the security module)."
  type        = string
}

variable "tags" {
  description = "Tags for every resource."
  type        = map(string)
  default     = {}
}
