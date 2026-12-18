use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use anyhow::{Context, Result, bail, ensure};
use http::{HeaderMap, HeaderValue};
use serde_json::{Value, json};
use tempfile::TempDir;
use uuid::Uuid;

use super::ServerHandle;
use super::contract::Contract;

pub fn check_validator(contract: &Contract) -> Result<()> {
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if contract
        .route("POST", "/api/cli/v1/check", &headers, b"{}")
        .is_ok()
    {
        bail!("contract.route accepted an empty check object");
    }
    if contract
        .validate_reply("GET", "/api/cli/v1/whoami", 200, Some(&json!({})))
        .is_ok()
    {
        bail!("contract.validate_reply accepted an empty whoami object");
    }
    Ok(())
}

pub fn run_flow(server: &ServerHandle, binary: &Path) -> Result<()> {
    let resolved = resolve_binary(binary)?;
    let home = TempDir::new().context("creating temp home")?;
    let paper = home.path().join("paper");
    fs::create_dir_all(&paper)?;
    fs::write(paper.join("paper.pdf"), b"%PDF-1.7\nfixture")?;

    let runner = Runner {
        binary: resolved,
        home: home.path().to_path_buf(),
        paper,
        origin: server.origin.clone(),
    };

    let init = ["init", "--questions"];
    let missing = runner.run(&init, 1, None, None)?;
    ensure!(
        missing.pointer("/error/code").and_then(Value::as_str) == Some("cli_token_missing"),
        "expected cli_token_missing, got {missing}"
    );
    ensure!(
        server.calls() == 0,
        "missing token should not contact Hub (calls={})",
        server.calls()
    );

    let invalid = runner.run(&init, 1, Some("invalid"), None)?;
    ensure!(
        invalid.pointer("/error/code").and_then(Value::as_str) == Some("cli_token_invalid"),
        "expected cli_token_invalid, got {invalid}"
    );

    let questions = runner.run(&init, 0, Some("tok_fixture"), None)?;
    let license = questions
        .pointer("/reference/licenses/0/id")
        .and_then(Value::as_str)
        .context("questions missing reference.licenses[0].id")?;
    let field = questions
        .pointer("/reference/domains/0/fields/0/slug")
        .and_then(Value::as_str)
        .context("questions missing reference.domains[0].fields[0].slug")?;

    let answers = json!({
        "schema_version": 1,
        "license": license,
        "fields": { "primary": field },
        "authors": [{
            "given_names": "Ada",
            "family_name": "Lovelace",
            "email": "ada@example.edu",
            "me": true,
        }],
        "ai": { "none": true },
        "ancillary": { "answer": "no" },
        "attested": true,
        "review_choice": "review_only",
    });
    runner.run(
        &["init", "--answers", "-", "--yes"],
        0,
        Some("tok_fixture"),
        Some(&answers),
    )?;

    let dry_run = runner.run(&["submit", "--dry-run"], 0, Some("tok_fixture"), None)?;
    ensure!(
        dry_run.get("status").and_then(Value::as_str) == Some("ready"),
        "expected dry-run ready, got {dry_run}"
    );

    let submitted = runner.run(
        &["submit", "--yes", "--wait", "5s"],
        0,
        Some("tok_fixture"),
        None,
    )?;
    ensure!(
        submitted.get("status").and_then(Value::as_str) == Some("finalized")
            && submitted
                .get("submission_id")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty()),
        "expected finalized submission with submission_id, got {submitted}"
    );

    let wait = ["reviews", "status", "--wait", "1s"];
    let timeout = runner.run(&wait, 75, Some("tok_fixture"), None)?;
    ensure!(
        timeout.pointer("/stop/reason").and_then(Value::as_str) == Some("wait_expired")
            && timeout.get("retry").and_then(Value::as_bool) == Some(true),
        "expected wait_expired timeout, got {timeout}"
    );

    server.release();
    let ready = runner.run(&wait, 0, Some("tok_fixture"), None)?;
    ensure!(
        ready.get("status").and_then(Value::as_str) == Some("ready"),
        "expected ready status after release, got {ready}"
    );

    let version_id = ready
        .pointer("/target/work_version_id")
        .and_then(Value::as_str)
        .context("ready status missing target.work_version_id")?;
    let show_args = ["reviews", "show", "--version", version_id];
    let shown = runner.run(&show_args, 0, Some("tok_fixture"), None)?;
    let review_id = shown
        .pointer("/items/0/id")
        .and_then(Value::as_str)
        .context("show missing items[0].id")?;
    let finding_id = shown
        .pointer("/items/0/findings/0/id")
        .and_then(Value::as_str)
        .context("show missing items[0].findings[0].id")?;

    let response_id = Uuid::new_v4().to_string();
    let post_args = [
        "reviews",
        "respond",
        "--version",
        version_id,
        "--review",
        review_id,
        "--finding",
        finding_id,
        "--response-id",
        &response_id,
        "--status",
        "will_address",
        "--body",
        "We will clarify.",
    ];
    let posted = runner.run(&post_args, 0, Some("tok_fixture"), None)?;
    let revision = posted
        .pointer("/response/revision")
        .and_then(Value::as_str)
        .context("respond missing response.revision")?
        .to_owned();
    let replayed = runner.run(&post_args, 0, Some("tok_fixture"), None)?;
    ensure!(
        replayed.get("status").and_then(Value::as_str) == Some("replayed"),
        "expected replayed status, got {replayed}"
    );

    let after_post = runner.run(&show_args, 0, Some("tok_fixture"), None)?;
    let replies = after_post
        .pointer("/items/0/findings/0/responses")
        .and_then(Value::as_array)
        .context("show missing responses array")?;
    ensure!(replies.len() == 1, "expected 1 reply, got {replies:?}");
    ensure!(replies[0]["id"] == response_id);
    ensure!(replies[0]["body"] == "We will clarify.");
    ensure!(replies[0]["status"] == "will_address");
    ensure!(replies[0]["revision"] == revision);

    let edit = runner.run(
        &[
            "reviews",
            "edit",
            "--version",
            version_id,
            "--review",
            review_id,
            "--response",
            &response_id,
            "--if-revision",
            &revision,
            "--status",
            "addressed",
            "--body",
            "We clarified the assumption.",
        ],
        0,
        Some("tok_fixture"),
        None,
    )?;
    let current = edit
        .pointer("/response/revision")
        .and_then(Value::as_str)
        .context("edit missing response.revision")?
        .to_owned();
    ensure!(current != revision, "edit must rotate response revision");

    let after_edit = runner.run(&show_args, 0, Some("tok_fixture"), None)?;
    let saved_replies = after_edit
        .pointer("/items/0/findings/0/responses")
        .and_then(Value::as_array)
        .context("show after edit missing responses")?;
    ensure!(saved_replies.len() == 1);
    ensure!(saved_replies[0]["status"] == "addressed");
    ensure!(saved_replies[0]["body"] == "We clarified the assumption.");
    ensure!(saved_replies[0]["revision"] == current);

    runner.run(
        &[
            "reviews",
            "done",
            "--version",
            version_id,
            "--yes",
            "--seen-review",
            review_id,
        ],
        0,
        Some("tok_fixture"),
        None,
    )?;
    let after_done = runner.run(&show_args, 0, Some("tok_fixture"), None)?;
    ensure!(
        after_done
            .pointer("/responses_done/covers_latest")
            .and_then(Value::as_bool)
            == Some(true),
        "expected responses_done.covers_latest = true, got {after_done}"
    );

    runner.run(
        &[
            "reviews",
            "done",
            "--version",
            version_id,
            "--yes",
            "--undo",
        ],
        0,
        Some("tok_fixture"),
        None,
    )?;
    runner.run(
        &[
            "reviews",
            "delete",
            "--version",
            version_id,
            "--review",
            review_id,
            "--response",
            &response_id,
            "--if-revision",
            &current,
            "--yes",
        ],
        0,
        Some("tok_fixture"),
        None,
    )?;

    let final_show = runner.run(&show_args, 0, Some("tok_fixture"), None)?;
    ensure!(
        final_show.get("responses_done").is_some_and(Value::is_null),
        "expected responses_done null after undo, got {final_show}"
    );
    ensure!(
        final_show
            .pointer("/counts/needs_response")
            .and_then(Value::as_u64)
            == Some(1),
        "expected counts.needs_response == 1 after delete, got {final_show}"
    );

    Ok(())
}

