//! `agentctl init` — scaffold a new adopter project from the framework's
//! `templates/project/`. The template files are embedded at compile time, so
//! a released `agentctl` binary works without the repo checkout.

use std::path::Path;

use anyhow::{Context, Result, bail};

/// (relative path, content) for every template file. Paths are relative to
/// the project root that `init` creates.
const TEMPLATES: &[(&str, &str)] = &[
    (
        "LOGIC.md",
        include_str!("../../../templates/project/LOGIC.md"),
    ),
    (
        "agent.yaml",
        include_str!("../../../templates/project/agent.yaml"),
    ),
    (
        "Dockerfile",
        include_str!("../../../templates/project/Dockerfile"),
    ),
    (
        "README.md",
        include_str!("../../../templates/project/README.md"),
    ),
    (
        "renovate.json",
        include_str!("../../../templates/project/renovate.json"),
    ),
    (
        "evals/cases/create-item.yaml",
        include_str!("../../../templates/project/evals/cases/create-item.yaml"),
    ),
    (
        "evals/cases/create-item-missing-name.yaml",
        include_str!("../../../templates/project/evals/cases/create-item-missing-name.yaml"),
    ),
    (
        "evals/cases/get-missing-item.yaml",
        include_str!("../../../templates/project/evals/cases/get-missing-item.yaml"),
    ),
    (
        "evals/cases/list-items.yaml",
        include_str!("../../../templates/project/evals/cases/list-items.yaml"),
    ),
    (
        "evals/cases/unknown-route.yaml",
        include_str!("../../../templates/project/evals/cases/unknown-route.yaml"),
    ),
    (
        "evals/schemas/item.json",
        include_str!("../../../templates/project/evals/schemas/item.json"),
    ),
    (
        "evals/schemas/items.json",
        include_str!("../../../templates/project/evals/schemas/items.json"),
    ),
    (
        "terraform/main.tf",
        include_str!("../../../templates/project/terraform/main.tf"),
    ),
    (
        "terraform/variables.tf",
        include_str!("../../../templates/project/terraform/variables.tf"),
    ),
    (
        "terraform/backend.hcl",
        include_str!("../../../templates/project/terraform/backend.hcl"),
    ),
    (
        "terraform/terraform.tfvars.example",
        include_str!("../../../templates/project/terraform/terraform.tfvars.example"),
    ),
    (
        ".github/workflows/deploy.yml",
        include_str!("../../../templates/project/.github/workflows/deploy.yml"),
    ),
];

/// Placeholder tokens replaced when `--org` is given.
const PLACEHOLDERS: &[&str] = &["YOUR_ORG"];

/// Write the template tree into `dir`. Existing files are kept unless
/// `force`; the placeholder `YOUR_ORG` is replaced by `org` when given.
pub fn init(dir: &Path, org: Option<&str>, force: bool) -> Result<Vec<String>> {
    let mut written = Vec::new();
    for (rel, content) in TEMPLATES {
        let path = dir.join(rel);
        if path.exists() && !force {
            written.push(format!("skip    {rel} (exists)"));
            continue;
        }
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
        let mut text = (*content).to_string();
        if let Some(org) = org {
            // Registry image references must be lowercase.
            let org = org.to_lowercase();
            for token in PLACEHOLDERS {
                text = text.replace(token, &org);
            }
        }
        std::fs::write(&path, text).with_context(|| format!("writing {}", path.display()))?;
        written.push(format!("write   {rel}"));
    }
    if written.is_empty() {
        bail!("nothing to write");
    }
    Ok(written)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn init_writes_the_tree_and_substitutes_org() {
        let dir = std::env::temp_dir().join(format!("agentctl-init-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let written = init(&dir, Some("acme"), false).unwrap();
        assert!(written.iter().any(|w| w.starts_with("write")));
        assert!(dir.join("LOGIC.md").exists());
        assert!(dir.join("terraform/main.tf").exists());
        assert!(dir.join(".github/workflows/deploy.yml").exists());
        let dockerfile = std::fs::read_to_string(dir.join("Dockerfile")).unwrap();
        assert!(dockerfile.contains("ghcr.io/acme/zar"));
        // Second run without --force keeps files.
        let again = init(&dir, Some("acme"), false).unwrap();
        assert!(again.iter().all(|w| w.starts_with("skip")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
