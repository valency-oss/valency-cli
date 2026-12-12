use std::fs;
use std::process::{Command as Process, Output, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const VERSION: &str = "64cc46fe-4739-47ed-9918-38a08c649407";
const REVIEW: &str = "53097077-186c-4952-8902-18d94b741c3b";
const SUBMISSION: &str = "7c1e2f4a-3b5d-4e6f-8a9b-0c1d2e3f4a5b";

fn example(name: &str) -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"][name]["examples"][0].clone()
}

fn snapshot() -> Value {
    let mut body = example("ReviewSnapshotV1");
    let weakness = body["items"][0]["findings"][0].clone();
    let mut question = weakness.clone();
    question["id"] = "question-1".into();
    question["kind"] = "question".into();
    question["severity"] = Value::Null;
    question["title"] = "What about a singular kernel?".into();
    question["responses"] = json!([]);
    let mut change = weakness.clone();
    change["id"] = "change-1".into();
    change["kind"] = "change".into();
    change["severity"] = "minor".into();
    change["title"] = "State the moment condition".into();
    change["responses"] = json!([]);
    change["suggested_edits"] =
        json!([{ "original": "For every sequence.", "replacement": "For bounded ones." }]);
    body["items"][0]["findings"] = json!([weakness, question, change]);
    body
}

fn running() -> Value {
    let mut body = example("ReviewSnapshotV1");
    body["request"]["status"] = "running".into();
    body["request"]["review_id"] = Value::Null;
    body["request"]["finished_at"] = Value::Null;
    body["review_ids"] = json!([]);
    body["items"] = Value::Null;
    body["responses_pending"] = false.into();
    body
}

fn status_view(mut body: Value) -> Value {
    body["items"] = Value::Null;
    body
}

fn valency(server: &MockServer, dir: &TempDir, args: &[&str]) -> Process {
    let mut cmd = Process::cargo_bin("valency").unwrap();
    cmd.args(args)
        .current_dir(dir.path())
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", "tok_test")
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("APPDATA", dir.path())
        .env("VALENCY_NO_UPDATE_CHECK", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null());
    cmd
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn one_object(out: &Output) -> Value {
    assert!(!out.stdout.contains(&0x1b), "{}", text(&out.stdout));
    let mut values = serde_json::Deserializer::from_slice(&out.stdout).into_iter::<Value>();
    let value = values
        .next()
        .unwrap_or_else(|| panic!("no JSON on stdout; stderr: {}", text(&out.stderr)))
        .unwrap();
    assert!(values.next().is_none(), "one object: {}", text(&out.stdout));
    value
}

async fn reads(server: &MockServer, view: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/api/cli/v1/work-versions/{VERSION}/reviews")))
        .and(query_param("view", view))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn ready_hub() -> MockServer {
    let server = MockServer::start().await;
    reads(&server, "full", snapshot()).await;
    reads(&server, "status", status_view(snapshot())).await;
    server
}

#[tokio::test]
async fn status_prints_one_object_with_every_key() {
    let server = ready_hub().await;
    let dir = TempDir::new().unwrap();

    let out = valency(
        &server,
        &dir,
        &["reviews", "status", "--version", VERSION, "--json"],
    )
    .output()
    .unwrap();

    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let body = one_object(&out);
    let mut keys: Vec<&str> = body
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "author_team",
            "counts",
            "filters",
            "items",
            "message",
            "next",
            "pre_request",
            "request",
            "responses_done",
            "responses_pending",
            "retry",
            "review_ids",
            "review_url",
            "status",
            "stop",
            "target",
            "title",
            "who",
        ]
    );
    assert_eq!(body["status"], "ready");
    assert_eq!(body["items"], Value::Null);
    assert_eq!(body["review_ids"], json!([REVIEW]));
    assert_eq!(body["target"]["work_version_id"], VERSION);
    assert_eq!(
        text(&out.stderr),
        "The review is ready.\nRun valency reviews show for this target to read the findings.\n"
    );
}

