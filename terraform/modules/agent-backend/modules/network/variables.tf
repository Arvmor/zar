variable "name" {
  description = "Prefix for every resource."
  type        = string
}

variable "create" {
  description = "Create the VPC (true) or use an existing one (false)."
  type        = bool
  default     = true
}

variable "cidr" {
  description = "VPC CIDR when `create = true`."
  type        = string
  default     = "10.0.0.0/16"
}

variable "az_count" {
  description = "How many AZs to spread subnets across (2 or 3)."
  type        = number
  default     = 2
}

variable "vpc_id" {
  description = "Existing VPC id (`create = false`)."
  type        = string
  default     = null
}

variable "private_subnet_ids" {
  description = "Existing private subnets for tasks (`create = false`)."
  type        = list(string)
  default     = null
}

variable "public_subnet_ids" {
  description = "Existing public subnets for the ALB (`create = false`)."
  type        = list(string)
  default     = null
}

variable "tags" {
  description = "Tags for every resource."
  type        = map(string)
  default     = {}
}
