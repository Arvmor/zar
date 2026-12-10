//! Eval cases (PLAN.md §Phase 7): declarative YAML assertions against a
//! running backend. `agentctl eval` loads them; this module owns the format
//! and the runner so the same cases work locally, in CI and in staging.
//!
//! Case file shape (one YAML document per file, `evals/cases/*.yaml`):
//!
//! ```yaml
//! name: get existing item
//! setup:
//!   requests:                          # sent to the backend before the case
//!     - {method: PUT, path: /items/42, body: {name: lamp}}
//!   command: ./evals/seed.sh            # optional adopter script
//! request:
//!   method: GET
//!   path: /items/42
//! expect:
//!   status: 200
//!   body_subset: {id: "42", name: lamp}
//!   body_schema: schemas/item.json      # optional JSON Schema (path relative
//!                                       # to the case file's directory)
//! runs: 3                               # repeat to catch nondeterminism
//! ```

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// One eval case file.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct EvalCase {
    pub name: String,
    #[serde(default)]
    pub setup: Option<Setup>,
    pub request: CaseRequest,
    pub expect: Expect,
    /// How many times `request` is sent (catches nondeterminism). Default 1.
    #[serde(default = "default_runs")]
    pub runs: usize,
}

fn default_runs() -> usize {
    1
}

/// Pre-case seeding: HTTP requests and/or an adopter script.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct Setup {
    #[serde(default)]
    pub requests: Vec<CaseRequest>,
    pub command: Option<String>,
}

/// An HTTP request against the backend under test.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct CaseRequest {
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: Option<BTreeMap<String, String>>,
    pub body: Option<serde_json::Value>,
}

/// What the response must look like.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Expect {
    pub status: u16,
    /// Deep-subset assertion: every key here must match the response body
    /// (objects recurse; scalars/arrays must be equal).
    #[serde(default)]
    pub body_subset: Option<serde_json::Value>,
    /// Path (relative to the case file's directory) of a JSON Schema the
    /// response body must validate against.
    #[serde(default)]
    pub body_schema: Option<String>,
}

/// Outcome of one case file: `runs` attempts, however many passed.
#[derive(Debug, Clone)]
pub struct CaseOutcome {
    pub name: String,
    pub runs: usize,
    pub passed: usize,
    pub failures: Vec<String>,
    /// `x-request-id` of every request the case sent (setup + evaluated),
    /// so a failing run can be reconstructed in CloudWatch Logs.
    pub request_ids: Vec<String>,
}

impl CaseOutcome {
    pub fn ok(&self) -> bool {
        self.failures.is_empty()
    }
}

/// Load every `*.yaml` / `*.yml` case in `dir`, sorted by file name.
pub fn load_cases(dir: &Path) -> Result<Vec<EvalCase>, String> {
    let mut cases = Vec::new();
    let entries = std::fs::read_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let mut paths: Vec<_> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.extension()
                .map(|ext| ext == "yaml" || ext == "yml")
                .unwrap_or(false)
        })
        .collect();
    paths.sort();
    for path in paths {
        let text =
            std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let case: EvalCase =
            serde_norway::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
        cases.push(case);
    }
    Ok(cases)
}

/// Run every case against `base_url`; cases run sequentially (they may share
/// the backend's state through `setup`).
pub async fn run_cases(
    client: &reqwest::Client,
    base_url: &str,
    cases: &[EvalCase],
    case_dir: &Path,
) -> Vec<CaseOutcome> {
    let mut outcomes = Vec::with_capacity(cases.len());
    for case in cases {
        outcomes.push(run_case(client, base_url, case, case_dir).await);
    }
    outcomes
}

