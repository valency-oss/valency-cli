use std::fs;
use std::process::{Command as Process, Output, Stdio};
use std::time::{Duration, Instant};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{body_json, header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

const VERSION: &str = "64cc46fe-4739-47ed-9918-38a08c649407";
const REVIEW: &str = "53097077-186c-4952-8902-18d94b741c3b";
const RESPONSE: &str = "8d7c6b5a-4f3e-4d2c-9b1a-0e9f8d7c6b5a";
const REVISION: &str = "q8v1nYbKXJ9m3FQx2c0wT7dLr5uHeZ4aPjS6gNoBi1k";
const SUBMISSION: &str = "7c1e2f4a-3b5d-4e6f-8a9b-0c1d2e3f4a5b";
const STALE: &str = "-Zz9nYbKXJ9m3FQx2c0wT7dLr5uHeZ4aPjS6gNoBi1k";

fn example(name: &str) -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"][name]["examples"][0].clone()
}

fn response(id: &str) -> Value {
    let mut body = example("ReviewResponseV1");
    body["id"] = id.into();
    body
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
    let server = MockServer::start().await;
    let request = "2f1e0d9c-8b7a-4654-9321-0fedcba98765";
    Mock::given(path("/api/cli/v1/works/W_7h3pd2qa_v2/reviews"))
        .and(query_param("view", "status"))
        .respond_with(ResponseTemplate::new(200).set_body_json(status_view(snapshot())))
        .mount(&server)
        .await;
    Mock::given(path(format!("/api/cli/v1/work-versions/{VERSION}/reviews")))
        .and(query_param("view", "full"))
        .and(query_param("request_id", request))
        .respond_with(ResponseTemplate::new(200).set_body_json(snapshot()))
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();

    let out = valency(
        &server,
        &dir,
        &["reviews", "status", "--work", "W_7h3pd2qa_v2", "--json"],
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
            "valency_review",
            "who",
        ]
    );
    assert_eq!(body["status"], "ready");
    assert_eq!(body["items"], Value::Null);
    assert_eq!(body["review_ids"], json!([REVIEW]));
    assert_eq!(body["target"]["work_version_id"], VERSION);
    let next = body["next"].as_str().unwrap();
    assert_eq!(
        next,
        format!("Run valency reviews show --version {VERSION} --request {request} --json")
    );
    assert_eq!(text(&out.stderr), format!("The review is ready.\n{next}\n"));
    let shown = run_suggestion(&server, &dir, next);
    let body = one_object(&shown);
    assert_eq!(body["items"][0]["id"], REVIEW);
    assert_eq!(body["next"], Value::Null);
    assert!(!text(&shown.stderr).contains("valency reviews show"));
}

fn run_suggestion(server: &MockServer, dir: &TempDir, next: &str) -> Output {
    let args = next
        .strip_prefix("Run valency ")
        .unwrap()
        .split_whitespace()
        .collect::<Vec<_>>();
    let out = valency(server, dir, &args).output().unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    out
}

