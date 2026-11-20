use std::fs;

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const EXAMPLE: &str = include_str!("fixtures/answers/example.toml");

fn folder() -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::write(root.join(".gitignore"), "build/\n").unwrap();
    fs::write(root.join("main.tex"), "x".repeat(1500)).unwrap();
    fs::create_dir(root.join("build")).unwrap();
    fs::write(root.join("build/main.pdf"), "pdf").unwrap();
    fs::write(root.join("valency.toml"), EXAMPLE).unwrap();
    dir
}

async fn hub(status: u16, body: Option<&Value>) -> MockServer {
    let server = MockServer::start().await;
    let mut reply = ResponseTemplate::new(status);
    if let Some(body) = body {
        reply = reply.set_body_json(body);
    }
    Mock::given(method("POST"))
        .and(path("/api/cli/v1/check"))
        .and(header("authorization", "Bearer tok_good"))
        .respond_with(reply)
        .mount(&server)
        .await;
    server
}

fn check(dir: &TempDir, server: &MockServer, json: bool) -> std::process::Output {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.current_dir(dir.path())
        .arg("check")
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", "tok_good");
    if json {
        cmd.arg("--json");
    }
    cmd.output().unwrap()
}

const LISTING: [&str; 6] = [
    "Included 1 file (1.5 KB)",
    "  main.tex",
    "Skipped:",
    "  .gitignore (hidden)",
    "  build/ (ignored)",
    "  valency.toml (answers, sent separately)",
];

#[tokio::test]
async fn lists_the_files_then_says_ready_when_hub_accepts() {
    let dir = folder();
    let server = hub(204, None).await;

    let out = check(&dir, &server, false);

    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines[..6], LISTING);
    assert!(lines[6].starts_with("sha256:"), "{stderr}");
    assert_eq!(lines[7..], ["Ready to submit."]);

    let requests = server.received_requests().await.unwrap();
    let sent: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(sent["answers"]["license"], "CC-BY-4.0");
    assert_eq!(sent["answers"]["authors"][1]["email"], "cb@example.org");
    assert_eq!(sent["target"], "0b6f3c2e-8d1a-4f5b-9c7e-2a4d6f8b0c1e");
}

#[tokio::test]
async fn hubs_refusal_is_printed_per_field_and_exits_1() {
    let dir = folder();
    let refusal = json!({ "error": {
        "code": "answers_invalid",
        "message": "Some answers need fixing.",
        "errors": [{ "path": "authors[1].email", "code": "missing",
                     "message": "Co-authors need an email." }],
    }});
    let server = hub(422, Some(&refusal)).await;

    let out = check(&dir, &server, false);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines[..6], LISTING);
    assert_eq!(
        lines[7..],
        [
            "Some answers need fixing. (answers_invalid)",
            "  authors[1].email: Co-authors need an email. (missing)",
            "Fix each answer that errors[].path names, or the line and column the message \
             names, then run the same command again.",
        ]
    );

    let out = check(&dir, &server, true);
    assert_eq!(out.status.code(), Some(1));
    let mut passed_through = refusal.clone();
    let error = passed_through["error"].as_object_mut().unwrap();
    error.insert("next".into(), json!(lines.last().unwrap()));
    error.insert("retry".into(), json!(false));
    error.insert("who".into(), json!("agent"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        passed_through
    );
}

#[tokio::test]
async fn json_is_one_object_on_stdout() {
    let dir = folder();
    let server = hub(204, None).await;

    let out = check(&dir, &server, true);

    assert_eq!(out.status.code(), Some(0));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["status"], "ready");
    let archive = &body["archive"];
    assert_eq!(archive["files"][0]["path"], "main.tex");
    assert_eq!(archive["files"][0]["size"], 1500);
    assert_eq!(archive["files"].as_array().unwrap().len(), 1);
    assert_eq!(
        archive["skipped"],
        json!([
            { "path": ".gitignore", "reason": "hidden" },
            { "path": "build/", "reason": "ignored" },
            { "path": "valency.toml", "reason": "answers, sent separately" },
        ])
    );
    let sha = archive["sha256"].as_str().unwrap();
    assert_eq!(sha.len(), 64);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains(&format!("sha256:{sha} ")), "{stderr}");
}

#[tokio::test]
async fn running_twice_prints_the_same_sha256() {
    let dir = folder();
    let server = hub(204, None).await;
    assert_eq!(
        check(&dir, &server, false).stderr,
        check(&dir, &server, false).stderr
    );
}

#[tokio::test]
async fn without_valency_toml_it_says_to_run_init() {
    let dir = folder();
    fs::remove_file(dir.path().join("valency.toml")).unwrap();
    let server = hub(204, None).await;

    let out = check(&dir, &server, true);

    assert_eq!(out.status.code(), Some(1));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "valency_toml_missing");
    assert_eq!(body["error"]["who"], "agent");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        stderr.lines().last(),
        Some("Run valency init in the paper's folder to write it.")
    );
    assert_eq!(body["error"]["next"], stderr.lines().last().unwrap());
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_non_utf8_file_name_fails_with_its_code() {
    use std::os::unix::ffi::OsStrExt;
    let dir = folder();
    fs::write(
        dir.path().join(std::ffi::OsStr::from_bytes(b"fig\xff.png")),
        "x",
    )
    .unwrap();
    let server = hub(204, None).await;

    let out = check(&dir, &server, true);

    assert_eq!(out.status.code(), Some(1));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "path_not_utf8");
    assert!(server.received_requests().await.unwrap().is_empty());
}
