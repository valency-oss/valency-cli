use assert_cmd::Command;
use predicates::prelude::*;

const FOOTER: &str = "Using an agent? `valency skill` prints its instructions; \
                      `valency skill install` adds them for your agents.\n";

fn valency() -> Command {
    Command::cargo_bin("valency").unwrap()
}

#[test]
fn help_ends_with_the_agent_footer() {
    valency()
        .arg("--help")
        .assert()
        .code(0)
        .stdout(predicate::str::ends_with(FOOTER));
}

#[test]
fn version_is_the_crate_version() {
    valency()
        .arg("--version")
        .assert()
        .code(0)
        .stdout(format!("valency {}\n", env!("CARGO_PKG_VERSION")));
}

#[test]
fn unknown_flag_is_a_usage_error() {
    valency().args(["init", "--bogus"]).assert().code(2);
}

#[test]
fn unbuilt_command_exits_1() {
    valency()
        .args(["authors", "draft"])
        .assert()
        .code(1)
        .stdout("")
        .stderr("valency authors draft: not implemented yet\n");
}

#[test]
fn json_error_is_one_object_on_stdout() {
    let out = valency()
        .args(["authors", "draft", "--json"])
        .assert()
        .code(1);
    let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(
        body,
        serde_json::json!({ "error": {
            "code": "not_implemented",
            "message": "valency authors draft: not implemented yet",
        }})
    );
}
