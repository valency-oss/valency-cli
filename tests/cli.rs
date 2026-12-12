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
        (&["submit"], "Writes valency.toml's [hub] table"),
        (
            &["submit"],
            "With --dry-run, writes nothing and sends no files",
        ),
        (
            &["init"],
            "With --questions, writes nothing. It reads Hub's lists, your account and your author book",
        ),
        (&["upgrade"], "writes it over this copy"),
        (
            &["status"],
            "Writes nothing. Reads valency.toml's [hub] table",
        ),
        (
            &["submit"],
            "With --work WORK_ID, a folder whose valency.toml has no [hub] table",
        ),
        (&["skill"], "Writes nothing"),
        (&["skill", "install"], "Writes .agents/skills/valency"),
        (
            &["reviews", "status"],
            "Writes nothing. Reads the target's reviews from Hub, with GETs only",
        ),
        (
            &["reviews", "show"],
            "Writes nothing. Reads the target's reviews from Hub, with GETs only",
        ),
        (
            &["reviews", "respond"],
            "Sends Hub the researcher's responses to review findings",
        ),
        (
            &["reviews", "edit"],
            "Sends Hub a change to one of the researcher's responses",
        ),
        (
            &["reviews", "delete"],
            "Sends Hub the deletion of one of the researcher's responses",
        ),
        (
            &["reviews", "done"],
            "Sends Hub the researcher's statement that they read these reviews",
        ),
    ] {
        let help = help(args);
        assert!(help.contains(writes), "{args:?}:\n{help}");
    }
}

#[test]
fn commands_that_reach_hub_say_what_exit_75_means() {
    for args in [
        &["init"][..],
        &["submit"],
        &["status"],
        &["reviews", "status"],
        &["reviews", "show"],
        &["reviews", "respond"],
        &["reviews", "edit"],
        &["reviews", "delete"],
        &["reviews", "done"],
    ] {
        let help = help(args);
        assert!(
            help.contains("Exit 75") && help.to_lowercase().contains("run the same command again"),
            "{args:?}:\n{help}"
        );
    }
}

#[test]
fn yes_belongs_only_to_commands_that_can_replace_data() {
    assert!(help(&["init"]).contains("Replace an existing valency.toml"));
    assert!(help(&["submit"]).contains("Answer yes to submit's question"));
    for args in [
        &["skill"][..],
        &["upgrade"],
        &["status"],
        &["reviews", "status"],
        &["reviews", "show"],
        &["reviews", "respond"],
        &["reviews", "edit"],
    ] {
        assert!(!help(args).contains("--yes"), "{args:?}");
        valency().args(args).arg("--yes").assert().code(2);
    }
    assert!(help(&["reviews", "delete"]).contains("Delete this response?"));
    assert!(help(&["reviews", "done"]).contains("--seen-review"));
}

#[test]
fn questions_replaces_reference_and_rejects_answer_flags() {
    valency().arg("reference").assert().code(2);
    assert!(help(&["authors", "draft"]).contains("--yes"));
    for flags in [&["--answers", "answers.json"][..], &["--yes"]] {
        let out = valency()
            .args(["init", "--questions", "--json"])
            .args(flags)
            .assert()
            .code(2);
        let stderr = String::from_utf8(out.get_output().stderr.clone()).unwrap();
        assert!(
            stderr.contains("'--questions' cannot be used with") && stderr.contains(flags[0]),
            "{stderr}"
        );
    }
}

#[test]
fn upgrade_replaces_self_update() {
    valency().args(["self", "update"]).assert().code(2);
    assert!(help(&["upgrade"]).contains("When a newer release exists, writes it over this copy"));
}

#[test]
fn check_is_gone_and_submit_dry_run_states_its_limit() {
    valency().arg("check").assert().code(2);
    let help = help(&["submit"]);
    assert!(help.contains("--dry-run"), "{help}");
    assert!(
        help.contains("Hub reads the paper only after the upload, so a dry run can't tell"),
        "{help}"
    );
}

