//! Exercise the public command contract as an agent would, with separate invocations and
//! stdin/stdout pipes. The only server is a local fixture Hub.
use assert_cmd::Command;
use serde_json::{Value, json};
use std::{fs, path::Path, time::Duration};
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

fn example(schema: &str) -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"][schema]["examples"][0].clone()
}

fn cli(folder: &Path, home: &Path, hub: &str) -> Command {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.current_dir(folder)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("APPDATA", home)
        .env("VALENCY_HUB_URL", hub)
        .env("VALENCY_TOKEN", "tok_fixture")
        .env("VALENCY_NO_UPDATE_CHECK", "1")
        .env("NO_COLOR", "1")
        .timeout(Duration::from_secs(10));
    cmd
}

fn result(cmd: &mut Command, code: i32) -> Value {
    let output = cmd.output().unwrap();
    assert_eq!(
        output.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!output.stdout.contains(&0x1b), "ANSI leaked into JSON");
    serde_json::from_slice(&output.stdout).expect("exactly one JSON value on stdout")
}

#[tokio::test]
async fn agent_can_import_discover_prepare_validate_and_inspect_without_a_terminal() {
    let server = MockServer::start().await;
    for (route, schema) in [("reference", "ReferenceV1"), ("whoami", "WhoAmIV1")] {
        Mock::given(method("GET"))
            .and(path(format!("/api/cli/v1/{route}")))
            .respond_with(ResponseTemplate::new(200).set_body_json(example(schema)))
            .mount(&server)
            .await;
    }
    Mock::given(method("POST"))
        .and(path("/api/cli/v1/check"))
        .respond_with(ResponseTemplate::new(204))
        .expect(2)
        .mount(&server)
        .await;
    let folder = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    fs::write(folder.path().join("paper.pdf"), b"%PDF-1.7\nfixture").unwrap();
    let byline = json!([{"given_names":"Ada", "family_name":"Lovelace", "email":"ada@example.edu", "me":true}]);
    let run = || cli(folder.path(), home.path(), &server.uri());

    let imported = result(
        run()
            .env_remove("VALENCY_TOKEN")
            .args(["authors", "import", "-", "--json"])
            .write_stdin(byline.to_string()),
        0,
    );
    assert_eq!(imported["written"], true);
    let before_questions = fs::read(folder.path().join("valency.toml")).unwrap();
    let questions = result(run().args(["init", "--questions", "--json"]), 0);
    assert_eq!(questions["draft"]["authors"][0]["given_names"], "Ada");
    assert_eq!(
        fs::read(folder.path().join("valency.toml")).unwrap(),
        before_questions
    );
    let answers = json!({
        "schema_version":1,
        "license":questions["reference"]["licenses"][0]["id"],
        "fields":{"primary":questions["reference"]["domains"][0]["fields"][0]["slug"]},
        "authors":questions["draft"]["authors"],
        "ai":{"none":true}, "ancillary":{"answer":"no"}, "attested":true
    });
    let initialized = result(
        run()
            .args(["init", "--answers", "-", "--json"])
            .write_stdin(answers.to_string()),
        0,
    );
    assert_eq!(initialized["valency_toml"]["written"], true);
    let prepared = fs::read(folder.path().join("valency.toml")).unwrap();
    let checked = result(run().args(["submit", "--dry-run", "--json"]), 0);
    assert_eq!(checked["status"], "ready");
    assert_eq!(checked["plan"]["action"], "new_paper");
    let status = result(
        run().env_remove("VALENCY_TOKEN").args(["status", "--json"]),
        0,
    );
    assert_eq!(status["status"], "not_submitted");
    assert_eq!(
        fs::read(folder.path().join("valency.toml")).unwrap(),
        prepared
    );
    let requests = server.received_requests().await.unwrap();
    assert!(
        requests
            .iter()
            .all(|r| !r.url.path().contains("/submissions"))
    );
}

#[test]
fn malformed_and_unattested_answers_stop_with_json_before_network_or_writes() {
    let folder = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let mut answers: Value =
        serde_json::from_str(include_str!("../src/answers.example.json")).unwrap();
    answers["attested"] = false.into();
    for input in ["{".to_owned(), "{}".to_owned(), answers.to_string()] {
        let failed = result(
            cli(folder.path(), home.path(), "http://127.0.0.1:1")
                .args(["init", "--answers", "-", "--yes", "--json"])
                .write_stdin(input),
            1,
        );
        assert_eq!(failed["error"]["code"], "answers_invalid");
        assert_eq!(failed["error"]["retry"], false);
        assert!(failed["error"]["next"].is_string());
        assert!(!folder.path().join("valency.toml").exists());
    }
}
