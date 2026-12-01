use std::io::Cursor;

use clap::Parser;
use serde_json::{Value, json};
use tempfile::TempDir;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::*;

const PREK: &[u8] = include_bytes!("../../tests/fixtures/update/prek-v0.5.11-dist-manifest.json");
const VALENCY: &[u8] =
    include_bytes!("../../tests/fixtures/update/valency-v0.1.0-dev-dist-manifest.json");

fn v(version: &str) -> Version {
    Version::parse(version).unwrap()
}

fn at(hours: i64) -> Timestamp {
    "2026-11-19T12:00:00Z".parse::<Timestamp>().unwrap() + SignedDuration::from_hours(hours)
}

fn manifest(version: &str) -> Value {
    json!({
        "announcement_tag": format!("v{version}"),
        "releases": [{ "app_name": "valency", "app_version": version }],
    })
}

struct Setup {
    dir: TempDir,
    daily: Daily,
}

impl Setup {
    fn new(current: &str, releases: &str) -> Setup {
        let dir = TempDir::new().unwrap();
        let bin = dir.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let daily = Daily {
            updater: Updater {
                current: v(current),
                releases: releases.into(),
                receipt: Receipt {
                    install_prefix: bin.clone(),
                    binaries: vec!["valency".into()],
                    modify_path: false,
                },
                exe: bin.join("valency"),
            },
            cache: dir.path().join("valency/update-check.json"),
            timeout: Duration::from_millis(300),
        };
        Setup { dir, daily }
    }

    fn cache(&self) -> Cache {
        Cache::load(&self.daily.cache)
    }

    fn set_cache(&self, cache: &Cache) {
        cache.save(&self.daily.cache).unwrap();
    }

    fn checked(&self, latest: &str, hours: i64) {
        self.set_cache(&Cache {
            checked_at: Some(at(hours)),
            latest: Some(v(latest)),
            ..self.cache()
        });
    }

    fn prompt(&self, hours: i64, typed: &str) -> Option<Answer> {
        self.daily.prompt(at(hours), Cursor::new(typed.as_bytes()))
    }
}

async fn releases(manifest_reply: ResponseTemplate) -> MockServer {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/latest/download/dist-manifest.json"))
        .respond_with(manifest_reply)
        .mount(&server)
        .await;
    server
}

fn requests_to(server_requests: &[wiremock::Request], suffix: &str) -> usize {
    server_requests
        .iter()
        .filter(|r| r.url.path().ends_with(suffix))
        .count()
}

#[test]
fn reads_the_version_and_tag_from_dist_manifests() {
    assert_eq!(
        Release::from_manifest(PREK, "prek").unwrap(),
        Release {
            version: v("0.5.11"),
            tag: "v0.5.11".into()
        }
    );
    assert_eq!(
        Release::from_manifest(VALENCY, "valency").unwrap(),
        Release {
            version: v("0.1.0-dev"),
            tag: "v0.1.0-dev".into()
        }
    );
    assert!(Release::from_manifest(PREK, "valency").is_err());
    assert!(Release::from_manifest(b"<html>", "valency").is_err());
}

#[test]
fn a_newer_version_prompts_and_the_same_or_an_older_one_does_not() {
    for (current, latest, asks) in [
        ("0.1.0", "0.2.0", true),
        ("0.1.0-rc.1", "0.1.0", true),
        ("0.1.0", "0.1.0", false),
        ("0.2.0", "0.1.9", false),
        ("0.1.0", "0.1.0-rc.2", false),
    ] {
        let setup = Setup::new(current, "http://127.0.0.1:9");
        setup.checked(latest, 0);
        let asked = setup.prompt(1, "n\n").is_some();
        assert_eq!(asked, asks, "{current} with {latest} out");
    }
}

#[test]
fn no_answer_or_an_unknown_one_counts_as_no() {
    let setup = Setup::new("0.1.0", "http://127.0.0.1:9");
    setup.checked("0.2.0", 0);
    assert_eq!(setup.prompt(1, "maybe\nY\n"), Some(Answer::Yes));
    let setup = Setup::new("0.1.0", "http://127.0.0.1:9");
    setup.checked("0.2.0", 0);
    assert_eq!(setup.prompt(1, "maybe\n"), Some(Answer::Later));
    let setup = Setup::new("0.1.0", "http://127.0.0.1:9");
    setup.checked("0.2.0", 0);
    assert_eq!(setup.prompt(1, "\n"), Some(Answer::Yes));
}

