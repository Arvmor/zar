//! Idempotency store (PLAN.md Phase 4): repeated and interrupted write-shaped
//! requests must not double-apply.
//!
//! For POST/PUT/PATCH/DELETE carrying an `Idempotency-Key` header, the ingress
//! handler claims the key before the agent runs:
//!
//! * claim succeeds → the run proceeds; the finished wire response is stored
//!   under the key when the run ends (an error run stores only if it wrote);
//! * key already finished with the same request hash → the stored response is
//!   replayed without running the agent;
//! * same key, different hash → 409 `idempotency_conflict`;
//! * same key still running → 409 `idempotency_in_progress`;
//! * run cancelled before any write (client disconnect) → the claim is
//!   released so a retry claims afresh.
//!
//! Two stores: [`MemoryStore`] (dev and tests; unset `IDEMPOTENCY_TABLE`) and
//! [`DynamoStore`] (production; `pk = key`, `request_hash`, `state`,
//! `response`, `expires_at` with TTL). The hash is SHA-256 of
//! method + path + body, so a client retrying with a *different* body under
//! the same key is told so instead of silently replaying.

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// SHA-256 hex of `method \0 path \0 body` — the request identity behind an
/// idempotency key.
pub fn request_hash(method: &str, path: &str, body: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut hasher = Sha256::new();
    hasher.update(method.as_bytes());
    hasher.update([0]);
    hasher.update(path.as_bytes());
    hasher.update([0]);
    hasher.update(body);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

/// A finished wire response, stored under an idempotency key and replayed
/// verbatim for a retry with the same request hash.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredResponse {
    pub status: u16,
    /// Response headers as sent (already allowlist-filtered), in order.
    pub headers: Vec<(String, String)>,
    /// The raw wire body, if any.
    pub body: Option<String>,
}

/// What [`IdempotencyStore::begin`] decided about a key claim.
#[derive(Debug, Clone, PartialEq)]
pub enum Begin {
    /// This request owns the key; the run must proceed and later `finish`.
    Started,
    /// The key already finished with the same hash: replay, do not run.
    Replay(StoredResponse),
    /// The key finished with a *different* hash: 409 `idempotency_conflict`.
    Conflict,
    /// The key is still in progress: 409 `idempotency_in_progress`.
    InProgress,
}

/// The store contract. Errors are strings (the ingress maps any store failure
/// to a fail-closed 503; a *finish* failure is logged, never fatal — the
/// client still gets its response).
///
/// Boxed futures (not RPITIT) so the trait stays dyn-compatible: the adapter
/// holds an `Arc<dyn IdempotencyStore>` chosen at startup.
pub trait IdempotencyStore: Send + Sync + 'static {
    fn begin<'a>(
        &'a self,
        key: &'a str,
        hash: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Begin, String>> + Send + 'a>>;

    fn finish<'a>(
        &'a self,
        key: &'a str,
        hash: &'a str,
        response: &'a StoredResponse,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>>;

    /// Drop an in-progress claim without storing a response, so a retry with
    /// the same key claims afresh. Used when a run was cancelled before any
    /// write (client disconnect) or failed before writing anything.
    fn release<'a>(
        &'a self,
        key: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>>;
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// In-memory (dev + tests)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum State {
    InProgress,
    Finished,
}

#[derive(Debug)]
struct MemoryEntry {
    hash: String,
    state: State,
    response: Option<StoredResponse>,
    /// Unix seconds; an expired entry is treated as absent (like the TTL).
    expires_at: i64,
}

/// The in-memory fake: one process, no TTL thread — expiry is checked on
/// access, exactly like DynamoDB's TTL deletion (which is also eventually
/// consistent, so callers must not treat expiry as instant anywhere).
#[derive(Debug)]
pub struct MemoryStore {
    ttl: Duration,
    inner: tokio::sync::Mutex<HashMap<String, MemoryEntry>>,
}

impl MemoryStore {
    pub fn new(ttl_hours: u32) -> Self {
        Self {
            ttl: Duration::from_secs(u64::from(ttl_hours) * 3600),
            inner: tokio::sync::Mutex::new(HashMap::new()),
        }
    }
}

