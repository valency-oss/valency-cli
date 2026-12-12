use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};

use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::path;
use wiremock::{Mock, MockServer, ResponseTemplate};

const CLOSED_EARLY: i32 = 141;

/// A reference whose listing and JSON are each far larger than a pipe's buffer, so the CLI is
/// still writing when the reader goes away.
async fn hub_with_a_long_reference() -> MockServer {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    let mut body = contract["components"]["schemas"]["ReferenceV1"]["examples"][0].clone();
    let field = body["topics"][0]["field"].clone();
    body["topics"] = (0..20_000)
        .map(|i| json!({ "slug": format!("topic-{i}"), "label": format!("Topic {i}"), "field": field }))
        .collect();
    let server = MockServer::start().await;
    Mock::given(path("/api/cli/v1/reference"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    let whoami = contract["components"]["schemas"]["WhoAmIV1"]["examples"][0].clone();
    Mock::given(path("/api/cli/v1/whoami"))
        .respond_with(ResponseTemplate::new(200).set_body_json(whoami))
        .mount(&server)
        .await;
    server
}

/// In an empty folder with an empty home, so nothing else is read.
fn questions(server: &MockServer, dir: &TempDir, json: bool) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_valency"));
    cmd.args(["init", "--questions"])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("APPDATA", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", "tok_good");
    if json {
        cmd.arg("--json");
    }
    cmd
}

#[tokio::test]
async fn stdout_closed_early_ends_quietly_with_141() {
    let server = hub_with_a_long_reference().await;
    let dir = TempDir::new().unwrap();
    let mut child = questions(&server, &dir, true)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut first = [0; 16];
    child.stdout.take().unwrap().read_exact(&mut first).unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    let status = child.wait().unwrap();

    assert_eq!(&first[..2], b"{\"");
    assert_eq!(status.code(), Some(CLOSED_EARLY), "stderr: {stderr}");
    assert_eq!(stderr, "");
}

#[tokio::test]
async fn stderr_closed_early_ends_quietly_with_141() {
    let server = hub_with_a_long_reference().await;
    let dir = TempDir::new().unwrap();
    let mut child = questions(&server, &dir, false)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut first = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    let mut stdout = Vec::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_end(&mut stdout)
        .unwrap();
    let status = child.wait().unwrap();

    assert_eq!(first, "Licenses (license):\n");
    assert_eq!(status.code(), Some(CLOSED_EARLY));
    assert!(stdout.is_empty());
}

/// A review whose printout is far larger than a pipe's buffer.
async fn hub_with_a_long_review() -> MockServer {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    let mut body = contract["components"]["schemas"]["ReviewSnapshotV1"]["examples"][0].clone();
    let finding = body["items"][0]["findings"][0].clone();
    body["items"][0]["findings"] = (0..5_000)
        .map(|i| {
            let mut f = finding.clone();
            f["id"] = format!("weakness-{i}").into();
            f
        })
        .collect();
    let server = MockServer::start().await;
    Mock::given(path(
        "/api/cli/v1/work-versions/64cc46fe-4739-47ed-9918-38a08c649407/reviews",
    ))
    .respond_with(ResponseTemplate::new(200).set_body_json(body))
    .mount(&server)
    .await;
    server
}

#[tokio::test]
async fn reviews_show_to_a_closed_reader_ends_quietly_with_141() {
    let server = hub_with_a_long_review().await;
    let dir = TempDir::new().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_valency"))
        .args([
            "reviews",
            "show",
            "--full",
            "--version",
            "64cc46fe-4739-47ed-9918-38a08c649407",
        ])
        .current_dir(dir.path())
        .env("HOME", dir.path())
        .env("XDG_CONFIG_HOME", dir.path())
        .env("APPDATA", dir.path())
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", "tok_good")
        .env("VALENCY_NO_UPDATE_CHECK", "1")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut first = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut first)
        .unwrap();
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    let status = child.wait().unwrap();

    assert_eq!(first, "Sparse Kernel Estimation · draft\n");
    assert_eq!(status.code(), Some(CLOSED_EARLY), "stderr: {stderr}");
    assert_eq!(stderr, "");
}

/// clap's own output is shorter than a pipe's buffer, so the reader closes before the CLI starts.
fn with_closed(stream: &str, args: &[&str]) -> Option<i32> {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_valency"));
    cmd.args(args).stdout(Stdio::null()).stderr(Stdio::null());
    match stream {
        "stdout" => cmd.stdout(writer),
        _ => cmd.stderr(writer),
    };
    cmd.status().unwrap().code()
}

#[test]
fn clap_output_to_a_closed_reader_ends_with_141() {
    assert_eq!(with_closed("stdout", &["--help"]), Some(CLOSED_EARLY));
    assert_eq!(with_closed("stdout", &["--version"]), Some(CLOSED_EARLY));
    assert_eq!(
        with_closed("stderr", &["--no-such-flag"]),
        Some(CLOSED_EARLY)
    );
}