#[test]
fn n_asks_again_after_the_next_days_check() {
    let setup = Setup::new("0.1.0", "http://127.0.0.1:9");
    setup.checked("0.2.0", 0);
    assert_eq!(setup.prompt(1, "n\n"), Some(Answer::Later));
    assert_eq!(setup.prompt(5, "n\n"), None);
    setup.checked("0.2.0", 24);
    assert_eq!(setup.prompt(24, "n\n"), Some(Answer::Later));
}

#[test]
fn s_skips_that_version_until_a_newer_one_is_out() {
    let setup = Setup::new("0.1.0", "http://127.0.0.1:9");
    setup.checked("0.2.0", 0);
    assert_eq!(setup.prompt(1, "s\n"), Some(Answer::Skip));
    assert_eq!(setup.cache().dismissed_version, Some(v("0.2.0")));
    setup.checked("0.2.0", 24);
    assert_eq!(setup.prompt(25, "n\n"), None);
    setup.checked("0.2.1", 48);
    assert_eq!(setup.prompt(49, "n\n"), Some(Answer::Later));
}

#[tokio::test]
async fn checks_at_most_once_a_day() {
    let server = releases(ResponseTemplate::new(200).set_body_json(manifest("0.2.0"))).await;
    let setup = Setup::new("0.1.0", &server.uri());

    let pending = setup
        .daily
        .claim_todays_check(at(0))
        .expect("no check yet, so one is due");
    setup.daily.finish(pending);
    assert_eq!(setup.cache().latest, Some(v("0.2.0")));
    assert!(setup.daily.claim_todays_check(at(23)).is_none());
    let pending = setup.daily.claim_todays_check(at(24)).expect("a day later");
    setup.daily.finish(pending);

    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[tokio::test]
async fn a_404_a_timeout_or_bad_json_means_no_update() {
    for reply in [
        ResponseTemplate::new(404),
        ResponseTemplate::new(200)
            .set_body_json(manifest("0.2.0"))
            .set_delay(Duration::from_secs(2)),
        ResponseTemplate::new(200).set_body_string("{\"releases\": "),
        ResponseTemplate::new(200).set_body_json(json!({"announcement_tag": "v0.2.0"})),
    ] {
        let server = releases(reply).await;
        let setup = Setup::new("0.1.0", &server.uri());
        let pending = setup.daily.claim_todays_check(at(0)).unwrap();
        setup.daily.finish(pending);
        assert_eq!(
            setup.cache(),
            Cache {
                checked_at: Some(at(0)),
                ..Cache::default()
            }
        );
        assert_eq!(setup.prompt(1, "y\n"), None);
        assert!(setup.daily.claim_todays_check(at(2)).is_none());
    }
}

#[test]
fn every_suppression_rule_turns_the_check_off() {
    let gate = |args: &[&str], env: &[&str], terminal: bool| {
        let cli = Cli::try_parse_from([&["valency"], args].concat()).unwrap();
        UpdateCheck::decide(&cli, &|name| env.contains(&name), terminal).allowed
    };
    assert!(
        gate(&["submit", "--dry-run"], &[], true),
        "a person at a terminal"
    );
    assert!(gate(&["init"], &[], true), "the interactive init");
    for env in ["VALENCY_NO_UPDATE_CHECK", "CI", "BUILD_NUMBER", "RUN_ID"] {
        assert!(!gate(&["submit", "--dry-run"], &[env], true), "{env}");
    }
    assert!(!gate(&["submit", "--dry-run"], &[], false), "no terminal");
    for args in [
        &["submit", "--dry-run", "--json"][..],
        &["submit", "--yes"],
        &["init", "--answers", "answers.json"],
        &["skill"],
        &["skill", "install"],
        &["upgrade"],
    ] {
        assert!(!gate(args, &[], true), "{args:?}");
    }
}

#[test]
fn upgrade_needs_a_receipt_for_this_copy() {
    let dir = TempDir::new().unwrap();
    let bin = dir.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let receipt = dir.path().join("valency-receipt.json");
    let name = format!("valency{}", std::env::consts::EXE_SUFFIX);
    let exe = bin.join(&name);

    let missing = Updater::new(&receipt, exe.clone()).err().unwrap();
    assert_eq!(missing.code(), "upgrade_unavailable");
    assert!(
        missing.to_string().contains("no install receipt"),
        "{missing}"
    );

    let elsewhere = dir.path().join("elsewhere");
    fs::create_dir(&elsewhere).unwrap();
    let receipt_for = |prefix: &Path| {
        let body =
            json!({ "install_prefix": prefix, "install_layout": "flat", "binaries": [&name] });
        fs::write(&receipt, body.to_string()).unwrap();
    };
    receipt_for(&elsewhere);
    let other = Updater::new(&receipt, exe.clone()).err().unwrap();
    assert_eq!(other.code(), "upgrade_unavailable");

    receipt_for(&bin);
    assert!(Updater::new(&receipt, exe.clone()).is_ok());
    for renamed in ["valency-old", "valency.bak"] {
        let err = Updater::new(&receipt, bin.join(renamed)).err().unwrap();
        assert_eq!(err.code(), "upgrade_unavailable", "{renamed}");
    }
    receipt_for(dir.path());
    assert!(Updater::new(&receipt, exe).is_ok(), "the prefix's bin");
}

#[test]
fn the_running_exe_moves_aside_and_a_copy_stays_in_its_place() {
    let dir = TempDir::new().unwrap();
    let exe = dir.path().join("valency.exe");
    let aside = dir.path().join("valency.exe.old");
    fs::write(&exe, "0.1.0").unwrap();
    fs::write(&aside, "an earlier update").unwrap();

    assert_eq!(move_running_exe_aside(&exe).unwrap(), aside);

    assert_eq!(fs::read_to_string(&exe).unwrap(), "0.1.0");
    assert_eq!(fs::read_to_string(&aside).unwrap(), "0.1.0");
    assert!(!dir.path().join("valency.exe.new").exists());
}

#[cfg(unix)]
mod installer {
    use super::*;

    const RECORD: &str = "printf '%s %s' \"$VALENCY_INSTALL_DIR\" \"${VALENCY_NO_MODIFY_PATH:-}\" \
                          > \"$VALENCY_INSTALL_DIR/installed\"\n";

    async fn release(version: &str, script: &str) -> MockServer {
        let server = releases(ResponseTemplate::new(200).set_body_json(manifest(version))).await;
        Mock::given(method("GET"))
            .and(path(format!("/download/v{version}/valency-installer.sh")))
            .respond_with(ResponseTemplate::new(200).set_body_string(script))
            .mount(&server)
            .await;
        server
    }

    fn installed(setup: &Setup) -> Option<String> {
        fs::read_to_string(setup.dir.path().join("bin/installed")).ok()
    }

    #[tokio::test]
    async fn upgrade_runs_the_installer_into_the_receipts_directory() {
        let server = release("0.2.0", RECORD).await;
        let setup = Setup::new("0.1.0", &server.uri());

        let outcome = setup.daily.updater.update().await.unwrap();

        assert_eq!(outcome, Outcome::Updated(v("0.2.0")));
        let bin = setup.dir.path().join("bin");
        assert_eq!(installed(&setup), Some(format!("{} 1", bin.display())));
    }

    #[tokio::test]
    async fn an_installer_that_leaves_the_old_version_fails_the_update() {
        for (prints, updated) in [
            ("valency 0.2.0", true),
            ("valency 0.1.0", false),
            ("other-tool 1.0", false),
        ] {
            let script = format!(
                "printf '#!/bin/sh\\necho {prints}\\n' > \"$VALENCY_INSTALL_DIR/valency\"\n\
                 chmod +x \"$VALENCY_INSTALL_DIR/valency\"\n"
            );
            let server = release("0.2.0", &script).await;
            let setup = Setup::new("0.1.0", &server.uri());

            let outcome = setup.daily.updater.update().await;

            match outcome {
                Ok(Outcome::Updated(version)) if updated => assert_eq!(version, v("0.2.0")),
                Err(err) if !updated => {
                    assert_eq!(err.code(), "update_failed");
                    let printed = prints.strip_prefix("valency ").unwrap_or(prints);
                    assert!(err.to_string().contains(printed), "{err}");
                }
                other => panic!("printing {prints}: {other:?}"),
            }
        }
    }

    #[tokio::test]
    async fn upgrade_on_the_latest_version_installs_nothing() {
        let server = release("0.2.0", RECORD).await;
        let setup = Setup::new("0.2.0", &server.uri());

        let outcome = setup.daily.updater.update().await.unwrap();

        assert_eq!(outcome, Outcome::Latest(v("0.2.0")));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests_to(&requests, "valency-installer.sh"), 0);
        assert_eq!(installed(&setup), None);
    }

    #[tokio::test]
    async fn a_failing_installer_is_an_update_failure() {
        let server = release("0.2.0", "exit 3\n").await;
        let setup = Setup::new("0.1.0", &server.uri());

        let err = setup.daily.updater.update().await.unwrap_err();

        assert_eq!(err.code(), "update_failed");
        assert!(err.to_string().contains("exit status: 3"), "{err}");
    }

    async fn run_after(setup: &Setup, typed: &'static str) -> (Exit, bool) {
        let ran = std::cell::Cell::new(false);
        let command = async {
            ran.set(true);
            Exit::Ok
        };
        let input = Cursor::new(typed.as_bytes());
        let exit = setup
            .daily
            .run_with_update_check(at(1), input, command)
            .await;
        (exit, ran.get())
    }

    #[tokio::test]
    async fn yes_updates_and_stops_so_the_command_runs_on_the_new_version() {
        let server = release("0.2.0", RECORD).await;
        let setup = Setup::new("0.1.0", &server.uri());
        setup.checked("0.2.0", 0);

        assert_eq!(run_after(&setup, "y\n").await, (Exit::Incomplete, false));
        assert!(installed(&setup).is_some());
    }

    #[tokio::test]
    async fn no_or_a_failed_update_runs_the_command() {
        let server = release("0.2.0", "exit 3\n").await;
        let setup = Setup::new("0.1.0", &server.uri());
        setup.checked("0.2.0", 0);
        assert_eq!(run_after(&setup, "y\n").await, (Exit::Ok, true));

        let setup = Setup::new("0.1.0", &server.uri());
        setup.checked("0.2.0", 0);
        assert_eq!(run_after(&setup, "n\n").await, (Exit::Ok, true));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests_to(&requests, "valency-installer.sh"), 1);
    }

    #[tokio::test]
    async fn the_426_offer_updates_on_yes_and_not_on_no() {
        let server = release("0.2.0", RECORD).await;
        let setup = Setup::new("0.1.0", &server.uri());

        assert!(!offer(&setup.daily.updater, Cursor::new(&b"n\n"[..])).await);
        assert_eq!(installed(&setup), None);
        assert!(offer(&setup.daily.updater, Cursor::new(&b"\n"[..])).await);
        assert!(installed(&setup).is_some());

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests_to(&requests, "valency-installer.sh"), 1);
    }
}

