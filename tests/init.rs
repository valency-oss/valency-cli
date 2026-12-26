use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::Value;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const ANSWERS: &str = r#"{
    "schema_version": 1,
    "license": "CC-BY-4.0",
    "fields": { "primary": "oceanography" },
    "authors": [{ "given_names": "Ada", "family_name": "Lovelace", "email": "ada@example.edu", "me": true }],
    "ai": { "none": true },
    "ancillary": { "answer": "no" },
    "attested": true
}"#;

fn example(schema: &str) -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"][schema]["examples"][0].clone()
}

fn book(home: &Path) -> PathBuf {
    if cfg!(windows) {
        home.join("valency").join("authors.json")
    } else {
        home.join(".config").join("valency").join("authors.json")
    }
}

fn valency(home: &Path, folder: &Path, hub: &str) -> Command {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.current_dir(folder)
        .env("HOME", home)
        .env("APPDATA", home)
        .env("VALENCY_HUB_URL", hub)
        .env("VALENCY_TOKEN", "tok_good");
    cmd
}

async fn hub() -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api/cli/v1/whoami"))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("WhoAmIV1")))
        .mount(&server)
        .await;
    server
}

#[test]
fn without_a_terminal_or_answers_it_exits_2() {
    let dir = tempfile::tempdir().unwrap();

    let out = valency(dir.path(), dir.path(), "https://hub.invalid")
        .arg("init")
        .write_stdin("")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(2));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "There's no terminal to ask the questions on (not_a_terminal).\n\
         Give the answers with --answers FILE, or --answers - to read stdin. \
         valency init --help shows the format.\n"
    );
    assert!(!dir.path().join("valency.toml").exists());
}

#[tokio::test]
async fn answers_on_stdin_with_json_print_one_object() {
    let server = hub().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/v1/check"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();

    let out = valency(home.path(), folder.path(), &server.uri())
        .args(["init", "--answers", "-", "--json"])
        .write_stdin(ANSWERS)
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["valency_toml"]["written"], true);
    let printed = Path::new(body["valency_toml"]["path"].as_str().unwrap());
    let written = folder.path().join("valency.toml");
    assert!(printed.is_absolute(), "{printed:?}");
    assert_eq!(
        printed.canonicalize().unwrap(),
        written.canonicalize().unwrap()
    );
    assert!(
        fs::read_to_string(&written)
            .unwrap()
            .contains("license = \"CC-BY-4.0\"")
    );
    assert!(
        fs::read_to_string(book(home.path()))
            .unwrap()
            .contains("\"Ada\"")
    );
}

#[tokio::test]
async fn in_a_repository_valency_toml_is_kept_out_of_git() {
    let home = tempfile::tempdir().unwrap();
    let folder = tempfile::tempdir().unwrap();
    let git = std::process::Command::new("git")
        .current_dir(folder.path())
        .args(["init", "--quiet"])
        .status()
        .unwrap();
    assert!(git.success());
    let server = hub().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/v1/check"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;

    valency(home.path(), folder.path(), &server.uri())
        .args(["init", "--answers", "-", "--json"])
        .write_stdin(ANSWERS)
        .assert()
        .success();

    assert_eq!(
        fs::read_to_string(folder.path().join(".gitignore")).unwrap(),
        "# Holds author emails\nvalency.toml\n"
    );
}

#[test]
fn without_a_terminal_it_exits_2_before_reading_the_token() {
    let dir = tempfile::tempdir().unwrap();

    let out = valency(dir.path(), dir.path(), "https://hub.invalid")
        .env_remove("VALENCY_TOKEN")
        .args(["init", "--json"])
        .write_stdin("")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(2));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "not_a_terminal");
}

#[tokio::test]
async fn with_dir_the_answers_file_resolves_from_here_and_valency_toml_lands_in_dir() {
    let server = hub().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/v1/check"))
        .respond_with(ResponseTemplate::new(204))
        .mount(&server)
        .await;
    let home = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let paper = repo.path().join("works/ice-trends");
    std::fs::create_dir_all(&paper).unwrap();
    std::fs::write(repo.path().join("answers.json"), ANSWERS).unwrap();

    let out = valency(home.path(), repo.path(), &server.uri())
        .args([
            "init",
            "--answers",
            "answers.json",
            "works/ice-trends",
            "--json",
        ])
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("then run valency submit works/ice-trends."),
        "{stderr}"
    );
    assert!(paper.join("valency.toml").exists());
    assert!(!repo.path().join("valency.toml").exists());
    assert!(repo.path().join("answers.json").exists());
}
