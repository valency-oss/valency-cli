use std::fs;

use assert_cmd::Command;
use tempfile::TempDir;

fn folder() -> TempDir {
    let dir = TempDir::new().unwrap();
    let root = dir.path();
    fs::write(root.join(".gitignore"), "build/\n").unwrap();
    fs::write(root.join("main.tex"), "x".repeat(1500)).unwrap();
    fs::create_dir(root.join("build")).unwrap();
    fs::write(root.join("build/main.pdf"), "pdf").unwrap();
    fs::write(root.join("valency.toml"), "version = 1\n").unwrap();
    dir
}

fn check(dir: &TempDir, json: bool) -> std::process::Output {
    let mut cmd = Command::cargo_bin("valency").unwrap();
    cmd.current_dir(dir.path()).arg("check");
    if json {
        cmd.arg("--json");
    }
    cmd.output().unwrap()
}

#[test]
fn lists_included_and_skipped_files_on_stderr() {
    let dir = folder();
    let out = check(&dir, false);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"");
    let stderr = String::from_utf8(out.stderr).unwrap();
    let lines: Vec<&str> = stderr.lines().collect();
    assert_eq!(
        lines[..6],
        [
            "Included 1 file (1.5 KB)",
            "  main.tex",
            "Skipped:",
            "  .gitignore (hidden)",
            "  build/ (ignored)",
            "  valency.toml (answers, sent separately)",
        ]
    );
    assert!(lines[6].starts_with("sha256:"), "{stderr}");
    assert_eq!(lines.len(), 7);
}

#[test]
fn a_folder_without_valency_toml_does_not_mention_it() {
    let dir = folder();
    fs::remove_file(dir.path().join("valency.toml")).unwrap();
    let stderr = String::from_utf8(check(&dir, false).stderr).unwrap();
    assert!(stderr.contains("  build/ (ignored)\n"), "{stderr}");
    assert!(!stderr.contains("valency.toml"), "{stderr}");
}

#[test]
fn running_twice_prints_the_same_sha256() {
    let dir = folder();
    assert_eq!(check(&dir, false).stderr, check(&dir, false).stderr);
}

#[test]
fn json_is_one_object_on_stdout() {
    let dir = folder();
    let out = check(&dir, true);
    assert_eq!(out.status.code(), Some(0));
    let body: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let archive = &body["archive"];
    assert_eq!(archive["files"][0]["path"], "main.tex");
    assert_eq!(archive["files"][0]["size"], 1500);
    assert_eq!(archive["files"].as_array().unwrap().len(), 1);
    assert_eq!(
        archive["skipped"],
        serde_json::json!([
            { "path": ".gitignore", "reason": "hidden" },
            { "path": "build/", "reason": "ignored" },
            { "path": "valency.toml", "reason": "answers, sent separately" },
        ])
    );
    let sha = archive["sha256"].as_str().unwrap();
    assert_eq!(sha.len(), 64);
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains(&format!("sha256:{sha} ")), "{stderr}");
}

#[cfg(target_os = "linux")]
#[test]
fn a_non_utf8_file_name_fails_with_its_code() {
    use std::os::unix::ffi::OsStrExt;
    let dir = folder();
    fs::write(
        dir.path().join(std::ffi::OsStr::from_bytes(b"fig\xff.png")),
        "x",
    )
    .unwrap();
    let out = check(&dir, true);
    assert_eq!(out.status.code(), Some(1));
    let body: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(body["error"]["code"], "path_not_utf8");
}