#[test]
fn a_windows_canonical_path_is_shown_without_its_verbatim_prefix() {
    assert_eq!(
        without_verbatim_prefix(Path::new(r"\\?\C:\Users\ada\valency.exe")),
        r"C:\Users\ada\valency.exe"
    );
    assert_eq!(
        without_verbatim_prefix(Path::new(r"\\?\UNC\server\share\valency.exe")),
        r"\\server\share\valency.exe"
    );
    assert_eq!(
        without_verbatim_prefix(Path::new("/usr/bin/valency")),
        "/usr/bin/valency"
    );
}

#[tokio::test]
async fn upgrade_with_no_stable_release_says_so_and_is_not_retried() {
    let server = releases(ResponseTemplate::new(404)).await;
    let setup = Setup::new("0.1.0-rc.2", &server.uri());

    let err = setup.daily.updater.update().await.unwrap_err();

    assert_eq!(err.code(), "no_stable_release");
    assert!(err.to_string().contains("only to stable releases"), "{err}");
    let next = crate::next::for_code(err.code(), None);
    assert!(!next.retry);
    assert!(next.step.contains("release candidate"), "{}", next.step);
}

/// Puts a copy of valency where `exe` names, and a dist-info written by `installer` in
/// `site_packages` when given, whose RECORD lists the copy as a wheel install leaves it.
fn installed_at(exe: &Path, site_packages: Option<(&Path, &str)>) {
    fs::create_dir_all(exe.parent().unwrap()).unwrap();
    fs::write(exe, "").unwrap();
    if let Some((site_packages, installer)) = site_packages {
        let dist_info = site_packages.join("valency-0.1.0.dist-info");
        fs::create_dir_all(&dist_info).unwrap();
        fs::write(dist_info.join("INSTALLER"), installer).unwrap();
        let name = exe.file_name().unwrap().to_str().unwrap();
        let record =
            format!("valency-0.1.0.dist-info/INSTALLER,,\n../../../bin/{name},sha256=x,0\n");
        fs::write(dist_info.join("RECORD"), record).unwrap();
    }
}