#[tokio::test]
async fn ready_upload_without_a_request_suggests_a_runnable_show() {
    let server = MockServer::start().await;
    let dir = TempDir::new().unwrap();
    let mut upload = snapshot();
    upload["target"] = json!({"kind":"upload", "lifecycle":"upload", "submission_id":SUBMISSION});
    upload["request"] = Value::Null;
    for (view, body) in [("status", status_view(upload.clone())), ("full", upload)] {
        Mock::given(path(format!(
            "/api/cli/v1/submissions/{SUBMISSION}/reviews"
        )))
        .and(query_param("view", view))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    }
    let out = valency(
        &server,
        &dir,
        &["reviews", "status", "--submission", SUBMISSION],
    )
    .output()
    .unwrap();
    assert!(out.status.success(), "{}", text(&out.stderr));
    let stdout = text(&out.stdout);
    let next = stdout.lines().last().unwrap();
    assert_eq!(
        next,
        format!("Run valency reviews show --submission {SUBMISSION}")
    );
    let shown = run_suggestion(&server, &dir, next);
    let findings = text(&shown.stdout);
    assert!(findings.contains("What about a singular kernel?"));
    assert!(!findings.contains("valency reviews show"));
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

fn post_route() -> String {
    format!("/api/cli/v1/work-versions/{VERSION}/reviews/{REVIEW}/responses")
}

#[tokio::test]
async fn one_response_posts_and_a_rerun_replays_it() {
    let server = ready_hub().await;
    Mock::given(method("POST"))
        .and(path(post_route()))
        .and(body_json(json!({
            "response_id": RESPONSE, "finding_id": "weakness-1", "status": "will_address",
            "body": "We will state the variance assumption next to the bound.",
        })))
        .respond_with(ResponseTemplate::new(201).set_body_json(example("ReviewResponseV1")))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(post_route()))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("ReviewResponseV1")))
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("paper")).unwrap();
    fs::write(
        dir.path().join("reply.md"),
        "We will state the variance assumption next to the bound.\n",
    )
    .unwrap();
    let args = [
        "reviews",
        "respond",
        "paper",
        "--version",
        VERSION,
        "--review",
        REVIEW,
        "--finding",
        "weakness-1",
        "--response-id",
        RESPONSE,
        "--status",
        "will_address",
        "--body-file",
        "reply.md",
        "--json",
    ];

    let first = valency(&server, &dir, &args).output().unwrap();
    let again = valency(&server, &dir, &args).output().unwrap();

    assert_eq!(first.status.code(), Some(0), "{}", text(&first.stderr));
    let first = one_object(&first);
    assert_eq!(first["status"], "posted");
    assert_eq!(first["response"]["revision"], REVISION);
    assert_eq!(
        first["target"],
        json!({ "kind": "version", "work_version_id": VERSION, "submission_id": null })
    );
    assert_eq!(
        (&first["next"], &first["retry"]),
        (&Value::Null, &json!(false))
    );
    assert_eq!(one_object(&again)["status"], "replayed");
}

#[tokio::test]
async fn a_write_needs_an_exact_target_and_every_flag_without_a_terminal() {
    let server = ready_hub().await;
    let dir = TempDir::new().unwrap();
    let loose = valency(
        &server,
        &dir,
        &[
            "reviews",
            "respond",
            "--work",
            "W_7h3pd2qa",
            "--review",
            REVIEW,
            "--finding",
            "w",
            "--status",
            "clarified",
            "--body",
            "x",
            "--json",
        ],
    )
    .output()
    .unwrap();
    let bare = valency(
        &server,
        &dir,
        &["reviews", "respond", "--version", VERSION, "--json"],
    )
    .output()
    .unwrap();
    let delete = valency(
        &server,
        &dir,
        &[
            "reviews",
            "delete",
            "--version",
            VERSION,
            "--review",
            REVIEW,
            "--response",
            RESPONSE,
            "--if-revision",
            REVISION,
            "--json",
        ],
    )
    .output()
    .unwrap();
    let done = valency(
        &server,
        &dir,
        &["reviews", "done", "--version", VERSION, "--yes", "--json"],
    )
    .output()
    .unwrap();
    for (out, code) in [
        (&loose, "review_exact_target_required"),
        (&bare, "review_input_required"),
        (&delete, "confirmation_needed"),
        (&done, "review_input_required"),
    ] {
        assert_eq!(out.status.code(), Some(2), "{code}: {}", text(&out.stderr));
        assert_eq!(one_object(out)["error"]["code"], code);
    }
    let posts = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() != "GET")
        .count();
    assert_eq!(posts, 0);
}