impl IdempotencyStore for MemoryStore {
    fn begin<'a>(
        &'a self,
        key: &'a str,
        hash: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Begin, String>> + Send + 'a>>
    {
        Box::pin(async move {
            let mut entries = self.inner.lock().await;
            let now = now_secs();
            // Drop an expired entry first: a retry after TTL must claim afresh.
            if let Some(entry) = entries.get(key)
                && entry.expires_at <= now
            {
                entries.remove(key);
            }
            match entries.get(key) {
                Some(entry) if entry.hash != hash => Ok(Begin::Conflict),
                Some(entry) if entry.state == State::Finished => {
                    Ok(Begin::Replay(entry.response.clone().ok_or_else(|| {
                        "finished entry has no response".to_string()
                    })?))
                }
                Some(_) => Ok(Begin::InProgress),
                None => {
                    entries.insert(
                        key.to_string(),
                        MemoryEntry {
                            hash: hash.to_string(),
                            state: State::InProgress,
                            response: None,
                            expires_at: now + self.ttl.as_secs() as i64,
                        },
                    );
                    Ok(Begin::Started)
                }
            }
        })
    }

    fn finish<'a>(
        &'a self,
        key: &'a str,
        hash: &'a str,
        response: &'a StoredResponse,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let mut entries = self.inner.lock().await;
            entries.insert(
                key.to_string(),
                MemoryEntry {
                    hash: hash.to_string(),
                    state: State::Finished,
                    response: Some(response.clone()),
                    expires_at: now_secs() + self.ttl.as_secs() as i64,
                },
            );
            Ok(())
        })
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let mut entries = self.inner.lock().await;
            entries.remove(key);
            Ok(())
        })
    }
}

// ---------------------------------------------------------------------------
// DynamoDB (production)
// ---------------------------------------------------------------------------

use aws_sdk_dynamodb::{Client as DynamoClient, types::AttributeValue};

fn is_conditional_check_failed(
    err: &impl aws_smithy_types::error::metadata::ProvideErrorMetadata,
) -> bool {
    err.code()
        .is_some_and(|code| code == "ConditionalCheckFailedException")
}

/// The production store: one table, `pk` (S) as the key, TTL on `expires_at`
/// (N). The claim is a conditional put; a failed claim reads the row back to
/// classify conflict / in-progress / replay.
pub struct DynamoStore {
    client: DynamoClient,
    table: String,
    ttl: Duration,
}

impl DynamoStore {
    /// Build against the ambient AWS config (region + credentials from env or
    /// the task role).
    pub async fn new(table: &str, ttl_hours: u32) -> Result<Self, String> {
        let sdk_config = aws_config::from_env().load().await;
        Ok(Self {
            client: DynamoClient::new(&sdk_config),
            table: table.to_string(),
            ttl: Duration::from_secs(u64::from(ttl_hours) * 3600),
        })
    }

    fn expires_at(&self) -> AttributeValue {
        AttributeValue::N((now_secs() + self.ttl.as_secs() as i64).to_string())
    }

    fn classify(
        &self,
        item: &HashMap<String, AttributeValue>,
        hash: &str,
    ) -> Result<Begin, String> {
        let stored_hash = item
            .get("request_hash")
            .and_then(|v| v.as_s().ok())
            .map(String::as_str)
            .unwrap_or("");
        if stored_hash != hash {
            return Ok(Begin::Conflict);
        }
        let state = item
            .get("state")
            .and_then(|v| v.as_s().ok())
            .map(String::as_str)
            .unwrap_or("");
        let expired = item
            .get("expires_at")
            .and_then(|v| v.as_n().ok())
            .and_then(|n| n.parse::<i64>().ok())
            .is_some_and(|expires_at| expires_at <= now_secs());
        if state == "finished" && !expired {
            let response = item
                .get("response")
                .and_then(|v| v.as_s().ok())
                .ok_or_else(|| "finished row has no response attribute".to_string())?;
            let stored: StoredResponse = serde_json::from_str(response)
                .map_err(|e| format!("stored response is not valid JSON: {e}"))?;
            return Ok(Begin::Replay(stored));
        }
        if expired {
            // TTL has not deleted the row yet; treat it as absent.
            return Ok(Begin::Started);
        }
        Ok(Begin::InProgress)
    }
}

