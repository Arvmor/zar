//! The envelope: the JSON user message the agent receives (PLAN.md §Contracts).
//!
//! Built from the HTTP request parts by [`Envelope::from_parts`]; the shape is
//! fixed for v1 — changing a field name is a breaking (major) change.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// How the request body is represented in the envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BodyEncoding {
    /// Parsed JSON value.
    Json,
    /// UTF-8 string.
    Text,
    /// Base64 of arbitrary bytes.
    Base64,
}

/// The envelope (the user message to the agent, serialized as JSON).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub request_id: String,
    pub method: String,
    pub path: String,
    /// Repeated query keys are legal, so every value is an array.
    pub query: BTreeMap<String, Vec<String>>,
    /// Header names are lower-cased and filtered by the allowlist.
    pub headers: BTreeMap<String, String>,
    /// Empty body = `null`.
    pub body: Option<serde_json::Value>,
    pub body_encoding: BodyEncoding,
    /// RFC 3339 timestamp, set by the adapter.
    pub received_at: String,
}

/// Hop-by-hop headers are always dropped, whatever the allowlist says.
const HOP_BY_HOP: &[&str] = &[
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-allow",
    "proxy-authorize",
    "proxy-authenticate",
    "proxy",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

impl Envelope {
    /// Build an envelope from request parts.
    ///
    /// * `headers`: raw header name/value pairs (name casing is normalized).
    /// * `header_allowlist`: lower-cased names; empty means "allow none" —
    ///   callers pass the configured list.
    /// * `body`: raw request body bytes.
    // The argument count mirrors the contract's request parts; splitting it
    // into a builder would obscure the 1:1 mapping to PLAN.md §Contracts.
    #[allow(clippy::too_many_arguments)]
    pub fn from_parts(
        request_id: impl Into<String>,
        method: &str,
        path: &str,
        query: &str,
        headers: impl IntoIterator<Item = (impl AsRef<str>, impl AsRef<str>)>,
        header_allowlist: &[String],
        body: &[u8],
        received_at: impl Into<String>,
    ) -> Self {
        let allow: std::collections::BTreeSet<&str> =
            header_allowlist.iter().map(String::as_str).collect();

        let mut envelope_headers: BTreeMap<String, String> = BTreeMap::new();
        for (name, value) in headers {
            let name = name.as_ref().to_lowercase();
            if HOP_BY_HOP.contains(&name.as_str()) || !allow.contains(name.as_str()) {
                continue;
            }
            // Multi-valued headers join with ", " (HTTP semantics).
            envelope_headers
                .entry(name)
                .and_modify(|existing| {
                    existing.push_str(", ");
                    existing.push_str(value.as_ref());
                })
                .or_insert_with(|| value.as_ref().to_string());
        }

        Self {
            request_id: request_id.into(),
            method: method.to_string(),
            path: path.to_string(),
            query: parse_query(query),
            headers: envelope_headers,
            body: encode_body(body),
            body_encoding: body_encoding(body),
            received_at: received_at.into(),
        }
    }

    /// Serialize exactly as the agent will see it.
    pub fn to_json_string(&self) -> Result<String, serde_json::Error> {
        serde_json::to_string(self)
    }
}

/// Query strings parse into arrays: `?a=1&a=2&b=` -> `{a: ["1","2"], b: [""]}`.
/// Percent-decoding is applied to keys and values.
fn parse_query(query: &str) -> BTreeMap<String, Vec<String>> {
    let mut map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        let (raw_key, raw_value) = pair.split_once('=').unwrap_or((pair, ""));
        let key = percent_decode(raw_key);
        let value = percent_decode(raw_value);
        map.entry(key).or_default().push(value);
    }
    map
}