struct Runner {
    binary: PathBuf,
    home: PathBuf,
    paper: PathBuf,
    origin: String,
}

impl Runner {
    fn run(
        &self,
        args: &[&str],
        expected_code: i32,
        token: Option<&str>,
        answers: Option<&Value>,
    ) -> Result<Value> {
        let mut cmd = Command::new(&self.binary);
        cmd.args(args)
            .arg("--json")
            .current_dir(&self.paper)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        for (k, _) in std::env::vars_os() {
            if let Some(name) = k.to_str()
                && name.starts_with("VALENCY_")
            {
                cmd.env_remove(&k);
            }
        }
        cmd.env("HOME", &self.home)
            .env("USERPROFILE", &self.home)
            .env("XDG_CONFIG_HOME", &self.home)
            .env("APPDATA", &self.home)
            .env("VALENCY_HUB_URL", &self.origin)
            .env("VALENCY_NO_UPDATE_CHECK", "1")
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1");
        if let Some(token) = token {
            cmd.env("VALENCY_TOKEN", token);
        }

        let mut child = cmd
            .spawn()
            .with_context(|| format!("spawning {} {:?}", self.binary.display(), args))?;
        if let Some(answers) = answers {
            let payload = serde_json::to_vec(answers)?;
            let mut stdin = child.stdin.take().context("opening child stdin")?;
            stdin.write_all(&payload)?;
        } else {
            drop(child.stdin.take());
        }
        let output = child.wait_with_output()?;
        let code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        ensure!(
            code == expected_code,
            "valency {args:?} exited {code} (expected {expected_code})\nstderr:\n{stderr}\nstdout:\n{stdout}"
        );
        let parsed: Value = serde_json::from_str(&stdout).with_context(|| {
            format!(
                "parsing JSON stdout from valency {args:?}\nstdout:\n{stdout}\nstderr:\n{stderr}"
            )
        })?;
        ensure!(
            parsed.is_object(),
            "expected JSON object stdout from valency {args:?}, got {parsed}"
        );
        Ok(parsed)
    }
}

fn resolve_binary(binary: &Path) -> Result<PathBuf> {
    if binary.exists() {
        return binary
            .canonicalize()
            .with_context(|| format!("resolving {}", binary.display()));
    }
    if !std::env::consts::EXE_SUFFIX.is_empty() && binary.extension().is_none() {
        let mut with_ext = binary.as_os_str().to_os_string();
        with_ext.push(std::env::consts::EXE_SUFFIX);
        let candidate = PathBuf::from(with_ext);
        if candidate.exists() {
            return candidate
                .canonicalize()
                .with_context(|| format!("resolving {}", candidate.display()));
        }
    }
    bail!("CLI binary not found at {}", binary.display())
}
