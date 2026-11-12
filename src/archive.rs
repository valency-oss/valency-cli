use std::collections::HashSet;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use flate2::{Compression, GzBuilder};
use sha2::Digest;

/// The answers file. Its contents travel in Hub's PATCH and finalize calls, not in the archive.
const ANSWERS_FILE: &str = "valency.toml";

pub struct Packed {
    pub bytes: Vec<u8>,
    pub sha256: Sha256,
    pub manifest: Vec<Entry>,
    pub skipped: Vec<Skipped>,
}

pub struct Entry {
    /// Relative to the folder, with `/` between components on every platform.
    pub path: String,
    pub size: u64,
    pub sha256: Sha256,
}

pub struct Skipped {
    /// Relative to the folder; a directory ends in `/`.
    pub path: String,
    pub reason: Reason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Hidden,
    Ignored,
    Symlink,
    /// A socket, FIFO or device.
    Special,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Hidden => "hidden",
            Reason::Ignored => "ignored",
            Reason::Symlink => "symlink",
            Reason::Special => "not a regular file",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Sha256([u8; 32]);

impl Sha256 {
    fn of(bytes: &[u8]) -> Self {
        Sha256(sha2::Sha256::digest(bytes).into())
    }
}

impl fmt::Display for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|b| write!(f, "{b:02x}"))
    }
}

impl fmt::Debug for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "sha256:{self}")
    }
}

#[derive(Debug)]
pub enum PackError {
    Walk(ignore::Error),
    Read { path: PathBuf, source: io::Error },
    NonUtf8 { path: PathBuf },
}

impl PackError {
    pub fn code(&self) -> &'static str {
        match self {
            PackError::Walk(_) | PackError::Read { .. } => "folder_unreadable",
            PackError::NonUtf8 { .. } => "path_not_utf8",
        }
    }
}

impl fmt::Display for PackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PackError::Walk(err) => write!(f, "cannot read the folder: {err}"),
            PackError::Read { path, source } => {
                write!(f, "cannot read {}: {source}", path.display())
            }
            PackError::NonUtf8 { path } => write!(
                f,
                "{}: the file name is not valid UTF-8; rename it, or list it in .valencyignore",
                path.display()
            ),
        }
    }
}

/// Packs the files a researcher would commit into a tar.gz whose bytes depend only on their
/// paths, contents and executable bits, so an unchanged folder always gets the same SHA-256.
pub fn pack(root: &Path) -> Result<Packed, PackError> {
    // Nothing outside the folder decides what is in it: no global or parent gitignore, no
    // .git/info/exclude, no ripgrep .ignore.
    let walk = ignore::WalkBuilder::new(root)
        .hidden(true)
        .parents(false)
        .ignore(false)
        .git_ignore(true)
        .require_git(false)
        .git_global(false)
        .git_exclude(false)
        .add_custom_ignore_filename(".valencyignore")
        .follow_links(false)
        .sort_by_file_path(Ord::cmp)
        .build();
    let gz = GzBuilder::new()
        .mtime(0)
        .operating_system(255)
        .write(Vec::new(), Compression::default());
    let mut tar = tar::Builder::new(gz);
    let mut manifest = Vec::new();
    let mut skipped = Vec::new();
    let mut walked = HashSet::new();
    let mut dirs = Vec::new();

    for entry in walk {
        let entry = entry.map_err(PackError::Walk)?;
        let path = entry.path();
        walked.insert(path.to_path_buf());
        let rel = path
            .strip_prefix(root)
            .expect("the walk stays under its root");
        let file_type = entry.file_type().expect("only stdin has no file type");
        if file_type.is_dir() {
            dirs.push(path.to_path_buf());
        } else if file_type.is_symlink() {
            skipped.push((rel.to_path_buf(), Reason::Symlink, false));
        } else if !file_type.is_file() {
            skipped.push((rel.to_path_buf(), Reason::Special, false));
        } else if rel != Path::new(ANSWERS_FILE) {
            let name = archive_path(rel)?;
            let read_err = |source| PackError::Read {
                path: rel.to_path_buf(),
                source,
            };
            let data = fs::read(path).map_err(read_err)?;
            let executable = is_executable(&fs::metadata(path).map_err(read_err)?);
            let mut header = tar::Header::new_gnu();
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(data.len() as u64);
            header.set_mode(if executable { 0o755 } else { 0o644 });
            header.set_mtime(0);
            header.set_uid(0);
            header.set_gid(0);
            tar.append_data(&mut header, &name, data.as_slice())
                .map_err(read_err)?;
            manifest.push(Entry {
                path: name,
                size: data.len() as u64,
                sha256: Sha256::of(&data),
            });
        }
    }

    // The walk drops hidden and ignored entries without a word, so they are what is left in
    // each directory it entered.
    for dir in &dirs {
        let read_err = |source| PackError::Read {
            path: dir.strip_prefix(root).unwrap_or(dir).to_path_buf(),
            source,
        };
        for child in fs::read_dir(dir).map_err(read_err)? {
            let child = child.map_err(read_err)?;
            let path = child.path();
            if walked.contains(&path) {
                continue;
            }
            let is_dir = child.file_type().map_err(read_err)?.is_dir();
            let reason = if child.file_name().as_encoded_bytes().starts_with(b".") {
                Reason::Hidden
            } else {
                Reason::Ignored
            };
            let rel = path
                .strip_prefix(root)
                .expect("children of the root are under it");
            skipped.push((rel.to_path_buf(), reason, is_dir));
        }
    }
    skipped.sort_by(|a, b| a.0.cmp(&b.0));
    let skipped = skipped
        .into_iter()
        .map(|(path, reason, is_dir)| Skipped {
            path: display_path(&path) + if is_dir { "/" } else { "" },
            reason,
        })
        .collect();

    let bytes = tar
        .into_inner()
        .and_then(|gz| gz.finish())
        .expect("writing to memory cannot fail");
    Ok(Packed {
        sha256: Sha256::of(&bytes),
        bytes,
        manifest,
        skipped,
    })
}

fn archive_path(rel: &Path) -> Result<String, PackError> {
    let parts: Option<Vec<&str>> = rel.iter().map(|part| part.to_str()).collect();
    match parts {
        Some(parts) => Ok(parts.join("/")),
        None => Err(PackError::NonUtf8 {
            path: rel.to_path_buf(),
        }),
    }
}

fn display_path(rel: &Path) -> String {
    rel.iter()
        .map(|part| part.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(unix)]
fn is_executable(metadata: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(not(unix))]
fn is_executable(_: &fs::Metadata) -> bool {
    false
}
