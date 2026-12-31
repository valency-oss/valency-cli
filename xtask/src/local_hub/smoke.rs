use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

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
    let valid_check = serde_json::to_vec(&contract.example("CheckV1")?)?;
    contract
        .route("POST", "/api/cli/v1/check", &headers, &valid_check)
        .context("contract.route rejected valid CheckV1 example")?;
    let valid_whoami = contract.example("WhoAmIV1")?;
    contract
        .validate_reply("GET", "/api/cli/v1/whoami", 200, Some(&valid_whoami))
        .context("contract.validate_reply rejected valid WhoAmIV1 example")?;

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
    ensure!(
        server.rejected_invalid_tokens() == 1,
        "expected fixture to reject Bearer invalid with 401 (count={})",
        server.rejected_invalid_tokens()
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

    let checks_before = server.check_calls();
    let dry_run = runner.run(&["submit", "--dry-run"], 0, Some("tok_fixture"), None)?;
    ensure!(
        dry_run.get("status").and_then(Value::as_str) == Some("ready"),
        "expected dry-run ready, got {dry_run}"
    );
    ensure!(
        server.check_calls() > checks_before,
        "expected dry-run to call POST /api/cli/v1/check"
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

    let in_flight = runner.run(&["reviews", "request"], 0, Some("tok_fixture"), None)?;
    ensure!(
        in_flight.get("status").and_then(Value::as_str) == Some("existing")
            && in_flight.get("retry").and_then(Value::as_bool) == Some(true)
            && in_flight
                .get("next")
                .and_then(Value::as_str)
                .is_some_and(|n| n.contains("valency reviews status") && n.contains("--wait")),
        "expected in-flight existing status recommending wait, got {in_flight}"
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
    let requested = runner.run(
        &["reviews", "request", "--version", version_id],
        0,
        Some("tok_fixture"),
        None,
    )?;
    ensure!(
        requested.get("status").and_then(Value::as_str) == Some("existing")
            && requested.get("retry").and_then(Value::as_bool) == Some(false)
            && requested.get("next").and_then(Value::as_str).is_some_and(
                |n| n.contains(&format!("valency reviews show --version {version_id}"))
            ),
        "expected delivered existing status recommending show, got {requested}"
    );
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

    review_uploads(&runner)
}

fn review_uploads(runner: &Runner) -> Result<()> {
    let folder = runner.home.join("reviews");
    fs::create_dir_all(&folder)?;
    let good = folder.join("a.json");
    fs::write(&good, r#"{"review_id": "r-1", "findings": {}}"#)?;
    fs::write(folder.join("b.json"), r#"{"review_id": "r-2"}"#)?;
    let folder = folder.to_str().context("a UTF-8 temp folder")?;
    let good = good.to_str().context("a UTF-8 temp folder")?;
    let page = "https://hub.valency.io/saved/3e2d1c0b-9a8f-4e7d-8c6b-5a4f3e2d1c0b";
    let upload = |path, code, token| {
        let args = ["reviews", "upload", path, "--collection", page];
        runner.run(&args, code, Some(token), None)
    };

    let unapproved = upload(folder, 1, "tok_not_approved")?;
    ensure!(
        unapproved["error"]["code"] == "review_upload_not_granted",
        "expected review_upload_not_granted, got {unapproved}"
    );
    let mixed = upload(folder, 1, "tok_fixture")?;
    ensure!(
        mixed["status"] == "some_refused"
            && mixed["files"][0]["outcome"] == "stored"
            && mixed["files"][1]["error"]["code"] == "invalid_ocrs",
        "expected one stored and one refused file, got {mixed}"
    );
    let again = upload(good, 0, "tok_fixture")?;
    ensure!(
        again["files"][0]["outcome"] == "already_uploaded",
        "expected the same file to be stored once, got {again}"
    );

    let list = ["reviews", "uploads", "--collection", page];
    let listed = runner.run(&list, 0, Some("tok_fixture"), None)?;
    ensure!(
        listed["uploads"].as_array().is_some_and(|u| u.len() == 1)
            && listed["uploads"][0]["upload_id"] == mixed["upload_id"],
        "expected the one upload that stored a review, got {listed}"
    );
    let id = mixed["upload_id"].as_str().context("missing upload_id")?;
    let remove = |code, yes: &[&str]| {
        let args = [&["reviews", "remove-upload", id], yes].concat();
        runner.run(&args, code, Some("tok_fixture"), None)
    };
    let unasked = remove(2, &[])?;
    ensure!(
        unasked["error"]["code"] == "confirmation_needed",
        "expected confirmation_needed without --yes, got {unasked}"
    );
    let removed = remove(0, &["--yes"])?;
    ensure!(
        removed["status"] == "removed" && removed["reviews"] == 1,
        "expected one removed review, got {removed}"
    );
    let gone = remove(1, &["--yes"])?;
    ensure!(
        gone["error"]["code"] == "review_upload_not_found",
        "expected a repeated removal to find nothing, got {gone}"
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
                && name
                    .as_bytes()
                    .get(..8)
                    .is_some_and(|prefix| prefix.eq_ignore_ascii_case(b"VALENCY_"))
            {
                cmd.env_remove(&k);
            }
        }
        cmd.env_remove("VALENCY_TOKEN")
            .env("HOME", &self.home)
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

        let stdin_bytes = match answers {
            Some(answers) => Some(serde_json::to_vec(answers)?),
            None => None,
        };
        let output = run_command_with_timeout(
            &mut cmd,
            stdin_bytes.as_deref(),
            Duration::from_secs(15),
            &format!("valency {args:?}"),
        )?;
        let code = output.status.code().unwrap_or(-1);
        let stdout_lossy = String::from_utf8_lossy(&output.stdout);
        let stderr_lossy = String::from_utf8_lossy(&output.stderr);
        ensure!(
            code == expected_code,
            "valency {args:?} exited {code} (expected {expected_code})\nstderr:\n{stderr_lossy}\nstdout:\n{stdout_lossy}"
        );
        let parsed: Value = serde_json::from_slice(&output.stdout).with_context(|| {
            format!(
                "parsing JSON stdout from valency {args:?}\nstdout:\n{stdout_lossy}\nstderr:\n{stderr_lossy}"
            )
        })?;
        ensure!(
            parsed.is_object(),
            "expected JSON object stdout from valency {args:?}, got {parsed}"
        );
        Ok(parsed)
    }
}

struct CommandOutput {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

struct PipeDrain {
    buf: Arc<Mutex<Vec<u8>>>,
    done: mpsc::Receiver<std::result::Result<(), String>>,
}

impl PipeDrain {
    fn spawn(mut reader: impl Read + Send + 'static) -> Self {
        let buf = Arc::new(Mutex::new(Vec::new()));
        let buf_clone = Arc::clone(&buf);
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            let result = loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break Ok(()),
                    Ok(n) => {
                        if let Ok(mut guard) = buf_clone.lock() {
                            guard.extend_from_slice(&chunk[..n]);
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(err) => break Err(err.to_string()),
                }
            };
            let _ = tx.send(result);
        });
        Self { buf, done: rx }
    }

    fn finish(self, deadline: Instant) -> Result<(Vec<u8>, bool)> {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let closed = match self.done.recv_timeout(remaining) {
            Ok(Ok(())) => true,
            Ok(Err(err)) => bail!("reading child pipe failed: {err}"),
            Err(mpsc::RecvTimeoutError::Timeout) => false,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                bail!("child pipe reader thread terminated unexpectedly")
            }
        };
        let bytes = self.buf.lock().map(|g| g.clone()).unwrap_or_default();
        Ok((bytes, closed))
    }
}

struct ChildGuard(std::process::Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn run_command_with_timeout(
    cmd: &mut Command,
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
    label: &str,
) -> Result<CommandOutput> {
    let mut child = ChildGuard(cmd.spawn().with_context(|| format!("spawning {label}"))?);
    if let Some(payload) = stdin_bytes {
        let mut stdin = child.0.stdin.take().context("opening child stdin")?;
        stdin.write_all(payload)?;
    } else {
        drop(child.0.stdin.take());
    }

    let stdout_drain = PipeDrain::spawn(child.0.stdout.take().context("opening child stdout")?);
    let stderr_drain = PipeDrain::spawn(child.0.stderr.take().context("opening child stderr")?);

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let Some(status) = child.0.try_wait()? {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.0.kill();
            let _ = child.0.wait();
            let drain_deadline = Instant::now() + Duration::from_millis(200);
            let (stdout, _) = stdout_drain.finish(drain_deadline).unwrap_or_default();
            let (stderr, _) = stderr_drain.finish(drain_deadline).unwrap_or_default();
            bail!(
                "{label} timed out after {}s\nstderr:\n{}\nstdout:\n{}",
                timeout.as_secs_f64(),
                String::from_utf8_lossy(&stderr),
                String::from_utf8_lossy(&stdout)
            );
        }
        thread::sleep(Duration::from_millis(20));
    };

    let (stdout, stdout_closed) = stdout_drain.finish(deadline)?;
    let (stderr, stderr_closed) = stderr_drain.finish(deadline)?;
    if !stdout_closed || !stderr_closed {
        bail!(
            "{label} left stdout or stderr open past {}s\nstderr:\n{}\nstdout:\n{}",
            timeout.as_secs_f64(),
            String::from_utf8_lossy(&stderr),
            String::from_utf8_lossy(&stdout)
        );
    }

    Ok(CommandOutput {
        status,
        stdout,
        stderr,
    })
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(unix)]
    fn inherited_open_pipe_times_out_promptly() {
        let dir = TempDir::new().expect("tempdir");
        let pidfile = dir.path().join("holder.pid");
        let mut cmd = Command::new("sh");
        cmd.args([
            "-c",
            "sleep 30 & echo $! > \"$1\"; printf partial; exit 0",
            "--",
            pidfile.to_str().expect("utf8 path"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        let start = Instant::now();
        let err = run_command_with_timeout(&mut cmd, None, Duration::from_millis(250), "sh test")
            .err()
            .expect("expected pipe-drain timeout error");
        if let Ok(pid) = fs::read_to_string(&pidfile) {
            let pid = pid.trim();
            if !pid.is_empty() {
                let _ = Command::new("kill").args(["-TERM", pid]).status();
            }
        }
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "timeout took too long: {:?}",
            start.elapsed()
        );
        assert!(
            err.to_string().contains("left stdout or stderr open"),
            "{err}"
        );
        assert!(err.to_string().contains("partial"), "{err}");
    }
}
