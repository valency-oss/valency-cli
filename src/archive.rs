use std::collections::HashSet;
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use flate2::{Compression, GzBuilder};
use sha2::Digest;

const ANSWERS_FILE: &str = "valency.toml";

pub struct Packed {
    pub bytes: Vec<u8>,
    pub sha256: Sha256,
    pub manifest: Vec<Entry>,
    pub skipped: Vec<Skipped>,
}

pub struct Entry {
    pub path: String,
    pub size: u64,
    pub sha256: Sha256,
}

pub struct Skipped {
    pub path: String,
    pub reason: Reason,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    Hidden,
    Ignored,
    Symlink,
    NotRegular,
    Answers,
    /// `--pdf` sends only the paper's PDF.
    NotThePaper,
}

impl Reason {
    pub fn as_str(self) -> &'static str {
        match self {
            Reason::Hidden => "hidden",
            Reason::Ignored => "ignored",
            Reason::Symlink => "symlink",
            Reason::NotRegular => "not a regular file",
            Reason::Answers => "answers, sent separately",
            Reason::NotThePaper => "not the PDF chosen as the paper",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Sha256([u8; 32]);

impl Sha256 {
    fn of(bytes: &[u8]) -> Self {
        Sha256(sha2::Sha256::digest(bytes).into())
    }

    pub fn from_hex(hex: &str) -> Option<Self> {
        let mut out = [0; 32];
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        for (byte, pair) in out.iter_mut().zip(hex.as_bytes().chunks(2)) {
            *byte = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
        }
        Some(Sha256(out))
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

#[derive(Clone, Copy)]
pub struct Limits {
    pub archive_bytes: u64,
    pub file_bytes: u64,
    pub files: usize,
}

impl Limits {
    pub const HUB: Limits = Limits {
        archive_bytes: 50 * 1024 * 1024,
        file_bytes: 100 * 1024 * 1024,
        files: 1000,
    };
}

#[derive(Debug)]
pub enum PackError {
    Walk(ignore::Error),
    IgnoreFile {
        message: String,
    },
    FileTooLarge {
        path: PathBuf,
        size: u64,
        limit: u64,
    },
    ArchiveTooLarge {
        limit: u64,
    },
    TooManyFiles {
        kind: &'static str,
        limit: usize,
    },
    Read {
        path: PathBuf,
        source: io::Error,
    },
    NonUtf8 {
        path: PathBuf,
    },
    ChangedWhilePacked {
        path: PathBuf,
    },
}

impl PackError {
    pub fn code(&self) -> &'static str {
        match self {
            PackError::Walk(_) | PackError::Read { .. } | PackError::ChangedWhilePacked { .. } => {
                "folder_unreadable"
            }
            PackError::NonUtf8 { .. } => "path_not_utf8",
            PackError::IgnoreFile { .. } => "ignore_file_invalid",
            PackError::FileTooLarge { .. } => "file_too_large",
            PackError::ArchiveTooLarge { .. } => "archive_too_large",
            PackError::TooManyFiles { .. } => "too_many_files",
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
            PackError::IgnoreFile { message } => {
                write!(f, "cannot use an ignore file: {message}")
            }
            PackError::FileTooLarge { path, size, limit } => {
                let (size_shown, limit_shown) = (decimal_size(*size), decimal_size(*limit));
                if size_shown == limit_shown {
                    let over = size - limit;
                    let unit = if over == 1 { "byte" } else { "bytes" };
                    write!(
                        f,
                        "{} is {over} {unit} over Hub's limit of {limit_shown} per file",
                        path.display()
                    )
                } else {
                    write!(
                        f,
                        "{} is {size_shown}, over Hub's limit of {limit_shown} per file",
                        path.display()
                    )
                }
            }
            PackError::ArchiveTooLarge { limit } => {
                write!(
                    f,
                    "the archive is over Hub's limit of {}",
                    decimal_size(*limit)
                )
            }
            PackError::TooManyFiles { kind, limit } => write!(
                f,
                "the folder has more than {limit} {kind} to pack, Hub's limit"
            ),
            PackError::ChangedWhilePacked { path } => write!(
                f,
                "cannot read {}: the file changed while it was being packed",
                path.display()
            ),
            PackError::NonUtf8 { path } => {
                write!(f, "{}: the file name is not valid UTF-8", path.display())
            }
        }
    }
}

/// Sizes as the CLI prints them: decimal units, one place after the point.
pub fn decimal_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KB", "MB", "GB", "TB"];
    if bytes < 1000 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1000.0;
    let mut unit = 0;
    while value >= 999.95 && unit + 1 < UNITS.len() {
        value /= 1000.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

pub fn pack(root: &Path) -> Result<Packed, PackError> {
    pack_within(root, Limits::HUB)
}

pub fn pack_within(root: &Path, limits: Limits) -> Result<Packed, PackError> {
    write_archive(root, list(root, limits)?, limits)
}

pub(crate) struct Listing {
    files: Vec<Listed>,
    skipped: Vec<Skipped>,
}

struct Listed {
    name: String,
    rel: PathBuf,
    size: u64,
}

impl Listing {
    pub(crate) fn files(&self) -> impl Iterator<Item = (&str, &Path)> {
        self.files
            .iter()
            .map(|f| (f.name.as_str(), f.rel.as_path()))
    }

    /// Only the file at `rel`, which the archive names `name`, moved to the archive's top level;
    /// every other file is skipped as not the paper. The file needn't be listed: a file an
    /// ignore file excludes can still be named on its own.
    pub(crate) fn only(self, root: &Path, name: &str, rel: &Path) -> Result<Listing, PackError> {
        let (mut kept, others): (Vec<Listed>, Vec<Listed>) =
            self.files.into_iter().partition(|f| f.name == name);
        let mut skipped = self.skipped;
        if kept.is_empty() {
            skipped.retain(|s| s.path != name);
            kept.push(Listed {
                name: name.to_owned(),
                rel: rel.to_path_buf(),
                size: fs::symlink_metadata(root.join(rel))
                    .map_err(read_err(rel))?
                    .len(),
            });
        }
        skipped.extend(others.into_iter().map(|f| Skipped {
            path: f.name,
            reason: Reason::NotThePaper,
        }));
        skipped.sort_by(|a, b| a.path.cmp(&b.path));
        let files = kept
            .into_iter()
            .map(|f| Listed {
                name: f.name.rsplit('/').next().unwrap_or(&f.name).to_owned(),
                ..f
            })
            .collect();
        Ok(Listing { files, skipped })
    }
}

pub(crate) fn list(root: &Path, limits: Limits) -> Result<Listing, PackError> {
    let mut files = Vec::new();
    let mut skipped = Vec::new();
    let mut walked = HashSet::new();
    let mut dirs = Vec::new();

    for entry in walk_reading_only_the_folders_ignore_files(root) {
        let entry = entry.map_err(PackError::Walk)?;
        if let Some(err) = entry.error() {
            return Err(PackError::IgnoreFile {
                message: err.to_string(),
            });
        }
        let path = entry.path();
        walked.insert(path.to_path_buf());
        let rel = path
            .strip_prefix(root)
            .expect("the walk stays under its root");
        let file_type = entry.file_type().expect("only stdin has no file type");
        if file_type.is_dir() {
            if dirs.len() > limits.files {
                return Err(PackError::TooManyFiles {
                    kind: "folders",
                    limit: limits.files,
                });
            }
            dirs.push(path.to_path_buf());
        } else if file_type.is_symlink() {
            skipped.push((display_path(rel), Reason::Symlink, false));
        } else if !file_type.is_file() {
            skipped.push((display_path(rel), Reason::NotRegular, false));
        } else if is_answers_file(rel) {
            skipped.push((display_path(rel), Reason::Answers, false));
        } else {
            let size = fs::symlink_metadata(path).map_err(read_err(rel))?.len();
            if size > limits.file_bytes {
                return Err(PackError::FileTooLarge {
                    path: rel.to_path_buf(),
                    size,
                    limit: limits.file_bytes,
                });
            }
            if files.len() == limits.files {
                return Err(PackError::TooManyFiles {
                    kind: "files",
                    limit: limits.files,
                });
            }
            files.push(Listed {
                name: archive_path(rel)?,
                rel: rel.to_path_buf(),
                size,
            });
        }
    }

    for dir in &dirs {
        let rel_dir = dir.strip_prefix(root).unwrap_or(dir);
        for child in fs::read_dir(dir).map_err(read_err(rel_dir))? {
            let child = child.map_err(read_err(rel_dir))?;
            let path = child.path();
            if walked.contains(&path) {
                continue;
            }
            let is_dir = child.file_type().map_err(read_err(rel_dir))?.is_dir();
            let rel = path
                .strip_prefix(root)
                .expect("children of the root are under it");
            // An ignore file that matches valency.toml doesn't change why it isn't packed.
            let reason = if !is_dir && is_answers_file(rel) {
                Reason::Answers
            } else if is_dot_file(&child.file_name()) || hidden_attribute(&path) {
                Reason::Hidden
            } else {
                Reason::Ignored
            };
            skipped.push((display_path(rel), reason, is_dir));
        }
    }
    skipped.sort_by(|a, b| a.0.cmp(&b.0));
    let skipped = skipped
        .into_iter()
        .map(|(path, reason, is_dir)| Skipped {
            path: path + if is_dir { "/" } else { "" },
            reason,
        })
        .collect();
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(Listing { files, skipped })
}

pub(crate) fn write_archive(
    root: &Path,
    listing: Listing,
    limits: Limits,
) -> Result<Packed, PackError> {
    let over_limit = |err: io::Error, otherwise: &dyn Fn(io::Error) -> PackError| {
        if err.get_ref().is_some_and(|inner| inner.is::<OverLimit>()) {
            PackError::ArchiveTooLarge {
                limit: limits.archive_bytes,
            }
        } else {
            otherwise(err)
        }
    };
    let out = Capped {
        bytes: Vec::new(),
        limit: limits.archive_bytes,
    };
    let gz = GzBuilder::new()
        .mtime(0)
        .operating_system(255)
        .write(out, Compression::default());
    let mut tar = tar::Builder::new(gz);
    if listing.files.len() > limits.files {
        return Err(PackError::TooManyFiles {
            kind: "files",
            limit: limits.files,
        });
    }
    let mut manifest = Vec::with_capacity(listing.files.len());
    for Listed { name, rel, size } in listing.files {
        if size > limits.file_bytes {
            return Err(PackError::FileTooLarge {
                path: rel,
                size,
                limit: limits.file_bytes,
            });
        }
        let file = fs::File::open(root.join(&rel)).map_err(read_err(&rel))?;
        let mut reader = Hashing {
            inner: file.take(size),
            hasher: sha2::Sha256::new(),
            read: 0,
        };
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Regular);
        header.set_size(size);
        header.set_mode(0o644);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        tar.append_data(&mut header, &name, &mut reader)
            .map_err(|err| over_limit(err, &read_err(&rel)))?;
        let grew = reader
            .inner
            .get_mut()
            .read(&mut [0])
            .map_err(read_err(&rel))?
            > 0;
        if reader.read != size || grew {
            return Err(PackError::ChangedWhilePacked { path: rel });
        }
        manifest.push(Entry {
            path: name,
            size,
            sha256: Sha256(reader.hasher.finalize().into()),
        });
    }
    let bytes = tar
        .into_inner()
        .and_then(|gz| gz.finish())
        .map_err(|err| over_limit(err, &|err| panic!("writing to memory failed: {err}")))?
        .bytes;
    Ok(Packed {
        sha256: Sha256::of(&bytes),
        bytes,
        manifest,
        skipped: listing.skipped,
    })
}

fn read_err(rel: &Path) -> impl Fn(io::Error) -> PackError + '_ {
    move |source| PackError::Read {
        path: rel.to_path_buf(),
        source,
    }
}

fn is_answers_file(rel: &Path) -> bool {
    rel.to_str()
        .is_some_and(|name| name.eq_ignore_ascii_case(ANSWERS_FILE))
}

/// The archive's bytes, refusing any write past the limit.
struct Capped {
    bytes: Vec<u8>,
    limit: u64,
}

#[derive(Debug)]
struct OverLimit;

impl fmt::Display for OverLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the archive is over its size limit")
    }
}