#[tokio::test]
async fn show_filters_and_expands_on_stdout_for_a_reader() {
    let server = ready_hub().await;
    let dir = TempDir::new().unwrap();

    let compact = valency(&server, &dir, &["reviews", "show", "--version", VERSION])
        .output()
        .unwrap();
    let needs = valency(
        &server,
        &dir,
        &[
            "reviews",
            "show",
            "--version",
            VERSION,
            "--needs-response",
            "--json",
        ],
    )
    .output()
    .unwrap();
    let one = valency(
        &server,
        &dir,
        &[
            "reviews",
            "show",
            "--version",
            VERSION,
            "--finding",
            "change-1",
        ],
    )
    .output()
    .unwrap();

    assert_eq!(compact.status.code(), Some(0));
    let compact = text(&compact.stdout);
    assert!(!compact.contains('\u{1b}'));
    assert!(
        compact
            .contains("  weakness-1  [MAJOR]  WILL ADDRESS  The bound needs a variance assumption"),
        "{compact}"
    );
    assert!(
        compact.contains("question-1  NEEDS RESPONSE  What about a singular kernel?"),
        "{compact}"
    );
    assert!(!compact.contains("Probability"), "{compact}");
    let needs = one_object(&needs);
    let ids: Vec<&str> = needs["items"][0]["findings"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["question-1", "change-1"]);
    assert_eq!(needs["counts"]["findings_total"], 3);
    assert_eq!(
        needs["filters"]["response_state"],
        json!(["needs_response"])
    );
    let one = text(&one.stdout);
    assert!(
        one.contains("        - For every sequence.\n        + For bounded ones."),
        "{one}"
    );
    assert!(!one.contains("weakness-1"), "{one}");
}

#[tokio::test]
async fn an_unknown_filter_value_or_id_is_a_usage_error() {
    let server = ready_hub().await;
    let dir = TempDir::new().unwrap();
    let bad_kind = valency(
        &server,
        &dir,
        &["reviews", "show", "--version", VERSION, "--kind", "praise"],
    )
    .output()
    .unwrap();
    let both = valency(
        &server,
        &dir,
        &[
            "reviews",
            "show",
            "--version",
            VERSION,
            "--severity",
            "major",
            "--min-severity",
            "minor",
        ],
    )
    .output()
    .unwrap();
    let unknown = valency(
        &server,
        &dir,
        &[
            "reviews",
            "show",
            "--version",
            VERSION,
            "--review",
            SUBMISSION,
            "--json",
        ],
    )
    .output()
    .unwrap();
    assert_eq!(bad_kind.status.code(), Some(2));
    assert_eq!(both.status.code(), Some(2));
    assert_eq!(unknown.status.code(), Some(2));
    assert_eq!(
        one_object(&unknown)["error"]["code"],
        "review_selection_invalid"
    );
}

