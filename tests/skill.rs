use std::fs;
use std::path::Path;

use assert_cmd::Command;

const SKILL_MD: &str = include_str!("../skills/valency/SKILL.md");
const REVIEWS_MD: &str = include_str!("../skills/valency/references/reviews.md");

fn stamped_skill_md() -> String {
    SKILL_MD.replace("{{CLI_VERSION}}", env!("CARGO_PKG_VERSION"))
}

fn valency(cwd: &Path, home: &Path) -> Command {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.current_dir(cwd)
        .env("HOME", home)
        .env("USERPROFILE", home);
    cmd
}

fn assert_installed(dir: &Path) {
    assert_eq!(
        fs::read_to_string(dir.join("SKILL.md")).unwrap(),
        stamped_skill_md()
    );
    assert_eq!(
        fs::read_to_string(dir.join("references").join("reviews.md")).unwrap(),
        REVIEWS_MD
    );
    assert_eq!(
        fs::read_dir(dir).unwrap().count(),
        2,
        "only SKILL.md and references"
    );
    assert_eq!(fs::read_dir(dir.join("references")).unwrap().count(), 1);
}

#[test]
fn skill_prints_skill_md_with_the_version() {
    let tmp = tempfile::tempdir().unwrap();
    let out = valency(tmp.path(), tmp.path())
        .arg("skill")
        .assert()
        .code(0);
    let stdout = String::from_utf8(out.get_output().stdout.clone()).unwrap();

    assert_eq!(
        stdout,
        format!(
            "{}\n<!-- references/reviews.md -->\n\n{REVIEWS_MD}",
            stamped_skill_md()
        )
    );
    assert!(!stdout.contains("{{CLI_VERSION}}"));
    assert!(
        fs::read_dir(tmp.path()).unwrap().next().is_none(),
        "printing writes nothing"
    );
}

#[test]
fn skill_json_is_one_object_with_the_skill() {
    let tmp = tempfile::tempdir().unwrap();
    let out = valency(tmp.path(), tmp.path())
        .args(["skill", "--json"])
        .assert()
        .code(0);
    let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();

    assert_eq!(
        body,
        serde_json::json!({ "files": {
            "SKILL.md": stamped_skill_md(),
            "references/reviews.md": REVIEWS_MD,
        } })
    );
}

#[test]
fn install_writes_the_skill_for_both_agent_folders_in_the_project() {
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
            "Installed the Valency skill for your agents: \
             .agents{sep}skills{sep}valency, .claude{sep}skills{sep}valency\n"
        )
    );
    assert_installed(&project.path().join(".agents/skills/valency"));
    assert_installed(&project.path().join(".claude/skills/valency"));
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
    let agents = home.path().join(".agents").join("skills").join("valency");
    let claude = home.path().join(".claude").join("skills").join("valency");
    assert_eq!(
        body,
        serde_json::json!({
            "status": "installed",
            "paths": [agents.display().to_string(), claude.display().to_string()],
        })
    );
    assert_installed(&agents);
    assert_installed(&claude);
    assert!(fs::read_dir(project.path()).unwrap().next().is_none());
}

#[test]
fn install_again_replaces_the_installed_skill() {
    let project = tempfile::tempdir().unwrap();
    let skill = project.path().join(".claude/skills/valency");
    fs::create_dir_all(skill.join("references")).unwrap();
    fs::write(skill.join("SKILL.md"), "an older skill").unwrap();
    fs::write(skill.join("references/removed.md"), "gone in this version").unwrap();
    let other = project.path().join(".claude/skills/other/SKILL.md");
    fs::create_dir_all(other.parent().unwrap()).unwrap();
    fs::write(&other, "another skill").unwrap();

    for _ in 0..2 {
        valency(project.path(), project.path())
            .args(["skill", "install", "--project"])
            .assert()
            .code(0);
    }

    assert_installed(&skill);
    assert!(!skill.join("references/removed.md").exists());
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
    assert_installed(&skills.join("valency"));
}

#[test]
fn install_that_cannot_write_exits_1_with_its_code() {
    let project = tempfile::tempdir().unwrap();
    fs::write(project.path().join(".agents"), "a file, not a folder").unwrap();

    let out = valency(project.path(), project.path())
        .args(["skill", "install", "--json"])
        .assert()
        .code(1);

    let body: serde_json::Value = serde_json::from_slice(&out.get_output().stdout).unwrap();
    assert_eq!(body["error"]["code"], "skill_install_failed");
}
