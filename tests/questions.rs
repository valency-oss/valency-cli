use std::fs;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn example(schema: &str) -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"][schema]["examples"][0].clone()
}

async fn hub() -> MockServer {
    let server = MockServer::start().await;
    for (route, schema) in [("reference", "ReferenceV1"), ("whoami", "WhoAmIV1")] {
        Mock::given(method("GET"))
            .and(path(format!("/api/cli/v1/{route}")))
            .and(header("authorization", "Bearer tok_good"))
            .respond_with(ResponseTemplate::new(200).set_body_json(example(schema)))
            .mount(&server)
            .await;
    }
    server
}

struct Run {
    home: TempDir,
    folder: TempDir,
}

impl Run {
    fn new() -> Run {
        Run {
            home: TempDir::new().unwrap(),
            folder: TempDir::new().unwrap(),
        }
    }

    fn questions(
        &self,
        server: &MockServer,
        token: Option<&str>,
        json: bool,
    ) -> std::process::Output {
        let mut cmd = Command::cargo_bin("valency").unwrap();
        cmd.current_dir(self.folder.path())
            .args(["init", "--questions"])
            .env("HOME", self.home.path())
            .env("APPDATA", self.home.path())
            .env("XDG_CONFIG_HOME", self.home.path().join("config"))
            .env("VALENCY_HUB_URL", server.uri())
            .env_remove("VALENCY_TOKEN");
        if let Some(token) = token {
            cmd.env("VALENCY_TOKEN", token);
        }
        if json {
            cmd.arg("--json");
        }
        cmd.output().unwrap()
    }
}

fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_owned()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                found.push((path.clone(), fs::read(&path).unwrap()));
            }
        }
    }
    found.sort();
    found
}

#[tokio::test]
async fn without_json_it_lists_the_reference_then_the_draft_on_stderr() {
    let server = hub().await;
    let run = Run::new();

    let out = run.questions(&server, Some("tok_good"), false);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("Licenses (license):\n  CC-BY-4.0 ("),
        "{stderr}"
    );
    assert!(
        stderr.contains("AI templates (ai.contributors.template_id, then component_ids):\n"),
        "{stderr}"
    );
    assert!(
        stderr.contains("No .tex files here, so the author list starts with you."),
        "{stderr}"
    );
}

#[tokio::test]
async fn json_nests_the_reference_and_the_merged_draft_and_writes_nothing() {
    let server = hub().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/v1/authors/draft"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "main_file": "main.tex",
            "authors": [{ "name": "Charles Babbage", "email": null, "orcid": null,
                          "affiliations": ["Analytical Engines Ltd"] }],
        })))
        .mount(&server)
        .await;
    let run = Run::new();
    fs::write(
        run.folder.path().join("main.tex"),
        "\\author{Charles Babbage}",
    )
    .unwrap();
    let theo = json!({ "given_names": "Theo", "family_name": "Marlow",
                       "email": "theo@example.org" });
    for config in [".config/valency", "valency"] {
        let book = run.home.path().join(config).join("authors.json");
        fs::create_dir_all(book.parent().unwrap()).unwrap();
        fs::write(&book, json!({ "authors": [theo] }).to_string()).unwrap();
    }
    let before = (files(run.folder.path()), files(run.home.path()));

    let out = run.questions(&server, Some("tok_good"), true);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert!(out.stderr.is_empty(), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["reference"], example("ReferenceV1"));
    assert_eq!(
        body["draft"],
        json!({
            "main_file": "main.tex",
            "submitter": "added",
            "authors": [
                { "given_names": "Ada", "family_name": "Lovelace", "email": "ada@example.edu",
                  "orcid": "0000-0002-1825-0097", "me": true },
                { "given_names": "Charles", "family_name": "Babbage",
                  "affiliations": [{ "name": "Analytical Engines Ltd" }] },
            ],
            "book": [theo],
        })
    );
    assert_eq!(body.as_object().unwrap().len(), 2);
    assert_eq!((files(run.folder.path()), files(run.home.path())), before);
    let routes: Vec<_> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect();
    assert_eq!(
        routes,
        [
            "GET /api/cli/v1/reference",
            "GET /api/cli/v1/whoami",
            "POST /api/cli/v1/authors/draft",
        ]
    );
}

#[tokio::test]
async fn a_refused_token_exits_1_with_hubs_error() {
    let server = MockServer::start().await;
    let error =
        json!({ "error": { "code": "cli_token_invalid", "message": "This token is not valid." } });
    Mock::given(path("/api/cli/v1/reference"))
        .respond_with(ResponseTemplate::new(401).set_body_json(&error))
        .mount(&server)
        .await;

    let out = Run::new().questions(&server, Some("tok_revoked"), true);

    assert_eq!(out.status.code(), Some(1));
    let body = serde_json::from_slice::<Value>(&out.stdout).unwrap();
    assert_eq!(
        body["error"]["message"],
        "Hub didn't accept VALENCY_TOKEN (cli_token_invalid)."
    );
    assert_eq!(body["error"]["who"], "researcher");
    assert_eq!(body["error"]["retry"], false);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        stderr,
        format!(
            "Hub didn't accept VALENCY_TOKEN (cli_token_invalid).\n{}\n",
            body["error"]["next"].as_str().unwrap()
        )
    );
    assert!(stderr.contains("Settings > Access tokens"), "{stderr}");
}

#[tokio::test]
async fn no_token_exits_1_before_calling_hub() {
    let server = MockServer::start().await;

    let out = Run::new().questions(&server, None, true);

    assert_eq!(out.status.code(), Some(1));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "cli_token_missing");
    assert!(server.received_requests().await.unwrap().is_empty());
}
