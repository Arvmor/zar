//! sample-items: the framework's example MCP server.
//!
//! Tools: `list_items`, `get_item`, `put_item`, `delete_item` against a
//! DynamoDB table, served over streamable HTTP on `:9001/mcp`. This doubles as
//! the reference for adopters writing their own MCP server (in any language).
//!
//! Environment:
//! - `TABLE_NAME` (default `items`)
//! - standard AWS env/credential config; for DynamoDB Local set
//!   `AWS_ENDPOINT_URL_DYNAMODB=http://host:8000` and `AWS_REGION=us-east-1`
//! - `PORT` (default 9001)

use aws_sdk_dynamodb::{Client, types::AttributeValue};
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock};
use rmcp::transport::streamable_http_server::{
    StreamableHttpService, session::local::LocalSessionManager,
};
use rmcp::{schemars, tool, tool_router};
use serde::Deserialize;

#[derive(Clone)]
struct Items {
    client: Client,
    table: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct ListParams {
    /// Maximum number of items to return (default 25).
    limit: Option<i32>,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct IdParams {
    /// The item id.
    id: String,
}

#[derive(Debug, Deserialize, schemars::JsonSchema)]
struct PutParams {
    /// Item id; generated (a ULID-like random hex) when omitted.
    id: Option<String>,
    /// Item name.
    name: String,
}

fn text(s: impl Into<String>) -> CallToolResult {
    CallToolResult::success(vec![ContentBlock::text(s.into())])
}

fn error(s: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(s.into())])
}

#[tool_router(server_handler)]
impl Items {
    #[tool(description = "List items from the store. Returns a JSON array of {id, name}.")]
    async fn list_items(&self, Parameters(p): Parameters<ListParams>) -> CallToolResult {
        let limit = p.limit.unwrap_or(25).clamp(1, 100);
        match self
            .client
            .scan()
            .table_name(&self.table)
            .limit(limit)
            .send()
            .await
        {
            Ok(out) => {
                let items: Vec<_> = out
                    .items()
                    .iter()
                    .map(|map| {
                        serde_json::json!({
                            "id": map.get("id").and_then(|v| v.as_s().ok()).map(String::as_str).unwrap_or(""),
                            "name": map.get("name").and_then(|v| v.as_s().ok()).map(String::as_str).unwrap_or(""),
                        })
                    })
                    .collect();
                text(serde_json::to_string(&items).unwrap_or_else(|_| "[]".into()))
            }
            Err(e) => error(format!("list_items failed: {e}")),
        }
    }

    #[tool(description = "Get one item by id. Returns {id, name} or an error result when missing.")]
    async fn get_item(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let id = p.id;
        match self
            .client
            .get_item()
            .table_name(&self.table)
            .key("id", AttributeValue::S(id.clone()))
            .send()
            .await
        {
            Ok(out) => match out.item() {
                Some(item) => {
                    let doc = serde_json::json!({
                        "id": item.get("id").and_then(|v| v.as_s().ok()).map(String::as_str).unwrap_or(""),
                        "name": item.get("name").and_then(|v| v.as_s().ok()).map(String::as_str).unwrap_or(""),
                    });
                    text(serde_json::to_string(&doc).unwrap_or_default())
                }
                None => error(format!("no item with id {:?}", id)),
            },
            Err(e) => error(format!("get_item failed: {e}")),
        }
    }

    #[tool(description = "Create or replace an item. Returns the stored {id, name}.")]
    async fn put_item(&self, Parameters(p): Parameters<PutParams>) -> CallToolResult {
        let id = p.id.filter(|s| !s.is_empty()).unwrap_or_else(random_id);
        let name = p.name;
        match self
            .client
            .put_item()
            .table_name(&self.table)
            .item("id", AttributeValue::S(id.clone()))
            .item("name", AttributeValue::S(name.clone()))
            .send()
            .await
        {
            Ok(_) => text(
                serde_json::to_string(&serde_json::json!({"id": id, "name": name}))
                    .unwrap_or_default(),
            ),
            Err(e) => error(format!("put_item failed: {e}")),
        }
    }

    #[tool(description = "Delete an item by id. Returns the deleted id.")]
    async fn delete_item(&self, Parameters(p): Parameters<IdParams>) -> CallToolResult {
        let id = p.id;
        match self
            .client
            .delete_item()
            .table_name(&self.table)
            .key("id", AttributeValue::S(id.clone()))
            .send()
            .await
        {
            Ok(_) => {
                text(serde_json::to_string(&serde_json::json!({"deleted": id})).unwrap_or_default())
            }
            Err(e) => error(format!("delete_item failed: {e}")),
        }
    }
}

fn random_id() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:016x}")
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let sdk_config = aws_config::from_env().load().await;
    let items = Items {
        client: Client::new(&sdk_config),
        table: std::env::var("TABLE_NAME").unwrap_or_else(|_| "items".into()),
    };

    let port: u16 = std::env::var("PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .unwrap_or(9001);

    let service = StreamableHttpService::new(
        move || Ok(items.clone()),
        LocalSessionManager::default().into(),
        Default::default(),
    );
    let app = axum::Router::new().route_service("/mcp", service);
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port)).await?;
    eprintln!("sample-items listening on :{port}/mcp");
    axum::serve(listener, app).await?;
    Ok(())
}
