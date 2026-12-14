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
    let root_tex = "\\documentclass{article}\\begin{document}";
    let padding = "x".repeat(1500 - root_tex.len());
    fs::write(root.join("main.tex"), format!("{root_tex}{padding}")).unwrap();
    fs::create_dir(root.join("build")).unwrap();
    fs::write(root.join("build/main.pdf"), "pdf").unwrap();
    let answers = &EXAMPLE[..EXAMPLE.find("[hub]").unwrap()];
    fs::write(root.join("valency.toml"), answers).unwrap();
    dir
}

const WORK: &str = "0b6f3c2e-8d1a-4f5b-9c7e-2a4d6f8b0c1e";
const SUBMISSION: &str = "7c1e2f0a-5b0d-4c61-9a59-2f4d8f0e6b10";

const LIMIT: &str = "Hub reads the paper only after the upload, so a dry run can't tell whether \
                     Hub will find a duplicate or fail to parse it.";

const PROPOSED: &str = "build/main.pdf could be the paper in place of the LaTeX main file \
                        main.tex. Prefer submitting PDFs over LaTeX files where possible. With no \
                        pdf or tex in valency.toml, submit at a terminal would ask which file is \
                        the paper, PDF first, and save the answer; without one (--yes, --json, \
                        CI) it would stop before sending anything (paper_choice_needed). To \
                        choose now, set pdf or tex in valency.toml, or pass --pdf build/main.pdf \
                        or --tex main.tex.";

const NO_REVIEW_CHOICE: &str = "No review or DOI choice is saved in valency.toml, so this run \
                                leaves the upload's choices on Hub as they are. To choose for one \
                                run, pass --review-choice; for every upload from this folder, run \
                                valency init or add review_choice to valency.toml.";

async fn on_hub(server: &MockServer, dir: &TempDir) {
    let toml = dir.path().join("valency.toml");
    let answers = fs::read_to_string(&toml).unwrap();
    fs::write(&toml, format!("{answers}[hub]\nwork = \"{WORK}\"\n")).unwrap();
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    let mut work = contract["components"]["schemas"]["WorkV1"]["examples"][0].clone();
    work["id"] = WORK.into();
    Mock::given(method("GET"))
        .and(path(format!("/api/cli/v1/works/{WORK}")))
        .and(header("authorization", "Bearer tok_good"))
        .respond_with(ResponseTemplate::new(200).set_body_json(work))
        .mount(server)
        .await;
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

fn dry_run(dir: &TempDir, server: &MockServer, json: bool) -> std::process::Output {
    let home = TempDir::new().unwrap();
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.current_dir(dir.path())
        .args(["submit", "--dry-run"])
        .env("HOME", home.path())
        .env("APPDATA", home.path())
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
async fn lists_the_files_then_says_what_submit_would_do_when_hub_accepts() {
    let dir = folder();
    let server = hub(204, None).await;

    let out = dry_run(&dir, &server, false);

    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines[..6], LISTING);
    assert!(lines[6].starts_with("sha256:"), "{stderr}");
    assert_eq!(
        lines[7..],
        [
            "Hub will read this as LaTeX (main.tex).",
            PROPOSED,
            "Hub accepts the answers.",
            "Would submit this folder as a new paper.",
            LIMIT,
            &format!(
                "{NO_REVIEW_CHOICE} At a terminal, without --yes or --json, submit asks for the \
                 choice before it sends or finishes an upload, and saves it in valency.toml."
            ),
        ]
    );

    let requests = server.received_requests().await.unwrap();
    let sent: Value = serde_json::from_slice(&requests[0].body).unwrap();
    assert_eq!(sent["answers"]["license"], "CC-BY-4.0");
    assert_eq!(sent["answers"]["authors"][1]["email"], "cb@example.org");
    assert_eq!(sent["target"], Value::Null);
}

#[tokio::test]
async fn a_paper_on_hub_is_checked_as_its_new_version_and_nothing_is_written() {
    let dir = folder();
    let server = hub(204, None).await;
    on_hub(&server, &dir).await;
    let toml = fs::read(dir.path().join("valency.toml")).unwrap();

    let out = dry_run(&dir, &server, true);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        body["plan"],
        json!({
            "action": "new_version",
            "asks": true,
            "message": "Would ask, then send this folder as a new version of \
                        \"Ocean heat uptake since 2005\".",
        })
    );
    let requests = server.received_requests().await.unwrap();
    let routes: Vec<_> = requests
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect();
    assert_eq!(
        routes,
        [
            format!("GET /api/cli/v1/works/{WORK}"),
            "POST /api/cli/v1/check".to_owned()
        ]
    );
    let sent: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(sent["target"], WORK);
    assert_eq!(fs::read(dir.path().join("valency.toml")).unwrap(), toml);
}

