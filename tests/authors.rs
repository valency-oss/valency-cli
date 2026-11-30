use assert_cmd::Command;
use serde_json::{Value, json};
use std::{fs, path::Path};

fn cli(root: &Path) -> Command {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.current_dir(root)
        .env("HOME", root)
        .env("APPDATA", root)
        .env("VALENCY_NO_UPDATE_CHECK", "1")
        .env_remove("VALENCY_TOKEN");
    cmd
}
fn author() -> Value {
    json!({"given_names":"Ada","family_name":"Lovelace","email":"ada@example.edu","me":true})
}
#[test]
fn import_and_show_a_standalone_byline_without_a_token() {
    let dir = tempfile::tempdir().unwrap();
    let input = json!([author()]).to_string();
    cli(dir.path())
        .args(["authors", "import", "-", "--json"])
        .write_stdin(input)
        .assert()
        .success();
    let text = fs::read_to_string(dir.path().join("valency.toml")).unwrap();
    assert!(text.contains("[[authors]]"));
    assert!(!text.contains("license"));
    let result = cli(dir.path())
        .args(["authors", "show", "--json"])
        .output()
        .unwrap();
    assert!(result.status.success());
    let value: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["authors"], json!([author()]));
}
#[test]
fn import_preserves_answers_and_hub_and_requires_confirmation_to_replace() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("valency.toml");
    let original = include_str!("fixtures/answers/example.toml");
    fs::write(&path, original).unwrap();
    let input = json!({"authors":[author()]}).to_string();
    cli(dir.path())
        .args(["authors", "import", "-"])
        .write_stdin(input.clone())
        .assert()
        .code(2);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    cli(dir.path())
        .args(["authors", "import", "-", "--yes"])
        .write_stdin(input)
        .assert()
        .success();
    let before: toml::Value = toml::from_str(original).unwrap();
    let after: toml::Value = toml::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
    for (key, value) in before.as_table().unwrap() {
        if key != "authors" {
            assert_eq!(&after[key], value);
        }
    }
    assert_eq!(after["authors"].as_array().unwrap().len(), 1);
    assert!(
        fs::read_to_string(&path)
            .unwrap()
            .contains("# \"I am an author")
    );
}
#[test]
fn invalid_or_empty_import_does_not_write() {
    let dir = tempfile::tempdir().unwrap();
    for input in [
        "[]",
        r#"[{"given_names":"Ada","email":"invalid"}]"#,
        "broken",
    ] {
        cli(dir.path())
            .args(["authors", "import", "-"])
            .write_stdin(input)
            .assert()
            .code(1);
        assert!(!dir.path().join("valency.toml").exists());
    }
}
#[test]
fn import_file_resolves_from_invocation_directory() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("paper")).unwrap();
    fs::write(
        dir.path().join("authors.json"),
        json!([author()]).to_string(),
    )
    .unwrap();
    cli(dir.path())
        .args(["authors", "import", "authors.json", "paper"])
        .assert()
        .success();
    assert!(dir.path().join("paper/valency.toml").exists());
    assert!(!dir.path().join("valency.toml").exists());
}

#[test]
fn import_identifies_an_author_json_that_the_archive_would_include() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("authors.json"),
        json!([author()]).to_string(),
    )
    .unwrap();
    let result = cli(dir.path())
        .args(["authors", "import", "authors.json"])
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(
        String::from_utf8(result.stderr)
            .unwrap()
            .contains("would send it with the paper")
    );
}
#[test]
fn show_without_valency_toml_and_import_of_a_bad_author_say_what_to_fix() {
    let dir = tempfile::tempdir().unwrap();
    let out = cli(dir.path())
        .args(["authors", "show", "--json"])
        .output()
        .unwrap();
    let body: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "valency_toml_missing");
    let mut bad = author();
    bad["email"] = json!("not-an-email");
    for input in [json!([bad.clone()]), json!({"authors": [bad]})] {
        let out = cli(dir.path())
            .args(["authors", "import", "-", "--json"])
            .write_stdin(input.to_string())
            .output()
            .unwrap();
        let body: Value = serde_json::from_slice(&out.stdout).unwrap();
        let message = body["error"]["message"].as_str().unwrap();
        assert!(!message.contains("untagged"), "{message}");
        assert!(message.contains("line 1"), "{message}");
    }
}
