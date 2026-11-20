use assert_cmd::Command;
use serde_json::{Value, json};
use wiremock::matchers::{header, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn reference_body() -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"]["ReferenceV1"]["examples"][0].clone()
}

async fn reference(server: &MockServer, token: Option<&str>, json: bool) -> std::process::Output {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.arg("reference")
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

#[tokio::test]
async fn lists_the_reference_on_stderr() {
    let server = MockServer::start().await;
    Mock::given(path("/api/cli/v1/reference"))
        .and(header("authorization", "Bearer tok_good"))
        .respond_with(ResponseTemplate::new(200).set_body_json(reference_body()))
        .mount(&server)
        .await;

    let out = reference(&server, Some("tok_good"), false).await;

    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("Licenses (license):\n  CC-BY-4.0 ("),
        "{stderr}"
    );
}

#[tokio::test]
async fn json_is_one_object_on_stdout() {
    let server = MockServer::start().await;
    Mock::given(path("/api/cli/v1/reference"))
        .respond_with(ResponseTemplate::new(200).set_body_json(reference_body()))
        .mount(&server)
        .await;

    let out = reference(&server, Some("tok_good"), true).await;

    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    let expected = reference_body();
    assert_eq!(body["licenses"], expected["licenses"]);
    assert_eq!(body["topics"], expected["topics"]);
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

    let out = reference(&server, Some("tok_revoked"), true).await;

    assert_eq!(out.status.code(), Some(1));
    let body = serde_json::from_slice::<Value>(&out.stdout).unwrap();
    assert_eq!(body["error"]["message"], error["error"]["message"]);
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

    let out = reference(&server, None, true).await;

    assert_eq!(out.status.code(), Some(1));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "cli_token_missing");
    assert!(server.received_requests().await.unwrap().is_empty());
}
