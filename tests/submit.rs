use std::fs;
use std::path::Path;
use std::process::{Command as Process, Output, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{body_json, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SUBMISSION: &str = "7c1e2f4a-3b5d-4e6f-8a9b-0c1d2e3f4a5b";
const WORK: &str = "0b6f3c2d-1e4f-4a5b-9c8d-7e6f5a4b3c2d";

fn example(name: &str) -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"][name]["examples"][0].clone()
}

const NO_REVIEW_CHOICE: &str = "No review or DOI choice is saved in valency.toml, so this run \
                                leaves the upload's choices on Hub as they are. To choose for one \
                                run, pass --review-choice; for every upload from this folder, run \
                                valency init or add review_choice to valency.toml.";

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

fn folder(hub: &str) -> TempDir {
    let dir = TempDir::new().unwrap();
    copy_dir(Path::new("tests/fixtures/paper"), dir.path());
    let example = include_str!("fixtures/answers/example.toml");
    let answers = &example[..example.find("[hub]").unwrap()];
    fs::write(dir.path().join("valency.toml"), format!("{answers}{hub}")).unwrap();
    dir
}

fn home_without_config() -> std::path::PathBuf {
    std::env::temp_dir().join("valency-submit-tests-no-home")
}

fn valency(server: &MockServer, dir: &TempDir, args: &[&str]) -> Process {
    let mut cmd = Process::cargo_bin("valency").unwrap();
    cmd.args(args)
        .env("HOME", home_without_config())
        .env("APPDATA", home_without_config())
        .current_dir(dir.path())
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", "tok_test")
        .stdin(Stdio::null());
    cmd
}

fn submission(status: &str) -> Value {
    let mut body = example("SubmissionStatusV1");
    body["status"] = status.into();
    if status != "finalized" {
        body["work_id"] = Value::Null;
        body["document"] = Value::Null;
    }
    body
}

async fn reply(server: &MockServer, verb: &str, route: &str, status: u16, body: Option<Value>) {
    let template = match body {
        Some(body) => ResponseTemplate::new(status).set_body_json(body),
        None => ResponseTemplate::new(status),
    };
    Mock::given(method(verb))
        .and(path(format!("/api/cli/v1/{route}")))
        .respond_with(template)
        .mount(server)
        .await;
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8(bytes.to_vec()).unwrap()
}

/// Hub for one submission that goes from create to finalized.
async fn finalizes_one(server: &MockServer) {
    let mut created = example("CreatedV1");
    created["id"] = SUBMISSION.into();
    created["upload"]["url"] = format!("{}/bucket", server.uri()).into();
    reply(server, "POST", "check", 204, None).await;
    reply(server, "POST", "submissions", 201, Some(created)).await;
    Mock::given(method("POST"))
        .and(path("/bucket"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/cli/v1/submissions/{SUBMISSION}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(submission("ready_to_finalize")))
        .up_to_n_times(2)
        .mount(server)
        .await;
    reply(
        server,
        "GET",
        &format!("submissions/{SUBMISSION}"),
        200,
        Some(submission("finalized")),
    )
    .await;
    reply(
        server,
        "GET",
        &format!("submissions/{SUBMISSION}/metadata"),
        200,
        Some(example("MetadataReadV1")),
    )
    .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/api/cli/v1/submissions/{SUBMISSION}")))
        .and(header("if-match", "\"5d41402abc4b2a76b9719d911017c592\""))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(server)
        .await;
    reply(
        server,
        "POST",
        &format!("submissions/{SUBMISSION}/finalize"),
        200,
        Some(submission("finalized")),
    )
    .await;
}

#[tokio::test]
async fn a_ready_folder_is_finalized_in_one_run() {
    let server = MockServer::start().await;
    finalizes_one(&server).await;
    let dir = folder("");

    let out = valency(&server, &dir, &["submit", "--json"])
        .output()
        .unwrap();

    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let url = format!("https://hub.valency.io/submit/continue/{SUBMISSION}");
    let lines: Vec<_> = stderr.lines().collect();
    assert_eq!(lines[0], format!("Created submission 7c1e2f4a — {url}"));
    assert!(lines[1].starts_with("Uploading "), "{stderr}");
    assert_eq!(
        &lines[2..],
        [
            "Saved your answers",
            NO_REVIEW_CHOICE,
            &format!("Finalized. Preview and publish it on Hub: {url}"),
            "The full render is still running; the preview appears at the same link when it's done.",
        ]
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({ "status": "finalized", "submission_id": SUBMISSION, "review_url": url,
                "work_id": WORK, "document": "processing",
                "finalized_by": "this_run", "review_choice": null })
    );
    let toml = fs::read_to_string(dir.path().join("valency.toml")).unwrap();
    assert!(
        toml.trim_end().ends_with(&format!(
            "[hub] # written by `valency submit`; delete it to submit as a new paper\nwork = \"{WORK}\""
        )),
        "{toml}"
    );
}

/// For a valency.toml an older version wrote.
#[tokio::test]
async fn in_a_repository_submit_keeps_valency_toml_out_of_git() {
    let server = MockServer::start().await;
    finalizes_one(&server).await;
    let dir = folder("");
    let git = Process::new("git")
        .current_dir(dir.path())
        .args(["init", "--quiet"])
        .status()
        .unwrap();
    assert!(git.success());

    let out = valency(&server, &dir, &["submit", "--json"])
        .output()
        .unwrap();

    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert_eq!(
        stderr.matches("Added valency.toml to .gitignore").count(),
        1,
        "{stderr}"
    );
    assert!(
        fs::read_to_string(dir.path().join(".gitignore"))
            .unwrap()
            .ends_with("# Holds author emails\nvalency.toml\n")
    );
}

#[tokio::test]
async fn in_review_with_no_terminal_needs_yes() {
    let server = MockServer::start().await;
    reply(
        &server,
        "GET",
        &format!("submissions/{SUBMISSION}"),
        200,
        Some(submission("ready_to_finalize")),
    )
    .await;
    let dir = folder(&format!("[hub]\nsubmission = \"{SUBMISSION}\"\n"));

    let out = valency(&server, &dir, &["submit", "--json"])
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(2));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "confirmation_needed");
}

