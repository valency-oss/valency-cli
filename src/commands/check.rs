use std::path::Path;

use crate::archive::{self, Packed};
use crate::cli::CliError;
use crate::hub::{HubApi, WorkId};
use crate::output::{err, errln, outln};
use crate::valency_toml;

pub async fn check(hub: &impl HubApi, root: &Path, json: bool) -> Result<(), CliError> {
    let answers = valency_toml::read(&root.join("valency.toml"))?;
    let packed = archive::pack(root)?;
    err!("{}", files(&packed));
    let target = answers.hub.as_ref().and_then(|h| h.work).map(WorkId);
    hub.check(&answers, target).await?;
    errln!("Ready to submit.");
    if json {
        outln!("{}", ready_json(&packed));
    }
    Ok(())
}

fn files(packed: &Packed) -> String {
    let count = packed.manifest.len();
    let total = packed.manifest.iter().map(|entry| entry.size).sum();
    let mut out = format!(
        "Included {count} {} ({})\n",
        if count == 1 { "file" } else { "files" },
        decimal_size(total)
    );
    for entry in &packed.manifest {
        out += &format!("  {}\n", entry.path);
    }
    if !packed.skipped.is_empty() {
        out += "Skipped:\n";
    }
    for skipped in &packed.skipped {
        out += &format!("  {} ({})\n", skipped.path, skipped.reason.as_str());
    }
    out += &format!(
        "sha256:{} ({} archive)\n",
        packed.sha256,
        decimal_size(packed.bytes.len() as u64)
    );
    out
}

fn ready_json(packed: &Packed) -> serde_json::Value {
    let files: Vec<_> = packed
        .manifest
        .iter()
        .map(|e| serde_json::json!({ "path": e.path, "size": e.size, "sha256": e.sha256.to_string() }))
        .collect();
    let skipped: Vec<_> = packed
        .skipped
        .iter()
        .map(|s| serde_json::json!({ "path": s.path, "reason": s.reason.as_str() }))
        .collect();
    serde_json::json!({ "status": "ready", "archive": {
        "sha256": packed.sha256.to_string(),
        "size": packed.bytes.len(),
        "files": files,
        "skipped": skipped,
    }})
}

pub(crate) fn decimal_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

#[cfg(test)]
mod tests {
    use std::fs;

    use serde_json::json;
    use uuid::Uuid;

    use super::*;
    use crate::exit::Exit;
    use crate::hub::fake::{self, Call, FakeHub};

    const EXAMPLE: &str = include_str!("../../tests/fixtures/answers/example.toml");

    fn folder(valency_toml: Option<&str>) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("main.tex"), "\\documentclass{article}").unwrap();
        if let Some(text) = valency_toml {
            fs::write(dir.path().join("valency.toml"), text).unwrap();
        }
        dir
    }

    fn without_hub(text: &str) -> &str {
        text.split("\n[hub]").next().unwrap()
    }

    #[tokio::test]
    async fn hubs_204_passes_with_no_target_for_a_new_paper() {
        let dir = folder(Some(without_hub(EXAMPLE)));
        let hub = FakeHub::default().check_replies([Ok(())]);

        check(&hub, dir.path(), false).await.unwrap();

        assert_eq!(hub.calls(), [Call::Check(None)]);
    }

    #[tokio::test]
    async fn a_finalized_paper_is_checked_as_its_new_version() {
        let dir = folder(Some(EXAMPLE));
        let hub = FakeHub::default().check_replies([Ok(())]);

        check(&hub, dir.path(), true).await.unwrap();

        let work: Uuid = "0b6f3c2e-8d1a-4f5b-9c7e-2a4d6f8b0c1e".parse().unwrap();
        assert_eq!(hub.calls(), [Call::Check(Some(WorkId(work)))]);
    }

    #[tokio::test]
    async fn hubs_422_names_each_field_and_exits_1() {
        let dir = folder(Some(without_hub(EXAMPLE)));
        let refusal = json!({ "error": {
            "code": "answers_invalid",
            "message": "Some answers need fixing.",
            "errors": [
                { "path": "authors[1].email", "code": "missing",
                  "message": "Co-authors need an email." },
                { "path": "license", "code": "license_unknown",
                  "message": "Hub has no license CC-BY-9." },
            ],
        }});
        let hub = FakeHub::default().check_replies([Err(fake::api_error_body(422, refusal))]);

        let err = check(&hub, dir.path(), false).await.unwrap_err();

        assert_eq!(Exit::from(&err), Exit::Error);
        assert_eq!(
            err.to_string(),
            "Some answers need fixing. (answers_invalid)\n\
             \x20 authors[1].email: Co-authors need an email. (missing)\n\
             \x20 license: Hub has no license CC-BY-9. (license_unknown)"
        );
    }

    #[tokio::test]
    async fn a_missing_valency_toml_says_to_run_init_and_asks_hub_nothing() {
        let dir = folder(None);
        let hub = FakeHub::default();

        let err = check(&hub, dir.path(), false).await.unwrap_err();

        assert_eq!(Exit::from(&err), Exit::Error);
        assert!(err.next().step.starts_with("Run valency init"), "{err}");
        assert!(hub.calls().is_empty());
    }

    #[tokio::test]
    async fn a_malformed_valency_toml_gives_line_and_column() {
        let dir = folder(Some("schema_version = 1\nlicense = \"CC-BY-4.0\n"));
        let hub = FakeHub::default();

        let err = check(&hub, dir.path(), false).await.unwrap_err();

        assert_eq!(Exit::from(&err), Exit::Error);
        let message = err.to_string();
        assert!(message.contains("valency.toml:2:"), "{message}");
        assert!(message.ends_with("(valency_toml_invalid)"), "{message}");
        assert!(hub.calls().is_empty());
    }

    #[test]
    fn sizes() {
        assert_eq!(decimal_size(0), "0 B");
        assert_eq!(decimal_size(999), "999 B");
        assert_eq!(decimal_size(1000), "1.0 KB");
        assert_eq!(decimal_size(1_234_567), "1.2 MB");
        assert_eq!(decimal_size(999_960), "1.0 MB");
    }
}
