pub mod author_tools;
pub mod authors;
pub mod init;
pub mod questions;
pub mod reviews;
pub mod skill;
pub mod submit;
pub mod upgrade;
pub mod versions;

pub(super) fn dir_arg(dir: Option<&std::path::Path>) -> String {
    dir.map(|path| format!(" {}", shell_arg(path.display().to_string())))
        .unwrap_or_default()
}

/// Render a literal path for the documented shells (sh and PowerShell).
pub(super) fn shell_arg(path: String) -> String {
    let path = if path.starts_with('-') {
        format!("./{path}")
    } else {
        path
    };
    if path
        .chars()
        .all(|c| c.is_alphanumeric() || "-_./: ".contains(c) || (cfg!(windows) && c == '\\'))
    {
        return if path.contains(' ') {
            format!("\"{path}\"")
        } else {
            path
        };
    }
    let apostrophe = if cfg!(windows) { "''" } else { r"'\''" };
    format!("'{}'", path.replace('\'', apostrophe))
}
