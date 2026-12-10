//! Observability (PLAN.md Phase 5): JSON logs, the structured `run` event,
//! cost estimation and CloudWatch Embedded Metric Format output.
//!
//! * **Logs** are JSON (adapter initialises the fmt layer with `.json()`),
//!   one span per request carrying `request_id`, `logic_version` and `model`
//!   — every line inside the span includes them, so a single Logs Insights
//!   query (`filter request_id = "..."`) reconstructs the whole run.
//! * **Redaction**: header values listed in `LOG_REDACT_HEADERS` (default
//!   `authorization`, `cookie`) are replaced before anything is logged.
//! * **Cost**: `LLM_PRICE_IN/OUT/CACHED` (USD per million tokens) give an
//!   estimated `cost_usd` per run; a provider-supplied cost wins when present.
//! * **EMF**: metrics are printed as Embedded Metric Format JSON lines on
//!   stdout — the CloudWatch agent turns them into metrics in production,
//!   and tests assert on the exact shape.
//! * **`in_flight`**: a process-wide gauge, republished every 10 s (the
//!   autoscaling metric Phase 6 wires up).

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicI64, Ordering};

use serde_json::{Value, json};

// ---------------------------------------------------------------------------
// Redaction
// ---------------------------------------------------------------------------

/// Replace the value of every header whose (lower-cased) name is redacted.
/// Names are compared case-insensitively; the redaction marker is `***`.
pub const REDACTED: &str = "***";

pub fn redact_headers(
    headers: &BTreeMap<String, String>,
    redact: &[String],
) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(name, value)| {
            let hit = redact.iter().any(|r| r.eq_ignore_ascii_case(name));
            (
                name.clone(),
                if hit {
                    REDACTED.to_string()
                } else {
                    value.clone()
                },
            )
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Cost
// ---------------------------------------------------------------------------

/// USD per million tokens. Any field may be absent (then it contributes 0).
#[derive(Debug, Clone, Copy, Default)]
pub struct Prices {
    pub in_per_m: Option<f64>,
    pub out_per_m: Option<f64>,
    pub cached_per_m: Option<f64>,
}

impl Prices {
    /// Estimated cost of one run's token usage. Cached prompt tokens are
    /// priced at the cached rate (falling back to the input rate); uncached
    /// prompt tokens at the input rate; completion tokens at the output rate.
    /// `None` when no price is set at all.
    pub fn estimate(&self, tokens_in: u64, tokens_out: u64, tokens_cached: u64) -> Option<f64> {
        if self.in_per_m.is_none() && self.out_per_m.is_none() && self.cached_per_m.is_none() {
            return None;
        }
        let cached = tokens_cached.min(tokens_in);
        let uncached_in = tokens_in - cached;
        let cached_rate = self.cached_per_m.or(self.in_per_m).unwrap_or(0.0);
        let in_rate = self.in_per_m.unwrap_or(0.0);
        let out_rate = self.out_per_m.unwrap_or(0.0);
        let usd = (uncached_in as f64 * in_rate
            + cached as f64 * cached_rate
            + tokens_out as f64 * out_rate)
            / 1_000_000.0;
        Some(usd)
    }
}

// ---------------------------------------------------------------------------
// Embedded Metric Format
// ---------------------------------------------------------------------------

/// One metric sample: name and value.
pub type Sample<'a> = (&'a str, f64);

/// CloudWatch namespace for EMF metrics. The EMF spec makes `Namespace` a
/// REQUIRED member of the metric directive — without it CloudWatch publishes
/// nothing. Kept as one constant so the Terraform alarms can find the metrics.
pub const DEFAULT_EMF_NAMESPACE: &str = "AgentBackend";

/// Build an EMF document. `dimensions` are (dimension name, value) pairs —
/// the same values go on every sample (one run = one document).
pub fn emf_document(samples: &[Sample<'_>], dimensions: &[(&str, &str)], namespace: &str) -> Value {
    let metric_names: Vec<Value> = samples
        .iter()
        .map(|(name, _)| json!({"Name": name, "Unit": "None", "Storage": "Standard"}))
        .collect();
    let dim_names: Vec<&str> = dimensions.iter().map(|(name, _)| *name).collect();
    let mut doc = json!({
        "_aws": {
            "Timestamp": now_millis(),
            "CloudWatchMetrics": [{
                "Namespace": namespace,
                "Metrics": metric_names,
                "Dimensions": [dim_names],
            }],
        },
    });
    for (name, value) in dimensions {
        doc[name] = json!(value);
    }
    for (name, value) in samples {
        doc[name] = json!(value);
    }
    doc
}

/// Print EMF documents, one JSON line each, on stdout. The CloudWatch agent
/// (or any EMF-aware log collector) picks them up from the container log.
pub fn emit_emf(samples: &[Sample<'_>], dimensions: &[(&str, &str)], namespace: &str) {
    println!("{}", emf_document(samples, dimensions, namespace));
}

fn now_millis() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// in_flight gauge
// ---------------------------------------------------------------------------

static IN_FLIGHT: AtomicI64 = AtomicI64::new(0);

/// Current number of requests being handled.
pub fn in_flight() -> i64 {
    IN_FLIGHT.load(Ordering::Relaxed)
}

/// Move the gauge by `delta` (+1 when a request starts, -1 when it ends).
pub fn in_flight_add(delta: i64) {
    IN_FLIGHT.fetch_add(delta, Ordering::Relaxed);
}

/// Publish `in_flight` as an EMF gauge every `interval`, forever. The task
/// lives for the whole process (the adapter exits to stop it).
pub fn spawn_in_flight_reporter(obs: Observability, interval: std::time::Duration) {
    let namespace = obs.emf_namespace().to_string();
    let version = obs.logic_version_dim().to_string();
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(interval).await;
            emit_emf(
                &[("in_flight", in_flight() as f64)],
                &[("LogicVersion", version.as_str())],
                namespace.as_str(),
            );
        }
    });
}