/// Percent-decode a query component (`+` is a space, `%XX` a byte).
/// Incomplete or invalid escapes are kept literally.
fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'%' if i + 2 < bytes.len() => {
                let decoded = match (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    (Some(h), Some(l)) => Some(h * 16 + l),
                    _ => None,
                };
                match decoded {
                    Some(byte) => {
                        out.push(byte);
                        i += 3;
                        continue;
                    }
                    None => {
                        out.push(b'%');
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Empty body = `null`; valid UTF-8 becomes a JSON string; otherwise base64.
fn encode_body(body: &[u8]) -> Option<serde_json::Value> {
    if body.is_empty() {
        return None;
    }
    match serde_json::from_slice::<serde_json::Value>(body) {
        Ok(value) => Some(value),
        Err(_) => match std::str::from_utf8(body) {
            Ok(text) => Some(serde_json::Value::String(text.to_string())),
            Err(_) => {
                use base64::Engine;
                Some(serde_json::Value::String(
                    base64::engine::general_purpose::STANDARD.encode(body),
                ))
            }
        },
    }
}

/// Which encoding the body bytes actually are.
fn body_encoding(body: &[u8]) -> BodyEncoding {
    if body.is_empty() {
        return BodyEncoding::Json; // body is null
    }
    if serde_json::from_slice::<serde_json::Value>(body).is_ok() {
        return BodyEncoding::Json;
    }
    if std::str::from_utf8(body).is_ok() {
        return BodyEncoding::Text;
    }
    BodyEncoding::Base64
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn parts(
        method: &str,
        path: &str,
        query: &str,
        headers: &[(&str, &str)],
        body: &[u8],
    ) -> Envelope {
        Envelope::from_parts(
            "req_test",
            method,
            path,
            query,
            headers.iter().copied(),
            &["content-type".to_string(), "idempotency-key".to_string()],
            body,
            "2026-12-09T00:00:00Z",
        )
    }

    #[test]
    fn get_with_repeated_query_keys() {
        let env = parts(
            "GET",
            "/orders",
            "reason=duplicate&reason=late&tag=",
            &[],
            b"",
        );
        assert_eq!(env.query["reason"], vec!["duplicate", "late"]);
        assert_eq!(env.query["tag"], vec![""]);
        assert_eq!(env.body, None);
    }

    #[test]
    fn json_post_body_is_parsed() {
        let env = parts(
            "POST",
            "/orders",
            "",
            &[("Content-Type", "application/json")],
            br#"{"note":"customer called"}"#,
        );
        assert_eq!(env.body_encoding, BodyEncoding::Json);
        assert_eq!(
            env.body.unwrap()["note"],
            serde_json::json!("customer called")
        );
        // Header names are lower-cased and allowlisted.
        assert_eq!(env.headers["content-type"], "application/json");
    }

    #[test]
    fn form_post_body_is_text() {
        let env = parts(
            "POST",
            "/orders",
            "",
            &[("content-type", "application/x-www-form-urlencoded")],
            b"name=lamp&qty=2",
        );
        assert_eq!(env.body_encoding, BodyEncoding::Text);
        assert_eq!(env.body.unwrap(), serde_json::json!("name=lamp&qty=2"));
    }

    #[test]
    fn binary_upload_is_base64() {
        let env = parts("PUT", "/upload", "", &[], &[0x00, 0xFF, 0x10]);
        assert_eq!(env.body_encoding, BodyEncoding::Base64);
        use base64::Engine;
        assert_eq!(
            env.body.unwrap(),
            serde_json::json!(base64::engine::general_purpose::STANDARD.encode([0x00, 0xFF, 0x10]))
        );
    }

    #[test]
    fn empty_body_is_null() {
        let env = parts("GET", "/items", "", &[], b"");
        assert_eq!(env.body, None);
    }

    #[test]
    fn hop_by_hop_headers_are_always_dropped() {
        let env = parts(
            "GET",
            "/x",
            "",
            &[("Connection", "keep-alive"), ("content-type", "text/plain")],
            b"",
        );
        assert!(env.headers.contains_key("content-type"));
        assert!(!env.headers.contains_key("connection"));
    }

    #[test]
    fn query_percent_decoding() {
        let env = parts("GET", "/s", "q=hello%20world&x=%C3%A9", &[], b"");
        assert_eq!(env.query["q"], vec!["hello world"]);
        assert_eq!(env.query["x"], vec!["é"]);
    }

    #[test]
    fn envelope_serializes_with_the_contract_shape() {
        let env = parts("GET", "/orders", "", &[], b"");
        let json: serde_json::Value = serde_json::from_str(&env.to_json_string().unwrap()).unwrap();
        assert_eq!(json["request_id"], "req_test");
        assert_eq!(json["method"], "GET");
        assert_eq!(json["path"], "/orders");
        assert_eq!(json["body_encoding"], "json");
        assert!(json["body"].is_null());
        assert_eq!(json["received_at"], "2026-12-09T00:00:00Z");
    }
}