async fn run_case(
    client: &reqwest::Client,
    base_url: &str,
    case: &EvalCase,
    case_dir: &Path,
) -> CaseOutcome {
    let mut outcome = CaseOutcome {
        name: case.name.clone(),
        runs: case.runs,
        passed: 0,
        failures: Vec::new(),
        request_ids: Vec::new(),
    };

    if let Some(setup) = &case.setup {
        for req in &setup.requests {
            match send(client, base_url, req).await {
                Ok(ids) => outcome.request_ids.extend(ids),
                Err(e) => outcome.failures.push(format!("setup request failed: {e}")),
            }
        }
        if let Some(command) = &setup.command
            && let Err(e) = run_setup_command(command, case_dir)
        {
            outcome.failures.push(format!("setup command failed: {e}"));
            return outcome;
        }
    }

    // Each run sends the request exactly once and judges that response, so a
    // write (signup, delete, …) is applied once per run, never twice.
    for run in 0..case.runs.max(1) {
        let response = match build(client, base_url, &case.request) {
            Ok(builder) => builder.send().await.map_err(|e| e.to_string()),
            Err(e) => Err(e),
        };
        match response {
            Ok(response) => {
                outcome.request_ids.extend(request_id(&response));
                match check(response, case, case_dir).await {
                    Ok(()) => outcome.passed += 1,
                    Err(e) => outcome.failures.push(format!(
                        "run {}: {e}",
                        if case.runs > 1 { run + 1 } else { 1 }
                    )),
                }
            }
            Err(e) => outcome
                .failures
                .push(format!("run {}: transport error: {e}", run + 1)),
        }
    }
    outcome
}

/// Send one setup request, returning the backend's `x-request-id` values.
/// Setup writes are fire-and-forget: the case's own `expect` judges the
/// evaluated request.
async fn send(
    client: &reqwest::Client,
    base_url: &str,
    req: &CaseRequest,
) -> Result<Vec<String>, String> {
    let response = build(client, base_url, req)?
        .send()
        .await
        .map_err(|e| e.to_string())?;
    let ids = request_id(&response);
    // Drain so the connection can be reused.
    let _ = response.bytes().await;
    Ok(ids)
}

/// The response's `x-request-id` (the contract guarantees the header on
/// every response), so a failing run can be found in the logs.
fn request_id(response: &reqwest::Response) -> Vec<String> {
    response
        .headers()
        .get("x-request-id")
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
        .into_iter()
        .collect()
}

/// A request builder for `req` against `base_url`.
fn build(
    client: &reqwest::Client,
    base_url: &str,
    req: &CaseRequest,
) -> Result<reqwest::RequestBuilder, String> {
    let url = format!("{}{}", base_url.trim_end_matches('/'), req.path);
    let mut builder = match req.method.to_ascii_uppercase().as_str() {
        "GET" => client.get(&url),
        "POST" => client.post(&url),
        "PUT" => client.put(&url),
        "PATCH" => client.patch(&url),
        "DELETE" => client.delete(&url),
        "HEAD" => client.head(&url),
        other => return Err(format!("unsupported method {other}")),
    };
    if let Some(headers) = &req.headers {
        for (k, v) in headers {
            builder = builder.header(k.as_str(), v.as_str());
        }
    }
    if let Some(body) = &req.body {
        builder = builder
            .header("content-type", "application/json")
            .body(body.to_string());
    }
    Ok(builder)
}

/// Judge the evaluated request's response against `expect`.
async fn check(
    response: reqwest::Response,
    case: &EvalCase,
    case_dir: &Path,
) -> Result<(), String> {
    let status = response.status().as_u16();
    if status != case.expect.status {
        let text = response.text().await.unwrap_or_default();
        return Err(format!(
            "status {status}, expected {}: {}",
            case.expect.status,
            truncate(&text, 512)
        ));
    }

    if case.expect.body_subset.is_some() || case.expect.body_schema.is_some() {
        let value: serde_json::Value = response
            .json()
            .await
            .map_err(|e| format!("response body is not JSON: {e}"))?;
        if let Some(subset) = &case.expect.body_subset
            && !deep_subset(subset, &value)
        {
            return Err(format!(
                "body does not contain subset {}: {}",
                subset,
                truncate(&value.to_string(), 512)
            ));
        }
        if let Some(schema_path) = &case.expect.body_schema {
            let schema_text = std::fs::read_to_string(case_dir.join(schema_path))
                .map_err(|e| format!("schema {}: {e}", schema_path))?;
            let schema: serde_json::Value = serde_json::from_str(&schema_text)
                .map_err(|e| format!("schema {schema_path} is not JSON: {e}"))?;
            jsonschema::validate(&schema, &value)
                .map_err(|e| format!("body fails schema {schema_path}: {e}"))?;
        }
    }
    Ok(())
}

