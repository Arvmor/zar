# Inputs for the idempotency data module.

variable "prefix" {
  description = "Resource name prefix."
  type        = string
}

variable "tags" {
  description = "Tags for every resource."
  type        = map(string)
  default     = {}
}
