use std::fs;
use std::process::{Command, Stdio};

use assert_cmd::cargo::CommandCargoExt;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const WORK: &str = "0b6f3c2d-1e4f-4a5b-9c8d-7e6f5a4b3c2d";
const WORK_KEY: &str = "W_7h3pd2qa";
const DRAFT: &str = "64cc46fe-4739-47ed-9918-38a08c649407";
const PUBLISHED: &str = "00000000-0000-4000-8000-000000000001";
const OLDER: &str = "00000000-0000-4000-8000-000000000002";
const REVIEW: &str = "53097077-186c-4952-8902-18d94b741c3b";
const TOKEN: &str = "tok_test";

fn fixture() -> Value {
    let contract: Value =
        serde_json::from_str(include_str!("../contract/cli_v1.openapi.json")).unwrap();
    contract["components"]["schemas"]["WorkVersionsV1"]["examples"][0].clone()
}

fn published(id: &str, number: i64, author_team: bool, review_ids: &[&str]) -> Value {
    let preparation = if author_team { "none" } else { "not_visible" };
    json!({
        "created_at": "2026-12-10T08:00:00Z",
        "published_at": "2026-12-11T08:00:00Z",
        "version_notes": null,
        "review": {
            "author_team": author_team,
            "items": null,
            "pre_request": { "status": preparation },
            "request": null,
            "target": {
                "kind": "version",
                "work_id": WORK,
                "work_version_id": id,
                "lifecycle": "published",
                "version_number": number,
            },
            "responses_pending": false,
            "review_ids": review_ids,
        },
    })
}

fn valency(server: &MockServer, dir: &TempDir) -> Command {
    let mut command = Command::cargo_bin("valency").unwrap();
    command
        .arg("versions")
        .current_dir(dir.path())
        .env("VALENCY_HUB_URL", server.uri())
        .env("VALENCY_TOKEN", TOKEN)
        .env("VALENCY_NO_UPDATE_CHECK", "1")
        .env("NO_COLOR", "1")
        .stdin(Stdio::null());
    command
}

async fn serve(server: &MockServer, key: &str, reply: ResponseTemplate) {
    Mock::given(method("GET"))
        .and(path(format!("/api/cli/v1/works/{key}/versions")))
        .and(header("authorization", format!("Bearer {TOKEN}")))
        .respond_with(reply)
        .expect(1)
        .mount(server)
        .await;
}

async fn assert_single_get(server: &MockServer) {
    let requests = server.received_requests().await.unwrap();
    assert_eq!(requests.len(), 1);
    assert!(requests[0].url.query().is_none());
}

#[tokio::test]
async fn json_lists_the_exact_versions_and_review_statuses_in_hubs_order() {
    let server = MockServer::start().await;
    let mut fixture = fixture();
    fixture["versions"].as_array_mut().unwrap().extend([
        published(PUBLISHED, 2, true, &[REVIEW]),
        published(OLDER, 1, true, &[]),
    ]);
    serve(
        &server,
        WORK_KEY,
        ResponseTemplate::new(200).set_body_json(fixture),
    )
    .await;
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("valency.toml"), "[invalid").unwrap();
    let out = valency(&server, &dir)
        .args(["--work", WORK_KEY, "--json"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        body,
        json!({
            "work_id": WORK,
            "versions": [
                {
                    "work_version_id": DRAFT,
                    "version_number": null,
                    "lifecycle": "draft",
                    "created_at": "2026-12-12T08:00:00Z",
                    "published_at": null,
                    "version_notes": "Clarified the variance assumption.",
                    "review_status": "ready",
                    "responses_pending": true,
                    "review_ids": [REVIEW]
                },
                {
                    "work_version_id": PUBLISHED,
                    "version_number": 2,
                    "lifecycle": "published",
                    "created_at": "2026-12-10T08:00:00Z",
                    "published_at": "2026-12-11T08:00:00Z",
                    "version_notes": null,
                    "review_status": "ready",
                    "responses_pending": false,
                    "review_ids": [REVIEW]
                },
                {
                    "work_version_id": OLDER,
                    "version_number": 1,
                    "lifecycle": "published",
                    "created_at": "2026-12-10T08:00:00Z",
                    "published_at": "2026-12-11T08:00:00Z",
                    "version_notes": null,
                    "review_status": "not_requested",
                    "responses_pending": null,
                    "review_ids": []
                }
            ]
        })
    );
    assert_single_get(&server).await;
}