#[tokio::test]
async fn the_author_book_and_config_folder_are_left_alone() {
    let dir = folder();
    let home = TempDir::new().unwrap();
    let books = [
        home.path().join(".config/valency/authors.json"),
        home.path().join("config/valency/authors.json"),
        home.path().join("valency/authors.json"),
    ];
    let seeded = br#"{"version":1,"authors":[]}"#;
    fs::create_dir_all(books[0].parent().unwrap()).unwrap();
    fs::write(&books[0], seeded).unwrap();
    let server = hub(204, None).await;
    on_hub(&server, &dir).await;

    let out = Command::cargo_bin("valency")
        .unwrap()
        .current_dir(dir.path())
        .args(["submit", "--dry-run", "--json"])
        .env("HOME", home.path())
        .env("APPDATA", home.path())
        .env("XDG_CONFIG_HOME", home.path().join("config"))
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", "tok_good")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    assert_eq!(fs::read(&books[0]).unwrap(), seeded);
    assert!(!books[1].exists() && !books[2].exists());
    let mut written = Vec::new();
    let mut stack = vec![home.path().to_owned()];
    while let Some(next) = stack.pop() {
        for entry in fs::read_dir(next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                written.push(path);
            }
        }
    }
    assert_eq!(written, [books[0].clone()]);
}

fn dry_run_with(dir: &TempDir, server: &MockServer, args: &[&str]) -> std::process::Output {
    let home = TempDir::new().unwrap();
    dry_run_home(dir, server, args, &home)
}

fn dry_run_home(
    dir: &TempDir,
    server: &MockServer,
    args: &[&str],
    home: &TempDir,
) -> std::process::Output {
    Command::cargo_bin("valency")
        .unwrap()
        .current_dir(dir.path())
        .args(["submit", "--dry-run"])
        .args(args)
        .env("HOME", home.path())
        .env("APPDATA", home.path())
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", "tok_good")
        .output()
        .unwrap()
}

#[tokio::test]
async fn work_flag_plans_a_new_version_for_a_folder_with_no_hub_table() {
    let dir = folder();
    let server = hub(204, None).await;
    on_hub(&server, &dir).await;
    let toml = dir.path().join("valency.toml");
    let answers = fs::read_to_string(&toml).unwrap();
    fs::write(&toml, &answers[..answers.find("[hub]").unwrap()]).unwrap();
    let before = fs::read(&toml).unwrap();

    let out = dry_run_with(&dir, &server, &["--work", WORK, "--json"]);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["plan"]["action"], "new_version");
    let requests = server.received_requests().await.unwrap();
    let sent: Value = serde_json::from_slice(&requests[1].body).unwrap();
    assert_eq!(sent["target"], WORK);
    assert_eq!(fs::read(&toml).unwrap(), before);
}

