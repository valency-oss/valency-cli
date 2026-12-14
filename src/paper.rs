//! Which file in the folder is the paper. The researcher can choose it with `--pdf` or `--tex`,
//! or `pdf` or `tex` in valency.toml; otherwise Hub decides, and this module says how.

use std::fmt;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use serde_json::{Value, json};

use crate::answers::Answers;
use crate::archive::{self, Limits, Listing, PackError, Packed, Reason};
use crate::cli::CliError;

mod proposal;
pub use proposal::{
    Proposal, StaleFrom, candidates, needs_choice, newer_tex, proposal, stale_setting,
};

/// How much of a `.tex` file Hub reads to decide whether it is a LaTeX main file.
pub const HEAD_BYTES: u64 = 65_536;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Choice {
    /// Submit only this PDF.
    Pdf(String),
    /// Submit the folder, with this `.tex` file as the LaTeX main file.
    Tex(String),
}

impl Choice {
    pub fn key(&self) -> &'static str {
        match self {
            Choice::Pdf(_) => "pdf",
            Choice::Tex(_) => "tex",
        }
    }

    pub fn path(&self) -> &str {
        match self {
            Choice::Pdf(path) | Choice::Tex(path) => path,
        }
    }

    fn with_path(&self, path: String) -> Choice {
        match self {
            Choice::Pdf(_) => Choice::Pdf(path),
            Choice::Tex(_) => Choice::Tex(path),
        }
    }

    pub fn reading(&self) -> Reading {
        match self {
            Choice::Pdf(path) => Reading::Pdf(path.clone()),
            Choice::Tex(path) => Reading::Latex(path.clone()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum By {
    Flag,
    ValencyToml,
    /// `init --answers`.
    Answers,
    /// Typed at the paper question.
    Prompt,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chosen {
    pub choice: Choice,
    pub by: By,
}

#[derive(Debug)]
pub struct PaperError {
    /// How the researcher named the file: `--tex main.tex`, or `tex` in valency.toml.
    named: String,
    problem: String,
    pub by: By,
}

impl PaperError {
    fn new(choice: &Choice, by: By, problem: impl Into<String>) -> Self {
        let named = match by {
            By::Flag => format!("--{} {}", choice.key(), choice.path()),
            By::ValencyToml => format!("{} = \"{}\" in valency.toml", choice.key(), choice.path()),
            By::Answers => format!("\"{}\": \"{}\" in the answers", choice.key(), choice.path()),
            By::Prompt => choice.path().to_owned(),
        };
        PaperError {
            named,
            problem: problem.into(),
            by,
        }
    }
}

impl fmt::Display for PaperError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {} (paper_file_invalid).", self.named, self.problem)
    }
}

impl std::error::Error for PaperError {}

/// The flag wins over valency.toml for this run.
pub fn chosen(flag: Option<Choice>, answers: &Answers) -> Result<Option<Chosen>, PaperError> {
    if let Some(choice) = flag {
        return Ok(Some(Chosen {
            choice,
            by: By::Flag,
        }));
    }
    from_answers(answers).map(|choice| {
        choice.map(|choice| Chosen {
            choice,
            by: By::ValencyToml,
        })
    })
}

pub fn from_answers(answers: &Answers) -> Result<Option<Choice>, PaperError> {
    from_paths(
        answers.pdf.as_deref(),
        answers.tex.as_deref(),
        By::ValencyToml,
    )
}

/// Validate a saved choice before offering it as the default in a new interview.
pub fn saved_choice(
    root: &Path,
    listing: &Listing,
    pdf: Option<&str>,
    tex: Option<&str>,
) -> Result<Option<Choice>, PaperError> {
    let by = By::ValencyToml;
    let Some(choice) = from_paths(pdf, tex, by)? else {
        return Ok(None);
    };
    check(root, listing, &Chosen { choice, by }).map(Some)
}

fn from_paths(pdf: Option<&str>, tex: Option<&str>, by: By) -> Result<Option<Choice>, PaperError> {
    match (pdf, tex) {
        (Some(pdf), Some(_)) => Err(PaperError::new(
            &Choice::Pdf(pdf.to_owned()),
            by,
            "tex is set too; keep one of the two",
        )),
        (Some(pdf), None) => Ok(Some(Choice::Pdf(pdf.to_owned()))),
        (None, Some(tex)) => Ok(Some(Choice::Tex(tex.to_owned()))),
        (None, None) => Ok(None),
    }
}

/// `init --answers`: the answers' `pdf` or `tex`, checked against the folder and written back as
/// the archive names the file.
pub fn check_answers(root: &Path, answers: &mut Answers) -> Result<(), CliError> {
    let Some(choice) = from_paths(answers.pdf.as_deref(), answers.tex.as_deref(), By::Answers)
        .map_err(CliError::Paper)?
    else {
        return Ok(());
    };
    let listing = listing_for(root, &choice)?;
    let chosen = Chosen {
        choice,
        by: By::Answers,
    };
    set(
        answers,
        Some(check(root, &listing, &chosen).map_err(CliError::Paper)?),
    );
    Ok(())
}

pub fn set(answers: &mut Answers, choice: Option<Choice>) {
    (answers.pdf, answers.tex) = match choice {
        Some(Choice::Pdf(pdf)) => (Some(pdf), None),
        Some(Choice::Tex(tex)) => (None, Some(tex)),
        None => (None, None),
    };
}

/// The folder's files with no per-file or count limit, for finding the paper among them:
/// `--pdf` sends one of them, so only that one has to be within Hub's limits, which
/// `write_archive` checks.
pub fn list_uncapped(root: &Path) -> Result<Listing, PackError> {
    archive::list(
        root,
        Limits {
            file_bytes: u64::MAX,
            files: usize::MAX,
            ..Limits::HUB
        },
    )
}

/// A file typed at the paper question, checked as `--pdf` or `--tex` would be.
pub fn check_typed(root: &Path, choice: Choice) -> Result<Result<Choice, PaperError>, PackError> {
    let listing = listing_for(root, &choice)?;
    let chosen = Chosen {
        choice,
        by: By::Prompt,
    };
    Ok(check(root, &listing, &chosen))
}

fn listing_for(root: &Path, choice: &Choice) -> Result<Listing, PackError> {
    match choice {
        Choice::Pdf(_) => list_uncapped(root),
        Choice::Tex(_) => archive::list(root, Limits::HUB),
    }
}

/// Whether a chosen PDF goes to Hub although an ignore file excludes it from the folder.
pub fn ignored(root: &Path, choice: &Choice) -> Result<bool, PackError> {
    Ok(match choice {
        Choice::Pdf(pdf) => !list_uncapped(root)?.files().any(|(name, _)| name == pdf),
        Choice::Tex(_) => false,
    })
}

/// Files macOS adds to an archive, which Hub drops before it looks for the paper. Hidden
/// names (`._x`, `.DS_Store`) never reach the archive.
fn is_os_metadata(name: &str) -> bool {
    name.starts_with("__MACOSX/")
}

/// The chosen file as the archive names it, once it is a file `submit` sends: inside the
/// folder, not a symlink, not hidden or ignored, and of the kind chosen.
pub fn check(root: &Path, listing: &Listing, chosen: &Chosen) -> Result<Choice, PaperError> {
    let Chosen { choice, by } = chosen;
    let fail = |problem: &str| PaperError::new(choice, *by, problem);
    let given = Path::new(choice.path());
    let mut parts = Vec::new();
    for part in given.components() {
        match part {
            Component::Normal(part) => parts.push(part.to_str().expect("given as a String")),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(fail(
                    "it isn't inside the paper's folder; give its path from the folder",
                ));
            }
        }
    }
    if parts.is_empty() {
        return Err(fail("that names the folder, not a file in it"));
    }
    let name = parts.join("/");
    let extension = format!(".{}", choice.key());
    if !name.to_ascii_lowercase().ends_with(&extension) {
        return Err(fail(&format!("it isn't a {extension} file")));
    }
    let rel: std::path::PathBuf = parts.iter().collect();
    match fs::symlink_metadata(root.join(&rel)) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(fail("there's no such file in the paper's folder"));
        }
        Err(err) => return Err(fail(&format!("it can't be read: {err}"))),
        Ok(meta) if meta.is_symlink() => {
            return Err(fail("it's a symlink, and submit never sends symlinks"));
        }
        Ok(meta) if !meta.is_file() => return Err(fail("it isn't a file")),
        Ok(_) => {}
    }
    // On a case-insensitive file system the file may be listed under another spelling.
    let given_file = fs::canonicalize(root.join(&rel)).ok();
    let listed = listing
        .files()
        .find(|(listed, _)| *listed == name)
        .or_else(|| {
            listing.files().find(|(listed, listed_rel)| {
                listed.eq_ignore_ascii_case(&name)
                    && given_file.is_some()
                    && fs::canonicalize(root.join(listed_rel)).ok() == given_file
            })
        })
        .map(|(listed, _)| listed.to_owned());
    let name = match (listed, choice) {
        (Some(listed), _) => listed,
        // Naming the PDF is the choice, so an ignore file doesn't leave it out. Hidden files
        // and symlinked folders still never go to Hub.
        (None, Choice::Pdf(_)) => {
            let hidden = (1..=parts.len()).any(|depth| {
                let path: PathBuf = parts[..depth].iter().collect();
                parts[depth - 1].starts_with('.') || archive::hidden_attribute(&root.join(path))
            });
            if hidden {
                return Err(fail(
                    "it's hidden, or in a hidden folder, and submit never sends those",
                ));
            }
            for depth in 1..parts.len() {
                let folder: PathBuf = parts[..depth].iter().collect();
                if fs::symlink_metadata(root.join(folder)).is_ok_and(|m| m.is_symlink()) {
                    return Err(fail(
                        "it's in a symlinked folder, and submit never follows those",
                    ));
                }
            }
            name
        }
        // The folder is sent as it is, so a main file it leaves out isn't in the archive.
        (None, Choice::Tex(_)) => {
            return Err(fail(
                "submit leaves it out: it's hidden, in a hidden or symlinked folder, or a \
                 .gitignore or .hubignore matches it",
            ));
        }
    };
    if is_os_metadata(&name) {
        return Err(fail(
            "it's in __MACOSX, which macOS adds to archives and Hub drops",
        ));
    }
    if let Choice::Tex(_) = choice {
        let head =
            head(&root.join(&rel)).map_err(|err| fail(&format!("it can't be read: {err}")))?;
        if !is_latex_root(&head) {
            return Err(fail(
                "its first 64 KiB has no \\documentclass and \\begin{document}, so Hub can't \
                 read it as the LaTeX main file",
            ));
        }
    }
    Ok(choice.with_path(name))
}

