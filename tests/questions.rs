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
        self.questions_with(server, token, json, &[])
    }

    fn questions_with(
        &self,
        server: &MockServer,
        token: Option<&str>,
        json: bool,
        args: &[&str],
    ) -> std::process::Output {
        let mut cmd = Command::cargo_bin("valency").unwrap();
        cmd.current_dir(self.folder.path())
            .args(["init", "--questions"])
            .args(args)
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
async fn a_lone_pdf_is_named_once_as_the_paper() {
    let server = hub().await;
    let run = Run::new();
    fs::write(run.folder.path().join("paper.pdf"), "%PDF").unwrap();

    let out = run.questions(&server, Some("tok_good"), false);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains(
            "Hub will read this as a PDF (paper.pdf). Authors can't be drafted from a PDF, so the \
             author list starts with you; add your co-authors here, or on Hub before you publish."
        ),
        "{stderr}"
    );
    assert_eq!(
        stderr.matches("Hub will read this as").count(),
        1,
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
    assert_eq!(
        body["paper"],
        json!({
            "ambiguous": false,
            "needs_choice": false,
            "candidates": [],
            "chosen": null,
            "hub_reads": { "format": null, "main_file": null },
        })
    );
    assert_eq!(
        body["review_choice"],
        json!({ "options": ["review_and_doi", "review_only", "neither"], "suggested": "review_and_doi" })
    );
    assert_eq!(body.as_object().unwrap().len(), 4);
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

const ROOT_TEX: &str = "\\documentclass{article}\\author{Charles Babbage}\\begin{document}";

async fn drafted(server: &MockServer) -> Vec<Value> {
    server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|r| r.url.path() == "/api/cli/v1/authors/draft")
        .map(|r| serde_json::from_slice(&r.body).unwrap())
        .collect()
}

#[tokio::test]
async fn an_ambiguous_folder_lists_the_candidates_and_a_flag_drafts_for_one() {
    let server = hub().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/v1/authors/draft"))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("DraftV1")))
        .mount(&server)
        .await;
    let run = Run::new();
    let root = run.folder.path();
    fs::write(root.join("main.tex"), ROOT_TEX).unwrap();
    fs::create_dir(root.join("v2")).unwrap();
    fs::write(root.join("v2/main.tex"), ROOT_TEX).unwrap();
    fs::write(root.join("main.pdf"), "%PDF").unwrap();

    let out = run.questions(&server, Some("tok_good"), true);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        body["paper"],
        json!({
            "ambiguous": true,
            "needs_choice": true,
            "candidates": [
                { "pdf": "main.pdf", "recommended": true },
                { "tex": "main.tex" },
                { "tex": "v2/main.tex" },
            ],
            "chosen": null,
            "hub_reads": { "format": "latex", "main_file": "main.tex" },
        })
    );
    assert_eq!(
        drafted(&server).await[0]["tex"].as_array().unwrap().len(),
        2
    );

    let out = run.questions_with(&server, Some("tok_good"), true, &["--tex", "v2/main.tex"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["paper"]["chosen"], json!({ "tex": "v2/main.tex" }));
    assert_eq!(body["paper"]["ambiguous"], true);
    assert_eq!(body["paper"]["needs_choice"], false);
    let sent = &drafted(&server).await[1]["tex"];
    assert_eq!(sent.as_array().unwrap().len(), 1);
    assert_eq!(sent[0]["path"], "v2/main.tex");

    let out = run.questions_with(&server, Some("tok_good"), true, &["--pdf", "main.pdf"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        body["paper"]["hub_reads"],
        json!({ "format": "pdf", "main_file": "main.pdf" })
    );
    let sent = &drafted(&server).await[2]["tex"];
    assert_eq!(
        sent.as_array().unwrap().len(),
        1,
        "the PDF built from main.tex"
    );
    assert_eq!(sent[0]["path"], "main.tex");

    fs::write(root.join("v2/other.pdf"), "%PDF").unwrap();
    let out = run.questions_with(&server, Some("tok_good"), true, &["--pdf", "v2/other.pdf"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["draft"]["main_file"], Value::Null);
    assert_eq!(
        drafted(&server).await.len(),
        3,
        "another PDF drafts nothing"
    );
}

#[tokio::test]
async fn an_ignored_built_pdf_is_a_recommended_candidate() {
    let server = hub().await;
    Mock::given(method("POST"))
        .and(path("/api/cli/v1/authors/draft"))
        .respond_with(ResponseTemplate::new(200).set_body_json(example("DraftV1")))
        .mount(&server)
        .await;
    let run = Run::new();
    let root = run.folder.path();
    fs::write(root.join("main.tex"), ROOT_TEX).unwrap();
    fs::create_dir(root.join("build")).unwrap();
    fs::write(root.join("build/main.pdf"), "%PDF").unwrap();
    fs::write(root.join(".gitignore"), "build/\n").unwrap();

    let out = run.questions(&server, Some("tok_good"), true);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        body["paper"],
        json!({
            "ambiguous": true,
            "needs_choice": true,
            "candidates": [{ "pdf": "build/main.pdf", "recommended": true }, { "tex": "main.tex" }],
            "chosen": null,
            "hub_reads": { "format": "latex", "main_file": "main.tex" },
        })
    );

    let out = run.questions(&server, Some("tok_good"), false);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("  pdf build/main.pdf (recommended)"),
        "{stderr}"
    );
}

#[tokio::test]
async fn a_saved_choice_submit_would_refuse_is_refused_here_too() {
    let server = hub().await;
    let run = Run::new();
    let root = run.folder.path();
    fs::write(root.join("other.tex"), ROOT_TEX).unwrap();
    let example = include_str!("fixtures/answers/example.toml");
    let answers = example[..example.find("[hub]").unwrap()].replacen(
        "schema_version = 1\n",
        "schema_version = 1\ntex = \"renamed.tex\"\n",
        1,
    );
    fs::write(root.join("valency.toml"), answers).unwrap();

    let out = run.questions(&server, Some("tok_good"), true);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "paper_file_invalid");
    assert!(
        body["error"]["next"]
            .as_str()
            .unwrap()
            .contains("valency.toml"),
        "{body}"
    );
    assert!(drafted(&server).await.is_empty());
}

#[tokio::test]
async fn pdf_and_tex_need_questions() {
    let server = hub().await;
    let run = Run::new();
    let mut cmd = Command::cargo_bin("valency").unwrap();
    let out = cmd
        .current_dir(run.folder.path())
        .args(["init", "--tex", "main.tex"])
        .env("HOME", run.home.path())
        .env("APPDATA", run.home.path())
        .env("XDG_CONFIG_HOME", run.home.path().join("config"))
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", "tok_good")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("--questions"), "{stderr}");
    assert!(!stderr.contains("not_a_terminal"), "{stderr}");
    assert!(server.received_requests().await.unwrap().is_empty());
}