#[tokio::test]
async fn work_flag_against_another_paper_exits_2_naming_both() {
    let dir = folder();
    let server = hub(204, None).await;
    on_hub(&server, &dir).await;
    let other = "5e0b7d4a-1f63-4d7a-9c21-3f9a6c128b4e";

    let out = dry_run_with(&dir, &server, &["--work", other]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with(&format!(
            "--work {other} doesn't match valency.toml's [hub] table, which names work {WORK} \
             (work_mismatch)."
        )),
        "{stderr}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[test]
fn dry_run_refuses_wait_and_yes() {
    for flag in [&["--wait", "90s"][..], &["--yes"]] {
        let out = Command::cargo_bin("valency")
            .unwrap()
            .args(["submit", "--dry-run"])
            .args(flag)
            .env_remove("VALENCY_TOKEN")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{flag:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains("'--dry-run' cannot be used with") && stderr.contains(flag[0]),
            "{stderr}"
        );
    }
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

    let out = dry_run(&dir, &server, false);

    assert_eq!(out.status.code(), Some(1));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(lines[..6], LISTING);
    assert_eq!(
        lines[7..],
        [
            "Hub will read this as LaTeX (main.tex).",
            PROPOSED,
            "Some answers need fixing (answers_invalid).",
            "  authors[1].email: Co-authors need an email (missing).",
            "Ask the researcher for the email of each co-author errors[].path names, add them \
             to the answers, then run the same command again.",
        ]
    );

    let out = dry_run(&dir, &server, true);
    assert_eq!(out.status.code(), Some(1));
    let mut passed_through = refusal.clone();
    let error = passed_through["error"].as_object_mut().unwrap();
    error.insert("next".into(), json!(lines.last().unwrap()));
    error.insert("retry".into(), json!(false));
    error.insert("who".into(), json!("researcher"));
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        passed_through
    );
}

#[tokio::test]
async fn json_is_one_object_on_stdout() {
    let dir = folder();
    let server = hub(204, None).await;

    let out = dry_run(&dir, &server, true);

    assert_eq!(out.status.code(), Some(0));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["status"], "ready");
    assert_eq!(body["plan"]["action"], "new_paper");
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
        dry_run(&dir, &server, false).stderr,
        dry_run(&dir, &server, false).stderr
    );
}

#[tokio::test]
async fn without_valency_toml_it_says_to_run_init() {
    let dir = folder();
    fs::remove_file(dir.path().join("valency.toml")).unwrap();
    let server = hub(204, None).await;

    let out = dry_run(&dir, &server, true);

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

    let out = dry_run(&dir, &server, true);

    assert_eq!(out.status.code(), Some(1));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "path_not_utf8");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_built_pdf_beside_its_main_file_is_proposed_in_place_of_a_warning() {
    let dir = folder();
    fs::write(dir.path().join("main.pdf"), "%PDF").unwrap();
    let server = hub(204, None).await;

    let out = dry_run_with(&dir, &server, &["--json"]);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let proposed = PROPOSED.replace("build/main.pdf", "main.pdf");
    assert_eq!(
        body["paper"],
        json!({
            "format": "latex",
            "main_file": "main.tex",
            "chosen_by": null,
            "applies": true,
            "warnings": [],
            "proposed": {
                "pdfs": ["main.pdf"],
                "recommended": "main.pdf",
                "tex": "main.tex",
                "message": proposed,
            },
            "stale": null,
            "message": format!("Hub will read this as LaTeX (main.tex).\n{proposed}"),
        })
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("Hub will read this as LaTeX (main.tex).\nmain.pdf could be the paper"),
        "{stderr}"
    );
}

#[tokio::test]
async fn pdf_lists_only_that_pdf_and_says_hub_reads_it() {
    let dir = folder();
    fs::create_dir(dir.path().join("out")).unwrap();
    fs::write(dir.path().join("out/paper.pdf"), "%PDF").unwrap();
    let server = hub(204, None).await;

    let out = dry_run_with(&dir, &server, &["--json", "--pdf", "out/paper.pdf"]);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["paper"]["format"], "pdf");
    assert_eq!(body["paper"]["main_file"], "out/paper.pdf");
    assert_eq!(body["paper"]["chosen_by"], "flag");
    assert_eq!(body["paper"]["warnings"], json!([]));
    let files: Vec<_> = body["archive"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["paper.pdf"]);
    assert!(
        body["archive"]["skipped"]
            .as_array()
            .unwrap()
            .contains(&json!({ "path": "main.tex", "reason": "not the PDF chosen as the paper" })),
        "{body}"
    );
}

