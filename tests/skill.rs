use std::fs;
use std::path::Path;

use assert_cmd::Command;

const SKILL_MD: &str = include_str!("../skills/valency/SKILL.md");
const REVIEWS_MD: &str = include_str!("../skills/valency/references/reviews.md");
const UPLOADS_MD: &str = include_str!("../skills/valency/references/uploads.md");
const LOOP_MD: &str = include_str!("../skills/valency-review-loop/SKILL.md");

fn stamped(skill_md: &str) -> String {
    skill_md.replace("{{CLI_VERSION}}", env!("CARGO_PKG_VERSION"))
}

fn valency(cwd: &Path, home: &Path) -> Command {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.current_dir(cwd)
        .env("HOME", home)
        .env("USERPROFILE", home);
    cmd
}

fn count(dir: &Path) -> usize {
    fs::read_dir(dir).unwrap().count()
}

/// `skills` is an agent's skills folder, such as `.claude/skills`.
fn assert_installed(skills: &Path) {
    let valency = skills.join("valency");
    assert_eq!(
        fs::read_to_string(valency.join("SKILL.md")).unwrap(),
        stamped(SKILL_MD)
    );
    assert_eq!(
        fs::read_to_string(valency.join("references").join("reviews.md")).unwrap(),
        REVIEWS_MD
    );
    assert_eq!(count(&valency), 2, "only SKILL.md and references");
    assert_eq!(
        fs::read_to_string(valency.join("references").join("uploads.md")).unwrap(),
        UPLOADS_MD
    );
    assert_eq!(count(&valency.join("references")), 2);

    let review_loop = skills.join("valency-review-loop");
    assert_eq!(
        fs::read_to_string(review_loop.join("SKILL.md")).unwrap(),
        stamped(LOOP_MD)
    );
    assert_eq!(count(&review_loop), 1, "only SKILL.md");
}

#[test]
fn skill_prints_every_skill_with_the_version() {
    let tmp = tempfile::tempdir().unwrap();
    let out = valency(tmp.path(), tmp.path())
        .arg("skill")
        .assert()
        .code(0);
    let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();

    assert_eq!(
        stdout,
        format!(
            "{}\n<!-- references/reviews.md -->\n\n{REVIEWS_MD}\n<!-- references/uploads.md -->\n\n{UPLOADS_MD}\n<!-- valency-review-loop/SKILL.md -->\n\n{}",
            stamped(SKILL_MD),
            stamped(LOOP_MD)
        )
    );
    assert!(!stdout.contains("{{CLI_VERSION}}"));
    assert!(
        fs::read_dir(tmp.path()).unwrap().next().is_none(),
        "printing writes nothing"
    );
}

#[test]
fn skill_json_is_one_object_with_every_skill() {
    let tmp = tempfile::tempdir().unwrap();
    let out = valency(tmp.path(), tmp.path())
        .args(["skill", "--json"])
        .assert()
        .code(0);
    let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();

    assert_eq!(
        body,
        serde_json::json!({ "files": {
            "SKILL.md": stamped(SKILL_MD),
            "references/reviews.md": REVIEWS_MD,
            "references/uploads.md": UPLOADS_MD,
            "valency-review-loop/SKILL.md": stamped(LOOP_MD),
        } })
    );
}

#[test]
fn install_writes_the_skills_for_both_agent_folders_in_the_project() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();

    let out = valency(project.path(), home.path())
        .args(["skill", "install"])
        .assert()
        .code(0)
        .stdout("");

    let sep = std::path::MAIN_SEPARATOR;
    assert_eq!(
        String::from_utf8_lossy(&out.get_output().stderr),
        format!(
            "Installed the Valency skills for your agents: \
             .agents{sep}skills{sep}valency, .agents{sep}skills{sep}valency-review-loop, \
             .claude{sep}skills{sep}valency, .claude{sep}skills{sep}valency-review-loop\n"
        )
    );
    assert_installed(&project.path().join(".agents/skills"));
    assert_installed(&project.path().join(".claude/skills"));
    assert!(fs::read_dir(home.path()).unwrap().next().is_none());
}

#[test]
fn install_global_writes_under_the_home_folder() {
    let project = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();

    let out = valency(project.path(), home.path())
        .args(["skill", "install", "--global", "--json"])
        .assert()
        .code(0);

    let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    let agents = home.path().join(".agents").join("skills");
    let claude = home.path().join(".claude").join("skills");
    let paths: Vec<String> = [&agents, &claude]
        .iter()
        .flat_map(|dir| [dir.join("valency"), dir.join("valency-review-loop")])
        .map(|path| path.display().to_string())
        .collect();
    assert_eq!(
        body,
        serde_json::json!({
            "status": "installed",
            "paths": paths,
        })
    );
    assert_installed(&agents);
    assert_installed(&claude);
    assert!(fs::read_dir(project.path()).unwrap().next().is_none());
}

