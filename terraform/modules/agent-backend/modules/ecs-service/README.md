# ecs-service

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
| [aws_appautoscaling_policy.in_flight_down](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/appautoscaling_policy) | resource |
| [aws_appautoscaling_policy.in_flight_up](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/appautoscaling_policy) | resource |
| [aws_appautoscaling_target.in_flight](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/appautoscaling_target) | resource |
| [aws_cloudwatch_log_group.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_log_group) | resource |
| [aws_cloudwatch_metric_alarm.in_flight_high](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/cloudwatch_metric_alarm) | resource |
| [aws_codedeploy_app.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/codedeploy_app) | resource |
| [aws_codedeploy_deployment_group.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/codedeploy_deployment_group) | resource |
| [aws_ecs_service.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ecs_service) | resource |
| [aws_ecs_task_definition.this](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/ecs_task_definition) | resource |
| [aws_iam_role.codedeploy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role.execution](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role.task](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role) | resource |
| [aws_iam_role_policy.codedeploy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy) | resource |
| [aws_iam_role_policy.execution_secrets](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy) | resource |
| [aws_iam_role_policy.task_documents](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy) | resource |
| [aws_iam_role_policy_attachment.execution_managed](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/iam_role_policy_attachment) | resource |
| [aws_lb_target_group.blue](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/resources/lb_target_group) | resource |
| [aws_iam_policy_document.codedeploy](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_policy_document) | data source |
| [aws_iam_policy_document.codedeploy_assume](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_policy_document) | data source |
| [aws_iam_policy_document.ecs_assume](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_policy_document) | data source |
| [aws_iam_policy_document.execution_secrets](https://registry.terraform.io/providers/hashicorp/aws/latest/docs/data-sources/iam_policy_document) | data source |

## Inputs

| Name | Description | Type | Default | Required |
| ---- | ----------- | ---- | ------- | :------: |
| <a name="input_cluster_arn"></a> [cluster\_arn](#input\_cluster\_arn) | ECS cluster the service runs in. | `string` | n/a | yes |
| <a name="input_deployment_strategy"></a> [deployment\_strategy](#input\_deployment\_strategy) | "blue\_green" (CodeDeploy) or "rolling". | `string` | `"blue_green"` | no |
| <a name="input_deregistration_delay"></a> [deregistration\_delay](#input\_deregistration\_delay) | Target deregistration delay (seconds). | `number` | `300` | no |
| <a name="input_desired_count"></a> [desired\_count](#input\_desired\_count) | Initial desired task count. | `number` | `2` | no |
| <a name="input_drop_capabilities"></a> [drop\_capabilities](#input\_drop\_capabilities) | Drop all Linux capabilities (PLAN Phase 8). Fargate already restricts these; the explicit drop matters for EC2 launch and future-proofing. | `bool` | `true` | no |
| <a name="input_environment"></a> [environment](#input\_environment) | Primary container environment variables. | `map(string)` | `{}` | no |
| <a name="input_in_flight_target"></a> [in\_flight\_target](#input\_in\_flight\_target) | Target `in_flight` value for step-scaling (null = no scaling on MCP services). | `number` | `null` | no |
| <a name="input_listener_arn"></a> [listener\_arn](#input\_listener\_arn) | HTTPS listener ARN for blue/green traffic shifting (null = no shifting). | `string` | `null` | no |
| <a name="input_log_retention_days"></a> [log\_retention\_days](#input\_log\_retention\_days) | CloudWatch log group retention. | `number` | `30` | no |
| <a name="input_logic_version"></a> [logic\_version](#input\_logic\_version) | Logic version dimension value for the in\_flight alarm (adapter service only). | `string` | `null` | no |
| <a name="input_max_count"></a> [max\_count](#input\_max\_count) | Auto-scaling maximum. | `number` | `20` | no |
| <a name="input_min_count"></a> [min\_count](#input\_min\_count) | Auto-scaling minimum. | `number` | `2` | no |
| <a name="input_policy_documents"></a> [policy\_documents](#input\_policy\_documents) | IAM policy JSON documents unioned into the task role. | `list(string)` | `[]` | no |
| <a name="input_prefix"></a> [prefix](#input\_prefix) | Stack prefix for IAM role names. | `string` | n/a | yes |
| <a name="input_primary_cpu"></a> [primary\_cpu](#input\_primary\_cpu) | Task-level CPU units (Fargate). | `number` | `512` | no |
| <a name="input_primary_image"></a> [primary\_image](#input\_primary\_image) | Primary container image (adapter, or the MCP server for service placement). | `string` | n/a | yes |
| <a name="input_primary_memory"></a> [primary\_memory](#input\_primary\_memory) | Task-level memory (MiB, soft; Fargate derives hard limits). | `number` | `1024` | no |
| <a name="input_primary_port"></a> [primary\_port](#input\_primary\_port) | Primary container port. | `number` | n/a | yes |
| <a name="input_readonly_root_filesystem"></a> [readonly\_root\_filesystem](#input\_readonly\_root\_filesystem) | Mount the container rootfs read-only (PLAN Phase 8). Opt-out costs: any container that writes to its own filesystem breaks — use a tmpfs volume instead. | `bool` | `true` | no |
| <a name="input_run_as_user"></a> [run\_as\_user](#input\_run\_as\_user) | Container `user` (PLAN Phase 8 hardening). Null = image default; the framework images are distroless nonroot. | `string` | `"65532:65532"` | no |
| <a name="input_secrets"></a> [secrets](#input\_secrets) | Primary container secrets: name → Secrets Manager ARN. | `map(string)` | `{}` | no |
| <a name="input_security_group_ids"></a> [security\_group\_ids](#input\_security\_group\_ids) | Task security groups. | `list(string)` | n/a | yes |
| <a name="input_service_name"></a> [service\_name](#input\_service\_name) | ECS service name (also the log group / discovery name). | `string` | n/a | yes |
| <a name="input_service_registry_arn"></a> [service\_registry\_arn](#input\_service\_registry\_arn) | Cloud Map service registry to register into (service-placed MCP servers). | `string` | `null` | no |
| <a name="input_sidecars"></a> [sidecars](#input\_sidecars) | Sidecar containers sharing the task (same network namespace → localhost). | <pre>list(object({<br/>    name        = string<br/>    image       = string<br/>    port        = number<br/>    cpu         = optional(number)<br/>    memory      = optional(number)<br/>    environment = optional(map(string))<br/>    secrets     = optional(map(string))<br/>  }))</pre> | `[]` | no |
| <a name="input_subnet_ids"></a> [subnet\_ids](#input\_subnet\_ids) | Private subnets for task ENIs. | `list(string)` | n/a | yes |
| <a name="input_tags"></a> [tags](#input\_tags) | Tags for every resource. | `map(string)` | `{}` | no |
| <a name="input_target_group_arn"></a> [target\_group\_arn](#input\_target\_group\_arn) | ALB target group to attach (null = no ALB attachment, e.g. service-placed MCP servers). | `string` | `null` | no |
| <a name="input_vpc_id"></a> [vpc\_id](#input\_vpc\_id) | VPC id (unused directly; kept for future module evolution). | `string` | `null` | no |

## Outputs

| Name | Description |
| ---- | ----------- |
| <a name="output_security_groups"></a> [security\_groups](#output\_security\_groups) | Security groups attached to the service's tasks. |
| <a name="output_service_name"></a> [service\_name](#output\_service\_name) | The ECS service name. |
| <a name="output_task_role_arn"></a> [task\_role\_arn](#output\_task\_role\_arn) | Task role ARN (the union policy document). |
<!-- END_TF_DOCS -->
