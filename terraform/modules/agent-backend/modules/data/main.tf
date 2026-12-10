# The idempotency store for write-shaped requests (PLAN.md Phase 4).
#
# The framework's DynamoStore claims a row with a conditional put
# (`attribute_not_exists(pk)`), replays by key hash, and expires rows via the
# `expires_at` TTL attribute — so the table needs exactly that shape:
# hash key `pk` (S), TTL on `expires_at`, on-demand billing, PITR on.


resource "aws_dynamodb_table" "idempotency" {
  name         = "${var.prefix}-idempotency"
  billing_mode = "PAY_PER_REQUEST"
  hash_key     = "pk"

  attribute {
    name = "pk"
    type = "S"
  }

  ttl {
    attribute_name = "expires_at"
    enabled        = true
  }

  point_in_time_recovery {
    enabled = true
  }

  server_side_encryption {
    enabled = true
  }

  tags = merge(var.tags, { Name = "${var.prefix}-idempotency" })
  # Note: DynamoDB has no native deletion-protection switch (unlike the ALB);
  # destroying the table drops every idempotency claim, so the module's
  # `deletion_protection` variable guards the ALB and the docs warn here.
}