#[test]
fn install_again_replaces_the_installed_skills() {
    let project = tempfile::tempdir().unwrap();
    let skills = project.path().join(".claude/skills");
    for (skill, removed) in [
        ("valency", "references/removed.md"),
        ("valency-review-loop", "scripts/removed.py"),
    ] {
        let removed = skills.join(skill).join(removed);
        fs::create_dir_all(removed.parent().unwrap()).unwrap();
        fs::write(removed, "gone in this version").unwrap();
        fs::write(skills.join(skill).join("SKILL.md"), "an older skill").unwrap();
    }
    let other = skills.join("other/SKILL.md");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(&other, "another skill").unwrap();

    for _ in 0..2 {
        valency(project.path(), project.path())
            .args(["skill", "install", "--project"])
            .assert()
            .code(0);
    }

    assert_installed(&skills);
    assert_eq!(fs::read_to_string(other).unwrap(), "another skill");
}

#[test]
fn install_replaces_a_symlinked_skill_folder_without_emptying_its_target() {
    let project = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    fs::write(
        elsewhere.path().join("keep.md"),
        "not the skill's to delete",
    )
    .unwrap();
    let skills = project.path().join(".claude/skills");
    fs::create_dir_all(&skills).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.path(), skills.join("valency")).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(elsewhere.path(), skills.join("valency")).unwrap();

    valency(project.path(), project.path())
        .args(["skill", "install"])
        .assert()
        .code(0);

    assert_eq!(
        fs::read_to_string(elsewhere.path().join("keep.md")).unwrap(),
        "not the skill's to delete"
    );
    assert!(
        !fs::symlink_metadata(skills.join("valency"))
            .unwrap()
            .is_symlink()
    );
    assert_installed(&skills);
}

#[test]
fn the_installer_installs_and_updates_the_skills_in_the_home_folder() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let old = home.path().join(".claude/skills/valency");
    fs::create_dir_all(old.join("references")).unwrap();
    fs::write(
        old.join("SKILL.md"),
        "---\nname: valency\nmetadata:\n  cli_version: \"0.1.0\"\n---\n",
    )
    .unwrap();
    fs::write(old.join("references/removed.md"), "gone in this version").unwrap();

    for _ in 0..2 {
        valency(elsewhere.path(), home.path())
            .args(["skill", "install", "--from-installer"])
            .assert()
            .code(0)
            .stdout("");
        assert_installed(&home.path().join(".agents/skills"));
        assert_installed(&home.path().join(".claude/skills"));
    }
    assert_eq!(count(elsewhere.path()), 0);
}

#[test]
fn the_installer_leaves_a_skill_valency_did_not_install() {
    let home = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let theirs = home.path().join(".claude/skills/valency-review-loop");
    fs::create_dir_all(theirs.join("scripts")).unwrap();
    fs::write(theirs.join("SKILL.md"), "---\nname: my own loop\n---\n").unwrap();
    fs::write(theirs.join("scripts/review.py"), "mine").unwrap();
    let linked = home.path().join(".agents/skills/valency");
    fs::create_dir_all(linked.parent().unwrap()).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(elsewhere.path(), &linked).unwrap();
    #[cfg(windows)]
    std::os::windows::fs::symlink_dir(elsewhere.path(), &linked).unwrap();

    let out = valency(elsewhere.path(), home.path())
        .args(["skill", "install", "--from-installer"])
        .assert()
        .code(0);

    assert_eq!(
        fs::read_to_string(theirs.join("SKILL.md")).unwrap(),
        "---\nname: my own loop\n---\n"
    );
    assert!(theirs.join("scripts/review.py").exists());
    assert!(fs::symlink_metadata(&linked).unwrap().is_symlink());
    assert_eq!(count(elsewhere.path()), 0);
    assert!(home.path().join(".claude/skills/valency/SKILL.md").exists());
    assert!(
        home.path()
            .join(".agents/skills/valency-review-loop/SKILL.md")
            .exists()
    );
    let said = String::from_utf8_lossy(&out.get_output().stderr).into_owned();
    let left = said
        .lines()
        .find(|line| line.starts_with("Left these as they were"))
        .unwrap_or_else(|| panic!("{said}"));
    assert!(left.contains("run valency skill install --global"));
    for path in [&theirs, &linked] {
        let path: std::path::PathBuf = path.components().collect();
        assert!(left.contains(&path.display().to_string()), "{left}");
    }
}

#[test]
fn install_that_cannot_write_exits_1_with_its_code() {
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join(".agents"), "a file, not a folder").unwrap();

    for scope in ["--project", "--global", "--from-installer"] {
        let out = valency(project.path(), project.path())
            .args(["skill", "install", scope, "--json"])
            .assert()
            .code(1);

        let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
        assert_eq!(body["error"]["code"], "skill_install_failed", "{scope}");
    }
}
