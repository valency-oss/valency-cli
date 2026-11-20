use assert_cmd::Command;
use predicates::prelude::*;

const FOOTER: &str = "Using an agent? `valency skill` prints its instructions; \
                      `valency skill install` adds them for your agents.\n";

fn valency() -> Command {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.env_remove("VALENCY_TOKEN");
    cmd
}

fn help(args: &[&str]) -> String {
    let out = valency().args(args).arg("--help").assert().code(0);
    String::from_utf8(out.get_output().stdout.clone()).unwrap()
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
fn help_lists_every_exit_code_and_the_json_error_fields() {
    let help = help(&[]);
    for line in ["  0    ", "  1    ", "  2    ", "  75   ", "  141  "] {
        assert!(help.contains(line), "{line:?} in\n{help}");
    }
    for code in [
        "confirmation_needed",
        "not_a_terminal",
        "valency_toml_exists",
    ] {
        assert!(help.contains(code), "{code} in\n{help}");
    }
    for field in ["code", "message", "next", "retry", "who"] {
        assert!(help.contains(&format!("  {field} ")), "{field} in\n{help}");
    }
}

#[test]
fn each_command_says_what_it_writes() {
    for (args, writes) in [
        (&["init"][..], "Writes valency.toml"),
        (&["check"], "Writes nothing"),
        (&["submit"], "Writes valency.toml's [hub] table"),
        (&["reference"], "Writes nothing"),
        (
            &["authors", "draft"],
            "Writes nothing. Sends Hub the start of each .tex file",
        ),
        (&["skill"], "Writes nothing"),
        (&["skill", "install"], "Writes .agents/skills/valency"),
    ] {
        let help = help(args);
        assert!(help.contains(writes), "{args:?}:\n{help}");
    }
}

#[test]
fn commands_that_reach_hub_say_what_exit_75_means() {
    for args in [
        &["init"][..],
        &["check"],
        &["submit"],
        &["reference"],
        &["authors", "draft"],
    ] {
        let help = help(args);
        assert!(
            help.contains("Exit 75") && help.to_lowercase().contains("run the same command again"),
            "{args:?}:\n{help}"
        );
    }
}

#[test]
fn yes_belongs_to_init_and_submit_only() {
    assert!(help(&["init"]).contains("Replace an existing valency.toml"));
    assert!(help(&["submit"]).contains("Answer yes to submit's question"));
    for args in [
        &["check"][..],
        &["reference"],
        &["authors", "draft"],
        &["skill"],
    ] {
        assert!(!help(args).contains("--yes"), "{args:?}");
        valency().args(args).arg("--yes").assert().code(2);
    }
}

#[test]
fn init_help_shows_the_answers_format_with_an_example() {
    let help = help(&["init"]);
    assert!(help.contains("Keys marked * are required."), "{help}");
    assert!(
        help.contains(include_str!("../src/answers.example.json")),
        "{help}"
    );
    let short = valency().args(["init", "-h"]).assert().code(0);
    let short = String::from_utf8(short.get_output().stdout.clone()).unwrap();
    assert!(short.contains("Writes valency.toml"), "{short}");
    assert!(!short.contains("schema_version"), "{short}");
}

#[test]
fn the_shipped_example_gets_past_the_answers_check() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("answers.json");
    std::fs::write(&file, include_str!("../src/answers.example.json")).unwrap();

    let out = valency()
        .current_dir(dir.path())
        .args(["init", "--json", "--answers"])
        .arg(&file)
        .assert()
        .code(1);

    let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(body["error"]["code"], "cli_token_missing");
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
    let out = valency().arg("skill").assert().code(1).stdout("");
    let stderr = String::from_utf8(out.get_output().stderr.clone()).unwrap();
    assert!(
        stderr.starts_with("valency skill: not implemented yet\n"),
        "{stderr}"
    );
}

#[test]
fn json_error_is_one_object_on_stdout_with_the_next_step() {
    let out = valency().args(["skill", "--json"]).assert().code(1);
    let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let stderr = String::from_utf8(out.get_output().stderr.clone()).unwrap();
    assert_eq!(body["error"]["code"], "not_implemented");
    assert_eq!(
        body["error"]["message"],
        "valency skill: not implemented yet"
    );
    assert_eq!(body["error"]["next"], stderr.lines().last().unwrap());
    assert_eq!(body["error"]["retry"], false);
    assert_eq!(body["error"]["who"], "researcher");
}