// ---------------------------------------------------------------------------
// Run context
// ---------------------------------------------------------------------------

/// What the runner needs to make every run observable: the version tag for
/// log/metric dimensions, the price table for cost, the redaction list, and
/// the EMF namespace CloudWatch metrics land in.
#[derive(Debug, Clone)]
pub struct Observability {
    pub logic_version: Option<String>,
    pub prices: Prices,
    pub redact: Vec<String>,
    pub emf_namespace: String,
}

impl Default for Observability {
    fn default() -> Self {
        Self {
            logic_version: None,
            prices: Prices::default(),
            redact: Vec::new(),
            emf_namespace: DEFAULT_EMF_NAMESPACE.to_string(),
        }
    }
}

impl Observability {
    /// The `LogicVersion` dimension value ("none" when unset).
    pub fn logic_version_dim(&self) -> &str {
        self.logic_version.as_deref().unwrap_or("none")
    }

    /// The EMF namespace (falls back to the constant when blank).
    pub fn emf_namespace(&self) -> &str {
        if self.emf_namespace.is_empty() {
            DEFAULT_EMF_NAMESPACE
        } else {
            &self.emf_namespace
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn redaction_is_case_insensitive_on_names() {
        let headers = BTreeMap::from([
            ("authorization".to_string(), "Bearer secret".to_string()),
            ("Cookie".to_string(), "session=abc".to_string()),
            ("content-type".to_string(), "application/json".to_string()),
        ]);
        let redact = vec!["AUTHORIZATION".to_string(), "cookie".to_string()];
        let out = redact_headers(&headers, &redact);
        assert_eq!(out["authorization"], "***");
        assert_eq!(out["Cookie"], "***");
        assert_eq!(out["content-type"], "application/json");
    }

    #[test]
    fn cost_estimation_uses_the_right_rates() {
        let prices = Prices {
            in_per_m: Some(3.0),
            out_per_m: Some(15.0),
            cached_per_m: Some(0.3),
        };
        // 100k uncached in + 100k cached in + 50k out:
        // (100k*3 + 100k*0.3 + 50k*15) / 1e6 = (300000 + 30000 + 750000)/1e6 = 1.08
        let cost = prices.estimate(200_000, 50_000, 100_000).unwrap();
        assert!((cost - 1.08).abs() < 1e-9, "{cost}");

        // Cached tokens are capped at prompt tokens (defensive).
        let cost = prices.estimate(10, 0, 1_000).unwrap();
        assert!(cost >= 0.0);

        // No prices at all → no estimate.
        assert_eq!(Prices::default().estimate(100, 100, 0), None);

        // Missing cached rate falls back to the input rate.
        let prices = Prices {
            in_per_m: Some(1.0),
            out_per_m: None,
            cached_per_m: None,
        };
        let cost = prices.estimate(1_000_000, 0, 500_000).unwrap();
        assert!((cost - 1.0).abs() < 1e-9, "{cost}");
    }

    #[test]
    fn emf_document_has_the_cloudwatch_shape() {
        let doc = emf_document(
            &[("requests", 1.0), ("run_duration_ms", 42.0)],
            &[("Outcome", "responded"), ("LogicVersion", "v3")],
            "TestNamespace",
        );
        let cm = &doc["_aws"]["CloudWatchMetrics"][0];
        // Namespace is a REQUIRED member of the metric directive.
        assert_eq!(cm["Namespace"], "TestNamespace");
        assert_eq!(cm["Metrics"][0]["Name"], "requests");
        // `Dimensions` is an array of dimension *sets*; one set here.
        assert_eq!(cm["Dimensions"][0][0], "Outcome");
        assert_eq!(cm["Dimensions"][0][1], "LogicVersion");
        assert_eq!(doc["requests"], 1.0);
        assert_eq!(doc["run_duration_ms"], 42.0);
        assert_eq!(doc["Outcome"], "responded");
        assert_eq!(doc["LogicVersion"], "v3");
        assert!(doc["_aws"]["Timestamp"].as_i64().unwrap() > 0);
        // One line of valid JSON, round-trips.
        let s = serde_json::to_string(&doc).unwrap();
        let back: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(back, doc);
    }

    #[tokio::test]
    async fn in_flight_gauge_moves() {
        let before = in_flight();
        in_flight_add(1);
        assert_eq!(in_flight(), before + 1);
        in_flight_add(-1);
        assert_eq!(in_flight(), before);
    }
}
