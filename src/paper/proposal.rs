//! The PDF built from the LaTeX main file Hub would read, which `init` and `submit` propose as
//! the paper, and whether it is older than the LaTeX source.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use super::{By, Choice, Chosen, Survey, check};
use crate::answers::StalePdf;
use crate::archive::{Listing, PackError};

/// A fresh git checkout writes every file within a few seconds, in no set order, so a PDF that
/// much older than a `.tex` file isn't called stale.
pub const STALE_TOLERANCE: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Matching {
    /// As the archive names it.
    pub pdf: String,
    /// The LaTeX main file Hub would read.
    pub tex: String,
}

/// For main file `d/X.tex`: `d/X.pdf`, else `X.pdf` in a `build/` or `out/` folder beside it or
/// at the folder root. An ignore file doesn't hide it, as with `--pdf`.
pub fn matching(root: &Path, listing: &Listing, survey: &Survey) -> Option<Matching> {
    let tex = survey.roots.first()?;
    let (dir, file) = match tex.rsplit_once('/') {
        Some((dir, file)) => (Some(dir), file),
        None => (None, tex.as_str()),
    };
    let pdf = format!("{}.pdf", &file[..file.len() - ".tex".len()]);
    let beside = |rel: &str| dir.map_or_else(|| rel.to_owned(), |dir| format!("{dir}/{rel}"));
    let mut paths = vec![
        beside(&pdf),
        beside(&format!("build/{pdf}")),
        beside(&format!("out/{pdf}")),
        format!("build/{pdf}"),
        format!("out/{pdf}"),
    ];
    let mut seen = Vec::new();
    paths.retain(|path| {
        let new = !seen.contains(path);
        seen.push(path.clone());
        new
    });
    paths.into_iter().find_map(|path| {
        let chosen = Chosen {
            choice: Choice::Pdf(path),
            by: By::ValencyToml,
        };
        let checked = check(root, listing, &chosen).ok()?;
        Some(Matching {
            pdf: checked.path().to_owned(),
            tex: tex.clone(),
        })
    })
}

/// The newest `.tex` file `submit` would send with the folder that is newer than `pdf`, beyond
/// the tolerance.
pub fn newer_tex(root: &Path, listing: &Listing, pdf: &str) -> Result<Option<String>, PackError> {
    let modified = |rel: &Path| {
        fs::metadata(root.join(rel))
            .and_then(|meta| meta.modified())
            .map_err(|source| PackError::Read {
                path: rel.to_path_buf(),
                source,
            })
    };
    let built = modified(&pdf.split('/').collect::<PathBuf>())?;
    let mut newest: Option<(SystemTime, &str)> = None;
    for (name, rel) in listing.files() {
        if !name.to_ascii_lowercase().ends_with(".tex") {
            continue;
        }
        let at = modified(rel)?;
        if at > built + STALE_TOLERANCE && newest.is_none_or(|(seen, _)| at > seen) {
            newest = Some((at, name));
        }
    }
    Ok(newest.map(|(_, name)| name.to_owned()))
}

/// Where the `stale_pdf` setting came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaleFrom {
    Default,
    Config,
    ValencyToml,
    Flag,
}

impl StaleFrom {
    pub fn key(self) -> &'static str {
        match self {
            StaleFrom::Default => "default",
            StaleFrom::Config => "config",
            StaleFrom::ValencyToml => "valency_toml",
            StaleFrom::Flag => "flag",
        }
    }
}

/// `--stale-pdf` over valency.toml's `stale_pdf` over the user's config.toml; `ask` without any.
pub fn stale_setting(
    flag: Option<StalePdf>,
    toml: Option<StalePdf>,
    config: Option<StalePdf>,
) -> (StalePdf, StaleFrom) {
    flag.map(|s| (s, StaleFrom::Flag))
        .or(toml.map(|s| (s, StaleFrom::ValencyToml)))
        .or(config.map(|s| (s, StaleFrom::Config)))
        .unwrap_or((StalePdf::Ask, StaleFrom::Default))
}