#[cfg(test)]
/// The archive `submit` sends, and the file chosen as the paper, checked. `--pdf` sends only
/// that PDF, at the archive's top level, so any Hub reads the archive as that PDF.
pub fn pack(
    root: &Path,
    flag: Option<Choice>,
    answers: &Answers,
) -> Result<(Packed, Option<Chosen>), CliError> {
    pack_chosen(root, chosen(flag, answers).map_err(CliError::Paper)?)
}

pub fn pack_chosen(
    root: &Path,
    chosen: Option<Chosen>,
) -> Result<(Packed, Option<Chosen>), CliError> {
    let Some(chosen) = chosen else {
        return Ok((not_empty(archive::pack(root)?)?, None));
    };
    let listing = listing_for(root, &chosen.choice)?;
    let chosen = Chosen {
        choice: check(root, &listing, &chosen).map_err(CliError::Paper)?,
        by: chosen.by,
    };
    let listing = match &chosen.choice {
        Choice::Pdf(pdf) => listing.only(root, pdf, &pdf.split('/').collect::<PathBuf>())?,
        Choice::Tex(_) => listing,
    };
    Ok((
        not_empty(archive::write_archive(root, listing, Limits::HUB)?)?,
        Some(chosen),
    ))
}

/// Hub can find no paper in an archive with no files, so it is refused before anything is sent.
fn not_empty(packed: Packed) -> Result<Packed, CliError> {
    if packed.manifest.is_empty() {
        let ignored = packed.skipped.iter().any(|s| s.reason == Reason::Ignored);
        return Err(CliError::ArchiveEmpty { ignored });
    }
    Ok(packed)
}