/// `subset` must match inside `value`: objects recurse key-by-key, scalars and
/// arrays must be equal.
fn deep_subset(subset: &serde_json::Value, value: &serde_json::Value) -> bool {
    match (subset, value) {
        (serde_json::Value::Object(sub), serde_json::Value::Object(val)) => sub
            .iter()
            .all(|(k, v)| val.get(k).map(|got| deep_subset(v, got)).unwrap_or(false)),
        (a, b) => a == b,
    }
}

fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}…", &s[..end])
}

/// Run an adopter setup script (`setup.command`) with the case file's
/// directory as cwd, through the platform shell.
fn run_setup_command(command: &str, case_dir: &Path) -> Result<(), String> {
    let status = if cfg!(windows) {
        std::process::Command::new("cmd")
            .args(["/C", command])
            .current_dir(case_dir)
            .status()
    } else {
        std::process::Command::new("sh")
            .args(["-c", command])
            .current_dir(case_dir)
            .status()
    }
    .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("exit code {status}"))
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn parses_the_plan_format() {
        let yaml = r#"
name: get existing item
setup:
  requests:
    - {method: PUT, path: /items/42, body: {name: lamp}}
  command: ./evals/seed.sh
request:
  method: GET
  path: /items/42
expect:
  status: 200
  body_subset: {id: "42", name: lamp}
  body_schema: schemas/item.json
runs: 3
"#;
        let case: EvalCase = serde_norway::from_str(yaml).unwrap();
        assert_eq!(case.name, "get existing item");
        assert_eq!(case.runs, 3);
        assert_eq!(case.setup.as_ref().unwrap().requests.len(), 1);
        assert_eq!(case.expect.status, 200);
        assert_eq!(
            case.expect.body_schema.as_deref(),
            Some("schemas/item.json")
        );
    }

    #[test]
    fn defaults_runs_to_one() {
        let case: EvalCase = serde_norway::from_str(
            "name: x\nrequest: {method: GET, path: /}\nexpect: {status: 200}",
        )
        .unwrap();
        assert_eq!(case.runs, 1);
        assert!(case.setup.is_none());
    }

    #[tokio::test]
    async fn each_run_sends_the_request_once() {
        use wiremock::{Mock, MockServer, ResponseTemplate, matchers::any};

        let server = MockServer::start().await;
        Mock::given(any())
            .respond_with(
                ResponseTemplate::new(201)
                    .insert_header("x-request-id", "r")
                    .set_body_json(serde_json::json!({"ok": true})),
            )
            .mount(&server)
            .await;
        let case: EvalCase = serde_norway::from_str(
            r#"
name: write once
setup:
  requests:
    - {method: POST, path: /seed}
request: {method: DELETE, path: /tweets/1}
expect: {status: 201, body_subset: {ok: true}}
runs: 2
"#,
        )
        .unwrap();

        let client = reqwest::Client::new();
        let outcomes = run_cases(&client, &server.uri(), &[case], Path::new(".")).await;

        assert!(outcomes[0].ok(), "{:?}", outcomes[0].failures);
        assert_eq!(outcomes[0].passed, 2);
        let requests = server.received_requests().await.unwrap();
        let deletes = requests
            .iter()
            .filter(|r| r.method.as_str() == "DELETE")
            .count();
        assert_eq!(requests.len(), 3, "1 setup + 2 runs, no re-sends");
        assert_eq!(deletes, 2);
        assert_eq!(outcomes[0].request_ids.len(), 3);
    }

    #[test]
    fn deep_subset_objects_recur_scalars_must_match() {
        let subset: serde_json::Value =
            serde_json::from_str(r#"{"id": "42", "nested": {"a": 1}}"#).unwrap();
        let value: serde_json::Value =
            serde_json::from_str(r#"{"id": "42", "nested": {"a": 1, "b": 2}, "extra": true}"#)
                .unwrap();
        assert!(deep_subset(&subset, &value));
        let wrong: serde_json::Value =
            serde_json::from_str(r#"{"id": "43", "nested": {"a": 1}}"#).unwrap();
        assert!(!deep_subset(&subset, &wrong));
    }
}