/// The file pipx or uv tool leaves at the root of the environment it made.
fn marked_by(exe: &Path, marker: &str) {
    fs::write(exe.parent().unwrap().parent().unwrap().join(marker), "").unwrap();
}

#[test]
fn each_package_managers_layout_names_it() {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    let home = root.join("home");
    type Case<'a> = (PathBuf, Option<(PathBuf, &'a str)>, Option<Manager>);
    let cases: Vec<Case> = vec![
        (
            root.join("opt/homebrew/Cellar/valency/0.1.0/bin/valency"),
            None,
            Some(Manager::Homebrew),
        ),
        (
            root.join("home/linuxbrew/.linuxbrew/Cellar/valency/0.1.0/bin/valency"),
            None,
            Some(Manager::Homebrew),
        ),
        (
            home.join(".local/share/uv/tools/valency/bin/valency"),
            Some((
                home.join(".local/share/uv/tools/valency/lib/python3.12/site-packages"),
                "uv",
            )),
            Some(Manager::UvTool),
        ),
        // pipx writes INSTALLER "uv" when it installs through uv.
        (
            home.join(".local/share/pipx/venvs/valency/bin/valency"),
            Some((
                home.join(".local/share/pipx/venvs/valency/lib/python3.12/site-packages"),
                "uv\n",
            )),
            Some(Manager::Pipx),
        ),
        (
            home.join("pipx/venvs/valency/Scripts/valency.exe"),
            Some((home.join("pipx/venvs/valency/Lib/site-packages"), "pip\n")),
            Some(Manager::Pipx),
        ),
        (
            root.join("uvv/bin/valency"),
            Some((root.join("uvv/lib/python3.13/site-packages"), "uv")),
            Some(Manager::UvPip),
        ),
        (
            home.join(".cache/uv/archive-v0/302MfVsiU41ciUr6/bin/valency"),
            Some((
                home.join(".cache/uv/archive-v0/302MfVsiU41ciUr6/lib/python3.13/site-packages"),
                "uv",
            )),
            Some(Manager::Uvx),
        ),
        (
            root.join("venv/bin/valency"),
            Some((root.join("venv/lib/python3.12/site-packages"), "pip\n")),
            Some(Manager::Pip),
        ),
        (
            home.join("Library/Python/3.12/bin/valency"),
            Some((
                home.join("Library/Python/3.12/lib/python/site-packages"),
                "pip\n",
            )),
            Some(Manager::Pip),
        ),
        (
            home.join("AppData/Roaming/Python/Python312/Scripts/valency.exe"),
            Some((
                home.join("AppData/Roaming/Python/Python312/site-packages"),
                "pip\n",
            )),
            Some(Manager::Pip),
        ),
        (
            root.join("usr/local/bin/valency"),
            Some((root.join("usr/local/lib/python3.12/dist-packages"), "pip\n")),
            Some(Manager::Pip),
        ),
        // A dist-info with an empty INSTALLER still means a wheel install.
        (
            root.join("conda/bin/valency"),
            Some((root.join("conda/lib/python3.12/site-packages"), "")),
            Some(Manager::Pip),
        ),
        // The marker files decide, not the folder names.
        (
            root.join("managed/valency/bin/valency"),
            Some((
                root.join("managed/valency/lib/python3.12/site-packages"),
                "uv",
            )),
            Some(Manager::UvTool),
        ),
        (
            root.join("pipx-elsewhere/valency/bin/valency"),
            Some((
                root.join("pipx-elsewhere/valency/lib/python3.12/site-packages"),
                "uv",
            )),
            Some(Manager::Pipx),
        ),
        (
            root.join("tools/valency/bin/valency"),
            Some((
                root.join("tools/valency/lib/python3.12/site-packages"),
                "uv",
            )),
            Some(Manager::UvPip),
        ),
        (home.join(".local/bin/valency"), None, None),
        (root.join("Cellar/other/bin/valency"), None, None),
    ];
    for (exe, site_packages, manager) in cases {
        installed_at(
            &exe,
            site_packages.as_ref().map(|(dir, by)| (dir.as_path(), *by)),
        );
        match manager {
            Some(Manager::Pipx) => marked_by(&exe, "pipx_metadata.json"),
            Some(Manager::UvTool) => marked_by(&exe, "uv-receipt.toml"),
            _ => {}
        }
        assert_eq!(Manager::of(&exe), manager, "{}", exe.display());
    }
    assert_eq!(
        Manager::of(Path::new(
            "/nix/store/0123456789abcdfghijklmnpqrsvwxyz-valency-0.1.0/bin/valency"
        )),
        Some(Manager::Nix)
    );
}

