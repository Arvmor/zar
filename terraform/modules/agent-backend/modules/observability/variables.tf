# Inputs for the observability module.

variable "prefix" {
  description = "Resource name prefix."
  type        = string
}

variable "alb_arn_suffix" {
  description = "ALB ARN suffix (CloudWatch dimension)."
  type        = string
}

variable "target_group_arn_suffix" {
  description = "Target group ARN suffix (CloudWatch dimension)."
  type        = string
}

variable "logic_version" {
  description = "Logic version dimension (EMF metrics carry it)."
  type        = string
  default     = null
}

variable "alarm_topic_arn" {
  description = "SNS topic alarms notify (null = alarms exist, nobody is paged)."
  type        = string
  default     = null
}

variable "tags" {
  description = "Tags for every resource."
  type        = map(string)
  default     = {}
}

