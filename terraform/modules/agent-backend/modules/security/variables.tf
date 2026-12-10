variable "name" {
  description = "Resource name prefix."
  type        = string
}

variable "vpc_id" {
  description = "VPC the security groups live in."
  type        = string
}

variable "subnet_ids" {
  description = "Private subnets the network firewall endpoint maps into (when enabled)."
  type        = list(string)
}


variable "waf_enabled" {
  description = "Attach a WAFv2 web ACL (rate limit + AWS managed common rules) to the ALB."
  type        = bool
  default     = true
}

variable "rate_limit_per_5min" {
  description = "WAF rate limit for the ALB web ACL."
  type        = number
  default     = 2000
}

variable "network_firewall" {
  description = "Opt-in egress allowlist (Network Firewall; costs extra)."
  type        = bool
  default     = false
}

variable "egress_domains" {
  description = "Domains the tasks may reach when the firewall is on (the LLM host is always included by the root module)."
  type        = list(string)
  default     = []
}

variable "guardduty" {
  description = "Create the account/region GuardDuty detector (ECS Fargate runtime monitoring source). Opt-IN: a detector is account-level, so stacks that land in an account GuardDuty is already enabled in must leave this false (or import the existing detector)."
  type        = bool
  default     = false
}

variable "tags" {
  description = "Tags for every resource."
  type        = map(string)
  default     = {}
}
