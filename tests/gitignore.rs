//! valency.toml holds author emails, so writing it in a Git repository also ignores it there.

use std::fs;
use std::path::Path;
use std::process::Command as Process;

use assert_cmd::Command;
use predicates::prelude::*;

const ADDED: &str = "# Holds author emails\nvalency.toml\n";

/// `home` keeps the developer's own Git configuration and ignore rules out of the test.
fn git(home: &Path, dir: &Path, args: &[&str]) -> String {
    let out = Process::new("git")
        .current_dir(dir)
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("XDG_CONFIG_HOME")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap()
}

/// `authors import` writes valency.toml without a token or a Hub.
fn write_toml(home: &Path, dir: &Path) -> assert_cmd::assert::Assert {
    Command::cargo_bin("valency")
        .unwrap()
        .current_dir(dir)
        .env("HOME", home)
        .env("USERPROFILE", home)
        .env("APPDATA", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("XDG_CONFIG_HOME")
        .args(["authors", "import", "-", "--yes"])
        .write_stdin(r#"[{"given_names":"Ada","family_name":"Lovelace","email":"ada@example.edu","me":true}]"#)
        .assert()
        .success()
}

fn repository() -> (tempfile::TempDir, tempfile::TempDir) {
    let (home, repo) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    git(home.path(), repo.path(), &["init", "--quiet"]);
    (home, repo)
}

#[test]
fn a_new_file_is_ignored_once_and_git_no_longer_offers_it() {
    let (home, repo) = repository();
    write_toml(home.path(), repo.path()).stderr(predicate::str::contains(
        "Added valency.toml to .gitignore, because it holds author emails.",
    ));
    write_toml(home.path(), repo.path()).stderr(predicate::str::contains(".gitignore").not());

    let ignore = repo.path().join(".gitignore");
    assert_eq!(fs::read_to_string(ignore).unwrap(), ADDED);
    assert_eq!(
        git(
            home.path(),
            repo.path(),
            &["status", "--porcelain", "--untracked-files=all"]
        ),
        "?? .gitignore\n"
    );
}

#[test]
fn a_paper_in_a_subfolder_gets_its_own_gitignore() {
    let (home, repo) = repository();
    let paper = repo.path().join("works").join("ice-trends");
    fs::create_dir_all(&paper).unwrap();
    write_toml(home.path(), &paper);

    assert_eq!(fs::read_to_string(paper.join(".gitignore")).unwrap(), ADDED);
    assert!(!repo.path().join(".gitignore").exists());
}

#[test]
fn the_rest_of_the_file_and_its_line_endings_stay() {
    for (before, after) in [
        ("build/", format!("build/\n{ADDED}")),
        ("build/\n", format!("build/\n{ADDED}")),
        (
            "build/\r\n*.log",
            "build/\r\n*.log\r\n# Holds author emails\r\nvalency.toml\r\n".to_owned(),
        ),
    ] {
        let (home, repo) = repository();
        let ignore = repo.path().join(".gitignore");
        fs::write(&ignore, before).unwrap();
        write_toml(home.path(), repo.path());
        assert_eq!(fs::read_to_string(&ignore).unwrap(), after, "{before:?}");
    }
}

#[test]
fn a_rule_in_any_ignore_file_is_enough() {
    let (home, repo) = repository();
    let paper = repo.path().join("paper");
    fs::create_dir(&paper).unwrap();
    fs::write(repo.path().join(".gitignore"), "*.toml\n").unwrap();
    write_toml(home.path(), &paper).stderr(predicate::str::contains(".gitignore").not());
    assert!(!paper.join(".gitignore").exists());
}

#[test]
fn a_file_someone_chose_to_commit_stays_tracked_and_unignored() {
    let (home, repo) = repository();
    fs::write(repo.path().join("valency.toml"), "schema_version = 1\n").unwrap();
    git(home.path(), repo.path(), &["add", "valency.toml"]);
    write_toml(home.path(), repo.path()).stderr(predicate::str::contains(".gitignore").not());
    assert!(!repo.path().join(".gitignore").exists());
}

#[test]
fn a_folder_outside_a_repository_gets_no_gitignore() {
    let (home, folder) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    write_toml(home.path(), folder.path());
    assert!(folder.path().join("valency.toml").exists());
    assert!(!folder.path().join(".gitignore").exists());
}
