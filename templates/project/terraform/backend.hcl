# Partial backend configuration — edit for your account, then:
#   terraform init -backend-config=backend.hcl
bucket = "REPLACE-tfstate-bucket"
key    = "agent-backend/terraform.tfstate"
region = "us-east-1"