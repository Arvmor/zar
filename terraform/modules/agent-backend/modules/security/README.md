# security

Terraform module — part of the agent-backend framework (see terraform/modules/agent-backend for the root module).

<!-- BEGIN_TF_DOCS -->
## Requirements

| Name | Version |
| ---- | ------- |
| <a name="requirement_terraform"></a> [terraform](#requirement\_terraform) | >= 1.10.0 |
| <a name="requirement_aws"></a> [aws](#requirement\_aws) | >= 5.0 |

## Providers

| Name | Version |
| ---- | ------- |
| <a name="provider_aws"></a> [aws](#provider\_aws) | >= 5.0 |

## Modules

No modules.

## Resources

| Name | Type |
| ---- | ---- |
| [aws_guardduty_detector.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/guardduty_detector) | resource |
| [aws_guardduty_detector_feature.ecs_fargate](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/guardduty_detector_feature) | resource |
| [aws_networkfirewall_firewall.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/networkfirewall_firewall) | resource |
| [aws_networkfirewall_firewall_policy.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/networkfirewall_firewall_policy) | resource |
| [aws_networkfirewall_rule_group.egress](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/networkfirewall_rule_group) | resource |
| [aws_security_group.alb](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/security_group) | resource |
| [aws_security_group.task](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/security_group) | resource |
| [aws_wafv2_web_acl.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/wafv2_web_acl) | resource |
| [aws_vpc.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/vpc) | data source |

## Inputs

| Name | Description | Type | Default | Required |
| ---- | ----------- | ---- | ------- | :------: |
| <a name="input_egress_domains"></a> [egress\_domains](#input\_egress\_domains) | Domains the tasks may reach when the firewall is on (the LLM host is always included by the root module). | `list(string)` | `[]` | no |
| <a name="input_guardduty"></a> [guardduty](#input\_guardduty) | Create the account/region GuardDuty detector (ECS Fargate runtime monitoring source). Opt-IN: a detector is account-level, so stacks that land in an account GuardDuty is already enabled in must leave this false (or import the existing detector). | `bool` | `false` | no |
| <a name="input_name"></a> [name](#input\_name) | Resource name prefix. | `string` | n/a | yes |
| <a name="input_network_firewall"></a> [network\_firewall](#input\_network\_firewall) | Opt-in egress allowlist (Network Firewall; costs extra). | `bool` | `false` | no |
| <a name="input_rate_limit_per_5min"></a> [rate\_limit\_per\_5min](#input\_rate\_limit\_per\_5min) | WAF rate limit for the ALB web ACL. | `number` | `2000` | no |
| <a name="input_subnet_ids"></a> [subnet\_ids](#input\_subnet\_ids) | Private subnets the network firewall endpoint maps into (when enabled). | `list(string)` | n/a | yes |
| <a name="input_tags"></a> [tags](#input\_tags) | Tags for every resource. | `map(string)` | `{}` | no |
| <a name="input_vpc_id"></a> [vpc\_id](#input\_vpc\_id) | VPC the security groups live in. | `string` | n/a | yes |
| <a name="input_waf_enabled"></a> [waf\_enabled](#input\_waf\_enabled) | Attach a WAFv2 web ACL (rate limit + AWS managed common rules) to the ALB. | `bool` | `true` | no |

## Outputs

| Name | Description |
| ---- | ----------- |
| <a name="output_alb_security_group_id"></a> [alb\_security\_group\_id](#output\_alb\_security\_group\_id) | Security group for the ALB. |
| <a name="output_firewall_policy_arn"></a> [firewall\_policy\_arn](#output\_firewall\_policy\_arn) | Network Firewall policy ARN (null when disabled). |
| <a name="output_task_security_group_id"></a> [task\_security\_group\_id](#output\_task\_security\_group\_id) | Security group for the adapter task (and service-placed MCP servers). |
| <a name="output_web_acl_arn"></a> [web\_acl\_arn](#output\_web\_acl\_arn) | WAFv2 web ACL ARN (null when disabled). |
<!-- END_TF_DOCS -->
