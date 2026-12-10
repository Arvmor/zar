terraform {
  required_version = ">= 1.10.0"

  required_providers {
    aws = {
      source  = "hashicorp/aws"
      version = ">= 5.0"
    }
  }
}

# The module never configures providers: the adopter's `aws` provider block
# sets account and region (PLAN.md §Phase 6 module rules).