#[tokio::test]
async fn yes_finishes_work_in_review_without_a_terminal() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path(format!("/api/cli/v1/submissions/{SUBMISSION}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(submission("ready_to_finalize")))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    reply(
        &server,
        "GET",
        &format!("submissions/{SUBMISSION}"),
        200,
        Some(submission("finalized")),
    )
    .await;
    reply(
        &server,
        "GET",
        &format!("submissions/{SUBMISSION}/metadata"),
        200,
        Some(example("MetadataReadV1")),
    )
    .await;
    Mock::given(method("PATCH"))
        .and(path(format!("/api/cli/v1/submissions/{SUBMISSION}")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/cli/v1/submissions/{SUBMISSION}/finalize"
        )))
        .respond_with(ResponseTemplate::new(200).set_body_json(submission("finalized")))
        .expect(1)
        .mount(&server)
        .await;
    let dir = folder(&format!("[hub]\nsubmission = \"{SUBMISSION}\"\n"));

    let out = valency(&server, &dir, &["submit", "--json", "--yes"])
        .output()
        .unwrap();

    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("Edits made in the Hub wizard will be replaced. yes (--yes)"),
        "{stderr}"
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["status"], "finalized");
}

/// Hub's duplicate question: an unattended run stops for the researcher, and the run with their
/// answer sends it through Hub's answer route, then finalizes.
#[tokio::test]
async fn hubs_duplicate_question_is_answered_on_the_run_that_gives_the_answer() {
    const FINDING: &str = "5d1c1d8e-3b0a-4f0e-9d63-0f4a6a6f2b11";
    let server = MockServer::start().await;
    reply(
        &server,
        "GET",
        &format!("submissions/{SUBMISSION}"),
        200,
        Some(submission("ready_to_finalize")),
    )
    .await;
    reply(
        &server,
        "GET",
        &format!("submissions/{SUBMISSION}/metadata"),
        200,
        Some(example("MetadataReadV1")),
    )
    .await;
    reply(
        &server,
        "PATCH",
        &format!("submissions/{SUBMISSION}"),
        204,
        None,
    )
    .await;
    let question = json!({ "error": {
        "code": "finalize_refused",
        "message": "Hub has a question about this submission. Answer it on Hub, then finalize again.",
        "reason": "integrity_response_required",
        "notice_status": "unanswered",
        "finding_id": FINDING,
        "allowed_answers": [
            { "answer": "new_version", "note_required": false },
            { "answer": "different_work", "note_required": true },
        ],
        "match": { "relationship": "own_work", "work": {
            "id": WORK, "title": "Seasonal drift of freshwater lenses", "state": "PUBLISHED",
            "valency_identifier": "W_7h3pd2qa", "version_number": 1,
        }},
    }});
    let finalize = format!("/api/cli/v1/submissions/{SUBMISSION}/finalize");
    Mock::given(method("POST"))
        .and(path(finalize.clone()))
        .respond_with(ResponseTemplate::new(422).set_body_json(question))
        .up_to_n_times(2)
        .expect(2)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(finalize))
        .respond_with(ResponseTemplate::new(200).set_body_json(submission("finalized")))
        .expect(1)
        .mount(&server)
        .await;
    let mut answered = example("IntegrityAnsweredV1");
    answered["answer"] = "different_work".into();
    answered["version_of"] = Value::Null;
    answered["submission"] = submission("ready_to_finalize");
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/cli/v1/submissions/{SUBMISSION}/integrity-answer"
        )))
        .and(body_json(json!({
            "finding_id": FINDING,
            "answer": "different_work",
            "note": "A methods note.",
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(answered))
        .expect(1)
        .mount(&server)
        .await;
    let dir = folder(&format!("[hub]\nsubmission = \"{SUBMISSION}\"\n"));

    let first = valency(&server, &dir, &["submit", "--json", "--yes"])
        .output()
        .unwrap();
    assert_eq!(first.status.code(), Some(2), "{}", text(&first.stderr));
    let body: Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(body["error"]["code"], "confirmation_needed");
    assert_eq!(
        body["error"]["answer_with"],
        format!("--answer-duplicate <new-version|different-work> --duplicate-work {WORK}")
    );

    let second = valency(
        &server,
        &dir,
        &[
            "submit",
            "--json",
            "--yes",
            "--answer-duplicate",
            "different-work",
            "--duplicate-work",
            WORK,
            "--duplicate-note",
            "  A methods note.  ",
        ],
    )
    .output()
    .unwrap();
    let stderr = text(&second.stderr);
    assert_eq!(second.status.code(), Some(0), "{stderr}");
    assert!(
        stderr.contains("Answered Hub's question: It's a different work."),
        "{stderr}"
    );
    let body: Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(body["status"], "finalized");
}

#[test]
fn the_answer_flags_need_the_work_they_are_about() {
    let dir = folder("");
    let out = Process::cargo_bin("valency")
        .unwrap()
        .args(["submit", "--answer-duplicate", "new-version"])
        .env("HOME", home_without_config())
        .env("APPDATA", home_without_config())
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        text(&out.stderr).contains("--duplicate-work"),
        "{}",
        text(&out.stderr)
    );
}

#[cfg(unix)]
#[tokio::test]
async fn ctrl_c_during_the_parse_exits_75_with_the_link() {
    let server = MockServer::start().await;
    reply(
        &server,
        "GET",
        &format!("submissions/{SUBMISSION}"),
        200,
        Some(submission("processing")),
    )
    .await;
    let dir = folder(&format!("[hub]\nsubmission = \"{SUBMISSION}\"\n"));
    let mut child = valency(&server, &dir, &["submit", "--json"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let waiting = Instant::now();
    while server
        .received_requests()
        .await
        .unwrap_or_default()
        .is_empty()
    {
        assert!(
            child.try_wait().unwrap().is_none(),
            "valency exited before reading Hub"
        );
        assert!(
            waiting.elapsed() < Duration::from_secs(10),
            "valency never read Hub"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    let sent = Instant::now();
    let kill = Process::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(kill.success());
    let out: Output = tokio::task::spawn_blocking(|| child.wait_with_output())
        .await
        .unwrap()
        .unwrap();

    assert!(
        sent.elapsed() < Duration::from_secs(2),
        "took {:?} to stop",
        sent.elapsed()
    );
    assert_eq!(out.status.code(), Some(75), "{}", text(&out.stderr));
    let url = format!("https://hub.valency.io/submit/continue/{SUBMISSION}");
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({ "status": "incomplete", "review_url": url, "reason": "interrupted",
                "next": "Run the same command again; it continues where this run stopped.",
                "retry": true, "who": "agent" })
    );
    assert!(text(&out.stderr).ends_with(&format!(
        "Stopped before it finished.\nThe submission: {url}\n\
         Run the same command again; it continues where this run stopped.\n"
    )));
}

#[tokio::test]
async fn the_wait_limit_exits_75() {
    let server = MockServer::start().await;
    reply(
        &server,
        "GET",
        &format!("submissions/{SUBMISSION}"),
        200,
        Some(submission("uploaded")),
    )
    .await;
    let dir = folder(&format!("[hub]\nsubmission = \"{SUBMISSION}\"\n"));

    let out = valency(&server, &dir, &["submit", "--json", "--wait", "1s"])
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(75));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["reason"], "wait_expired");
}

#[tokio::test]
async fn cloudflares_rate_limit_is_waited_out_then_reported() {
    let server = MockServer::start().await;
    let limited = |seconds: &str| {
        ResponseTemplate::new(429)
            .insert_header("retry-after", seconds)
            .set_body_json(json!({ "error": "rate limited" }))
    };
    Mock::given(path(format!("/api/cli/v1/works/{WORK}")))
        .respond_with(limited("0"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let mut work = example("WorkV1");
    work["raw_sha256"] = Value::Null;
    work["removed"] = true.into();
    reply(&server, "GET", &format!("works/{WORK}"), 200, Some(work)).await;
    let dir = folder(&format!("[hub]\nwork = \"{WORK}\"\n"));

    let out = valency(&server, &dir, &["submit", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    assert_eq!(server.received_requests().await.unwrap().len(), 2);

    server.reset().await;
    Mock::given(path(format!("/api/cli/v1/works/{WORK}")))
        .respond_with(limited("3600"))
        .mount(&server)
        .await;
    let out = valency(&server, &dir, &["submit", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(75));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({ "status": "incomplete", "review_url": null, "reason": "rate_limited",
                "next": "Wait a minute or two, then run the same command again.",
                "retry": true, "who": "agent" })
    );
    assert_eq!(
        text(&out.stderr),
        "Hub is rate limiting requests (rate_limited).\n\
         Wait a minute or two, then run the same command again.\n"
    );
}

#[tokio::test]
async fn the_submission_cap_exits_1_with_the_wait_and_creates_once() {
    let server = MockServer::start().await;
    reply(&server, "POST", "check", 204, None).await;
    Mock::given(method("POST"))
        .and(path("/api/cli/v1/submissions"))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "18000")
                .set_body_json(json!({ "error": {
                    "code": "submission_cap_reached",
                    "message": "This account has made the most submissions Hub takes in a day.",
                    "cap": 1000,
                }})),
        )
        .expect(1)
        .mount(&server)
        .await;
    let dir = folder("");

    let out = valency(&server, &dir, &["submit", "--json"])
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(1), "{}", text(&out.stderr));
    assert!(
        text(&out.stderr).contains("Submit again in 5 hours."),
        "{}",
        text(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "submission_cap_reached");
    assert_eq!(body["error"]["retry_after"], 18000);
    assert_eq!(body["error"]["retry"], false);
    assert_eq!(body["error"]["who"], "researcher");
}

/// Two papers in one repository, each run from the repository's root with its folder as DIR.
#[tokio::test]
async fn dir_runs_each_paper_of_a_repo_from_its_root() {
    let server = MockServer::start().await;
    finalizes_one(&server).await;
    let mut account = example("WhoAmIV1");
    account["hub_origin"] = "https://hub.staging.valency.io/".into();
    reply(&server, "GET", "whoami", 200, Some(account)).await;
    let mut work = example("WorkV1");
    work["id"] = WORK.into();
    reply(&server, "GET", &format!("works/{WORK}"), 200, Some(work)).await;
    let repo = TempDir::new().unwrap();
    let example = include_str!("fixtures/answers/example.toml");
    let answers = &example[..example.find("[hub]").unwrap()];
    for paper in ["works/ice-trends", "works/tide-engines"] {
        let dir = repo.path().join(paper);
        copy_dir(Path::new("tests/fixtures/paper"), &dir);
        fs::write(dir.join("valency.toml"), answers).unwrap();
    }
    fs::write(repo.path().join("notes.txt"), "not part of either paper").unwrap();
    fs::write(repo.path().join("works/tide-engines/.hubignore"), "*.bib\n").unwrap();
    let tide_toml = fs::read(repo.path().join("works/tide-engines/valency.toml")).unwrap();
    let run = |args: &[&str]| {
        let mut cmd = Process::cargo_bin("valency").unwrap();
        cmd.args(args)
            .env("HOME", home_without_config())
            .env("APPDATA", home_without_config())
            .current_dir(repo.path())
            .env("VALENCY_HUB_URL", server.uri())
            .env("VALENCY_TOKEN", "tok_test")
            .stdin(Stdio::null());
        cmd.output().unwrap()
    };

    let out = run(&["submit", "--dry-run", "works/tide-engines", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let plan: Value = serde_json::from_slice(&out.stdout).unwrap();
    let skipped: Vec<_> = plan["archive"]["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["path"].as_str().unwrap().to_owned())
        .collect();
    assert!(skipped.contains(&"refs.bib".to_owned()), "{skipped:?}");
    let files = plan["archive"]["files"].to_string();
    assert!(
        !files.contains("notes.txt") && !files.contains("ice-trends"),
        "{files}"
    );

    let out = run(&["submit", "works/ice-trends", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let ice = fs::read_to_string(repo.path().join("works/ice-trends/valency.toml")).unwrap();
    assert!(ice.contains(&format!("work = \"{WORK}\"")), "{ice}");
    assert_eq!(
        fs::read(repo.path().join("works/tide-engines/valency.toml")).unwrap(),
        tide_toml
    );
    assert!(!repo.path().join("valency.toml").exists());

    let out = run(&["status", "works/ice-trends", "--json"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (&status["status"], &status["work_id"]),
        (&json!("on_hub"), &json!(WORK))
    );
    let url = format!("https://hub.staging.valency.io/works/{WORK}/manage");
    assert_eq!(status["review_url"], url);
    assert!(text(&out.stderr).contains(&url));
    let by_id = run(&["status", "--work", WORK, "--json"]);
    assert_eq!(by_id.status.code(), Some(0), "{}", text(&by_id.stderr));
    assert_eq!(
        serde_json::from_slice::<Value>(&by_id.stdout).unwrap(),
        status
    );
}

#[test]
fn a_dir_that_isnt_a_folder_is_a_usage_error() {
    let repo = TempDir::new().unwrap();
    fs::write(repo.path().join("paper.pdf"), "%PDF").unwrap();
    for (args, what) in [
        (&["submit", "--dry-run", "missing"][..], "missing"),
        (&["status", "paper.pdf", "--json"], "paper.pdf"),
        (&["init", "--questions", "missing"], "missing"),
    ] {
        let out = Process::cargo_bin("valency")
            .unwrap()
            .args(args)
            .env("HOME", home_without_config())
            .env("APPDATA", home_without_config())
            .current_dir(repo.path())
            .env("VALENCY_TOKEN", "tok_test")
            .env("VALENCY_HUB_URL", "http://127.0.0.1:9")
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let stderr = text(&out.stderr);
        assert!(
            stderr.starts_with(&format!("Can't run in {what}: "))
                && stderr.contains("(dir_invalid)"),
            "{stderr}"
        );
    }
}

#[tokio::test]
async fn a_folder_with_no_files_to_send_is_refused_before_any_request() {
    let server = MockServer::start().await;
    let dir = folder("");
    fs::write(dir.path().join(".hubignore"), "*\n").unwrap();

    for json in [false, true] {
        let mut cmd = valency(&server, &dir, &["submit", "--yes"]);
        if json {
            cmd.arg("--json");
        }
        let out = cmd.output().unwrap();
        assert_eq!(out.status.code(), Some(2), "json: {json}");
        if json {
            let error: Value = serde_json::from_slice(&out.stdout).unwrap();
            assert_eq!(error["error"]["code"], "archive_empty");
            assert_eq!(error["error"]["retry"], false);
        } else {
            let stderr = text(&out.stderr);
            assert!(stderr.contains("(archive_empty)"), "{stderr}");
        }
    }

    assert!(server.received_requests().await.unwrap().is_empty());
    assert!(
        !fs::read_to_string(dir.path().join("valency.toml"))
            .unwrap()
            .contains("[hub]")
    );
}

fn folder_choosing(choice: &str) -> TempDir {
    let dir = folder("");
    let toml = dir.path().join("valency.toml");
    let text = fs::read_to_string(&toml).unwrap().replacen(
        "schema_version = 1\n",
        &format!("schema_version = 1\nreview_choice = \"{choice}\"\n"),
        1,
    );
    fs::write(toml, text).unwrap();
    dir
}

#[tokio::test]
async fn a_saved_review_choice_is_sent_to_hub_before_finalize() {
    let server = MockServer::start().await;
    finalizes_one(&server).await;
    Mock::given(method("PUT"))
        .and(path(format!(
            "/api/cli/v1/submissions/{SUBMISSION}/review-choice"
        )))
        .and(body_json(json!({ "review": true, "doi": true })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "review": true, "doi": true, "review_request_id": null,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = folder_choosing("review_and_doi");

    let out = valency(&server, &dir, &["submit", "--json"])
        .output()
        .unwrap();

    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["status"], "finalized");
    assert_eq!(
        body["review_choice"],
        json!({ "review_requested": true, "doi_requested": true, "review_request_id": null,
                "source": "valency_toml" })
    );
    let sent: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect();
    let at = |route: &str| {
        sent.iter()
            .position(|s| s == route)
            .unwrap_or_else(|| panic!("{route}: {sent:?}"))
    };
    let put = at(&format!(
        "PUT /api/cli/v1/submissions/{SUBMISSION}/review-choice"
    ));
    assert!(
        at(&format!("PATCH /api/cli/v1/submissions/{SUBMISSION}")) < put,
        "{sent:?}"
    );
    assert!(
        put < at(&format!(
            "POST /api/cli/v1/submissions/{SUBMISSION}/finalize"
        )),
        "{sent:?}"
    );
}

#[tokio::test]
async fn a_valency_toml_from_0_1_0_submits_without_a_review_choice() {
    let server = MockServer::start().await;
    finalizes_one(&server).await;
    let dir = folder("");
    let old = include_str!("fixtures/answers/v0.1.0.toml");
    let unlinked = &old[..old.find("[hub]").unwrap()];
    fs::write(dir.path().join("valency.toml"), unlinked).unwrap();

    let out = valency(&server, &dir, &["submit", "--json"])
        .output()
        .unwrap();

    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains(NO_REVIEW_CHOICE), "{stderr}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["review_choice"], Value::Null);
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|r| !r.url.path().ends_with("/review-choice")),
        "{requests:?}"
    );
}

#[tokio::test]
async fn the_review_choice_flag_beats_the_file_for_this_run_and_leaves_the_file_as_it_is() {
    let server = MockServer::start().await;
    finalizes_one(&server).await;
    Mock::given(method("PUT"))
        .and(path(format!(
            "/api/cli/v1/submissions/{SUBMISSION}/review-choice"
        )))
        .and(body_json(json!({ "review": false, "doi": false })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "review": false, "doi": false, "review_request_id": null,
        })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = folder_choosing("review_and_doi");

    let out = valency(
        &server,
        &dir,
        &["submit", "--json", "--review-choice", "neither"],
    )
    .output()
    .unwrap();

    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        body["review_choice"],
        json!({ "review_requested": false, "doi_requested": false, "review_request_id": null,
                "source": "flag" })
    );
    let toml = fs::read_to_string(dir.path().join("valency.toml")).unwrap();
    assert!(
        toml.contains("review_choice = \"review_and_doi\"\n"),
        "{toml}"
    );
}

#[tokio::test]
async fn an_unknown_review_choice_is_a_usage_error_before_any_request() {
    let server = MockServer::start().await;
    let dir = folder_choosing("review_and_doi");

    let out = valency(&server, &dir, &["submit", "--review-choice", "maybe"])
        .output()
        .unwrap();

    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("invalid value 'maybe' for '--review-choice")
            && stderr.contains("review_and_doi, review_only, neither"),
        "{stderr}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn a_config_toml_valency_cant_read_stops_submit_before_hub() {
    let dir = folder("");
    let home = TempDir::new().unwrap();
    for config in [
        home.path().join(".config/valency"),
        home.path().join("valency"),
    ] {
        fs::create_dir_all(&config).unwrap();
        fs::write(config.join("config.toml"), "stale_pdf = \"sometimes\"\n").unwrap();
    }
    let out = Process::cargo_bin("valency")
        .unwrap()
        .args(["submit", "--json"])
        .env("HOME", home.path())
        .env("APPDATA", home.path())
        .env("VALENCY_TOKEN", "tok_test")
        .env("VALENCY_HUB_URL", "http://127.0.0.1:9")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "config_invalid");
    assert!(
        body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("config.toml"),
        "{body}"
    );
}
