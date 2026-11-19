use std::fs;
use std::path::Path;

use assert_cmd::Command;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const VERSION: &str = env!("CARGO_PKG_VERSION");

async fn releases(latest: &str) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/latest/download/dist-manifest.json"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "announcement_tag": format!("v{latest}"),
            "releases": [{ "app_name": "valency", "app_version": latest }],
        })))
        .mount(&server)
        .await;
    server
}

/// A home with a receipt naming the directory the test binary is in, as the installer
/// writes it, and an update check last made two days ago.
fn installed_home() -> TempDir {
    let home = TempDir::new().unwrap();
    let bin = assert_cmd::cargo::cargo_bin("valency");
    let config = home.path().join("config/valency");
    fs::create_dir_all(&config).unwrap();
    let receipt = json!({ "install_prefix": bin.parent().unwrap(), "install_layout": "flat" });
    fs::write(config.join("valency-receipt.json"), receipt.to_string()).unwrap();
    let cache = home.path().join(".config/valency");
    fs::create_dir_all(&cache).unwrap();
    let stale = json!({ "checked_at": "2020-01-01T00:00:00Z", "latest": "99.0.0" });
    fs::write(cache.join("update-check.json"), stale.to_string()).unwrap();
    home
}

fn valency(home: &Path, server: &MockServer) -> Command {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.current_dir(home)
        .env("HOME", home)
        .env("APPDATA", home.join(".config"))
        .env("XDG_CONFIG_HOME", home.join("config"))
        .env("VALENCY_RELEASES_URL", server.uri())
        .env("VALENCY_HUB_URL", "http://127.0.0.1:9")
        .env_remove("VALENCY_NO_UPDATE_CHECK");
    cmd
}

#[tokio::test]
async fn a_command_without_a_terminal_neither_checks_nor_asks() {
    let server = releases("99.0.0").await;
    let home = installed_home();

    let output = valency(home.path(), &server).arg("check").output().unwrap();

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!stderr.contains("Update now?"), "{stderr}");
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}

#[tokio::test]
async fn self_update_says_when_this_is_the_latest_release() {
    let server = releases(VERSION).await;
    let home = installed_home();

    let output = valency(home.path(), &server)
        .args(["self", "update", "--json"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        reply,
        json!({ "current": VERSION, "latest": VERSION, "updated": false })
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
}

#[tokio::test]
async fn self_update_without_a_receipt_refuses() {
    let server = releases("99.0.0").await;
    let home = TempDir::new().unwrap();

    let output = valency(home.path(), &server)
        .args(["self", "update", "--json"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(1));
    let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(reply["error"]["code"], "self_update_unavailable");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("Update it the way you installed it."),
        "{stderr}"
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 0);
}