fn head(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    File::open(path)?.take(HEAD_BYTES).read_to_end(&mut bytes)?;
    Ok(bytes)
}

/// Hub's rule: both markers in the first 64 KiB, case-sensitive, comments included.
pub fn is_latex_root(head: &[u8]) -> bool {
    let contains = |needle: &[u8]| head.windows(needle.len()).any(|w| w == needle);
    contains(b"\\documentclass") && contains(b"\\begin{document}")
}

/// How Hub will read the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Reading {
    Pdf(String),
    Latex(String),
    /// `.tex` files, none a LaTeX main file: Hub fails it with `latex_no_root`.
    NoRoot,
    /// Not one PDF at the top level, and no `.tex` files: `format_undetermined`.
    Undetermined,
}

impl Reading {
    pub fn line(&self) -> String {
        match self {
            Reading::Pdf(path) => format!("Hub will read this as a PDF ({path})."),
            Reading::Latex(path) => format!("Hub will read this as LaTeX ({path})."),
            Reading::NoRoot => "Hub won't find the paper: no .tex file has both \\documentclass \
                                and \\begin{document} (latex_no_root)."
                .into(),
            Reading::Undetermined => "Hub won't find the paper: with no .tex files, Hub needs \
                                      exactly one PDF in the archive, at its top level \
                                      (format_undetermined)."
                .into(),
        }
    }

