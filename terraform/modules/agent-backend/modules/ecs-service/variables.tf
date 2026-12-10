variable "service_name" {
  description = "ECS service name (also the log group / discovery name)."
  type        = string
}

variable "prefix" {
  description = "Stack prefix for IAM role names."
  type        = string
}

variable "cluster_arn" {
  description = "ECS cluster the service runs in."
  type        = string
}

variable "vpc_id" {
  description = "VPC id (unused directly; kept for future module evolution)."
  type        = string
  default     = null
}

variable "subnet_ids" {
  description = "Private subnets for task ENIs."
  type        = list(string)
}

variable "security_group_ids" {
  description = "Task security groups."
  type        = list(string)
}

variable "target_group_arn" {
  description = "ALB target group to attach (null = no ALB attachment, e.g. service-placed MCP servers)."
  type        = string
  default     = null
}

variable "listener_arn" {
  description = "HTTPS listener ARN for blue/green traffic shifting (null = no shifting)."
  type        = string
  default     = null
}

variable "deregistration_delay" {
  description = "Target deregistration delay (seconds)."
  type        = number
  default     = 300
}

variable "primary_image" {
  description = "Primary container image (adapter, or the MCP server for service placement)."
  type        = string
}

variable "primary_port" {
  description = "Primary container port."
  type        = number
}

variable "primary_cpu" {
  description = "Task-level CPU units (Fargate)."
  type        = number
  default     = 512
}

variable "primary_memory" {
  description = "Task-level memory (MiB, soft; Fargate derives hard limits)."
  type        = number
  default     = 1024
}

variable "environment" {
  description = "Primary container environment variables."
  type        = map(string)
  default     = {}
}

variable "secrets" {
  description = "Primary container secrets: name → Secrets Manager ARN."
  type        = map(string)
  default     = {}
}

variable "sidecars" {
  description = "Sidecar containers sharing the task (same network namespace → localhost)."
  type = list(object({
    name        = string
    image       = string
    port        = number
    cpu         = optional(number)
    memory      = optional(number)
    environment = optional(map(string))
    secrets     = optional(map(string))
  }))
  default = []
}

variable "policy_documents" {
  description = "IAM policy JSON documents unioned into the task role."
  type        = list(string)
  default     = []
}

variable "log_retention_days" {
  description = "CloudWatch log group retention."
  type        = number
  default     = 30
}

variable "desired_count" {
  description = "Initial desired task count."
  type        = number
  default     = 2
}

variable "min_count" {
  description = "Auto-scaling minimum."
  type        = number
  default     = 2
}

variable "max_count" {
  description = "Auto-scaling maximum."
  type        = number
  default     = 20
}

variable "in_flight_target" {
  description = "Target `in_flight` value for step-scaling (null = no scaling on MCP services)."
  type        = number
  default     = null
}

variable "logic_version" {
  description = "Logic version dimension value for the in_flight alarm (adapter service only)."
  type        = string
  default     = null
}

variable "service_registry_arn" {
  description = "Cloud Map service registry to register into (service-placed MCP servers)."
  type        = string
  default     = null
}

variable "deployment_strategy" {
  description = "\"blue_green\" (CodeDeploy) or \"rolling\"."
  type        = string
  default     = "blue_green"
}


variable "run_as_user" {
  description = "Container `user` (PLAN Phase 8 hardening). Null = image default; the framework images are distroless nonroot."
  type        = string
  default     = "65532:65532"
}

variable "readonly_root_filesystem" {
  description = "Mount the container rootfs read-only (PLAN Phase 8). Opt-out costs: any container that writes to its own filesystem breaks — use a tmpfs volume instead."
  type        = bool
  default     = true
}

variable "drop_capabilities" {
  description = "Drop all Linux capabilities (PLAN Phase 8). Fargate already restricts these; the explicit drop matters for EC2 launch and future-proofing."
  type        = bool
  default     = true
}

variable "tags" {
  description = "Tags for every resource."
  type        = map(string)
  default     = {}
}