#[test]
fn init_help_shows_the_answers_format_with_an_example() {
    let help = help(&["init"]);
    assert!(help.contains("* are required."), "{help}");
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
fn json_error_is_one_object_on_stdout_with_the_next_step() {
    let out = valency()
        .args(["init", "--questions", "--json"])
        .env_remove("VALENCY_TOKEN")
        .assert()
        .code(1);
    let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let stderr = String::from_utf8(out.get_output().stderr.clone()).unwrap();
    assert_eq!(body["error"]["code"], "cli_token_missing");
    assert!(body["error"]["message"].is_string());
    assert_eq!(body["error"]["next"], stderr.lines().last().unwrap());
    assert_eq!(body["error"]["retry"], false);
    assert_eq!(body["error"]["who"], "researcher");
}

#[test]
fn redirected_errors_stay_plain_even_when_color_is_forced() {
    let dir = tempfile::tempdir().unwrap();
    for term in ["xterm-256color", "dumb"] {
        let out = valency()
            .current_dir(dir.path())
            .args(["submit", "--json"])
            .env("TERM", term)
            .env("CLICOLOR_FORCE", "1")
            .assert()
            .code(1);
        let output = out.get_output();
        let body: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(body["error"]["code"], "cli_token_missing");
        let stderr = String::from_utf8(output.stderr.clone()).unwrap();
        assert!(!stderr.contains('\x1b'), "{stderr:?}");
        assert!(!stderr.contains("####"), "{stderr}");
        assert_eq!(stderr.lines().count(), 2, "{stderr}");
    }
}

#[test]
fn status_without_a_hub_table_needs_no_token() {
    let dir = tempfile::tempdir().unwrap();
    let out = valency()
        .current_dir(dir.path())
        .args(["status", "--json"])
        .assert()
        .code(0);
    let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(body["status"], "not_submitted");
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
}

#[test]
fn local_status_names_the_paper_and_gives_one_command_for_the_same_folder() {
    let dir = tempfile::tempdir().unwrap();
    let paper = dir.path().join("My paper");
    std::fs::create_dir(&paper).unwrap();
    std::fs::write(paper.join("draft.pdf"), "%PDF").unwrap();
    let status = || {
        let out = valency()
            .current_dir(dir.path())
            .args(["status", "My paper", "--json"])
            .assert()
            .success();
        let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(body["status"], "not_submitted");
        let message = body["message"].as_str().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.get_output().stderr).trim_end(),
            message
        );
        message.to_owned()
    };
    let init = "valency init \"My paper\"";
    let preview = "valency submit --dry-run \"My paper\"";
    let fresh = status();
    assert!(
        fresh.contains("Manuscript   draft.pdf") && fresh.ends_with(init),
        "{fresh}"
    );

    let toml = paper.join("valency.toml");
    std::fs::write(&toml, "schema_version = 1\nauthors = []\n").unwrap();
    assert!(status().ends_with(init));
    let fixture = include_str!("fixtures/answers/example.toml")
        .split("[hub]")
        .next()
        .unwrap();
    std::fs::write(&toml, fixture).unwrap();
    let ready = status();
    assert!(
        ready.contains("Manuscript   draft.pdf\nAnswers      Saved in valency.toml")
            && ready.ends_with(preview),
        "{ready}"
    );

    std::fs::write(
        paper.join("main.tex"),
        r"\documentclass{article}\begin{document}",
    )
    .unwrap();
    let ambiguous = status();
    assert!(
        ambiguous.contains("Multiple possible manuscripts") && ambiguous.ends_with(init),
        "{ambiguous}"
    );
    std::fs::write(&toml, format!("pdf = \"draft.pdf\"\n{fixture}")).unwrap();
    assert_eq!(status(), ready);
    std::fs::remove_file(paper.join("draft.pdf")).unwrap();
    let missing = status();
    assert!(
        missing.contains("draft.pdf") && missing.ends_with(init),
        "{missing}"
    );
}