    pub fn json(&self) -> Value {
        let (format, main_file) = match self {
            Reading::Pdf(path) => (Some("pdf"), Some(path.as_str())),
            Reading::Latex(path) => (Some("latex"), Some(path.as_str())),
            Reading::NoRoot | Reading::Undetermined => (None, None),
        };
        json!({ "format": format, "main_file": main_file })
    }
}

/// What the folder holds that could be the paper, read as `submit` would send it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Survey {
    /// The `.tex` files that qualify as a LaTeX main file, shortest path first, as Hub ranks.
    pub roots: Vec<String>,
    pub tex_files: usize,
    pub pdfs: Vec<String>,
    files: Vec<String>,
}

impl Survey {
    pub fn of(root: &Path, listing: &Listing) -> Result<Survey, PackError> {
        let mut survey = Survey::default();
        for (name, rel) in listing.files().filter(|(name, _)| !is_os_metadata(name)) {
            survey.files.push(name.to_owned());
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".pdf") {
                survey.pdfs.push(name.to_owned());
            } else if lower.ends_with(".tex") {
                survey.tex_files += 1;
                let head = head(&root.join(rel)).map_err(|source| PackError::Read {
                    path: rel.to_path_buf(),
                    source,
                })?;
                if is_latex_root(&head) {
                    survey.roots.push(name.to_owned());
                }
            }
        }
        survey
            .roots
            .sort_by(|a, b| (a.chars().count(), a).cmp(&(b.chars().count(), b)));
        Ok(survey)
    }

    fn top_level_pdfs(&self) -> impl Iterator<Item = &String> {
        self.pdfs.iter().filter(|p| !p.contains('/'))
    }

    /// Hub's own reading of the folder, with no file chosen.
    pub fn reading(&self) -> Reading {
        if let Some(root) = self.roots.first() {
            return Reading::Latex(root.clone());
        }
        if self.tex_files > 0 {
            return Reading::NoRoot;
        }
        // Hub drops a folder every file shares before it looks for a PDF at the top level.
        let files: Vec<&String> = self.files.iter().collect();
        let shared = shared_folder(&files);
        match self.pdfs.as_slice() {
            [pdf]
                if pdf
                    .strip_prefix(shared.as_str())
                    .is_some_and(|rest| !rest.contains('/')) =>
            {
                Reading::Pdf(pdf.clone())
            }
            _ => Reading::Undetermined,
        }
    }

    pub fn has_main_file(&self) -> bool {
        !self.roots.is_empty()
    }

    /// Whether a researcher should choose: a LaTeX main file and a PDF at the top level,
    /// several LaTeX main files, or several PDFs and no `.tex` file.
    pub fn ambiguous(&self) -> bool {
        (!self.roots.is_empty() && self.top_level_pdfs().next().is_some())
            || self.roots.len() > 1
            || (self.tex_files == 0 && self.pdfs.len() > 1)
    }

    /// The files a researcher picks from when the folder is ambiguous.
    pub fn candidates(&self) -> Vec<Choice> {
        let pdfs: Vec<&String> = if self.roots.is_empty() {
            self.pdfs.iter().collect()
        } else {
            self.top_level_pdfs().collect()
        };
        let mut out: Vec<Choice> = self.roots.iter().cloned().map(Choice::Tex).collect();
        out.extend(pdfs.into_iter().cloned().map(Choice::Pdf));
        out
    }

    /// Notes for the dry run: a built PDF beside its source, several main files, or a PDF that
    /// could be the paper when Hub would find none.
    pub fn warnings(&self, chosen: Option<&Chosen>) -> Vec<String> {
        let mut out = Vec::new();
        if chosen.is_none()
            && matches!(self.reading(), Reading::NoRoot | Reading::Undetermined)
            && let Some(pdf) = self.top_level_pdfs().next().or(self.pdfs.first())
        {
            out.push(format!(
                "To send a PDF as the paper, pass --pdf FILE or set pdf in valency.toml, for \
                 example --pdf {pdf}."
            ));
        }
        let root = match chosen.map(|c| &c.choice) {
            Some(Choice::Pdf(_)) => return out,
            Some(Choice::Tex(tex)) => Some(tex),
            None => self.roots.first(),
        };
        let Some(root) = root else {
            return out;
        };
        if chosen.is_none() && self.roots.len() > 1 {
            out.push(format!(
                "{} files are LaTeX main files, and Hub picks the shortest path, {root}. To \
                 choose another, pass --tex FILE or set tex in valency.toml.",
                self.roots.len()
            ));
        }
        // With no choice, submit offers a PDF beside the main file in place of this warning.
        if chosen.is_none() {
            return out;
        }
        let stem = root.rsplit('/').next().unwrap_or(root);
        let stem = &stem[..stem.len() - ".tex".len()];
        if let Some(pdf) = self
            .top_level_pdfs()
            .find(|p| p[..p.len() - ".pdf".len()] == *stem)
        {
            let choose = if chosen.is_some() {
                String::new()
            } else {
                format!("To confirm the LaTeX is the paper, pass --tex {root}. ")
            };
            out.push(format!(
                "{pdf} goes to Hub as a file beside {root}, which Hub reads as the paper. \
                 {choose}To leave {pdf} out, add it to .hubignore; to send only the PDF, pass \
                 --pdf {pdf}."
            ));
        }
        out
    }
}

/// The leading folders every file shares, such as `paper/`, as Hub drops them.
fn shared_folder(files: &[&String]) -> String {
    let mut prefix = String::new();
    let mut rest: Vec<&str> = files.iter().map(|f| f.as_str()).collect();
    while !rest.is_empty() && rest.iter().all(|f| f.contains('/')) {
        let first = rest[0].split('/').next().expect("split yields one part");
        if !rest.iter().all(|f| f.split('/').next() == Some(first)) {
            break;
        }
        prefix = format!("{prefix}{first}/");
        rest = rest.iter().map(|f| &f[first.len() + 1..]).collect();
    }
    prefix
}

#[cfg(test)]
mod tests;