impl IdempotencyStore for DynamoStore {
    fn begin<'a>(
        &'a self,
        key: &'a str,
        hash: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Begin, String>> + Send + 'a>>
    {
        Box::pin(async move {
            let outcome = self
                .client
                .put_item()
                .table_name(&self.table)
                .item("pk", AttributeValue::S(key.to_string()))
                .item("request_hash", AttributeValue::S(hash.to_string()))
                .item("state", AttributeValue::S("in_progress".to_string()))
                .item("expires_at", self.expires_at())
                .condition_expression("attribute_not_exists(pk)")
                .send()
                .await;
            match outcome {
                Ok(_) => Ok(Begin::Started),
                Err(err) if is_conditional_check_failed(&err) => {
                    // Someone else holds the key: read it back and classify.
                    let got = self
                        .client
                        .get_item()
                        .table_name(&self.table)
                        .key("pk", AttributeValue::S(key.to_string()))
                        .send()
                        .await
                        .map_err(|e| format!("idempotency lookup failed: {e}"))?;
                    match got.item() {
                        Some(item) => self.classify(item, hash),
                        // The row expired (or was deleted) between the two calls.
                        None => Ok(Begin::Started),
                    }
                }
                Err(err) => Err(format!("idempotency claim failed: {err}")),
            }
        })
    }

    fn finish<'a>(
        &'a self,
        key: &'a str,
        hash: &'a str,
        response: &'a StoredResponse,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            let body = serde_json::to_string(response)
                .map_err(|e| format!("response serialization failed: {e}"))?;
            self.client
                .put_item()
                .table_name(&self.table)
                .item("pk", AttributeValue::S(key.to_string()))
                .item("request_hash", AttributeValue::S(hash.to_string()))
                .item("state", AttributeValue::S("finished".to_string()))
                .item("response", AttributeValue::S(body))
                .item("expires_at", self.expires_at())
                .send()
                .await
                .map_err(|e| format!("idempotency store failed: {e}"))?;
            Ok(())
        })
    }

    fn release<'a>(
        &'a self,
        key: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async move {
            // Delete unconditionally: the claim row only ever exists while a
            // run holds the key, and removing it makes the key claimable
            // again. A delete of an absent row is a no-op.
            self.client
                .delete_item()
                .table_name(&self.table)
                .key("pk", AttributeValue::S(key.to_string()))
                .send()
                .await
                .map_err(|e| format!("idempotency release failed: {e}"))?;
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn hash_is_stable_and_body_sensitive() {
        let a = request_hash("POST", "/items", b"{\"n\":1}");
        assert_eq!(a, request_hash("POST", "/items", b"{\"n\":1}"));
        assert_ne!(a, request_hash("POST", "/items", b"{\"n\":2}"));
        assert_ne!(a, request_hash("PUT", "/items", b"{\"n\":1}"));
        assert_ne!(a, request_hash("POST", "/other", b"{\"n\":1}"));
        assert_eq!(a.len(), 64);
    }

    #[tokio::test]
    async fn memory_store_claim_replay_conflict_in_progress() {
        let store = MemoryStore::new(24);
        let hash_a = request_hash("POST", "/items", b"a");
        let hash_b = request_hash("POST", "/items", b"b");

        assert_eq!(store.begin("k1", &hash_a).await.unwrap(), Begin::Started);
        // Same key, same hash, still running.
        assert_eq!(store.begin("k1", &hash_a).await.unwrap(), Begin::InProgress);
        // Same key, different hash.
        assert_eq!(store.begin("k1", &hash_b).await.unwrap(), Begin::Conflict);

        let response = StoredResponse {
            status: 201,
            headers: vec![("content-type".into(), "application/json".into())],
            body: Some(r#"{"id":"x"}"#.to_string()),
        };
        store.finish("k1", &hash_a, &response).await.unwrap();
        // Finished + same hash → replay.
        assert_eq!(
            store.begin("k1", &hash_a).await.unwrap(),
            Begin::Replay(response)
        );
        // Finished + different hash → conflict.
        assert_eq!(store.begin("k1", &hash_b).await.unwrap(), Begin::Conflict);
    }

    #[tokio::test]
    async fn memory_store_ttl_expiry_allows_a_fresh_claim() {
        let store = MemoryStore::new(0); // zero TTL: everything expires at once
        let hash = request_hash("POST", "/items", b"a");
        assert_eq!(store.begin("k", &hash).await.unwrap(), Begin::Started);
        assert_eq!(store.begin("k", &hash).await.unwrap(), Begin::Started);
    }
}