#[tokio::test]
async fn no_target_is_a_usage_error_before_any_request() {
    let server = MockServer::start().await;
    let dir = TempDir::new().unwrap();
    let out = valency(&server, &dir, &["reviews", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(one_object(&out)["error"]["code"], "review_target_missing");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn the_hub_table_names_the_upload_in_dir() {
    let server = MockServer::start().await;
    Mock::given(path(format!(
        "/api/cli/v1/submissions/{SUBMISSION}/reviews"
    )))
    .respond_with(ResponseTemplate::new(200).set_body_json(status_view(snapshot())))
    .expect(1)
    .mount(&server)
    .await;
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("paper")).unwrap();
    fs::write(
        dir.path().join("paper/valency.toml"),
        format!("[hub]\nsubmission = \"{SUBMISSION}\"\n"),
    )
    .unwrap();
    let out = valency(&server, &dir, &["reviews", "status", "paper", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
}

#[tokio::test]
async fn the_wait_limit_exits_75_with_the_ids_to_wait_on() {
    let server = MockServer::start().await;
    reads(&server, "status", running()).await;
    let dir = TempDir::new().unwrap();

    let out = valency(
        &server,
        &dir,
        &[
            "reviews",
            "status",
            "--version",
            VERSION,
            "--wait",
            "1s",
            "--json",
        ],
    )
    .output()
    .unwrap();

    assert_eq!(out.status.code(), Some(75));
    let body = one_object(&out);
    assert_eq!(body["status"], "incomplete");
    assert_eq!(
        body["stop"],
        json!({ "reason": "wait_expired", "last_status": "running", "retry_after_seconds": null })
    );
    assert_eq!(
        (&body["retry"], &body["who"]),
        (&json!(true), &json!("agent"))
    );
    let next = body["next"].as_str().unwrap();
    assert!(
        next.contains(&format!("--version {VERSION} --request 2f1e0d9c")),
        "{next}"
    );
}

#[tokio::test]
async fn a_rate_limited_read_exits_75_with_hubs_wait() {
    let server = MockServer::start().await;
    Mock::given(path(format!("/api/cli/v1/work-versions/{VERSION}/reviews")))
        .respond_with(
            ResponseTemplate::new(429)
                .insert_header("retry-after", "30")
                .set_body_json(json!({ "error": "rate limited" })),
        )
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let out = valency(
        &server,
        &dir,
        &["reviews", "show", "--version", VERSION, "--json"],
    )
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(75));
    let body = one_object(&out);
    assert_eq!(body["stop"]["reason"], "rate_limited");
    assert_eq!(body["stop"]["retry_after_seconds"], 30);
    assert!(
        body["next"]
            .as_str()
            .unwrap()
            .starts_with("Wait 30 seconds"),
        "{body}"
    );
}

#[tokio::test]
async fn a_review_that_wont_arrive_exits_1_when_waiting() {
    let server = MockServer::start().await;
    let mut failed = running();
    failed["request"]["status"] = "failed".into();
    failed["request"]["failure_kind"] = "budget".into();
    reads(&server, "status", failed.clone()).await;
    let mut full = failed;
    full["items"] = json!([]);
    reads(&server, "full", full).await;
    let dir = TempDir::new().unwrap();
    for (args, code) in [
        (
            &[
                "reviews",
                "show",
                "--version",
                VERSION,
                "--json",
                "--wait",
                "5m",
            ][..],
            1,
        ),
        (&["reviews", "status", "--version", VERSION, "--json"], 0),
    ] {
        let out = valency(&server, &dir, args).output().unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}");
        let body = one_object(&out);
        assert_eq!(body["status"], "failed");
        assert_eq!(
            body["message"],
            "The review stopped after reaching its review budget."
        );
        assert_eq!(body["who"], "researcher");
    }
}

#[cfg(unix)]
#[tokio::test]
async fn ctrl_c_during_a_wait_exits_75() {
    let server = MockServer::start().await;
    reads(&server, "status", running()).await;
    let dir = TempDir::new().unwrap();
    let mut child = valency(
        &server,
        &dir,
        &[
            "reviews",
            "status",
            "--version",
            VERSION,
            "--wait",
            "10m",
            "--json",
        ],
    )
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
        assert!(child.try_wait().unwrap().is_none());
        assert!(waiting.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let sent = Instant::now();
    let kill = Process::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .unwrap();
    assert!(kill.success());
    let out = tokio::task::spawn_blocking(|| child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(
        sent.elapsed() < Duration::from_secs(2),
        "{:?}",
        sent.elapsed()
    );
    assert_eq!(out.status.code(), Some(75), "{}", text(&out.stderr));
    assert_eq!(one_object(&out)["stop"]["reason"], "interrupted");
}

#[tokio::test]
async fn status_text_strips_control_and_bidi_characters_hub_sent() {
    let server = MockServer::start().await;
    let mut body = status_view(snapshot());
    body["title"] = "Sparse\u{1b}[31m Kernel\nEstimation\u{202e}".into();
    body["review_url"] = "https://hub.valency.io/\u{1b}]8;;x\u{7}works\n\u{202e}/manage".into();
    body["responses_done"] = json!({
        "done_at": "2026-12-12T10:00:00Z",
        "done_by": "Ada\u{1b}[2J\nLovelace\u{202e}",
        "covers_latest": true,
    });
    reads(&server, "status", body).await;
    let dir = TempDir::new().unwrap();

    let out = valency(&server, &dir, &["reviews", "status", "--version", VERSION])
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    assert!(
        !stdout
            .chars()
            .any(|c| c == '\u{1b}' || c == '\u{7}' || c == '\u{202e}'),
        "{stdout:?}"
    );
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(
        lines[0], "Sparse [31m Kernel Estimation · draft",
        "{stdout}"
    );
    assert!(
        lines.contains(
            &format!("Version {VERSION} (work 0b6f3c2d-1e4f-4a5b-9c8d-7e6f5a4b3c2d)").as_str()
        ),
        "{stdout}"
    );
    assert!(
        lines.contains(&"Responses acknowledged by Ada [2J Lovelace on 2026-12-12 10:00 UTC."),
        "{stdout}"
    );
    assert!(
        lines.contains(&"On Hub: https://hub.valency.io/ ]8;;x works /manage"),
        "{stdout}"
    );
    assert!(lines.contains(&format!("  {REVIEW}").as_str()), "{stdout}");
}