#[tokio::test]
async fn a_batch_lost_midway_reruns_safely_with_the_same_file() {
    let server = ready_hub().await;
    let one = "11111111-1111-4111-8111-111111111111";
    let two = "22222222-2222-4222-8222-222222222222";
    Mock::given(method("POST"))
        .and(path(post_route()))
        .and(wiremock::matchers::body_partial_json(
            json!({ "response_id": one }),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(response(one)))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(post_route()))
        .and(wiremock::matchers::body_partial_json(
            json!({ "response_id": two }),
        ))
        .respond_with(ResponseTemplate::new(502).set_body_string("<html>Bad gateway</html>"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let file = json!({ "version": 1, "responses": [
        { "response_id": one, "review_id": REVIEW, "finding_id": "question-1",
          "status": "clarified", "body": "Because it is regular." },
        { "response_id": two, "review_id": REVIEW, "finding_id": "change-1",
          "status": "will_address", "body": "We will state it." },
    ]});
    fs::write(dir.path().join("replies.json"), file.to_string()).unwrap();
    let args = [
        "reviews",
        "respond",
        "--version",
        VERSION,
        "--batch",
        "replies.json",
        "--json",
    ];

    let lost = valency(&server, &dir, &args).output().unwrap();
    Mock::given(method("POST"))
        .and(path(post_route()))
        .and(wiremock::matchers::body_partial_json(
            json!({ "response_id": one }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(response(one)))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(post_route()))
        .and(wiremock::matchers::body_partial_json(
            json!({ "response_id": two }),
        ))
        .respond_with(ResponseTemplate::new(201).set_body_json(response(two)))
        .mount(&server)
        .await;
    let rerun = valency(&server, &dir, &args).output().unwrap();

    assert_eq!(lost.status.code(), Some(75), "{}", text(&lost.stderr));
    let lost = one_object(&lost);
    assert_eq!(lost["status"], "incomplete");
    let statuses: Vec<&str> = lost["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["posted", "uncertain"]);
    assert_eq!(
        lost["results"][1]["error"]["code"],
        "review_write_uncertain"
    );
    assert!(
        !lost.to_string().contains("Because it is regular"),
        "no bodies in errors"
    );
    assert_eq!(rerun.status.code(), Some(0), "{}", text(&rerun.stderr));
    let rerun = one_object(&rerun);
    assert_eq!(rerun["status"], "complete");
    let statuses: Vec<&str> = rerun["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["status"].as_str().unwrap())
        .collect();
    assert_eq!(statuses, ["replayed", "posted"]);
}

#[tokio::test]
async fn edit_sends_if_match_and_a_stale_revision_is_hubs_refusal() {
    let server = MockServer::start().await;
    let route = format!("{}/{RESPONSE}", post_route());
    Mock::given(method("PATCH"))
        .and(path(&route))
        .and(header("if-match", format!("\"{REVISION}\"")))
        .and(body_json(json!({ "status": "addressed" })))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("ReviewResponseV1")))
        .mount(&server)
        .await;
    Mock::given(method("PATCH"))
        .and(path(&route))
        .and(header("if-match", format!("\"{STALE}\"")))
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({ "error": {
            "code": "review_response_changed", "message": "The response changed." } })))
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let edit = |revision: &str| {
        valency(
            &server,
            &dir,
            &[
                "reviews",
                "edit",
                "--version",
                VERSION,
                "--review",
                REVIEW,
                "--response",
                RESPONSE,
                "--if-revision",
                revision,
                "--status",
                "addressed",
                "--json",
            ],
        )
        .output()
        .unwrap()
    };

    let edited = edit(REVISION);
    let stale = edit(STALE);

    assert_eq!(edited.status.code(), Some(0), "{}", text(&edited.stderr));
    assert_eq!(one_object(&edited)["status"], "edited");
    assert_eq!(stale.status.code(), Some(1));
    let stale = one_object(&stale);
    assert_eq!(stale["error"]["code"], "review_response_changed");
    assert_eq!(stale["error"]["who"], "researcher");
}

#[tokio::test]
async fn delete_and_done_send_what_the_researcher_agreed_to() {
    let server = MockServer::start().await;
    Mock::given(method("DELETE"))
        .and(path(format!("{}/{RESPONSE}", post_route())))
        .and(header("if-match", format!("\"{REVISION}\"")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    let done = format!("/api/cli/v1/work-versions/{VERSION}/review-responses-done");
    Mock::given(method("PUT"))
        .and(path(&done))
        .and(body_json(json!({ "done": true, "review_ids": [REVIEW] })))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(example("ReviewResponsesDoneResultV1")),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("PUT"))
        .and(path(&done))
        .and(body_json(json!({ "done": false, "review_ids": [] })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "responses_done": null })))
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();

    let deleted = valency(
        &server,
        &dir,
        &[
            "reviews",
            "delete",
            "--version",
            VERSION,
            "--review",
            REVIEW,
            "--response",
            RESPONSE,
            "--if-revision",
            REVISION,
            "--yes",
            "--json",
        ],
    )
    .output()
    .unwrap();
    let marked = valency(
        &server,
        &dir,
        &[
            "reviews",
            "done",
            "--version",
            VERSION,
            "--seen-review",
            REVIEW,
            "--yes",
            "--json",
        ],
    )
    .output()
    .unwrap();
    let cleared = valency(
        &server,
        &dir,
        &[
            "reviews",
            "done",
            "--version",
            VERSION,
            "--undo",
            "--yes",
            "--json",
        ],
    )
    .output()
    .unwrap();

    let deleted = one_object(&deleted);
    assert_eq!(
        (&deleted["status"], &deleted["response"]),
        (&json!("deleted"), &Value::Null)
    );
    let marked = one_object(&marked);
    assert_eq!(marked["status"], "marked_done");
    assert_eq!(marked["responses_done"]["done_by"], "user-3f9a2c");
    assert_eq!(one_object(&cleared)["status"], "cleared_done");
}

