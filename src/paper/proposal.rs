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
pub struct BuiltPdf {
    pub pdf: String,
    pub tex: String,
}

impl BuiltPdf {
    pub fn is(&self, choice: &Choice) -> bool {
        matches!(choice, Choice::Pdf(pdf) if *pdf == self.pdf)
    }

    /// Hub drafts a byline only from LaTeX, and this PDF has its main file's.
    pub fn draft_source(built: Option<&BuiltPdf>, choice: Option<&Choice>) -> Option<Choice> {
        match (built, choice) {
            (Some(built), Some(choice)) if built.is(choice) => Some(Choice::Tex(built.tex.clone())),
            _ => choice.cloned(),
        }
    }
}

/// The survey's candidates, with the built PDF first.
pub fn candidates(survey: &Survey, built: Option<&BuiltPdf>) -> Vec<Choice> {
    let mut candidates = survey.candidates();
    if let Some(built) = built {
        let first = Choice::Pdf(built.pdf.clone());
        candidates.retain(|c| *c != first);
        candidates.insert(0, first);
    }
    candidates
}

pub fn needs_choice(survey: &Survey, built: Option<&BuiltPdf>) -> bool {
    survey.ambiguous() || built.is_some()
}

pub fn built_pdf(root: &Path, listing: &Listing, survey: &Survey) -> Option<BuiltPdf> {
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
        Some(BuiltPdf {
            pdf: checked.path().to_owned(),
            tex: tex.clone(),
        })
    })
}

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
