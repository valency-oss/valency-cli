//! Keeps files with author emails out of Git.

use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::process::{Command, Stdio};

use crate::ui::Ui;

/// Adds `path` to its folder's .gitignore when Git would otherwise offer to commit it, and says so.
pub fn keep_private(ui: &impl Ui, path: &Path) {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return;
    };
    match ignore(path, name) {
        Ok(false) => {}
        Ok(true) => ui.say(&format!(
            "Added {name} to .gitignore, because it holds author emails. To commit it anyway, run \
             git add -f {name}."
        )),
        Err(err) => ui.say(&format!(
            "Couldn't add {name} to .gitignore: {err}. It holds author emails, so keep it out of \
             your commits."
        )),
    }
}

/// Git decides, so a rule in any ignore file counts. A tracked file stays as it is: someone chose
/// to commit it, and an ignore rule wouldn't change that. Does nothing outside a repository.
fn ignore(path: &Path, name: &str) -> io::Result<bool> {
    let dir = match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let tracked = git(dir, &["ls-files", "--error-unmatch", "--", name]) == Some(0);
    if tracked || git(dir, &["check-ignore", "--quiet", "--", name]) != Some(1) {
        return Ok(false);
    }
    let gitignore = dir.join(".gitignore");
    let existing = match fs::read(&gitignore) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == io::ErrorKind::NotFound => Vec::new(),
        Err(err) => return Err(err),
    };
    let newline = if existing.windows(2).any(|pair| pair == b"\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines = String::new();
    if !existing.is_empty() && !existing.ends_with(b"\n") {
        lines += newline;
    }
    lines += &format!("# Holds author emails{newline}{name}{newline}");
    fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&gitignore)?
        .write_all(lines.as_bytes())?;
    Ok(true)
}

/// The exit code, or `None` when Git isn't installed.
fn git(dir: &Path, args: &[&str]) -> Option<i32> {
    Command::new("git")
        .current_dir(dir)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .ok()?
        .code()
}