#[tokio::test]
async fn tex_in_valency_toml_is_honoured_and_a_bad_one_is_a_usage_error() {
    let dir = folder();
    let toml = dir.path().join("valency.toml");
    let text = fs::read_to_string(&toml).unwrap();
    fs::write(
        &toml,
        text.replacen(
            "schema_version = 1\n",
            "schema_version = 1\ntex = \"main.tex\"\n",
            1,
        ),
    )
    .unwrap();
    let server = hub(204, None).await;

    let out = dry_run_with(&dir, &server, &["--json"]);
    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["paper"]["chosen_by"], "valency_toml");
    assert_eq!(body["paper"]["main_file"], "main.tex");

    let out = dry_run_with(&dir, &server, &["--json", "--tex", "missing.tex"]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "paper_file_invalid");
    assert_eq!(body["error"]["who"], "researcher");
}

#[tokio::test]
async fn pdf_and_tex_together_are_a_usage_error() {
    let dir = folder();
    let server = hub(204, None).await;

    let out = dry_run_with(&dir, &server, &["--pdf", "a.pdf", "--tex", "main.tex"]);

    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_choice_that_wont_be_sent_says_so() {
    let dir = folder();
    let server = hub(204, None).await;
    let first: Value =
        serde_json::from_slice(&dry_run_with(&dir, &server, &["--json"]).stdout).unwrap();
    assert_eq!(first["paper"]["applies"], true);
    let toml = dir.path().join("valency.toml");
    let answers = fs::read_to_string(&toml).unwrap();
    fs::write(&toml, format!("{answers}[hub]\nwork = \"{WORK}\"\n")).unwrap();
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    let mut work = contract["components"]["schemas"]["WorkV1"]["examples"][0].clone();
    work["id"] = WORK.into();
    work["raw_sha256"] = first["archive"]["sha256"].clone();
    Mock::given(method("GET"))
        .and(path(format!("/api/cli/v1/works/{WORK}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(work))
        .mount(&server)
        .await;

    let out = dry_run_with(&dir, &server, &["--json", "--tex", "main.tex"]);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["plan"]["action"], "unchanged");
    assert_eq!(body["paper"]["applies"], false);
    let not_sent = "This run sends no files, so how Hub reads them applies only to a new upload; \
                    Hub keeps how it read the files it already has.";
    assert!(
        body["paper"]["message"]
            .as_str()
            .unwrap()
            .ends_with(not_sent),
        "{body}"
    );
    assert!(String::from_utf8(out.stderr).unwrap().contains(not_sent));
}

#[tokio::test]
async fn pdf_can_name_a_built_pdf_an_ignore_file_lists_and_says_so() {
    let dir = folder();
    let server = hub(204, None).await;

    let out = dry_run_with(&dir, &server, &["--json", "--pdf", "build/main.pdf"]);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let files: Vec<_> = body["archive"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["main.pdf"]);
    assert_eq!(
        body["paper"]["warnings"],
        json!([
            "build/main.pdf is sent although a .gitignore or .hubignore lists it: naming it with \
             --pdf or pdf chooses it."
        ])
    );
}

const EMPTY: &str = "Nothing in this folder would be sent: a .hubignore or .gitignore leaves no \
                     files (archive_empty).";

#[tokio::test]
async fn a_hubignore_that_leaves_no_files_fails_the_dry_run_before_hub_is_asked() {
    let dir = folder();
    fs::write(dir.path().join(".hubignore"), "*\n").unwrap();
    let server = hub(204, None).await;

    let out = dry_run(&dir, &server, false);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.starts_with(EMPTY), "{stderr}");
    assert!(!stderr.contains("Would submit"), "{stderr}");

    let out = dry_run(&dir, &server, true);
    assert_eq!(out.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        error,
        json!({ "error": {
            "code": "archive_empty",
            "message": EMPTY,
            "next": "Change .hubignore or .gitignore so the paper's files are included, or add \
                     them to the folder, then run the same command again.",
            "retry": false,
            "who": "agent",
        }})
    );

    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_folder_with_only_valency_toml_has_nothing_to_send() {
    let dir = TempDir::new().unwrap();
    let answers = &EXAMPLE[..EXAMPLE.find("[hub]").unwrap()];
    fs::write(dir.path().join("valency.toml"), answers).unwrap();
    fs::write(dir.path().join(".notes"), "hidden").unwrap();
    let server = hub(204, None).await;

    let out = dry_run(&dir, &server, false);

    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with(
            "Nothing in this folder would be sent: it has no files besides valency.toml, hidden \
             files and symlinks (archive_empty)."
        ),
        "{stderr}"
    );
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn version_note_flag_is_checked_in_place_of_valency_toml_and_nothing_is_written() {
    let dir = folder();
    let toml = dir.path().join("valency.toml");
    let answers = fs::read_to_string(&toml).unwrap();
    fs::write(
        &toml,
        format!("version_notes = \"From the file.\"\n{answers}"),
    )
    .unwrap();
    let server = hub(204, None).await;
    on_hub(&server, &dir).await;
    let before = fs::read(&toml).unwrap();

    let out = Command::cargo_bin("valency")
        .unwrap()
        .current_dir(dir.path())
        .args([
            "submit",
            "--dry-run",
            "--json",
            "--version-note",
            "- Adds the 2025 floats. ",
        ])
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", "tok_good")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["status"], "ready");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains(
            "If submit sends the answers, their version notes are --version-note's, in place of \
             valency.toml's version_notes, which stays as it is."
        ),
        "{stderr}"
    );
    let requests = server.received_requests().await.unwrap();
    let check = requests
        .iter()
        .find(|r| r.url.path() == "/api/cli/v1/check")
        .unwrap();
    let sent: Value = serde_json::from_slice(&check.body).unwrap();
    assert_eq!(sent["answers"]["version_notes"], "- Adds the 2025 floats.");
    assert_eq!(fs::read(&toml).unwrap(), before);
}

#[tokio::test]
async fn version_note_flag_over_hubs_limit_is_an_answers_error_in_json_before_any_request() {
    let dir = folder();
    let server = hub(204, None).await;

    for args in [
        &["submit", "--json"][..],
        &["submit", "--dry-run", "--json"],
    ] {
        let out = Command::cargo_bin("valency")
            .unwrap()
            .current_dir(dir.path())
            .args(args)
            .args(["--version-note", &"x".repeat(2001)])
            .env("VALENCY_HUB_URL", server.uri())
            .env("VALENCY_TOKEN", "tok_good")
            .output()
            .unwrap();

        assert_eq!(out.status.code(), Some(1), "{out:?}");
        let body: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(body["error"]["code"], "answers_invalid");
        assert_eq!(
            body["error"]["message"],
            "Couldn't read the answers from --version-note (answers_invalid): --version-note is \
             2001 characters; Hub keeps at most 2000."
        );
        assert_eq!(body["error"]["who"], "agent");
        assert_eq!(
            body["error"]["next"],
            "Shorten or fill in --version-note, or leave it off to send valency.toml's \
             version_notes, then run the command again."
        );
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_saved_review_choice_is_planned_and_never_sent() {
    let dir = folder();
    let toml = dir.path().join("valency.toml");
    let text = fs::read_to_string(&toml).unwrap().replacen(
        "schema_version = 1\n",
        "schema_version = 1\nreview_choice = \"review_only\"\n",
        1,
    );
    fs::write(&toml, text).unwrap();
    let server = hub(204, None).await;

    let out = dry_run(&dir, &server, true);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let message = "Before finalizing, would save review_choice = \"review_only\" on the upload: \
                   a Valency review and no DOI preference. Hub decides what it can grant; a dry \
                   run doesn't ask it.";
    assert_eq!(
        body["review_choice"],
        json!({ "choice": "review_only", "source": "valency_toml", "applies": true,
                "message": message })
    );
    assert!(String::from_utf8(out.stderr).unwrap().contains(message));
    let routes: Vec<_> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .map(|r| format!("{} {}", r.method, r.url.path()))
        .collect();
    assert_eq!(routes, ["POST /api/cli/v1/check"]);
}

#[tokio::test]
async fn an_omitted_choice_applies_to_nothing() {
    let dir = folder();
    let server = hub(204, None).await;
    on_hub(&server, &dir).await;

    let out = dry_run(&dir, &server, true);

    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["review_choice"]["choice"], Value::Null);
    assert_eq!(body["review_choice"]["applies"], false);
    assert_eq!(body["review_choice"]["source"], Value::Null);
}

#[tokio::test]
async fn a_choice_on_a_plan_that_sends_nothing_says_it_isnt_sent() {
    let dir = folder();
    let toml = dir.path().join("valency.toml");
    let text = fs::read_to_string(&toml).unwrap().replacen(
        "schema_version = 1\n",
        "schema_version = 1\nreview_choice = \"neither\"\n",
        1,
    );
    fs::write(
        &toml,
        format!("{text}[hub]\nsubmission = \"{SUBMISSION}\"\n"),
    )
    .unwrap();
    let server = hub(204, None).await;
    let mut finalized = serde_json::from_str::<Value>(include_str!(
        "../contract/cli_v1.openapi.json"
    ))
    .unwrap()["components"]["schemas"]["SubmissionStatusV1"]["examples"][0]
        .clone();
    finalized["status"] = "finalized".into();
    Mock::given(method("GET"))
        .and(path(format!("/api/cli/v1/submissions/{SUBMISSION}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(finalized))
        .mount(&server)
        .await;

    let out = dry_run(&dir, &server, true);

    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["plan"]["action"], "already_finalized", "{body}");
    assert_eq!(
        body["review_choice"],
        json!({ "choice": "neither", "source": "valency_toml", "applies": false,
                "message": "This run sends no answers, so review_choice = \"neither\" isn't sent either." })
    );
}

#[tokio::test]
async fn the_review_choice_flag_is_planned_with_its_source_and_the_file_stays_as_it_is() {
    let dir = folder();
    let toml = dir.path().join("valency.toml");
    let text = fs::read_to_string(&toml).unwrap().replacen(
        "schema_version = 1\n",
        "schema_version = 1\nreview_choice = \"review_and_doi\"\n",
        1,
    );
    fs::write(&toml, &text).unwrap();
    let server = hub(204, None).await;

    let out = dry_run_with(&dir, &server, &["--review-choice", "neither", "--json"]);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let message = "Before finalizing, would save --review-choice neither on the upload: no \
                   Valency review and no DOI preference. Hub decides what it can grant; a dry \
                   run doesn't ask it.";
    assert_eq!(
        body["review_choice"],
        json!({ "choice": "neither", "source": "flag", "applies": true, "message": message })
    );
    assert_eq!(fs::read_to_string(&toml).unwrap(), text);
}

fn age(dir: &TempDir, path: &str, seconds_ago: u64) {
    let at = std::time::SystemTime::now() - std::time::Duration::from_secs(seconds_ago);
    fs::File::options()
        .write(true)
        .open(dir.path().join(path))
        .unwrap()
        .set_modified(at)
        .unwrap();
}

fn saving(dir: &TempDir, line: &str) {
    let toml = dir.path().join("valency.toml");
    let text = fs::read_to_string(&toml).unwrap().replacen(
        "schema_version = 1\n",
        &format!("schema_version = 1\n{line}\n"),
        1,
    );
    fs::write(toml, text).unwrap();
}

#[tokio::test]
async fn with_no_choice_it_says_submit_would_propose_the_built_pdf() {
    let dir = folder();
    let server = hub(204, None).await;

    let out = dry_run(&dir, &server, true);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let proposed = &body["paper"]["proposed"];
    assert_eq!(
        (
            &proposed["pdfs"],
            &proposed["recommended"],
            &proposed["tex"]
        ),
        (
            &json!(["build/main.pdf"]),
            &json!("build/main.pdf"),
            &json!("main.tex")
        )
    );
    let message = proposed["message"].as_str().unwrap();
    for part in [
        "build/main.pdf could be the paper in place of the LaTeX main file main.tex.",
        "Prefer submitting PDFs over LaTeX files where possible.",
        "paper_choice_needed",
        "--pdf build/main.pdf",
    ] {
        assert!(message.contains(part), "{part}: {message}");
    }
    assert_eq!(body["paper"]["stale"], Value::Null);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains(message), "{stderr}");
}

#[tokio::test]
async fn a_saved_pdf_older_than_the_source_says_what_the_setting_will_do() {
    let dir = folder();
    saving(&dir, "pdf = \"build/main.pdf\"");
    age(&dir, "build/main.pdf", 3600);
    let server = hub(204, None).await;

    let out = dry_run(&dir, &server, true);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let stale = &body["paper"]["stale"];
    assert_eq!(
        (
            &stale["pdf"],
            &stale["newer_tex"],
            &stale["setting"],
            &stale["setting_from"]
        ),
        (
            &json!("build/main.pdf"),
            &json!("main.tex"),
            &json!("ask"),
            &json!("default")
        )
    );
    let message = stale["message"].as_str().unwrap();
    assert!(
        message.contains("build/main.pdf is older than main.tex"),
        "{message}"
    );
    assert!(message.contains("pdf_stale"), "{message}");
    assert_eq!(body["paper"]["format"], "pdf");
}

#[tokio::test]
async fn latex_lists_the_folder_in_place_of_the_stale_pdf() {
    let dir = folder();
    saving(&dir, "pdf = \"build/main.pdf\"");
    age(&dir, "build/main.pdf", 3600);
    let server = hub(204, None).await;

    let out = dry_run_with(&dir, &server, &["--json", "--stale-pdf", "use_latex"]);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let files: Vec<_> = body["archive"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| f["path"].as_str().unwrap())
        .collect();
    assert_eq!(files, ["main.tex"]);
    assert_eq!(body["paper"]["format"], "latex");
    assert_eq!(body["paper"]["stale"]["setting_from"], "flag");
    let message = body["paper"]["stale"]["message"].as_str().unwrap();
    assert!(
        message.contains("Would send the LaTeX source, not build/main.pdf"),
        "{message}"
    );
}

#[tokio::test]
async fn the_users_config_file_sets_stale_pdf_under_valency_toml() {
    let dir = folder();
    saving(&dir, "pdf = \"build/main.pdf\"");
    age(&dir, "build/main.pdf", 3600);
    let home = TempDir::new().unwrap();
    let config = home.path().join(".config/valency");
    fs::create_dir_all(&config).unwrap();
    fs::write(config.join("config.toml"), "stale_pdf = \"allow\"\n").unwrap();
    fs::create_dir_all(home.path().join("valency")).unwrap();
    fs::write(
        home.path().join("valency/config.toml"),
        "stale_pdf = \"allow\"\n",
    )
    .unwrap();
    let server = hub(204, None).await;

    let out = dry_run_home(&dir, &server, &["--json"], &home);
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (
            &body["paper"]["stale"]["setting"],
            &body["paper"]["stale"]["setting_from"]
        ),
        (&json!("allow"), &json!("config"))
    );

    saving(&dir, "stale_pdf = \"stop\"");
    let out = dry_run_home(&dir, &server, &["--json"], &home);
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (
            &body["paper"]["stale"]["setting"],
            &body["paper"]["stale"]["setting_from"]
        ),
        (&json!("stop"), &json!("valency_toml"))
    );
}

#[tokio::test]
async fn several_pdfs_are_offered_with_none_recommended() {
    let dir = folder();
    fs::write(dir.path().join("slides.pdf"), "%PDF").unwrap();
    let server = hub(204, None).await;

    let out = dry_run(&dir, &server, true);

    assert_eq!(out.status.code(), Some(0), "{out:?}");
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let proposed = &body["paper"]["proposed"];
    assert_eq!(proposed["pdfs"], json!(["build/main.pdf", "slides.pdf"]));
    assert_eq!(proposed["recommended"], Value::Null);
    assert!(
        proposed["message"]
            .as_str()
            .unwrap()
            .starts_with("build/main.pdf or slides.pdf could be the paper"),
        "{proposed}"
    );
}