impl std::error::Error for OverLimit {}

impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if (self.bytes.len() + buf.len()) as u64 > self.limit {
            return Err(io::Error::other(OverLimit));
        }
        self.bytes.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct Hashing<R> {
    inner: R,
    hasher: sha2::Sha256,
    read: u64,
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.hasher.update(&buf[..n]);
        self.read += n as u64;
        Ok(n)
    }
}

fn walk_reading_only_the_folders_ignore_files(root: &Path) -> ignore::Walk {
    ignore::WalkBuilder::new(root)
        .hidden(true)
        .parents(false)
        .ignore(false)
        .git_ignore(true)
        .require_git(false)
        .git_global(false)
        .git_exclude(false)
        .add_custom_ignore_filename(".hubignore")
        .follow_links(false)
        // hidden(true) yields to a whitelist match, so `!*/` would let .git/ and .venv/ back in.
        .filter_entry(|entry| {
            entry.depth() == 0
                || !(is_dot_file(entry.file_name()) || hidden_attribute(entry.path()))
        })
        .build()
}

#[cfg(windows)]
pub(crate) fn hidden_attribute(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    fs::symlink_metadata(path).is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0)
}

#[cfg(not(windows))]
pub(crate) fn hidden_attribute(_path: &Path) -> bool {
    false
}

fn is_dot_file(name: &OsStr) -> bool {
    name.as_encoded_bytes().starts_with(b".")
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