#[tokio::test]
async fn a_finalized_upload_refuses_writes_with_the_version_to_use() {
    let server = MockServer::start().await;
    let mut moved = snapshot();
    moved["target"] =
        json!({ "kind": "upload", "lifecycle": "upload", "submission_id": SUBMISSION });
    Mock::given(path(format!(
        "/api/cli/v1/submissions/{SUBMISSION}/reviews"
    )))
    .respond_with(ResponseTemplate::new(200).set_body_json(moved))
    .mount(&server)
    .await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/cli/v1/submissions/{SUBMISSION}/reviews/{REVIEW}/responses"
        )))
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({ "error": {
            "code": "review_target_moved", "message": "The upload was finalized.",
            "work_version_id": VERSION } })))
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let out = valency(
        &server,
        &dir,
        &[
            "reviews",
            "respond",
            "--submission",
            SUBMISSION,
            "--review",
            REVIEW,
            "--finding",
            "weakness-1",
            "--status",
            "clarified",
            "--body",
            "Because.",
            "--json",
        ],
    )
    .output()
    .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let body = one_object(&out);
    assert_eq!(body["error"]["code"], "review_target_moved");
    assert_eq!(body["error"]["work_version_id"], VERSION);
}

#[tokio::test]
async fn a_lost_post_is_recovered_with_the_id_the_error_names() {
    let server = ready_hub().await;
    Mock::given(method("POST"))
        .and(path(post_route()))
        .respond_with(
            ResponseTemplate::new(503).set_body_string("PRIVATE-SENTINEL: We will state it."),
        )
        .up_to_n_times(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let mut args = vec![
        "reviews",
        "respond",
        "--version",
        VERSION,
        "--review",
        REVIEW,
        "--finding",
        "weakness-1",
        "--status",
        "will_address",
        "--body",
        "We will state it.",
        "--json",
    ];

    let lost = valency(&server, &dir, &args).output().unwrap();

    assert_eq!(lost.status.code(), Some(75), "{}", text(&lost.stderr));
    let stderr = text(&lost.stderr);
    assert!(
        !stderr.contains("SENTINEL") && !stderr.contains("We will state it"),
        "{stderr}"
    );
    let error = one_object(&lost)["error"].clone();
    assert!(!error.to_string().contains("SENTINEL"), "{error}");
    assert_eq!(error["code"], "review_write_uncertain");
    assert_eq!(error["retry"], false);
    assert_eq!(error["response_id_generated"], true);
    let id = error["response_id"].as_str().unwrap().to_owned();
    assert!(stderr.contains(&format!("--response-id {id}")), "{stderr}");

    Mock::given(method("POST"))
        .and(path(post_route()))
        .and(wiremock::matchers::body_partial_json(
            json!({ "response_id": id }),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(response(&id)))
        .mount(&server)
        .await;
    args.extend(["--response-id", &id]);
    let recovered = valency(&server, &dir, &args).output().unwrap();

    assert_eq!(
        recovered.status.code(),
        Some(0),
        "{}",
        text(&recovered.stderr)
    );
    assert_eq!(one_object(&recovered)["status"], "replayed");
    let ids: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|r| r.method.as_str() == "POST")
        .map(|r| serde_json::from_slice::<Value>(&r.body).unwrap()["response_id"].to_string())
        .collect();
    assert_eq!(ids.len(), 2);
    assert_eq!(
        ids[0], ids[1],
        "one response id, so Hub stores one response"
    );
}

#[tokio::test]
async fn a_body_flag_never_swallows_the_next_flag() {
    let server = ready_hub().await;
    let dir = TempDir::new().unwrap();
    let respond = |next: &str| {
        valency(
            &server,
            &dir,
            &[
                "reviews",
                "respond",
                "--version",
                VERSION,
                "--review",
                REVIEW,
                "--finding",
                "weakness-1",
                "--status",
                "clarified",
                "--body",
                next,
            ],
        )
        .output()
        .unwrap()
    };
    let edit = |next: &str| {
        valency(
            &server,
            &dir,
            &[
                "reviews",
                "edit",
                "--version",
                VERSION,
                "--review",
                REVIEW,
                "--response",
                RESPONSE,
                "--if-revision",
                REVISION,
                "--body",
                next,
            ],
        )
        .output()
        .unwrap()
    };
    for out in [
        respond("--json"),
        respond("--help"),
        edit("--json"),
        edit("--help"),
    ] {
        assert_eq!(out.status.code(), Some(2), "{}", text(&out.stderr));
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_revision_may_start_with_a_dash_and_must_be_one_revision() {
    let server = MockServer::start().await;
    let route = format!("{}/{RESPONSE}", post_route());
    Mock::given(method("PATCH"))
        .and(path(&route))
        .and(header("if-match", format!("\"{STALE}\"")))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("ReviewResponseV1")))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("DELETE"))
        .and(path(&route))
        .and(header("if-match", format!("\"{STALE}\"")))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    let dir = TempDir::new().unwrap();
    let change = |verb: &str, revision: &str| {
        let mut args = vec![
            "reviews",
            verb,
            "--version",
            VERSION,
            "--review",
            REVIEW,
            "--response",
            RESPONSE,
            "--if-revision",
            revision,
            "--json",
        ];
        args.push(if verb == "edit" {
            "--status=addressed"
        } else {
            "--yes"
        });
        valency(&server, &dir, &args).output().unwrap()
    };

    for verb in ["edit", "delete"] {
        let sent = change(verb, STALE);
        assert_eq!(
            sent.status.code(),
            Some(0),
            "{verb}: {}",
            text(&sent.stderr)
        );
        for bad in ["*", "W/*", "has space", &format!("\"{STALE}\",\"{STALE}\"")] {
            let out = change(verb, bad);
            assert_eq!(
                out.status.code(),
                Some(2),
                "{verb} {bad}: {}",
                text(&out.stderr)
            );
            assert_eq!(one_object(&out)["error"]["code"], "review_input_invalid");
        }
    }
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn reviews_request_handles_created_existing_awaiting_parse_and_refusals() {
    let server = MockServer::start().await;
    let route = format!("/api/cli/v1/work-versions/{VERSION}/valency-review");
    let created_body = example("ValencyReviewRequestedV1");
    let mut existing_body = example("ValencyReviewRequestedV1");
    existing_body["status"] = "existing".into();
    let mut waiting_body = example("ValencyReviewRequestedV1");
    waiting_body["status"] = "awaiting_parse".into();
    waiting_body["request"] = Value::Null;

    Mock::given(method("POST"))
        .and(path(&route))
        .respond_with(ResponseTemplate::new(201).set_body_json(created_body))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(&route))
        .respond_with(ResponseTemplate::new(200).set_body_json(existing_body))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(&route))
        .respond_with(ResponseTemplate::new(200).set_body_json(waiting_body))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(&route))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({
            "error": {
                "code": "review_retry_limit_reached",
                "message": "Valency's review of this paper has failed 5 times in the last 24 hours.",
                "next_review_at": "2026-12-24T10:31:00Z",
            }
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(&route))
        .respond_with(ResponseTemplate::new(403).set_body_json(json!({
            "error": {
                "code": "review_not_author",
                "message": "Only the author who submitted this version can request a Valency review.",
            }
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(&route))
        .respond_with(ResponseTemplate::new(409).set_body_json(json!({
            "error": {
                "code": "review_request_closed",
                "message": "This target can no longer take a Valency review request.",
            }
        })))
        .up_to_n_times(1)
        .mount(&server)
        .await;

    let dir = TempDir::new().unwrap();
    let args = ["reviews", "request", "--version", VERSION, "--json"];

    let created = valency(&server, &dir, &args).output().unwrap();
    assert_eq!(created.status.code(), Some(0), "{}", text(&created.stderr));
    let created_json = one_object(&created);
    assert_eq!(created_json["status"], "requested");
    assert!(
        created_json["next"]
            .as_str()
            .unwrap()
            .contains("valency reviews status --version"),
        "{created_json}"
    );

    let existing = valency(&server, &dir, &args).output().unwrap();
    assert_eq!(
        existing.status.code(),
        Some(0),
        "{}",
        text(&existing.stderr)
    );
    assert_eq!(one_object(&existing)["status"], "existing");

    let waiting = valency(&server, &dir, &args).output().unwrap();
    assert_eq!(waiting.status.code(), Some(0), "{}", text(&waiting.stderr));
    let waiting_json = one_object(&waiting);
    assert_eq!(waiting_json["status"], "awaiting_parse");
    assert!(waiting_json["request"].is_null());

    let capped = valency(&server, &dir, &args).output().unwrap();
    assert_eq!(capped.status.code(), Some(1));
    let capped_json = one_object(&capped);
    assert_eq!(capped_json["error"]["code"], "review_retry_limit_reached");
    assert_eq!(
        capped_json["error"]["next_review_at"],
        "2026-12-24T10:31:00Z"
    );

    let forbidden = valency(&server, &dir, &args).output().unwrap();
    assert_eq!(forbidden.status.code(), Some(1));
    assert_eq!(one_object(&forbidden)["error"]["code"], "review_not_author");

    let closed = valency(&server, &dir, &args).output().unwrap();
    assert_eq!(closed.status.code(), Some(1));
    assert_eq!(
        one_object(&closed)["error"]["code"],
        "review_request_closed"
    );
}

#[tokio::test]
async fn reviews_request_with_no_flag_resolves_hub_table_and_status_suggests_retry() {
    let server = MockServer::start().await;
    let mut failed = example("ReviewSnapshotV1");
    failed["request"]["status"] = "failed".into();
    failed["request"]["review_id"] = Value::Null;
    failed["review_ids"] = json!([]);
    failed["items"] = Value::Null;
    failed["responses_pending"] = false.into();
    failed["valency_review"] = example("ValencyReviewOfferV1");

    Mock::given(method("GET"))
        .and(path(format!(
            "/api/cli/v1/submissions/{SUBMISSION}/reviews"
        )))
        .and(query_param("view", "status"))
        .respond_with(ResponseTemplate::new(200).set_body_json(failed))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(format!(
            "/api/cli/v1/work-versions/{VERSION}/valency-review"
        )))
        .respond_with(ResponseTemplate::new(201).set_body_json(example("ValencyReviewRequestedV1")))
        .expect(1)
        .mount(&server)
        .await;

    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("valency.toml"),
        format!("[hub]\nsubmission = \"{SUBMISSION}\"\n"),
    )
    .unwrap();

    let status_out = valency(&server, &dir, &["reviews", "status", "--json"])
        .output()
        .unwrap();
    assert_eq!(status_out.status.code(), Some(0));
    let status_json = one_object(&status_out);
    assert_eq!(status_json["status"], "failed");
    assert_eq!(status_json["valency_review"]["available"], true);
    assert!(
        status_json["next"].as_str().unwrap().contains(&format!(
            "valency reviews request --version {VERSION} --json"
        )),
        "{status_json}"
    );

    let req_out = valency(&server, &dir, &["reviews", "request", "--json"])
        .output()
        .unwrap();
    assert_eq!(req_out.status.code(), Some(0), "{}", text(&req_out.stderr));
    assert_eq!(one_object(&req_out)["status"], "requested");
}