#[test]
fn a_package_manager_copy_is_told_its_command() {
    let dir = TempDir::new().unwrap();
    let exe = dir
        .path()
        .join("opt/homebrew/Cellar/valency/0.1.0/bin/valency");
    installed_at(&exe, None);
    let receipt = dir.path().join("valency-receipt.json");

    let err = Updater::new(&receipt, exe.clone()).err().unwrap();
    assert_eq!(err.code(), "upgrade_unavailable");
    assert_eq!(
        err.to_string(),
        "valency can't update itself: Homebrew installed it. Run brew upgrade valency instead \
         (upgrade_unavailable)."
    );
    assert_eq!(err.next().step, "Run brew upgrade valency.");
    let json = crate::cli::CliError::from(err).json();
    assert_eq!(json["error"]["code"], "upgrade_unavailable");
    assert_eq!(json["error"]["next"], "Run brew upgrade valency.");

    let elsewhere =
        json!({ "install_prefix": dir.path().join("elsewhere"), "binaries": ["valency"] });
    fs::write(&receipt, elsewhere.to_string()).unwrap();
    let err = Updater::new(&receipt, exe).err().unwrap();
    assert!(
        matches!(err, UpdateError::Managed(Manager::Homebrew)),
        "{err}"
    );
}

#[test]
fn a_receipt_for_this_copy_wins_over_a_package_managers_layout() {
    let dir = TempDir::new().unwrap();
    let bin = dir.path().join("Cellar/valency/bin");
    let exe = bin.join(format!("valency{}", std::env::consts::EXE_SUFFIX));
    installed_at(&exe, None);
    let receipt = dir.path().join("valency-receipt.json");
    let body = json!({
        "install_prefix": bin,
        "binaries": [exe.file_name().unwrap().to_str().unwrap()],
    });
    fs::write(&receipt, body.to_string()).unwrap();
    assert_eq!(Manager::of(&exe), Some(Manager::Homebrew));
    assert!(Updater::new(&receipt, exe).is_ok());
}

#[test]
fn a_dist_info_that_does_not_list_this_copy_is_not_its_installer() {
    let dir = TempDir::new().unwrap();
    let exe = dir.path().join("venv/bin/valency");
    installed_at(&exe, None);
    let dist_info = dir
        .path()
        .join("venv/lib/python3.12/site-packages/valency-0.0.1.dist-info");
    fs::create_dir_all(&dist_info).unwrap();
    fs::write(dist_info.join("INSTALLER"), "pip\n").unwrap();
    fs::write(
        dist_info.join("RECORD"),
        "valency-0.0.1.dist-info/METADATA,sha256=x,1\nvalency/__init__.py,sha256=x,0\n",
    )
    .unwrap();
    assert_eq!(Manager::of(&exe), None);
}