#[tokio::test]
async fn table_uses_the_linked_work_in_dir_and_prints_exact_version_ids() {
    let server = MockServer::start().await;
    let mut fixture = fixture();
    fixture["versions"][0]["review"]["target"]["lifecycle"] = json!("replaced");
    fixture["versions"][0]["review"]["responses_pending"] = json!(false);
    fixture["versions"]
        .as_array_mut()
        .unwrap()
        .push(published(PUBLISHED, 2, true, &[]));
    serve(
        &server,
        WORK,
        ResponseTemplate::new(200).set_body_json(fixture),
    )
    .await;
    let dir = TempDir::new().unwrap();
    let paper = dir.path().join("paper");
    fs::create_dir(&paper).unwrap();
    let link = format!("[hub]\nwork = \"{WORK}\"\nsubmission = \"{OLDER}\"\n");
    fs::write(paper.join("valency.toml"), &link).unwrap();

    let out = valency(&server, &dir).arg("paper").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let mut lines = stdout.lines();
    assert_eq!(
        lines.next().unwrap().split_whitespace().collect::<Vec<_>>(),
        [
            "Version",
            "Lifecycle",
            "Created",
            "(UTC)",
            "Review",
            "Responses",
            "Work",
            "version",
            "ID"
        ]
    );
    assert_eq!(
        lines.next().unwrap().split_whitespace().collect::<Vec<_>>(),
        [
            "-",
            "replaced",
            "2026-12-12",
            "08:00",
            "ready",
            "none",
            "pending",
            DRAFT
        ]
    );
    assert_eq!(
        lines.next().unwrap().split_whitespace().collect::<Vec<_>>(),
        [
            "v2",
            "published",
            "2026-12-10",
            "08:00",
            "not",
            "requested",
            "-",
            PUBLISHED
        ]
    );
    assert_eq!(
        fs::read_to_string(paper.join("valency.toml")).unwrap(),
        link
    );
    assert_single_get(&server).await;
}

#[tokio::test]
async fn a_public_review_is_ready_but_hidden_status_is_unavailable() {
    let server = MockServer::start().await;
    let mut unknown = published(OLDER, 1, false, &[]);
    unknown["review"]["pre_request"]["status"] = json!("future_status");
    let fixture = json!({
        "work_id": WORK,
        "versions": [
            published(DRAFT, 3, false, &[REVIEW]),
            published(PUBLISHED, 2, false, &[]),
            unknown
        ]
    });
    serve(
        &server,
        WORK,
        ResponseTemplate::new(200).set_body_json(fixture),
    )
    .await;
    let dir = TempDir::new().unwrap();
    fs::write(
        dir.path().join("valency.toml"),
        format!("[hub]\nwork = \"{WORK}\"\n"),
    )
    .unwrap();
    let out = valency(&server, &dir).arg("--json").output().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["versions"][0]["review_ids"], json!([REVIEW]));
    for (row, status) in
        body["versions"]
            .as_array()
            .unwrap()
            .iter()
            .zip(["ready", "unavailable", "unknown"])
    {
        assert_eq!(row["review_status"], status);
        assert_eq!(row.get("responses_pending"), Some(&Value::Null));
    }
    assert_single_get(&server).await;
}

#[tokio::test]
async fn a_missing_or_submission_only_link_points_to_work_flag_without_contacting_hub() {
    let server = MockServer::start().await;
    let dir = TempDir::new().unwrap();
    let submission_only = format!("[hub]\nsubmission = \"{OLDER}\"\n");
    for toml in [
        None,
        Some("license = \"MIT\""),
        Some(submission_only.as_str()),
    ] {
        if let Some(toml) = toml {
            fs::write(dir.path().join("valency.toml"), toml).unwrap();
        }
        let out = valency(&server, &dir)
            .arg("--json")
            .env_remove("VALENCY_TOKEN")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        let body: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(body["error"]["code"], "versions_target_missing");
        let next = body["error"]["next"].as_str().unwrap();
        assert!(next.contains("--work WORK_KEY") && next.contains("[hub].work"));
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_rate_limited_list_returns_hubs_error_after_one_request() {
    let server = MockServer::start().await;
    serve(
        &server,
        WORK,
        ResponseTemplate::new(429)
            .insert_header("retry-after", "1")
            .set_body_json(json!({ "error": { "code": "rate_limited", "message": "Try again." } })),
    )
    .await;
    let dir = TempDir::new().unwrap();
    let out = valency(&server, &dir)
        .args(["--work", WORK, "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(75));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "rate_limited");
    assert_single_get(&server).await;
}

#[tokio::test]
async fn a_version_from_another_work_fails_without_printing_its_notes() {
    let mut history = fixture();
    history["versions"][0]["review"]["target"]["work_id"] = json!(OLDER);
    assert_invalid_history(history).await;
}

#[tokio::test]
async fn an_upload_after_a_valid_version_rejects_the_whole_history() {
    let mut history = fixture();
    let mut upload = history["versions"][0].clone();
    upload["review"]["target"] = json!({
        "kind": "upload",
        "lifecycle": "upload",
        "submission_id": OLDER,
    });
    history["versions"].as_array_mut().unwrap().push(upload);
    assert_invalid_history(history).await;
}

async fn assert_invalid_history(mut history: Value) {
    let server = MockServer::start().await;
    history["versions"][0]["version_notes"] = json!("Private draft notes");
    serve(
        &server,
        WORK,
        ResponseTemplate::new(200).set_body_json(history),
    )
    .await;
    let dir = TempDir::new().unwrap();
    let out = valency(&server, &dir)
        .args(["--work", WORK, "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "hub_response_invalid");
    assert!(!body.to_string().contains("Private draft notes"));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("Private draft notes"));
}

#[tokio::test]
async fn a_consistent_history_for_the_wrong_work_uuid_is_rejected() {
    let server = MockServer::start().await;
    serve(
        &server,
        OLDER,
        ResponseTemplate::new(200).set_body_json(fixture()),
    )
    .await;
    let dir = TempDir::new().unwrap();
    let out = valency(&server, &dir)
        .args(["--work", OLDER, "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "hub_response_invalid");
    assert!(body.get("versions").is_none());
}
