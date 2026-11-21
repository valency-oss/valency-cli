use std::fs;
use std::path::Path;
use std::process::{Command as Process, Output, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SUBMISSION: &str = "7c1e2f4a-3b5d-4e6f-8a9b-0c1d2e3f4a5b";
const WORK: &str = "0b6f3c2d-1e4f-4a5b-9c8d-7e6f5a4b3c2d";

fn example(name: &str) -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"][name]["examples"][0].clone()
}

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

fn valency(server: &MockServer, dir: &TempDir, args: &[&str]) -> Process {
    let mut cmd = Process::cargo_bin("valency").unwrap();
    cmd.args(args)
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

#[tokio::test]
async fn a_ready_folder_is_finalized_in_one_run() {
    let server = MockServer::start().await;
    let mut created = example("CreatedV1");
    created["id"] = SUBMISSION.into();
    created["upload"]["url"] = format!("{}/bucket", server.uri()).into();
    reply(&server, "POST", "check", 204, None).await;
    reply(&server, "POST", "submissions", 201, Some(created)).await;
    Mock::given(method("POST"))
        .and(path("/bucket"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(format!("/api/cli/v1/submissions/{SUBMISSION}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(submission("ready_to_finalize")))
        .up_to_n_times(2)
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
        .and(header("if-match", "\"5d41402abc4b2a76b9719d911017c592\""))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    reply(
        &server,
        "POST",
        &format!("submissions/{SUBMISSION}/finalize"),
        200,
        Some(submission("finalized")),
    )
    .await;
    let dir = folder("");

    let out = valency(&server, &dir, &["submit", "--json"])
        .output()
        .unwrap();

    let stderr = text(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    let url = format!("https://hub.valency.io/submit/{SUBMISSION}");
    let lines: Vec<_> = stderr.lines().collect();
    assert_eq!(lines[0], format!("Created submission 7c1e2f4a — {url}"));
    assert!(lines[1].starts_with("Uploading "), "{stderr}");
    assert_eq!(
        &lines[2..],
        [
            "Saved your answers",
            &format!("Finalized. Preview and publish it on Hub: {url}"),
            "The full render is still running; the preview appears at the same link when it's done.",
        ]
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({ "status": "finalized", "review_url": url, "work_id": WORK, "document": "processing", "finalized_by": "this_run" })
    );
    let toml = fs::read_to_string(dir.path().join("valency.toml")).unwrap();
    assert!(
        toml.trim_end().ends_with(&format!(
            "[hub] # written by `valency submit`; delete it to submit as a new paper\nwork = \"{WORK}\""
        )),
        "{toml}"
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
    let url = format!("https://hub.valency.io/submit/{SUBMISSION}");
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
        text(&out.stderr).contains("Submit again in about 5 hours."),
        "{}",
        text(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "submission_cap_reached");
    assert_eq!(body["error"]["retry_after"], 18000);
    assert_eq!(body["error"]["retry"], false);
    assert_eq!(body["error"]["who"], "researcher");
}
